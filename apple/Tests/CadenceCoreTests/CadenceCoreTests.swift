import CadenceCore
import Foundation
import Testing

@Test func collectedReturnsImmediatelyWhenEnded() async throws {
    let collected = Collected()
    collected.add("hello ")
    collected.add("world")
    collected.end()

    let start = ContinuousClock.now
    try await collected.waitBriefly(timeout: .seconds(2))
    let elapsed = ContinuousClock.now - start
    #expect(collected.text == "hello world")
    #expect(elapsed < .milliseconds(100))
}

@Test func collectedWakesPromptlyWhenEndedFromAnotherTask() async throws {
    let collected = Collected()
    let feeder = Task {
        try? await Task.sleep(for: .milliseconds(20))
        collected.add("done")
        collected.end()
    }

    let start = ContinuousClock.now
    try await collected.waitBriefly(timeout: .seconds(2))
    let elapsed = ContinuousClock.now - start
    await feeder.value
    #expect(collected.text == "done")
    #expect(elapsed < .milliseconds(500))
}

@Test func collectedTimesOutCleanlyWhenNeverEnded() async throws {
    let collected = Collected()
    let start = ContinuousClock.now
    try await collected.waitBriefly(timeout: .milliseconds(40))
    let elapsed = ContinuousClock.now - start
    #expect(collected.text.isEmpty)
    #expect(elapsed >= .milliseconds(30))
}

@Test func vocabularyHintsSanitizeAndWireContextualStrings() {
    #expect(VocabularyHints.sanitize(nil).isEmpty)
    #expect(VocabularyHints.sanitize([]).isEmpty)
    #expect(VocabularyHints.analysisContext(for: []) == nil)

    let longTerm = String(repeating: "a", count: VocabularyHints.maxChars + 1)
    let okTerm = String(repeating: "b", count: VocabularyHints.maxChars)
    let raw = ["  Siobhan ", "", "bad\nterm", "Siobhan", longTerm, okTerm]
    let cleaned = VocabularyHints.sanitize(raw)
    #expect(cleaned == ["Siobhan", okTerm])

    let many = (0..<80).map { "term\($0)" }
    let capped = VocabularyHints.sanitize(many)
    #expect(capped.count == VocabularyHints.maxTerms)
    #expect(capped.first == "term0")
    #expect(capped.last == "term63")

    let context = VocabularyHints.analysisContext(for: raw)
    #expect(context?.contextualStrings[.general] == ["Siobhan", okTerm])
}

@Test func resolveLocalePrefersSpeechTranscriberOverDictation() {
    let enUS = Locale(identifier: "en-US")
    let frFR = Locale(identifier: "fr-FR")
    let hiIN = Locale(identifier: "hi-IN")

    let resolved = AppleSpeech.resolveLocale(
        requested: Locale(identifier: "en"),
        speechSupported: [enUS, frFR],
        dictationSupported: [enUS, frFR, hiIN],
        speechEquivalent: enUS,
        dictationEquivalent: enUS
    )
    #expect(resolved?.backend == .speech)
    #expect(resolved?.locale.identifier(.bcp47) == "en-US")
}

@Test func resolveLocaleFallsBackToDictationTranscriber() {
    let enUS = Locale(identifier: "en-US")
    let hiIN = Locale(identifier: "hi-IN")
    let arSA = Locale(identifier: "ar-SA")
    let nlNL = Locale(identifier: "nl-NL")

    let hiResolved = AppleSpeech.resolveLocale(
        requested: Locale(identifier: "hi"),
        speechSupported: [enUS],
        dictationSupported: [enUS, hiIN, arSA, nlNL],
        speechEquivalent: nil,
        dictationEquivalent: hiIN
    )
    #expect(hiResolved?.backend == .dictation)
    #expect(hiResolved?.locale.identifier(.bcp47) == "hi-IN")

    // Language-code fallback when equivalentTo returns nil or an unsupported locale
    let arResolved = AppleSpeech.resolveLocale(
        requested: Locale(identifier: "ar-EG"),
        speechSupported: [enUS],
        dictationSupported: [enUS, arSA],
        speechEquivalent: Locale(identifier: "ar-SA"),
        dictationEquivalent: nil
    )
    #expect(arResolved?.backend == .dictation)
    #expect(arResolved?.locale.identifier(.bcp47) == "ar-SA")
}

@Test func resolveLocaleReturnsNilWhenUnsupportedByBoth() {
    let resolved = AppleSpeech.resolveLocale(
        requested: Locale(identifier: "zu-ZA"),
        speechSupported: [Locale(identifier: "en-US")],
        dictationSupported: [Locale(identifier: "en-US"), Locale(identifier: "hi-IN")],
        speechEquivalent: nil,
        dictationEquivalent: nil
    )
    #expect(resolved == nil)
}

@Test func supportedLocalesIncludesDictationFallbackLocalesOnMacOS26() async {
    let supported = await AppleSpeech.supportedLocales().map { $0.identifier(.bcp47) }
    #expect(supported.contains("en-US"))
    #expect(supported.contains("hi-IN") || supported.contains("ar-SA") || supported.contains("nl-NL"))
}
