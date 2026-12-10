// Engine host for Apple's on-device speech recognizer (SpeechAnalyzer + SpeechTranscriber, macOS 26), speaking the
// same Unix-socket protocol as crates/cadence-nano/src/bin/cadence-engine-host.rs, so the main app can launch it
// like the Nano host.
//
//   cadence-apple-host --socket PATH --engine-id ID [--license TEXT]
//   cadence-apple-host --status            JSON: supported and installed locales, one line
//   cadence-apple-host --install LOCALE    download Apple's model for LOCALE; prints "progress <0..1>" lines
//
// Wire format: 4-byte big-endian header length, UTF-8 JSON header, then header["payload_bytes"] bytes.
// Ops: info, transcribe (payload: little-endian f32 PCM, 16 kHz mono; optional "language"), shutdown.
// `language` is an ISO 639-1 code ("en") or a locale ("en-GB"). Without one, the Mac's own language is used:
// Apple's transcriber has no language detection.
import AVFoundation
import CadenceCore
import Foundation
import Speech

setvbuf(stdout, nil, _IOLBF, 0)
let args = CommandLine.arguments
func arg(_ name: String) -> String? {
    args.firstIndex(of: name).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil }
}

/// Runs async work from a plain thread.
func blocking<T>(_ work: @escaping @Sendable () async throws -> T) throws -> T {
    let done = DispatchSemaphore(value: 0)
    nonisolated(unsafe) var result: Result<T, Error>!
    Task {
        do { result = .success(try await work()) } catch { result = .failure(error) }
        done.signal()
    }
    done.wait()
    return try result.get()
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

// MARK: Languages

/// Nano's language codes -> the locale Apple's transcriber uses for them (as the step 2 benchmark did).
let preferred = ["en": "en-US", "fr": "fr-FR", "de": "de-DE", "it": "it-IT", "es": "es-ES", "pt": "pt-BR",
                 "zh": "zh-CN", "ja": "ja-JP", "ko": "ko-KR"]

func locale(for language: String?) async -> Locale? {
    let requested = language.map { Locale(identifier: preferred[$0] ?? $0) } ?? .current
    return await AppleSpeech.supported(requested)
}

struct EngineError: Error {
    let type: String, message: String
}

// MARK: CLI modes

if args.contains("--status") {
    let out = try blocking {
        let supported = await AppleSpeech.supportedLocales().map { $0.identifier(.bcp47) }.sorted()
        let installed = await SpeechTranscriber.installedLocales.map { $0.identifier(.bcp47) }.sorted()
        return ["supported": supported, "installed": installed]
    }
    print(String(decoding: try JSONSerialization.data(withJSONObject: out), as: UTF8.self))
    exit(0)
}

if let id = arg("--install") {
    do {
        try blocking {
            guard let loc = await locale(for: id) else { throw EngineError(type: "UnsupportedLanguage", message: "Apple's transcriber does not support \(id)") }
            try await AppleSpeech.install(loc) { progress in
                Thread.detachNewThread {
                    while !progress.isFinished {
                        print("progress \(progress.fractionCompleted)")
                        Thread.sleep(forTimeInterval: 0.5)
                    }
                }
            }
            print("installed \(loc.identifier(.bcp47))")
        }
        exit(0)
    } catch let e as EngineError {
        fail(e.message)
    } catch {
        fail("install failed: \(error.localizedDescription)")
    }
}

// MARK: Host

guard let socketPath = arg("--socket"), let engineID = arg("--engine-id") else {
    fail("usage: cadence-apple-host --socket PATH --engine-id ID [--license TEXT] | --status | --install LOCALE")
}
let license = arg("--license") ?? "Apple (part of macOS)"

// Exit when the parent dies without shutting us down: we get reparented, so the parent id changes.
let parent = getppid()
Thread.detachNewThread {
    while true {
        Thread.sleep(forTimeInterval: 1)
        if getppid() != parent { exit(0) }
    }
}

/// Analyzer audio formats by locale; fetching one takes a round trip to the speech service.
nonisolated(unsafe) var formats: [String: AVAudioFormat] = [:]

func info() throws -> [String: Any] {
    let languages = try blocking {
        Set(await AppleSpeech.supportedLocales().compactMap { $0.language.languageCode?.identifier }).sorted()
    }
    return ["id": engineID, "family": "apple", "model": "SpeechTranscriber", "license": license,
            "disk_bytes": NSNull(),
            "capabilities": ["languages": languages, "auto_language": false, "hotwords": false,
                             "streaming": false, "word_timestamps": false]]
}

func transcribe(_ header: [String: Any], _ payload: Data) throws -> [String: Any] {
    let language = header["language"] as? String
    guard payload.count % 4 == 0 else { throw EngineError(type: "ValueError", message: "audio payload is not whole float32 samples") }
    let samples = payload.withUnsafeBytes { raw in
        (0..<payload.count / 4).map { Float(bitPattern: UInt32(littleEndian: raw.loadUnaligned(fromByteOffset: $0 * 4, as: UInt32.self))) }
    }
    func transcript(_ text: String, _ latency: Double) -> [String: Any] {
        ["text": text, "language": language ?? NSNull(), "engine_id": engineID, "latency_s": latency,
         "words": NSNull(), "hints_used": [String]()]
    }
    if samples.isEmpty { return transcript("", 0) }
    let start = Date()
    let text = try blocking { () async throws -> String in
        guard let loc = await locale(for: language) else {
            throw EngineError(type: "UnsupportedLanguage", message: "\(engineID) does not support \(language ?? Locale.current.identifier)")
        }
        let id = loc.identifier(.bcp47)
        if await AppleSpeech.status(loc) != .installed {
            throw EngineError(type: "ModelNotInstalled",
                              message: "Apple's speech model for \(id) isn't installed; run cadence-apple-host --install \(id)")
        }
        let format: AVAudioFormat
        if let f = formats[id] {
            format = f
        } else if let f = await AppleSpeech.audioFormat(loc) {
            formats[id] = f
            format = f
        } else {
            throw EngineError(type: "RuntimeError", message: "no audio format for \(id)")
        }
        return try await AppleSpeech.transcribe(samples: samples, sampleRate: 16000, locale: loc, format: format)
    }
    return transcript(text, Date().timeIntervalSince(start))
}

func handle(_ header: [String: Any], _ payload: Data) -> [String: Any] {
    do {
        switch header["op"] as? String {
        case "info": return ["ok": true, "info": try info()]
        case "transcribe": return ["ok": true, "transcript": try transcribe(header, payload)]
        case let op: throw EngineError(type: "ValueError", message: "unknown op \(op ?? "nil")")
        }
    } catch let e as EngineError {
        return ["ok": false, "error": ["type": e.type, "message": e.message]]
    } catch {
        return ["ok": false, "error": ["type": "RuntimeError", "message": "\(error.localizedDescription)"]]
    }
}

// MARK: Socket

func readExact(_ fd: Int32, _ n: Int) -> Data? {
    var data = Data(count: n)
    var got = 0
    while got < n {
        let r = data.withUnsafeMutableBytes { read(fd, $0.baseAddress! + got, n - got) }
        if r <= 0 { return nil }
        got += r
    }
    return data
}

func writeAll(_ fd: Int32, _ data: Data) -> Bool {
    var sent = 0
    while sent < data.count {
        let r = data.withUnsafeBytes { write(fd, $0.baseAddress! + sent, data.count - sent) }
        if r <= 0 { return false }
        sent += r
    }
    return true
}

func recv(_ fd: Int32) -> ([String: Any], Data)? {
    guard let n = readExact(fd, 4) else { return nil }
    let len = Int(n.withUnsafeBytes { UInt32(bigEndian: $0.loadUnaligned(as: UInt32.self)) })
    guard len <= 1 << 20, let raw = readExact(fd, len),
          let header = try? JSONSerialization.jsonObject(with: raw) as? [String: Any] else { return nil }
    let size = (header["payload_bytes"] as? Int) ?? 0
    guard let payload = size == 0 ? Data() : readExact(fd, size) else { return nil }
    return (header, payload)
}

func send(_ fd: Int32, _ header: [String: Any]) -> Bool {
    var h = header
    h["payload_bytes"] = 0
    guard let raw = try? JSONSerialization.data(withJSONObject: h) else { return false }
    var n = UInt32(raw.count).bigEndian
    return writeAll(fd, Data(bytes: &n, count: 4)) && writeAll(fd, raw)
}

func listen(at path: String) -> Int32 {
    unlink(path)
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    guard fd >= 0, bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else { fail("can't bind \(path)") }
    withUnsafeMutableBytes(of: &addr.sun_path) { $0.copyBytes(from: bytes) }
    let ok = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
    }
    guard ok == 0, Darwin.listen(fd, 4) == 0 else { fail("binding \(socketPath): \(String(cString: strerror(errno)))") }
    return fd
}

/// Serves one client at a time until a shutdown request.
func serve(_ listener: Int32) {
    while true {
        let conn = accept(listener, nil, nil)
        if conn < 0 { continue }
        while let (header, payload) = recv(conn) {
            if header["op"] as? String == "shutdown" {
                _ = send(conn, ["ok": true])
                close(conn)
                unlink(socketPath)
                exit(0)
            }
            if !send(conn, handle(header, payload)) { break }
        }
        close(conn) // client went away
    }
}

let listener = listen(at: socketPath)
// Ready once the speech service answers: warm up the Mac's own language if Apple supports it.
_ = try? blocking { if let loc = await locale(for: nil) { _ = await AppleSpeech.status(loc) } }
print("READY")
Thread.detachNewThread { serve(listener) }
dispatchMain()
