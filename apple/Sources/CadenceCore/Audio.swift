import AVFoundation
import CoreAudio

public struct Mic: Hashable, Sendable {
    /// Core Audio device UID; stable across reboots and reconnects.
    public let uid: String
    public let name: String
}

public enum CadenceError: LocalizedError {
    case micNotFound(String), micDenied, languageNotInstalled(String), unsupportedLanguage(String)

    public var errorDescription: String? {
        switch self {
        case .micNotFound(let uid): "Microphone not found (\(uid)). Pick another in Settings."
        case .micDenied: "Cadence can't use the microphone. Allow it in System Settings > Privacy & Security > Microphone."
        case .languageNotInstalled(let id): "The speech model for \(id) isn't installed. Download it in Settings."
        case .unsupportedLanguage(let id): "Apple's on-device transcriber doesn't support \(id)."
        }
    }
}

public func microphones() -> [Mic] {
    AVCaptureDevice.DiscoverySession(deviceTypes: [.microphone, .external], mediaType: .audio, position: .unspecified)
        .devices.map { Mic(uid: $0.uniqueID, name: $0.localizedName) }
}

func audioDeviceID(uid: String) -> AudioDeviceID? {
    var id = AudioDeviceID(0)
    var size = UInt32(MemoryLayout<AudioDeviceID>.size)
    var cfUID = uid as CFString
    var addr = AudioObjectPropertyAddress(
        mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
        mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    let status = withUnsafeMutablePointer(to: &cfUID) {
        AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr,
                                   UInt32(MemoryLayout<CFString>.size), $0, &size, &id)
    }
    return status == noErr && id != kAudioObjectUnknown ? id : nil
}

/// Mic capture with AVAudioEngine. One engine is kept per device and started/stopped per utterance: a fresh engine
/// for each utterance starts slower (~140 ms vs ~55 ms measured) and, on BlackHole, sometimes delivers nothing.
/// Keeps a 20 ms RMS track for the quiet tail and the level meter, and hands every buffer (device format) to the
/// current utterance's `onBuffer` on the audio thread.
public final class Recorder: @unchecked Sendable {
    private var engine: AVAudioEngine?
    private var engineUID: String?
    private var observer: NSObjectProtocol?
    private let lock = NSLock()
    private var onBuffer: ((AVAudioPCMBuffer) -> Void)?
    private var rms: [Float] = []
    private var sum: Float = 0
    private var count = 0
    private var frameLen = 960
    private var started = Date()
    /// For tests: start to first buffer, and engine restarts after a configuration change, in this utterance.
    public private(set) var firstBufferMs: Double?
    public private(set) var restarts = 0

    public init() {}

    public func start(deviceUID: String?, onBuffer: @escaping (AVAudioPCMBuffer) -> Void) throws {
        if AVCaptureDevice.authorizationStatus(for: .audio) == .denied { throw CadenceError.micDenied }
        if engine == nil || engineUID != deviceUID { try build(deviceUID) }
        lock.withLock {
            rms = []; sum = 0; count = 0
            self.onBuffer = onBuffer
            started = Date(); firstBufferMs = nil; restarts = 0
        }
        do {
            try engine?.start()
        } catch {
            engine = nil // rebuild next time
            throw error
        }
    }

    public func stop() {
        engine?.stop()
        lock.withLock { onBuffer = nil }
    }

    private func build(_ uid: String?) throws {
        engine?.stop()
        engine = nil
        if let observer { NotificationCenter.default.removeObserver(observer) }
        let engine = AVAudioEngine()
        let input = engine.inputNode
        if let uid {
            guard let id = audioDeviceID(uid: uid) else { throw CadenceError.micNotFound(uid) }
            try input.auAudioUnit.setDeviceID(id)
        }
        // The device's own format: outputFormat(forBus:) still describes the default mic after a device switch,
        // and a tap in the wrong channel count gets no buffers at all.
        let format = input.inputFormat(forBus: 0)
        guard format.sampleRate > 0, format.channelCount > 0 else { throw CadenceError.micDenied }
        lock.withLock { frameLen = Int(format.sampleRate / 50) }
        input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, _ in
            guard let self else { return }
            measure(buffer)
            lock.withLock {
                if self.firstBufferMs == nil { self.firstBufferMs = Date().timeIntervalSince(self.started) * 1000 }
                return self.onBuffer
            }?(buffer)
        }
        engine.prepare()
        // A device or format change (mic unplugged, AirPods connected, another app re-clocking the device) stops the
        // engine. Rebuild it, and restart at once if an utterance is being recorded.
        observer = NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange, object: engine,
                                                          queue: .main) { [weak self] _ in self?.reconfigure() }
        self.engine = engine
        engineUID = uid
    }

    private func reconfigure() {
        // Switching the device posts this too, asynchronously, while the engine keeps running: nothing to do then.
        if engine?.isRunning == true { return }
        engine = nil
        guard lock.withLock({ onBuffer != nil }) else { return }
        restarts += 1
        do {
            try build(engineUID)
            try engine?.start()
        } catch {
            engine = nil // the utterance ends with what was recorded so far
        }
    }

    private func measure(_ buffer: AVAudioPCMBuffer) {
        guard let samples = buffer.floatChannelData?[0] else { return }
        lock.withLock {
            for i in 0..<Int(buffer.frameLength) {
                sum += samples[i] * samples[i]
                count += 1
                if count == frameLen {
                    rms.append((sum / Float(frameLen)).squareRoot())
                    sum = 0; count = 0
                }
            }
        }
    }

    public var endsQuiet: Bool { lock.withLock { CadenceCore.endsQuiet(rms) } }
    /// 0...1 from the last 40 ms.
    public var level: Float { lock.withLock { CadenceCore.level(rms: rms.suffix(2).max() ?? 0) } }
    public var seconds: Double { lock.withLock { Double(rms.count) / 50 } }
}
