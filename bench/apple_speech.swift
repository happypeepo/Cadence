// Apple SpeechAnalyzer (macOS 26), the engine Megaphone uses, as an offline transcriber for bench/offline.py.
//
//   apple_speech              read "<wav path>\t<locale>" lines on stdin, print one JSON line per file:
//                             {"text": ..., "s": seconds}  or  {"error": ...}
//   apple_speech locales      print installed and supported SpeechTranscriber locales
//
// Uses the `.transcription` preset (final results only). Locales must already be installed; this tool never
// downloads Apple's speech assets.
import AVFoundation
import Foundation
import Speech

func emit(_ obj: [String: Any]) {
    let d = try! JSONSerialization.data(withJSONObject: obj)
    print(String(data: d, encoding: .utf8)!)
    fflush(stdout)
}

func transcribe(_ path: String, _ locale: Locale) async throws -> String {
    let transcriber = SpeechTranscriber(locale: locale, preset: .transcription)
    let analyzer = SpeechAnalyzer(modules: [transcriber])
    let file = try AVAudioFile(forReading: URL(fileURLWithPath: path))
    let collect = Task { () throws -> String in
        var text = ""
        for try await r in transcriber.results where r.isFinal { text += String(r.text.characters) }
        return text
    }
    if let last = try await analyzer.analyzeSequence(from: file) {
        try await analyzer.finalizeAndFinish(through: last)
    } else {
        await analyzer.cancelAndFinishNow()
    }
    return try await collect.value.trimmingCharacters(in: .whitespacesAndNewlines)
}

@main struct Main {
    static func main() async {
        if CommandLine.arguments.dropFirst().first == "locales" {
            print("installed:", await SpeechTranscriber.installedLocales.map { $0.identifier(.bcp47) }.sorted().joined(separator: " "))
            print("supported:", await SpeechTranscriber.supportedLocales.map { $0.identifier(.bcp47) }.sorted().joined(separator: " "))
            return
        }
        while let line = readLine() {
            let parts = line.split(separator: "\t").map(String.init)
            let t = Date()
            do {
                let text = try await transcribe(parts[0], Locale(identifier: parts[1]))
                emit(["text": text, "s": Date().timeIntervalSince(t)])
            } catch {
                emit(["error": "\(error)"])
            }
        }
    }
}
