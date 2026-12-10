import AVFoundation
import AppKit
import CadenceCore
import Speech

/// App state and the dictation flow: hotkey -> record (live text) -> quiet tail -> transcript -> paste.
@MainActor @Observable final class AppModel {
    static let shared = AppModel()

    enum Phase { case idle, recording, transcribing }
    enum Asset: Equatable { case checking, installed, notInstalled, downloading(Double), unsupported, failed(String) }

    private(set) var phase = Phase.idle
    var live = ""
    var last: Dictation.Result?
    private(set) var lastError: String?
    private(set) var asset = Asset.checking
    private(set) var locales: [String] = []
    private(set) var mics: [Mic] = []
    private(set) var hotKeyRegistered = true
    private(set) var micStatus = AVCaptureDevice.authorizationStatus(for: .audio)
    private(set) var accessibilityTrusted = AXIsProcessTrusted()

    var localeID: String { didSet { save(localeID, "locale"); Task { await prepare() } } }
    var micUID: String? { didSet { save(micUID, "mic") } }
    var mode: Mode { didSet { save(mode.rawValue, "mode") } }
    var shortcut: Shortcut {
        didSet {
            save(try? JSONEncoder().encode(shortcut), "shortcut")
            registerHotKey()
        }
    }

    private let defaults = UserDefaults.standard
    private let hotKey = HotKey()
    let notch = NotchPanel()
    private var dictation: Dictation?
    private let recorder = Recorder()
    private var format: AVAudioFormat?
    private var pressedAt = Date()
    private var meter: Timer?

    private init() {
        localeID = defaults.string(forKey: "locale") ?? ""
        micUID = defaults.string(forKey: "mic")
        mode = defaults.string(forKey: "mode").flatMap(Mode.init) ?? .hold
        shortcut = defaults.data(forKey: "shortcut").flatMap { try? JSONDecoder().decode(Shortcut.self, from: $0) } ?? .standard
    }

    func launch() {
        hotKey.onChange = { [weak self] pressed in self?.key(pressed: pressed) }
        registerHotKey()
        refreshDevices()
        if micStatus == .notDetermined {
            AVCaptureDevice.requestAccess(for: .audio) { _ in Task { @MainActor in self.refreshPermissions() } }
        }
        Task {
            await loadLocales()
        }
    }

    func loadLocales() async {
        locales = await AppleSpeech.supportedLocales().map { $0.identifier(.bcp47) }
            .sorted { name($0).localizedStandardCompare(name($1)) == .orderedAscending }
        if localeID.isEmpty { localeID = await AppleSpeech.supported(.current)?.identifier(.bcp47) ?? "en-US" }
        else { await prepare() }
    }

    func name(_ id: String) -> String { Locale.current.localizedString(forIdentifier: id) ?? id }

    // MARK: Hotkey

    func registerHotKey() { hotKeyRegistered = hotKey.register(shortcut) }

    /// While Settings records a new shortcut, the old one must not fire.
    func pauseHotKey() { hotKey.unregister() }

    private func key(pressed: Bool) {
        let held = Date().timeIntervalSince(pressedAt)
        if pressed { pressedAt = Date() }
        guard phase != .transcribing else { return }
        switch onKey(mode: mode, listening: phase == .recording, pressed: pressed, held: held) {
        case .start: start()
        case .stop: stop()
        case nil: break
        }
    }

    // MARK: Dictation

    func start() {
        guard phase == .idle else { return }
        guard let format else {
            fail(asset == .unsupported ? CadenceError.unsupportedLanguage(localeID) : CadenceError.languageNotInstalled(name(localeID)))
            return
        }
        let d = Dictation(locale: Locale(identifier: localeID), format: format, recorder: recorder)
        do {
            try d.start(micUID: micUID) { text in DispatchQueue.main.async { self.showLive(text) } }
        } catch {
            fail(error)
            return
        }
        dictation = d
        phase = .recording
        live = ""
        lastError = nil
        notch.show(.recording)
        announce("Recording")
        meter = Timer.scheduledTimer(withTimeInterval: 1 / 30, repeats: true) { _ in
            MainActor.assumeIsolated { self.notch.state.level = d.recorder.level }
        }
    }

    func stop() {
        guard phase == .recording, let d = dictation else { return }
        phase = .transcribing
        meter?.invalidate()
        notch.show(.transcribing)
        Task {
            defer { phase = .idle; dictation = nil }
            do {
                let r = try await d.stop()
                last = r
                live = r.text
                if r.text.isEmpty {
                    notch.hide()
                } else if Paste.insert(r.text) {
                    notch.hide()
                } else {
                    refreshPermissions()
                    message("Copied. Allow Cadence under Accessibility to paste.")
                }
            } catch {
                fail(error)
            }
        }
    }

    private func showLive(_ text: String) {
        guard phase == .recording else { return }
        live = text
        notch.state.live = text
    }

    private func fail(_ error: Error) {
        lastError = error.localizedDescription
        dictation?.cancel()
        dictation = nil
        meter?.invalidate()
        phase = .idle
        message(error.localizedDescription)
    }

    private func message(_ text: String) {
        notch.show(.message(text))
        announce(text)
        DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [self] in
            if case .message(text) = notch.state.phase { notch.hide() }
        }
    }

    private func announce(_ text: String) {
        NSAccessibility.post(element: NSApp as Any, notification: .announcementRequested,
                             userInfo: [.announcement: text, .priority: NSAccessibilityPriorityLevel.high.rawValue])
    }

    // MARK: Language assets

    func prepare() async {
        let locale = Locale(identifier: localeID)
        format = nil
        asset = .checking
        switch await AppleSpeech.status(locale) {
        case .installed:
            format = await AppleSpeech.audioFormat(locale)
            asset = format == nil ? .failed("This language can't be used right now.") : .installed
        case .unsupported: asset = .unsupported
        default: asset = .notInstalled
        }
    }

    /// Apple's model for the language: a one-time download, shared with other apps that use it.
    func download() {
        let locale = Locale(identifier: localeID)
        asset = .downloading(0)
        Task {
            do {
                try await AppleSpeech.install(locale) { progress in
                    Task { @MainActor in
                        while !progress.isFinished, case .downloading = self.asset {
                            self.asset = .downloading(progress.fractionCompleted)
                            try? await Task.sleep(for: .milliseconds(200))
                        }
                    }
                }
                await prepare()
            } catch {
                asset = .failed(error.localizedDescription)
            }
        }
    }

    // MARK: Devices and permissions

    func refreshDevices() { mics = microphones() }

    func refreshPermissions() {
        micStatus = AVCaptureDevice.authorizationStatus(for: .audio)
        accessibilityTrusted = AXIsProcessTrusted()
    }

    func openPrivacy(_ pane: String) {
        NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)")!)
    }

    private func save(_ value: Any?, _ key: String) { defaults.set(value, forKey: key) }
}
