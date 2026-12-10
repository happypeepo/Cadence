import AVFoundation
import Speech

/// Apple's on-device speech stack (SpeechAnalyzer + SpeechTranscriber, macOS 26).
public enum AppleSpeech {
    /// Volatile results give the live text while talking; finals are what gets pasted.
    static func transcriber(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults], attributeOptions: [])
    }

    public static func supportedLocales() async -> [Locale] { await SpeechTranscriber.supportedLocales }

    /// The supported locale closest to `locale`, if any. supportedLocale(equivalentTo:) alone also answers for
    /// languages Apple doesn't transcribe (ar -> ar-SA on macOS 26.5), so check it against supportedLocales.
    public static func supported(_ locale: Locale) async -> Locale? {
        let all = await SpeechTranscriber.supportedLocales
        if let match = await SpeechTranscriber.supportedLocale(equivalentTo: locale),
           all.contains(where: { $0.identifier(.bcp47) == match.identifier(.bcp47) }) { return match }
        return all.sorted { $0.identifier < $1.identifier }.first { $0.language.languageCode == locale.language.languageCode }
    }

    /// `.installed` when the locale's model is on the Mac. AssetInventory.status alone says `.supported` for models
    /// that are installed (shared with other apps) but not reserved by this one (macOS 26.5), so check
    /// installedLocales first.
    public static func status(_ locale: Locale) async -> AssetInventory.Status {
        let id = locale.identifier(.bcp47)
        if await SpeechTranscriber.installedLocales.contains(where: { $0.identifier(.bcp47) == id }) { return .installed }
        return await AssetInventory.status(forModules: [transcriber(locale)])
    }

    /// Downloads Apple's model for `locale` if it isn't installed yet. `progress` is set before the download starts.
    public static func install(_ locale: Locale, progress: (Progress) -> Void) async throws {
        if let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber(locale)]) {
            progress(request.progress)
            try await request.downloadAndInstall()
        }
    }

    /// The audio format the analyzer wants; nil when the locale isn't usable.
    public static func audioFormat(_ locale: Locale) async -> AVAudioFormat? {
        await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber(locale)])
    }

    /// Whole-utterance transcription of mono float32 samples (the engine host's `transcribe` op).
    /// `format`: from `audioFormat(locale)`.
    public static func transcribe(samples: [Float], sampleRate: Double, locale: Locale, format: AVAudioFormat) async throws -> String {
        guard !samples.isEmpty,
              let src = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: sampleRate, channels: 1, interleaved: false),
              let input = AVAudioPCMBuffer(pcmFormat: src, frameCapacity: AVAudioFrameCount(samples.count)),
              let converter = AVAudioConverter(from: src, to: format),
              let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity:
                  AVAudioFrameCount(Double(samples.count) * format.sampleRate / sampleRate) + 1024)
        else { return "" }
        input.frameLength = AVAudioFrameCount(samples.count)
        samples.withUnsafeBufferPointer { input.floatChannelData![0].update(from: $0.baseAddress!, count: samples.count) }
        var given = false
        var error: NSError?
        converter.convert(to: out, error: &error) { _, status in
            if given { status.pointee = .endOfStream; return nil }
            given = true
            status.pointee = .haveData
            return input
        }
        if let error { throw error }

        let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let collected = Collected()
        let results = Task {
            defer { collected.end() }
            for try await r in transcriber.results where r.isFinal { collected.add(String(r.text.characters)) }
        }
        let (stream, feed) = AsyncStream.makeStream(of: AnalyzerInput.self)
        feed.yield(AnalyzerInput(buffer: out))
        feed.finish()
        if let last = try await analyzer.analyzeSequence(stream) {
            try await analyzer.finalizeAndFinish(through: last)
        } else {
            await analyzer.cancelAndFinishNow()
        }
        try await collected.waitBriefly()
        results.cancel()
        return collected.text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Whole-file transcription (for the test mode's offline comparison).
    public static func transcribe(file url: URL, locale: Locale) async throws -> String {
        let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        let collect = Task { () throws -> String in
            var text = ""
            for try await r in transcriber.results where r.isFinal { text += String(r.text.characters) }
            return text
        }
        if let last = try await analyzer.analyzeSequence(from: AVAudioFile(forReading: url)) {
            try await analyzer.finalizeAndFinish(through: last)
        } else {
            await analyzer.cancelAndFinishNow()
        }
        return try await collect.value.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

/// One utterance: records the mic and streams it to SpeechAnalyzer while the user talks, so little is left to do
/// after the hotkey is released.
public final class Dictation: @unchecked Sendable {
    public struct Result: Sendable, Equatable {
        public let text: String
        public let audioSeconds: Double
        /// Recording kept going after the stop until the last 100 ms were quiet (at most 400 ms).
        public let tailMs: Double
        /// Stop (hotkey release) to final text: quiet tail plus the analyzer finishing.
        public let stopToTextMs: Double
        public let volatileUpdates: Int

        public init(text: String, audioSeconds: Double, tailMs: Double, stopToTextMs: Double, volatileUpdates: Int) {
            self.text = text; self.audioSeconds = audioSeconds; self.tailMs = tailMs
            self.stopToTextMs = stopToTextMs; self.volatileUpdates = volatileUpdates
        }
    }

    public let recorder: Recorder
    private let transcriber: SpeechTranscriber
    private let analyzer: SpeechAnalyzer
    private let format: AVAudioFormat
    private let input: AsyncStream<AnalyzerInput>
    private let feedInput: AsyncStream<AnalyzerInput>.Continuation
    private var converter: AVAudioConverter?
    private var results: Task<Void, Error>?
    private let lock = NSLock()
    private var final = ""
    private var volatileUpdates = 0
    private var resultsEnded = false
    private var started: Task<Void, Error>?

    /// `format`: from `AppleSpeech.audioFormat(locale)`, fetched once ahead of time so recording starts at once.
    /// `recorder`: shared across utterances (it keeps the audio engine warm).
    public init(locale: Locale, format: AVAudioFormat, recorder: Recorder) {
        self.recorder = recorder
        transcriber = AppleSpeech.transcriber(locale)
        analyzer = SpeechAnalyzer(modules: [transcriber])
        self.format = format
        (input, feedInput) = AsyncStream.makeStream(of: AnalyzerInput.self)
    }

    /// Starts recording. `onLive` gets the text so far (finals + the current volatile guess) on an arbitrary thread.
    public func start(micUID: String?, onLive: @escaping @Sendable (String) -> Void) throws {
        try recorder.start(deviceUID: micUID) { [weak self] buffer in self?.feed(buffer) }
        let transcriber = transcriber
        results = Task { [weak self] in
            defer { self?.lock.withLock { self?.resultsEnded = true } }
            for try await r in transcriber.results {
                guard let self else { return }
                let text = String(r.text.characters)
                let live = lock.withLock {
                    if r.isFinal { self.final += text } else { self.volatileUpdates += 1 }
                    return r.isFinal ? self.final : self.final + text
                }
                onLive(live)
            }
        }
        // Buffers queue in the stream until the analyzer is up.
        let analyzer = analyzer, input = input
        started = Task { try await analyzer.start(inputSequence: input) }
    }

    private func feed(_ buffer: AVAudioPCMBuffer) {
        if converter?.inputFormat != buffer.format { // first buffer, or the device format changed mid-utterance
            converter = AVAudioConverter(from: buffer.format, to: format)
            converter?.downmix = true
        }
        guard let converter else { return }
        let capacity = AVAudioFrameCount(Double(buffer.frameLength) * format.sampleRate / buffer.format.sampleRate) + 32
        guard let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { return }
        var given = false
        var error: NSError?
        converter.convert(to: out, error: &error) { _, status in
            if given { status.pointee = .noDataNow; return nil }
            given = true
            status.pointee = .haveData
            return buffer
        }
        if error == nil, out.frameLength > 0 { feedInput.yield(AnalyzerInput(buffer: out)) }
    }

    /// Waits for the quiet tail, stops recording and returns the final transcript.
    public func stop() async throws -> Result {
        let stopped = ContinuousClock.now
        while ContinuousClock.now - stopped < .milliseconds(400), !recorder.endsQuiet {
            try await Task.sleep(for: .milliseconds(10))
        }
        let tail = ContinuousClock.now - stopped
        recorder.stop()
        feedInput.finish()
        try await started?.value
        try await analyzer.finalizeAndFinishThroughEndOfInput()
        // The results sequence ends after this when there was speech, but never when there was none (macOS 26.5),
        // so wait for it only briefly; every final result has been delivered or is about to be.
        let finalized = ContinuousClock.now
        while !lock.withLock({ resultsEnded }), ContinuousClock.now - finalized < .milliseconds(300) {
            try await Task.sleep(for: .milliseconds(5))
        }
        results?.cancel()
        let (text, updates) = lock.withLock { (final, volatileUpdates) }
        return Result(text: text.trimmingCharacters(in: .whitespacesAndNewlines), audioSeconds: recorder.seconds,
                      tailMs: ms(tail), stopToTextMs: ms(ContinuousClock.now - stopped), volatileUpdates: updates)
    }

    public func cancel() {
        recorder.stop()
        feedInput.finish()
        let analyzer = analyzer
        Task { await analyzer.cancelAndFinishNow() }
    }
}

private func ms(_ d: Duration) -> Double {
    Double(d.components.seconds) * 1000 + Double(d.components.attoseconds) / 1e15
}

/// Final results as they arrive. The results sequence ends after the analyzer finishes when there was speech, but
/// never when there was none (macOS 26.5), so callers wait for its end only briefly.
final class Collected: @unchecked Sendable {
    private let lock = NSLock()
    private var parts = ""
    private var ended = false

    func add(_ s: String) { lock.withLock { parts += s } }
    func end() { lock.withLock { ended = true } }
    var text: String { lock.withLock { parts } }

    func waitBriefly() async throws {
        let start = ContinuousClock.now
        while !lock.withLock({ ended }), ContinuousClock.now - start < .milliseconds(300) {
            try await Task.sleep(for: .milliseconds(5))
        }
    }
}
