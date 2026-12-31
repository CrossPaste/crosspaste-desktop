// swift-tools-version: 5.10
import Foundation
import PackageDescription

let packageDir = URL(fileURLWithPath: #filePath).deletingLastPathComponent().path
let rustLibDir = "\(packageDir)/Generated/lib"

let package = Package(
    name: "CrossPaste",
    platforms: [
        .macOS(.v14),
    ],
    products: [
        .executable(name: "CrossPaste", targets: ["CrossPasteApp"]),
        .library(name: "CrossPasteCore", targets: ["CrossPasteCore"]),
    ],
    dependencies: [
        .package(url: "https://github.com/sparkle-project/Sparkle", from: "2.10.1"),
    ],
    targets: [
        .target(
            name: "CCrossPasteFFI",
            path: "Generated/CCrossPasteFFI",
            publicHeadersPath: "include"
        ),
        .target(
            name: "CrossPasteFFI",
            dependencies: ["CCrossPasteFFI"],
            path: "Generated/CrossPasteFFI",
            linkerSettings: [
                .unsafeFlags(["-L", rustLibDir]),
                .linkedLibrary("crosspaste_ffi"),
                .linkedFramework("CoreGraphics"),
                .linkedFramework("ImageIO"),
                .linkedFramework("Security"),
                .linkedFramework("ServiceManagement"),
                .linkedFramework("SystemConfiguration"),
            ]
        ),
        .target(
            name: "CrossPasteCore",
            dependencies: [
                "CrossPasteFFI",
                .product(name: "Sparkle", package: "Sparkle"),
            ],
            path: "Sources/CrossPasteCore",
            resources: [
                .copy("Resources/crosspaste_mac.png"),
                .copy("Resources/crosspaste_mac_tray.png"),
            ],
            linkerSettings: [
                .linkedFramework("AppKit"),
                .linkedFramework("AVFoundation"),
                .linkedFramework("Carbon"),
                .linkedFramework("CoreGraphics"),
                .linkedFramework("ImageIO"),
                .linkedFramework("Network"),
                .linkedFramework("QuickLookThumbnailing"),
                .linkedFramework("SwiftUI"),
                .linkedFramework("Vision"),
            ]
        ),
        .executableTarget(
            name: "CrossPasteApp",
            dependencies: ["CrossPasteCore"],
            path: "Sources/CrossPasteApp",
            linkerSettings: [
                .unsafeFlags([
                    "-Xlinker", "-rpath", "-Xlinker", "@executable_path/../Frameworks",
                    "-Xlinker", "-dead_strip",
                ]),
            ]
        ),
        .testTarget(
            name: "CrossPasteTests",
            dependencies: ["CrossPasteCore", "CrossPasteFFI"],
            path: "Tests/CrossPasteTests"
        ),
    ]
)
