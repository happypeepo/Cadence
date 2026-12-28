@preconcurrency import AVFoundation
import Foundation
import os
@preconcurrency import Speech

private struct SendableBox<T>: @unchecked Sendable {
    let value: T
    init(_ value: T) { self.value = value }
}

private struct ConverterKey: Hashable, Sendable {
    let srcSampleRate: Double
    let dstSampleRate: Double
    let dstChannels: AVAudioChannelCount
    let dstCommonFormat: AVAudioCommonFormat.RawValue
    let dstInterleaved: Bool
}

/// Which macOS 26 Speech module backs a resolved locale.
public enum TranscriberBackend: String, Sendable, Equatable {
    case speech
    case dictation
}

/// A resolved locale paired with the Speech module that supports it.
public struct ResolvedLocale: Sendable, Equatable {
    public let backend: TranscriberBackend
    public let locale: Locale

    public init(backend: TranscriberBackend, locale: Locale) {
        self.backend = backend
        self.locale = locale
    }
}

private actor SpeechCache {
    private var speechSupportedCache: [Locale]?
    private var dictationSupportedCache: [Locale]?
    private var supportedLocalesCache: [Locale]?
    private var resolvedLocales: [String: ResolvedLocale] = [:]
    private var backendByBcp47: [String: TranscriberBackend] = [:]
    private var installedLocales: Set<String> = []
    private var formats: [String: AVAudioFormat] = [:]
    private var converters: [ConverterKey: SendableBox<(src: AVAudioFormat, converter: AVAudioConverter)>] = [:]

    func speechSupportedLocales() async -> [Locale] {
        if let cached = speechSupportedCache { return cached }
        let locales = await SpeechTranscriber.supportedLocales
        speechSupportedCache = locales
        return locales
    }

    func dictationSupportedLocales() async -> [Locale] {
        if let cached = dictationSupportedCache { return cached }
        let locales = await DictationTranscriber.supportedLocales
        dictationSupportedCache = locales
        return locales
    }

    func supportedLocales() async -> [Locale] {
        if let cached = supportedLocalesCache { return cached }
        let speech = await speechSupportedLocales()
        let dictation = await dictationSupportedLocales()
        var seen = Set<String>()
        var merged: [Locale] = []
        merged.reserveCapacity(speech.count + dictation.count)
        for loc in speech + dictation {
            if seen.insert(loc.identifier(.bcp47)).inserted {
                merged.append(loc)
            }
        }
        supportedLocalesCache = merged
        return merged
    }

    func installedLocalesList() async -> [Locale] {
        let speech = await SpeechTranscriber.installedLocales
        let dictation = await DictationTranscriber.installedLocales
        var seen = Set<String>()
        var merged: [Locale] = []
        for loc in speech + dictation {
            if seen.insert(loc.identifier(.bcp47)).inserted {
                merged.append(loc)
            }
        }
        return merged
    }

    func resolvedLocale(for requested: Locale) async -> ResolvedLocale? {
        let key = requested.identifier
        if let cached = resolvedLocales[key] { return cached }
        let speechAll = await speechSupportedLocales()
        let speechEquiv = await SpeechTranscriber.supportedLocale(equivalentTo: requested)
        let dictationAll = await dictationSupportedLocales()
        let dictationEquiv = await DictationTranscriber.supportedLocale(equivalentTo: requested)
        let match = AppleSpeech.resolveLocale(
            requested: requested,
            speechSupported: speechAll,
            dictationSupported: dictationAll,
            speechEquivalent: speechEquiv,
            dictationEquivalent: dictationEquiv
        )
        if let match {
            resolvedLocales[key] = match
            backendByBcp47[match.locale.identifier(.bcp47)] = match.backend
        }
        return match
    }

    func backend(for locale: Locale) async -> TranscriberBackend {
        let id = locale.identifier(.bcp47)
        if let cached = backendByBcp47[id] { return cached }
        let speechAll = await speechSupportedLocales()
        if speechAll.contains(where: { $0.identifier(.bcp47) == id }) {
            backendByBcp47[id] = .speech
            return .speech
        }
        let dictationAll = await dictationSupportedLocales()
        if dictationAll.contains(where: { $0.identifier(.bcp47) == id }) {
            backendByBcp47[id] = .dictation
            return .dictation
        }
        return .speech
    }

    func status(for locale: Locale) async -> AssetInventory.Status {
        let id = locale.identifier(.bcp47)
        if installedLocales.contains(id) { return .installed }
        let kind = await backend(for: locale)
        let installed: [Locale] = switch kind {
        case .speech: await SpeechTranscriber.installedLocales
        case .dictation: await DictationTranscriber.installedLocales
        }
        if installed.contains(where: { $0.identifier(.bcp47) == id }) {
            installedLocales.insert(id)
            return .installed
        }
        let s: AssetInventory.Status = switch kind {
        case .speech: await AssetInventory.status(forModules: [AppleSpeech.speechModule(locale)])
        case .dictation: await AssetInventory.status(forModules: [AppleSpeech.dictationModule(locale)])
        }
        if s == .installed { installedLocales.insert(id) }
        return s
    }

    func audioFormat(for locale: Locale) async -> AVAudioFormat? {
        let id = locale.identifier(.bcp47)
        if let cached = formats[id] { return cached }
        let kind = await backend(for: locale)
        let format: AVAudioFormat? = switch kind {
        case .speech:
            await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [AppleSpeech.speechModule(locale)])
        case .dictation:
            await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [AppleSpeech.dictationModule(locale)])
        }
        if let format {
            formats[id] = format
            return format
        }
        return nil
    }

    func invalidate(locale: Locale? = nil) {
        if let locale {
            let id = locale.identifier(.bcp47)
            installedLocales.remove(id)
            formats.removeValue(forKey: id)
            backendByBcp47.removeValue(forKey: id)
        } else {
            installedLocales.removeAll()
            formats.removeAll()
            resolvedLocales.removeAll()
            backendByBcp47.removeAll()
            speechSupportedCache = nil
            dictationSupportedCache = nil
            supportedLocalesCache = nil
        }
        converters.removeAll()
    }

    func convert(samples: [Float], sampleRate: Double, to format: AVAudioFormat) throws -> SendableBox<AVAudioPCMBuffer>? {
        let key = ConverterKey(
            srcSampleRate: sampleRate,
            dstSampleRate: format.sampleRate,
            dstChannels: format.channelCount,
            dstCommonFormat: format.commonFormat.rawValue,
            dstInterleaved: format.isInterleaved
        )
        let entry: (src: AVAudioFormat, converter: AVAudioConverter)
        if let cached = converters[key] {
            entry = cached.value
            entry.converter.reset()
        } else {
            guard let src = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: sampleRate, channels: 1, interleaved: false),
                  let converter = AVAudioConverter(from: src, to: format) else { return nil }
            entry = (src, converter)
            converters[key] = SendableBox(entry)
        }

        guard let input = AVAudioPCMBuffer(pcmFormat: entry.src, frameCapacity: AVAudioFrameCount(samples.count)),
              let out = AVAudioPCMBuffer(
                  pcmFormat: format,
                  frameCapacity: AVAudioFrameCount(Double(samples.count) * format.sampleRate / sampleRate) + 1024
              )
        else { return nil }

        input.frameLength = AVAudioFrameCount(samples.count)
        samples.withUnsafeBufferPointer {
            input.floatChannelData![0].update(from: $0.baseAddress!, count: samples.count)
        }

        let inputBox = SendableBox(input)
        let given = OSAllocatedUnfairLock(initialState: false)
        var error: NSError?
        entry.converter.convert(to: out, error: &error) { _, status in
            let alreadyGiven = given.withLock { state -> Bool in
                if state { return true }
                state = true
                return false
            }
            if alreadyGiven {
                status.pointee = .endOfStream
                return nil
            }
            status.pointee = .haveData
            return inputBox.value
        }
        if let error { throw error }
        return SendableBox(out)
    }
}

