import CadenceCore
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
