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
