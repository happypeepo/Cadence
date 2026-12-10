import AVFoundation
import CadenceCore
import Foundation

/// Headless driver for end-to-end tests (bench/swift_app.py): the same Dictation pipeline the app uses, without the
/// hotkey, indicator or paste.
///
///   Cadence --test [--locale en-US] [--mic <uid>] [--out <uid>]
///   stdin, one command per line; one JSON line back each:
///     start          start recording from --mic (system default if omitted)
///     stop           as on hotkey release: quiet tail, final text, timings
///     play <wav>     play a file to output device --out and return when it ends
///     file <wav>     offline whole-file transcription, for comparison
///   Cadence --mics   list input devices (uid<TAB>name)
enum TestMode {
    static func run() {
        let args = CommandLine.arguments
        func arg(_ name: String) -> String? { args.firstIndex(of: name).flatMap { $0 + 1 < args.count ? args[$0 + 1] : nil } }
        if args.contains("--mics") {
            for m in microphones() { print("\(m.uid)\t\(m.name)") }
            exit(0)
        }
        let locale = Locale(identifier: arg("--locale") ?? "en-US")
        let mic = arg("--mic"), out = arg("--out")
        Task {
            guard let format = await AppleSpeech.audioFormat(locale) else {
                emit(["error": "no audio format for \(locale.identifier); is the language installed?"])
                exit(1)
            }
            var dictation: Dictation?
            let recorder = Recorder()
            while let line = readLine() {
                let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
                do {
                    switch parts.first {
                    case "start":
                        let d = Dictation(locale: locale, format: format, recorder: recorder)
                        try d.start(micUID: mic) { _ in }
                        dictation = d
                        emit(["ok": "started"])
                    case "stop":
                        guard let d = dictation else { throw TestError("not started") }
                        let r = try await d.stop()
                        dictation = nil
                        emit(["text": r.text, "audio_s": r.audioSeconds, "tail_ms": r.tailMs,
                              "stop_to_text_ms": r.stopToTextMs, "volatile_updates": r.volatileUpdates,
                              "first_audio_ms": d.recorder.firstBufferMs ?? -1, "restarts": d.recorder.restarts])
                    case "play" where parts.count == 2:
                        let player = try AVAudioPlayer(contentsOf: URL(fileURLWithPath: parts[1]))
                        player.currentDevice = out
                        guard player.play() else { throw TestError("can't play \(parts[1])") }
                        while player.isPlaying { try await Task.sleep(for: .milliseconds(5)) }
                        emit(["ok": "played", "s": player.duration])
                    case "file" where parts.count == 2:
                        let t = Date()
                        let text = try await AppleSpeech.transcribe(file: URL(fileURLWithPath: parts[1]), locale: locale)
                        emit(["text": text, "s": Date().timeIntervalSince(t)])
                    default:
                        throw TestError("unknown command: \(line)")
                    }
                } catch {
                    emit(["error": error.localizedDescription])
                }
            }
            exit(0)
        }
        dispatchMain()
    }

    struct TestError: LocalizedError {
        let errorDescription: String?
        init(_ s: String) { errorDescription = s }
    }

    static func emit(_ obj: [String: Any]) {
        let data = try! JSONSerialization.data(withJSONObject: obj)
        print(String(decoding: data, as: UTF8.self))
        fflush(stdout)
    }
}
