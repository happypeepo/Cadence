import AppKit
import CadenceCore
import SwiftUI

/// `Cadence --snapshot <dir>`: renders the settings window and the notch indicator offscreen, light and dark, to
/// PNGs, so the UI can be checked without a mic prompt or a hotkey press. Sample transcript, real locale list.
enum Snapshot {
    @MainActor static func run(_ dir: String) {
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        Task { @MainActor in
            let model = AppModel.shared
            await model.loadLocales()
            await model.prepare()
            model.last = .init(text: "Let's move the design review to Thursday and send the notes to the team.",
                               audioSeconds: 4.2, tailMs: 96, stopToTextMs: 214, volatileUpdates: 12)
            for dark in [false, true] {
                let look = NSAppearance(named: dark ? .darkAqua : .aqua)
                let suffix = dark ? "dark" : "light"
                render(SettingsView(model: model), look, "\(dir)/settings-\(suffix).png")
                for (name, phase, live) in [("recording", NotchState.Phase.recording, "Let's move the design review to Thurs"),
                                            ("transcribing", .transcribing, ""),
                                            ("message", .message("Copied. Allow Cadence under Accessibility to paste."), "")] {
                    let state = NotchState()
                    state.phase = phase; state.live = live; state.level = 0.7
                    state.notchWidth = 185; state.barHeight = 32
                    render(NotchView(state: state).frame(width: NotchPanel.size.width, height: NotchPanel.size.height)
                        .background(Color(nsColor: .windowBackgroundColor)),
                           NSAppearance(named: .darkAqua), "\(dir)/notch-\(name).png") // dark, as NotchPanel forces
                }
            }
            exit(0)
        }
        app.run()
    }

    @MainActor private static func render(_ view: some View, _ look: NSAppearance?, _ path: String) {
        let host = NSHostingView(rootView: view)
        host.appearance = look
        let window = NSWindow(contentRect: .init(origin: .zero, size: host.fittingSize), styleMask: [.titled],
                              backing: .buffered, defer: false)
        window.appearance = look
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        host.frame.size = host.fittingSize
        RunLoop.main.run(until: Date().addingTimeInterval(0.5)) // let SwiftUI settle (pickers, animations)
        guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { return }
        host.cacheDisplay(in: host.bounds, to: rep)
        try? rep.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: path))
    }
}
