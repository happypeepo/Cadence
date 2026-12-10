import AppKit
import ApplicationServices

/// Puts text into the focused app: copy it, press Cmd+V, then put the user's clipboard back (every item and type,
/// so images and files survive too). Same approach as desktop/src-tauri/src/insert.rs.
public enum Paste {
    /// Apps read the clipboard asynchronously after the paste key; restoring sooner can paste the old contents.
    static let restoreAfter = 0.3

    /// Needs Accessibility permission to send Cmd+V. Without it the text is left on the clipboard and this returns
    /// false (after showing the system prompt once).
    @MainActor @discardableResult
    public static func insert(_ text: String) -> Bool {
        let pb = NSPasteboard.general
        let saved = snapshot(pb)
        pb.clearContents()
        pb.setString(text, forType: .string)
        guard AXIsProcessTrustedWithOptions([kAXTrustedCheckOptionPrompt.takeUnretainedValue(): true] as CFDictionary) else {
            return false // keep the transcript on the clipboard so it isn't lost
        }
        let mark = pb.changeCount
        let source = CGEventSource(stateID: .hidSystemState)
        // shortcut: virtual key 9 is V on ANSI/ISO layouts; Dvorak-style layouts need the layout's V key.
        for down in [true, false] {
            let e = CGEvent(keyboardEventSource: source, virtualKey: 9, keyDown: down)
            e?.flags = .maskCommand // explicit, so a modifier still held from the hotkey doesn't leak in
            e?.post(tap: .cghidEventTap)
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + restoreAfter) {
            guard pb.changeCount == mark else { return } // something else changed the clipboard meanwhile
            restore(saved, to: pb)
        }
        return true
    }

    public static func snapshot(_ pb: NSPasteboard) -> [NSPasteboardItem] {
        (pb.pasteboardItems ?? []).map { item in
            let copy = NSPasteboardItem()
            for type in item.types {
                if let data = item.data(forType: type) { copy.setData(data, forType: type) }
            }
            return copy
        }
    }

    public static func restore(_ items: [NSPasteboardItem], to pb: NSPasteboard) {
        pb.clearContents()
        if !items.isEmpty { pb.writeObjects(items) }
    }
}