/// Sanitizes vocabulary bias hints and maps them to SpeechAnalyzer's `AnalysisContext`.
public enum VocabularyHints {
    public static let maxTerms = 64
    public static let maxChars = 48

    public static func sanitize(_ raw: [String]?) -> [String] {
        guard let raw, !raw.isEmpty else { return [] }
        var seen = Set<String>()
        var out: [String] = []
        out.reserveCapacity(min(raw.count, maxTerms))
        for item in raw {
            let trimmed = item.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty,
                  trimmed.count <= maxChars,
                  !trimmed.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) }),
                  seen.insert(trimmed).inserted
            else { continue }
            out.append(trimmed)
            if out.count >= maxTerms { break }
        }
        return out
    }

    public static func analysisContext(for vocabulary: [String]) -> AnalysisContext? {
        let clean = sanitize(vocabulary)
        guard !clean.isEmpty else { return nil }
        let context = AnalysisContext()
        context.contextualStrings[.general] = clean
        return context
    }
}

/// Apple's on-device speech stack (SpeechAnalyzer + SpeechTranscriber with DictationTranscriber fallback, macOS 26).
public enum AppleSpeech {
    private static let cache = SpeechCache()

    static func speechModule(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults], attributeOptions: [])
    }

    static func dictationModule(_ locale: Locale) -> DictationTranscriber {
        DictationTranscriber(locale: locale, preset: .longDictation)
    }

    private static func matchLocale(
        requested: Locale,
        supported: [Locale],
        equivalent: Locale?
    ) -> Locale? {
        if let equivalent,
           supported.contains(where: { $0.identifier(.bcp47) == equivalent.identifier(.bcp47) }) {
            return equivalent
        }
        guard let wantedLang = requested.language.languageCode else { return nil }
        return supported
            .sorted { $0.identifier < $1.identifier }
            .first { $0.language.languageCode == wantedLang }
    }

    /// Pure locale resolution: prefers `SpeechTranscriber` and falls back to `DictationTranscriber`.
    public static func resolveLocale(
        requested: Locale,
        speechSupported: [Locale],
        dictationSupported: [Locale],
        speechEquivalent: Locale?,
        dictationEquivalent: Locale?
    ) -> ResolvedLocale? {
        if let loc = matchLocale(requested: requested, supported: speechSupported, equivalent: speechEquivalent) {
            return ResolvedLocale(backend: .speech, locale: loc)
        }
        if let loc = matchLocale(requested: requested, supported: dictationSupported, equivalent: dictationEquivalent) {
            return ResolvedLocale(backend: .dictation, locale: loc)
        }
        return nil
    }

    public static func supportedLocales() async -> [Locale] {
        await cache.supportedLocales()
    }

    public static func installedLocales() async -> [Locale] {
        await cache.installedLocalesList()
    }

    /// The supported locale closest to `locale`, if any. Checks `SpeechTranscriber` first, then falls back
    /// to `DictationTranscriber` for locales only available there (e.g. ar-SA, hi-IN, nl-NL, pl-PL, el-GR, vi-VN).
    public static func supported(_ locale: Locale) async -> Locale? {
        await cache.resolvedLocale(for: locale)?.locale
    }

    /// `.installed` when the locale's model is on the Mac. AssetInventory.status alone says `.supported` for models
    /// that are installed (shared with other apps) but not reserved by this one (macOS 26.5), so check
    /// installedLocales first.
    public static func status(_ locale: Locale) async -> AssetInventory.Status {
        await cache.status(for: locale)
    }

    /// Invalidate cached locale/status/format/converter state (e.g. after ModelNotInstalled or `--install`).
    public static func invalidateCache(for locale: Locale? = nil) async {
        await cache.invalidate(locale: locale)
    }

    /// Downloads Apple's model for `locale` if it isn't installed yet. `progress` is set before the download starts.
    public static func install(_ locale: Locale, progress: @Sendable (Progress) -> Void) async throws {
        let kind = await cache.backend(for: locale)
        await cache.invalidate(locale: locale)
        let request: AssetInstallationRequest? = switch kind {
        case .speech:
            try await AssetInventory.assetInstallationRequest(supporting: [speechModule(locale)])
        case .dictation:
            try await AssetInventory.assetInstallationRequest(supporting: [dictationModule(locale)])
        }
        if let request {
            progress(request.progress)
            try await request.downloadAndInstall()
            await cache.invalidate(locale: locale)
        }
    }

    /// The audio format the analyzer wants; nil when the locale isn't usable.
    public static func audioFormat(_ locale: Locale) async -> AVAudioFormat? {
        await cache.audioFormat(for: locale)
    }

    /// Whole-utterance transcription of mono float32 samples (the engine host's `transcribe` op).
    /// `format`: from `audioFormat(locale)`.
    public static func transcribe(
        samples: [Float],
        sampleRate: Double,
        locale: Locale,
        format: AVAudioFormat,
        vocabulary: [String] = []
    ) async throws -> (text: String, appliedVocabulary: Bool) {
        guard !samples.isEmpty,
              let out = try await cache.convert(samples: samples, sampleRate: sampleRate, to: format)?.value
        else { return ("", false) }

        let kind = await cache.backend(for: locale)
        let collected = Collected()
        let analyzer: SpeechAnalyzer
        let results: Task<Void, Error>
        switch kind {
        case .speech:
            let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
            analyzer = SpeechAnalyzer(modules: [transcriber])
            results = Task {
                defer { collected.end() }
                for try await r in transcriber.results where r.isFinal { collected.add(String(r.text.characters)) }
            }
        case .dictation:
            let transcriber = dictationModule(locale)
            analyzer = SpeechAnalyzer(modules: [transcriber])
            results = Task {
                defer { collected.end() }
                for try await r in transcriber.results where r.isFinal { collected.add(String(r.text.characters)) }
            }
        }
        var appliedVocabulary = false
        if let context = VocabularyHints.analysisContext(for: vocabulary) {
            try await analyzer.setContext(context)
            appliedVocabulary = true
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
        return (collected.text.trimmingCharacters(in: .whitespacesAndNewlines), appliedVocabulary)
    }
}

