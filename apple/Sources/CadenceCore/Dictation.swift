import AVFoundation
import Speech

/// Apple's on-device speech stack (SpeechAnalyzer + SpeechTranscriber, macOS 26).
public enum AppleSpeech {
    /// Volatile results give the live text while talking; finals are what gets pasted.
    static func transcriber(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults], attributeOptions: [])
    }

    public static func supportedLocales() async -> [Locale] { await SpeechTranscriber.supportedLocales }

    /// The supported locale closest to `locale` (e.g. "en" -> en-US), if any.
    public static func supported(_ locale: Locale) async -> Locale? { await SpeechTranscriber.supportedLocale(equivalentTo: locale) }

    public static func status(_ locale: Locale) async -> AssetInventory.Status {
        await AssetInventory.status(forModules: [transcriber(locale)])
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
