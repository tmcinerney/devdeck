// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "DevdeckMenu",
    platforms: [.macOS(.v13)],
    targets: [
        .executableTarget(name: "DevdeckMenu", resources: [.process("Fixtures")]),
        .testTarget(name: "DevdeckMenuTests", dependencies: ["DevdeckMenu"]),
    ]
)