/// Final results as they arrive. The results sequence ends after the analyzer finishes when there was speech, but
/// never when there was none (macOS 26.5), so callers wait for its end only briefly.
public final class Collected: Sendable {
    private struct State: Sendable {
        var parts = ""
        var ended = false
        var waiter: CheckedContinuation<Void, Never>?
    }

    private let state = OSAllocatedUnfairLock(initialState: State())

    public init() {}

    public func add(_ s: String) {
        state.withLock { $0.parts += s }
    }

    public func end() {
        let waiter: CheckedContinuation<Void, Never>? = state.withLock {
            $0.ended = true
            let w = $0.waiter
            $0.waiter = nil
            return w
        }
        waiter?.resume()
    }

    public var text: String {
        state.withLock { $0.parts }
    }

    public func waitBriefly(timeout: Duration = .milliseconds(300)) async throws {
        if state.withLock({ $0.ended }) { return }
        let timeoutTask = Task {
            try? await Task.sleep(for: timeout)
            self.end()
        }
        defer { timeoutTask.cancel() }
        await withTaskCancellationHandler {
            await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
                let resumeNow = state.withLock { s -> Bool in
                    if s.ended { return true }
                    s.waiter = cont
                    return false
                }
                if resumeNow { cont.resume() }
            }
        } onCancel: {
            self.end()
        }
    }
}
