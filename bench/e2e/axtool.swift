// Accessibility helper for the step 2 end-to-end harness (bench/e2e.py compiles it on first use).
//
//   axtool watch                 print "<uptime_ns>\t<json value>" whenever the focused text element's value changes
//   axtool value                 print the focused element's value once
//   axtool key down|up|tap SPEC  post a key event; SPEC like "alt+space", "cmd+shift+d", "rightalt"
//   axtool insert TEXT           insert TEXT at the cursor of the focused element (kAXSelectedText)
//   axtool front                 print the frontmost app's pid
//
// With AX_PID set, watch/value/insert use that app's focused element instead of the frontmost app's.
//
// Times are CLOCK_UPTIME_RAW in ns, the same clock as Python's time.clock_gettime_ns(time.CLOCK_UPTIME_RAW).
// The calling process needs the Accessibility permission (System Settings > Privacy & Security > Accessibility).
import AppKit
import ApplicationServices

func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

func focused() -> AXUIElement? {
    // AX_PID pins every read and insert to one app (the harness's TextEdit), so a focus change can never
    // send text to another window. Otherwise the frontmost app; the system-wide element returned
    // kAXErrorCannotComplete here (macOS 26).
    let pinned = ProcessInfo.processInfo.environment["AX_PID"].flatMap { pid_t($0) }
    guard let pid = pinned ?? NSWorkspace.shared.frontmostApplication?.processIdentifier else { return nil }
    var el: CFTypeRef?
    guard AXUIElementCopyAttributeValue(AXUIElementCreateApplication(pid), kAXFocusedUIElementAttribute as CFString, &el) == .success
    else { return nil }
    return (el as! AXUIElement)
}

func value(_ el: AXUIElement) -> String? {
    var v: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, kAXValueAttribute as CFString, &v) == .success else { return nil }
    return v as? String
}

func json(_ s: String) -> String {
    let d = try! JSONSerialization.data(withJSONObject: [s], options: [.fragmentsAllowed])
    let a = String(data: d, encoding: .utf8)!
    return String(a.dropFirst().dropLast())
}

let keycodes: [String: CGKeyCode] = [
    "space": 49, "return": 36, "tab": 48, "escape": 53, "delete": 51, "f5": 96, "f6": 97, "f13": 105,
    "alt": 58, "rightalt": 61, "ctrl": 59, "rightctrl": 62, "cmd": 55, "rightcmd": 54, "shift": 56, "fn": 63,
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13,
    "e": 14, "r": 15, "y": 16, "t": 17, "o": 31, "u": 32, "i": 34, "p": 35, "l": 37, "j": 38, "k": 40, "n": 45, "m": 46,
]
let flagsFor: [String: CGEventFlags] = [
    "alt": .maskAlternate, "rightalt": .maskAlternate, "ctrl": .maskControl, "rightctrl": .maskControl,
    "cmd": .maskCommand, "rightcmd": .maskCommand, "shift": .maskShift, "fn": .maskSecondaryFn,
]

func postModifier(_ name: String, down: Bool, held: CGEventFlags) {
    // flagsChanged with the modifier's own keycode: hotkey libraries that track modifier state need this,
    // a key event that merely carries the flag is not enough (Handy ignored it).
    let e = CGEvent(keyboardEventSource: CGEventSource(stateID: .hidSystemState), virtualKey: keycodes[name]!, keyDown: down)!
    e.type = .flagsChanged
    e.flags = held
    e.post(tap: .cghidEventTap)
}

func postKey(_ spec: String, down: Bool) {
    let parts = spec.lowercased().split(separator: "+").map(String.init)
    let last = parts.last!
    guard let code = keycodes[last] else { fatalError("unknown key \(last)") }
    let mods = flagsFor[last] != nil && parts.count == 1 ? [last] : Array(parts.dropLast())
    var flags = CGEventFlags()
    for m in mods { flags.insert(flagsFor[m]!) }
    if down {
        var held = CGEventFlags()
        for m in mods { held.insert(flagsFor[m]!); postModifier(m, down: true, held: held); usleep(10000) }
    }
    if flagsFor[last] == nil || parts.count > 1 {
        let e = CGEvent(keyboardEventSource: CGEventSource(stateID: .hidSystemState), virtualKey: code, keyDown: down)!
        e.flags = flags
        e.post(tap: .cghidEventTap)
    }
    if !down {
        var held = flags
        for m in mods.reversed() { usleep(10000); held.remove(flagsFor[m]!); postModifier(m, down: false, held: held) }
    }
}

// Dedicated, disposable controls. The parent scores transient values in memory.
// Never clear, activate or sample an existing document owned by another application.
func runFields() -> Never {
    setvbuf(stdout, nil, _IOLBF, 0)
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 500, height: 260),
                          styleMask: [.titled], backing: .buffered, defer: false)
    window.title = "Cadence test · original above, decoy below"
    let fields = [140, 10].map { y -> NSTextView in
        let field = NSTextView(frame: NSRect(x: 10, y: y, width: 480, height: 110))
        field.isRichText = false
        field.isAutomaticSpellingCorrectionEnabled = false
        field.isAutomaticTextReplacementEnabled = false
        window.contentView!.addSubview(field)
        return field
    }
    window.center()
    window.makeKeyAndOrderFront(nil)
    var last = ["", ""]
    func report(_ kind: String) {
        last = fields.map { $0.string }
        print("\(now())\t\(kind)\t\(json(last[0]))\t\(json(last[1]))")
    }
    Timer.scheduledTimer(withTimeInterval: 0.003, repeats: true) { _ in
        if fields.map({ $0.string }) != last { report("change") }
    }
    DispatchQueue.global().async {
        while let cmd = readLine() {
            DispatchQueue.main.async {
                if cmd == "reset" {
                    for field in fields { field.string = "" }
                    app.activate(ignoringOtherApps: true)
                    window.makeKeyAndOrderFront(nil)
                } else if cmd != "decoy" { exit(2) }
                let field = fields[cmd == "reset" ? 0 : 1]
                if !window.makeFirstResponder(field) { exit(3) }
                report(cmd)
            }
        }
        exit(0)
    }
    app.run()
    exit(0)
}

if CommandLine.arguments.dropFirst().first == "fields" { runFields() }

let args = CommandLine.arguments
guard AXIsProcessTrusted() else {
    FileHandle.standardError.write("axtool: no Accessibility permission for this process\n".data(using: .utf8)!)
    exit(2)
}
switch args.count > 1 ? args[1] : "" {
case "watch":
    // Polls every 2 ms instead of an AXObserver: works the same for native, WebKit and Electron fields,
    // and a 2 ms bound on detection error is small next to dictation latencies.
    setvbuf(stdout, nil, _IOLBF, 0)
    var last: String? = nil
    print("\(now())\tready")
    while true {
        let v = focused().flatMap(value)
        if v != last {
            print("\(now())\t\(json(v ?? ""))")
            last = v
        }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.002))  // also lets frontmostApplication update
    }
case "front":
    print(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0)
case "value":
    print(json(focused().flatMap(value) ?? ""))
case "key":
    let spec = args[3]
    switch args[2] {
    case "down": postKey(spec, down: true)
    case "up": postKey(spec, down: false)
    default: postKey(spec, down: true); usleep(30000); postKey(spec, down: false)
    }
case "insert":
    guard let el = focused() else { exit(1) }
    exit(AXUIElementSetAttributeValue(el, kAXSelectedTextAttribute as CFString, args[2] as CFString) == .success ? 0 : 1)
default:
    print("usage: axtool watch | value | key down|up|tap SPEC | insert TEXT")
    exit(64)
}
