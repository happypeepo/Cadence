// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Cadence",
    platforms: [.macOS("26.0")],
    targets: [
        // Dictation pipeline without UI: shared by the app and its headless test mode.
        .target(name: "CadenceCore"),
        .executableTarget(name: "Cadence", dependencies: ["CadenceCore"]),
        // Engine host for the main Cadence app (same socket protocol as crates/cadence-nano's host).
        .executableTarget(name: "cadence-apple-host", dependencies: ["CadenceCore"]),
        .testTarget(name: "CadenceCoreTests", dependencies: ["CadenceCore"]),
    ],
    swiftLanguageModes: [.v5]
)
