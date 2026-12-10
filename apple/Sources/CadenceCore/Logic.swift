import Foundation

/// Hold: talk while the key is down (a quick tap toggles instead). Toggle: tap to start, tap to stop.
/// Same rules as desktop/src-tauri/src/hotkey.rs.
public enum Mode: String, Codable, CaseIterable, Sendable {
    case hold, toggle
}

public enum KeyAction: Equatable, Sendable {
    case start, stop
}

/// A release sooner than this after the press counts as a tap.
public let holdMin: TimeInterval = 0.4

/// What to do on a key event. `listening`: an utterance is open. `held`: how long the key was down (releases).
public func onKey(mode: Mode, listening: Bool, pressed: Bool, held: TimeInterval) -> KeyAction? {
    switch (mode, pressed, listening) {
    case (_, true, false): return .start
    case (_, true, true): return .stop // toggle, or the second tap that ends a tapped utterance in hold mode
    case (.hold, false, true) where held >= holdMin: return .stop
    default: return nil
    }
}

/// True when the last 100 ms (five 20 ms frames) are quiet: each below 15% of the loud (p90) frame level so far.
/// Same rule as `ends_quiet` in desktop/src-tauri/src/capture.rs.
public func endsQuiet(_ frameRMS: [Float]) -> Bool {
    let tail = 5
    guard frameRMS.count >= tail else { return true }
    let loud = frameRMS.sorted()[frameRMS.count * 9 / 10]
    return frameRMS.suffix(tail).allSatisfy { $0 <= 0.15 * loud }
}

/// Mic level for the indicator from RMS amplitude: -50 dBFS..-10 dBFS mapped to 0..1.
public func level(rms: Float) -> Float {
    min(max((20 * log10(max(rms, 1e-6)) + 50) / 40, 0), 1)
}
