import CadenceCore
import AppKit
import Foundation
import Testing

@Test func holdTalksWhileDown() {
    #expect(onKey(mode: .hold, listening: false, pressed: true, held: 0) == .start)
    #expect(onKey(mode: .hold, listening: true, pressed: false, held: 2) == .stop)
}

@Test func holdModeTapActsAsToggle() {
    #expect(onKey(mode: .hold, listening: true, pressed: false, held: 0.1) == nil) // quick release keeps listening
    #expect(onKey(mode: .hold, listening: true, pressed: true, held: 0) == .stop) // second tap ends it
    #expect(onKey(mode: .hold, listening: false, pressed: false, held: 0.1) == nil) // its release does nothing
}

@Test func toggleIgnoresReleases() {
    #expect(onKey(mode: .toggle, listening: false, pressed: true, held: 0) == .start)
    #expect(onKey(mode: .toggle, listening: true, pressed: false, held: 2) == nil)
    #expect(onKey(mode: .toggle, listening: true, pressed: true, held: 0) == .stop)
}

@Test func endsQuietOnlyAfterAQuietTail() {
    let speech = [Float](repeating: 0.3, count: 50)
    #expect(!endsQuiet(speech)) // released mid-word
    #expect(!endsQuiet(speech + [0, 0])) // 40 ms of quiet is a gap inside a word
    #expect(endsQuiet(speech + [Float](repeating: 0.01, count: 5)))
    #expect(endsQuiet([Float](repeating: 0, count: 50))) // silence: stop at once
    #expect(endsQuiet([]))
}

@Test func levelIsClamped() {
    #expect(level(rms: 0) == 0)
    #expect(level(rms: 1) == 1)
    #expect(abs(level(rms: 0.01) - 0.25) < 0.001) // -40 dBFS
}

@Test func clipboardSnapshotRestoresEveryType() {
    let pb = NSPasteboard(name: .init("cadence-test-\(UUID())"))
    defer { pb.releaseGlobally() }
    let item = NSPasteboardItem()
    item.setString("hello", forType: .string)
    item.setData(Data([1, 2, 3]), forType: .png)
    pb.writeObjects([item])
    let saved = Paste.snapshot(pb)
    pb.clearContents()
    pb.setString("transcript", forType: .string)
    Paste.restore(saved, to: pb)
    #expect(pb.string(forType: .string) == "hello")
    #expect(pb.data(forType: .png) == Data([1, 2, 3]))
}
