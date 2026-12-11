// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Cadence",
    platforms: [.macOS("26.0")],
    targets: [
        .target(name: "CadenceCore"),
        // Engine host for the main Cadence app (same socket protocol as crates/cadence-nano's host).
        .executableTarget(name: "cadence-apple-host", dependencies: ["CadenceCore"]),
        .testTarget(name: "CadenceCoreTests", dependencies: ["CadenceCore"]),
    ],
    swiftLanguageModes: [.v6]
)
