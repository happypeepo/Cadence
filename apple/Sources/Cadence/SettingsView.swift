import AVFoundation
import CadenceCore
import SwiftUI

struct SettingsView: View {
    @Bindable var model: AppModel

    var body: some View {
        Form {
            Section {
                LabeledContent("Status") { status }
                permission("Microphone", ok: model.micStatus == .authorized,
                           detail: model.micStatus == .notDetermined ? "Asked on first recording" : "Needed to hear you",
                           pane: "Privacy_Microphone")
                permission("Accessibility", ok: model.accessibilityTrusted,
                           detail: "Needed to paste into other apps", pane: "Privacy_Accessibility")
            }

            Section("Dictation") {
                Picker("Language", selection: $model.localeID) {
                    ForEach(model.locales, id: \.self) { Text(model.name($0)).tag($0) }
                }
                assetRow
                Picker("Microphone", selection: $model.micUID) {
                    Text("System default").tag(String?.none)
                    ForEach(model.mics, id: \.uid) { Text($0.name).tag(Optional($0.uid)) }
                }
                LabeledContent("Shortcut") {
                    ShortcutField(shortcut: $model.shortcut, pause: model.pauseHotKey, resume: model.registerHotKey)
                }
                if !model.hotKeyRegistered {
                    Label("\(model.shortcut.display) is taken by another app. Pick another shortcut.",
                          systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                }
                Picker("Mode", selection: $model.mode) {
                    Text("Hold to talk").tag(Mode.hold)
                    Text("Toggle").tag(Mode.toggle)
                }
                .pickerStyle(.segmented)
                Text(model.mode == .hold
                     ? "Hold \(model.shortcut.display) while you speak. A quick tap starts; tap again to stop."
                     : "Tap \(model.shortcut.display) to start, tap again to stop.")
                    .font(.callout).foregroundStyle(.secondary)
            }

            Section(model.phase == .recording ? "Listening…" : "Last transcript") { transcript }
        }
        .formStyle(.grouped)
        .frame(width: 480)
        .fixedSize(horizontal: false, vertical: true)
        .onAppear { model.refreshDevices(); model.refreshPermissions() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            model.refreshPermissions()
        }
    }

    @ViewBuilder private var status: some View {
        switch model.phase {
        case .idle where model.lastError != nil:
            Label(model.lastError!, systemImage: "exclamationmark.triangle.fill").foregroundStyle(.orange)
        case .idle: Label("Ready", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
        case .recording: Label("Recording", systemImage: "record.circle").foregroundStyle(.red)
        case .transcribing: Label("Transcribing", systemImage: "ellipsis.circle")
        }
    }

    private func permission(_ title: String, ok: Bool, detail: String, pane: String) -> some View {
        LabeledContent {
            if ok {
                Label("Allowed", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
            } else {
                Button("Open System Settings") { model.openPrivacy(pane) }
            }
        } label: {
            Text(title)
            Text(detail)
        }
    }

    @ViewBuilder private var assetRow: some View {
        switch model.asset {
        case .checking:
            LabeledContent("Speech model") { ProgressView().controlSize(.small) }
        case .installed:
            LabeledContent("Speech model") { Label("On this Mac", systemImage: "checkmark.circle.fill").foregroundStyle(.green) }
        case .notInstalled:
            LabeledContent {
                Button("Download") { model.download() }
            } label: {
                Text("Speech model")
                Text("One-time download from Apple; transcription then runs on this Mac.")
            }
        case .downloading(let p):
            LabeledContent("Downloading") { ProgressView(value: p).frame(width: 160) }
        case .unsupported:
            LabeledContent("Speech model") { Text("Not available for this language").foregroundStyle(.secondary) }
        case .failed(let error):
            LabeledContent {
                Button("Try Again") { model.download() }
            } label: {
                Text("Speech model")
                Text(error)
            }
        }
    }

    @ViewBuilder private var transcript: some View {
        if model.phase == .recording {
            Text(model.live.isEmpty ? "…" : model.live).foregroundStyle(.secondary)
        } else if let r = model.last {
            Text(r.text.isEmpty ? "(no speech heard)" : r.text).textSelection(.enabled)
            Grid(alignment: .leading, verticalSpacing: 4) {
                timing("Audio", String(format: "%.1f s", r.audioSeconds))
                timing("Release to text", String(format: "%.0f ms", r.stopToTextMs))
                timing("of which quiet tail", String(format: "%.0f ms", r.tailMs))
            }
            .font(.callout)
        } else {
            Text("Nothing yet. \(model.mode == .hold ? "Hold" : "Tap") \(model.shortcut.display) and speak.")
                .foregroundStyle(.secondary)
        }
    }

    private func timing(_ label: String, _ value: String) -> some View {
        GridRow {
            Text(label).foregroundStyle(.secondary)
            Text(value).monospacedDigit()
        }
    }
}

/// Click, then type the new shortcut. Esc cancels.
struct ShortcutField: View {
    @Binding var shortcut: Shortcut
    let pause: () -> Void
    let resume: () -> Void
    @State private var monitor: Any?

    var body: some View {
        Button(monitor == nil ? shortcut.display : "Type shortcut…") {
            monitor == nil ? begin() : end()
        }
        .accessibilityHint("Records a new keyboard shortcut for dictation")
        .onDisappear { end() }
    }

    private func begin() {
        pause()
        monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { e in
            if e.keyCode == 53 { end(); return nil } // Esc
            guard let s = Shortcut(event: e) else { NSSound.beep(); return nil }
            end()
            shortcut = s // registers it
            return nil
        }
    }

    private func end() {
        guard let m = monitor else { return }
        NSEvent.removeMonitor(m)
        monitor = nil
        resume()
    }
}
