import AppKit
import Carbon.HIToolbox

/// A key plus modifiers, as recorded in Settings.
struct Shortcut: Codable, Equatable {
    var keyCode: UInt16
    /// NSEvent.ModifierFlags raw value (command, option, control, shift only).
    var modifiers: UInt
    /// Key name for display, e.g. "Space".
    var key: String

    static let standard = Shortcut(keyCode: UInt16(kVK_Space), modifiers: NSEvent.ModifierFlags.option.rawValue, key: "Space")

    var flags: NSEvent.ModifierFlags { NSEvent.ModifierFlags(rawValue: modifiers) }

    var display: String {
        (flags.contains(.control) ? "⌃" : "") + (flags.contains(.option) ? "⌥" : "")
            + (flags.contains(.shift) ? "⇧" : "") + (flags.contains(.command) ? "⌘" : "") + key
    }

    var carbonModifiers: UInt32 {
        (flags.contains(.command) ? UInt32(cmdKey) : 0) | (flags.contains(.option) ? UInt32(optionKey) : 0)
            | (flags.contains(.control) ? UInt32(controlKey) : 0) | (flags.contains(.shift) ? UInt32(shiftKey) : 0)
    }

    /// From a key-down while recording a shortcut; nil if it needs a modifier and has none.
    init?(event e: NSEvent) {
        let mods = e.modifierFlags.intersection([.command, .option, .control, .shift])
        let fKeys: [Int: String] = [kVK_F1: "F1", kVK_F2: "F2", kVK_F3: "F3", kVK_F4: "F4", kVK_F5: "F5", kVK_F6: "F6",
                                    kVK_F7: "F7", kVK_F8: "F8", kVK_F9: "F9", kVK_F10: "F10", kVK_F11: "F11",
                                    kVK_F12: "F12", kVK_F13: "F13", kVK_F14: "F14", kVK_F15: "F15"]
        let named: [Int: String] = [kVK_Space: "Space", kVK_Return: "Return", kVK_Tab: "Tab"]
        let code = Int(e.keyCode)
        if mods.isEmpty && fKeys[code] == nil { return nil }
        self.init(keyCode: e.keyCode, modifiers: mods.rawValue,
                  key: fKeys[code] ?? named[code] ?? (e.charactersIgnoringModifiers ?? "?").uppercased())
    }

    init(keyCode: UInt16, modifiers: UInt, key: String) {
        self.keyCode = keyCode; self.modifiers = modifiers; self.key = key
    }
}

/// System-wide hotkey through Carbon's RegisterEventHotKey: delivers press and release, and needs no
/// Accessibility or Input Monitoring permission.
final class HotKey {
    /// true on press, false on release. Main thread.
    var onChange: ((Bool) -> Void)?
    private var ref: EventHotKeyRef?
    private var handler: EventHandlerRef?
    private var down = false

    init() {
        var specs = [EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
                     EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))]
        InstallEventHandler(GetApplicationEventTarget(), { _, event, me in
            let hotKey = Unmanaged<HotKey>.fromOpaque(me!).takeUnretainedValue()
            hotKey.changed(pressed: GetEventKind(event) == UInt32(kEventHotKeyPressed))
            return noErr
        }, specs.count, &specs, Unmanaged.passUnretained(self).toOpaque(), &handler)
    }

    private func changed(pressed: Bool) {
        guard pressed != down else { return } // ignore key repeat
        down = pressed
        onChange?(pressed)
    }

    /// False when the shortcut is taken (by another app or the system).
    func register(_ s: Shortcut) -> Bool {
        unregister()
        let id = EventHotKeyID(signature: OSType(0x4344_4E43), id: 1) // "CDNC"
        return RegisterEventHotKey(UInt32(s.keyCode), s.carbonModifiers, id, GetApplicationEventTarget(), 0, &ref) == noErr
    }

    func unregister() {
        if let ref { UnregisterEventHotKey(ref) }
        ref = nil
        down = false
    }
}
