import SwiftUI

struct CadenceApp: App {
    @NSApplicationDelegateAdaptor private var delegate: AppDelegate
    private let model = AppModel.shared

    var body: some Scene {
        MenuBarExtra {
            MenuContent(model: model)
        } label: {
            Image(systemName: model.phase == .idle ? "waveform" : "waveform.circle.fill")
                .accessibilityLabel(model.phase == .idle ? "Cadence" : "Cadence, recording")
        }
        Window("Cadence", id: "settings") {
            SettingsView(model: model)
        }
        .windowResizability(.contentSize)
        .defaultLaunchBehavior(UserDefaults.standard.bool(forKey: "launched") ? .suppressed : .presented)
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ note: Notification) {
        NSApp.setActivationPolicy(.accessory) // menu bar only (Info.plist LSUIElement does the same when bundled)
        if !UserDefaults.standard.bool(forKey: "launched") {
            NSApp.activate() // first run: bring the settings window (permissions, language) to the front
            UserDefaults.standard.set(true, forKey: "launched")
        }
        AppModel.shared.launch()
    }
}

private struct MenuContent: View {
    let model: AppModel
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Text(statusLine)
        Divider()
        Button("Settings…") {
            openWindow(id: "settings")
            NSApp.activate()
        }
        .keyboardShortcut(",")
        Button("Quit Cadence") { NSApp.terminate(nil) }.keyboardShortcut("q")
    }

    private var statusLine: String {
        switch model.phase {
        case .recording: "Recording…"
        case .transcribing: "Transcribing…"
        case .idle: model.mode == .hold ? "Hold \(model.shortcut.display) to dictate" : "Tap \(model.shortcut.display) to dictate"
        }
    }
}
