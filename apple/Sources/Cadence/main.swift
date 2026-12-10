import Foundation

let args = CommandLine.arguments
if args.contains("--test") || args.contains("--mics") {
    TestMode.run()
} else if let i = args.firstIndex(of: "--snapshot"), i + 1 < args.count {
    MainActor.assumeIsolated { Snapshot.run(args[i + 1]) }
} else {
    CadenceApp.main()
}
