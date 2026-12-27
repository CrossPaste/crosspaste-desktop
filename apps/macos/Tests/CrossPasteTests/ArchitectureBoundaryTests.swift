import Foundation
import XCTest

/// Structural architecture boundary checks enforcing `docs/rewrite/ui-patterns.md` across macOS
/// L2 (`Core/`, `Stores/`), L3 (`Controllers/`, `Platform/`), and L4 (`Views/`), matching
/// Windows `ArchitectureBoundaryTests` and Linux `ui_layer_never_imports_app_host_or_lifecycle_controller`.
final class ArchitectureBoundaryTests: XCTestCase {
    private static let forbiddenViewTokens: [String] = [
        "AppHostProtocol",
        "AppHost.start",
        "AppLifecycleController",
        "MemoryPressureReleaser",
        "SubscriptionHandle",
        "subscribeHistory",
        "subscribeSettings",
        "subscribeDevices",
        "subscribeAccount",
        "subscribeSyncProgress",
        "subscribeLocale",
        "subscribeShortcuts",
        "subscribePlugins",
        "subscribeCrossmousePromo",
        "subscribeNotifications",
        "subscribeSavedNotifications",
        "subscribeNetworkInterfaces",
        "MainActorCoalescingMailbox",
        "MainActorEventQueue",
        "ManagedSubscription",
        "ListenerBridge",
    ]

    private static let forbiddenStoreTokens: [String] = [
        "NSWindow",
        "NSPanel",
        "NSHostingView",
        "AppLifecycleController",
        "FloatingPanelController",
        "MainWindowController",
        "BubbleWindowController",
        "PastePanelWindowController",
        "PasteActionController",
        "AppDelegate",
        "MainMenuBuilder",
        "FallbackHUD",
    ]

    private static let forbiddenCoreTokens: [String] = [
        "import SwiftUI",
        "import AppKit",
        "AppLifecycleController",
    ]

    func testViewsLayerNeverReferencesHostLifecycleOrSubscriptionPrimitives() throws {
        let root = Self.crossPasteCoreRoot()
        let viewsDir = root.appendingPathComponent("Views", isDirectory: true)
        let files = try Self.swiftFiles(under: viewsDir)
        XCTAssertFalse(files.isEmpty, "Expected Swift view files under \(viewsDir.path)")

        var violations: [String] = []
        for file in files {
            let relative = Self.relativePath(of: file, from: root)
            for (lineNo, codeLine) in try Self.nonCommentLines(in: file) {
                for token in Self.forbiddenViewTokens where codeLine.contains(token) {
                    violations.append("\(relative):\(lineNo) references forbidden L2/L3 symbol '\(token)'")
                }
            }
        }

        XCTAssertTrue(
            violations.isEmpty,
            "L4 View boundary violations found:\n" + violations.joined(separator: "\n")
        )
    }

    func testStoresLayerNeverDefinesSwiftUIViewsOrReferencesControllersOrWindows() throws {
        let root = Self.crossPasteCoreRoot()
        let storesDir = root.appendingPathComponent("Stores", isDirectory: true)
        let files = try Self.swiftFiles(under: storesDir)
        XCTAssertFalse(files.isEmpty, "Expected Swift store files under \(storesDir.path)")

        var violations: [String] = []
        for file in files {
            let relative = Self.relativePath(of: file, from: root)
            for (lineNo, codeLine) in try Self.nonCommentLines(in: file) {
                if Self.declaresSwiftUIView(codeLine) {
                    violations.append("\(relative):\(lineNo) defines a SwiftUI View inside L2 Stores/")
                }
                for token in Self.forbiddenStoreTokens where codeLine.contains(token) {
                    violations.append("\(relative):\(lineNo) references forbidden L3/GUI symbol '\(token)'")
                }
            }
        }

        XCTAssertTrue(
            violations.isEmpty,
            "L2 Store boundary violations found:\n" + violations.joined(separator: "\n")
        )
    }

    func testCoreLayerHasNoToolkitImportsOrUpperLayerReferences() throws {
        let root = Self.crossPasteCoreRoot()
        let coreDir = root.appendingPathComponent("Core", isDirectory: true)
        let files = try Self.swiftFiles(under: coreDir)
        XCTAssertFalse(files.isEmpty, "Expected Swift core files under \(coreDir.path)")

        var violations: [String] = []
        for file in files {
            let relative = Self.relativePath(of: file, from: root)
            for (lineNo, codeLine) in try Self.nonCommentLines(in: file) {
                for token in Self.forbiddenCoreTokens where codeLine.contains(token) {
                    violations.append("\(relative):\(lineNo) references forbidden symbol '\(token)'")
                }
            }
        }

        XCTAssertTrue(
            violations.isEmpty,
            "L2 Core boundary violations found:\n" + violations.joined(separator: "\n")
        )
    }

    func testPlatformLayerHasNoSwiftUIViewsAndMediaStratificationStaysIntact() throws {
        let root = Self.crossPasteCoreRoot()
        let platformDir = root.appendingPathComponent("Platform", isDirectory: true)
        let files = try Self.swiftFiles(under: platformDir)
        XCTAssertFalse(files.isEmpty, "Expected Swift platform files under \(platformDir.path)")

        var violations: [String] = []
        for file in files {
            let relative = Self.relativePath(of: file, from: root)
            for (lineNo, codeLine) in try Self.nonCommentLines(in: file) {
                if codeLine.contains("import SwiftUI") {
                    violations.append("\(relative):\(lineNo) imports SwiftUI inside L3 Platform/")
                }
                if Self.declaresSwiftUIView(codeLine) {
                    violations.append("\(relative):\(lineNo) defines a SwiftUI View inside L3 Platform/")
                }
            }
        }

        XCTAssertTrue(
            violations.isEmpty,
            "L3 Platform boundary violations found:\n" + violations.joined(separator: "\n")
        )

        let fm = FileManager.default
        XCTAssertFalse(
            fm.fileExists(atPath: root.appendingPathComponent("Platform/CardMediaHelpers.swift").path),
            "Monolithic Platform/CardMediaHelpers.swift must remain removed"
        )

        let expectedPlatformModules = [
            "Platform/CardDragProvider.swift",
            "Platform/FileIconCache.swift",
            "Platform/ImageCache.swift",
            "Platform/ImageOCRService.swift",
            "Platform/RichTextPreviewCache.swift",
            "Platform/VideoThumbnailCache.swift",
        ]
        for relative in expectedPlatformModules {
            XCTAssertTrue(
                fm.fileExists(atPath: root.appendingPathComponent(relative).path),
                "Expected L3 platform module \(relative) to exist"
            )
        }

        let expectedExtractedViews = [
            "Views/Search/PasteCard/CardMediaViews.swift",
            "Views/Search/PasteCard/CardPreviewOverlayViews.swift",
            "Views/Components/AsyncCachedImage.swift",
        ]
        for relative in expectedExtractedViews {
            XCTAssertTrue(
                fm.fileExists(atPath: root.appendingPathComponent(relative).path),
                "Expected L4 view module \(relative) to exist"
            )
        }

        // CardDisplayParity.swift must stay pure helper/formatter logic with no SwiftUI View structs.
        let cardDisplayParity = root.appendingPathComponent("Views/Search/CardDisplayParity.swift")
        XCTAssertTrue(fm.fileExists(atPath: cardDisplayParity.path))
        let viewDeclsInParity = try Self.nonCommentLines(in: cardDisplayParity)
            .filter { Self.declaresSwiftUIView($0.text) }
        XCTAssertTrue(
            viewDeclsInParity.isEmpty,
            "Views/Search/CardDisplayParity.swift must not define SwiftUI Views (found lines: \(viewDeclsInParity.map(\.lineNumber)))"
        )
    }

    func testHistoryStoreSubmodulesExistAndMonolithIsRemoved() {
        let root = Self.crossPasteCoreRoot()
        let fm = FileManager.default
        XCTAssertFalse(
            fm.fileExists(atPath: root.appendingPathComponent("Stores/HistoryStore.swift").path),
            "Monolithic Stores/HistoryStore.swift must remain split under Stores/History/"
        )

        let expectedFiles = [
            "Stores/History/HistoryStore.swift",
            "Stores/History/HistoryStore+Pagination.swift",
            "Stores/History/HistoryStore+Tags.swift",
            "Stores/History/HistoryStore+Actions.swift",
            "Core/MainActorMailboxes.swift",
            "Core/CrossPasteErrorFormatter.swift",
        ]
        for relative in expectedFiles {
            XCTAssertTrue(
                fm.fileExists(atPath: root.appendingPathComponent(relative).path),
                "Expected module \(relative) to exist"
            )
        }
    }

    // MARK: - Helpers

    private static func crossPasteCoreRoot(testFilePath: StaticString = #filePath) -> URL {
        URL(fileURLWithPath: "\(testFilePath)")
            .deletingLastPathComponent() // CrossPasteTests
            .deletingLastPathComponent() // Tests
            .deletingLastPathComponent() // apps/macos
            .appendingPathComponent("Sources/CrossPasteCore", isDirectory: true)
    }

    private static func swiftFiles(under directory: URL) throws -> [URL] {
        guard let enumerator = FileManager.default.enumerator(
            at: directory,
            includingPropertiesForKeys: [.isRegularFileKey],
            options: [.skipsHiddenFiles]
        ) else {
            return []
        }
        var result: [URL] = []
        for case let url as URL in enumerator where url.pathExtension == "swift" {
            result.append(url)
        }
        return result.sorted { $0.path < $1.path }
    }

    private static func relativePath(of file: URL, from root: URL) -> String {
        let prefix = root.standardizedFileURL.path + "/"
        let full = file.standardizedFileURL.path
        return full.hasPrefix(prefix) ? String(full.dropFirst(prefix.count)) : full
    }

    /// Strips `//` line comments and `/* ... */` block comments (preserving line numbers) so
    /// documentation prose never triggers false positives while active code symbols are always checked.
    private static func nonCommentLines(in file: URL) throws -> [(lineNumber: Int, text: String)] {
        let source = try String(contentsOf: file, encoding: .utf8)
        var result: [(Int, String)] = []
        var blockCommentDepth = 0

        for (index, rawLine) in source.components(separatedBy: .newlines).enumerated() {
            var code = ""
            let chars = Array(rawLine)
            var i = 0
            var inString = false

            while i < chars.count {
                if blockCommentDepth > 0 {
                    if i + 1 < chars.count && chars[i] == "/" && chars[i + 1] == "*" {
                        blockCommentDepth += 1
                        i += 2
                        continue
                    }
                    if i + 1 < chars.count && chars[i] == "*" && chars[i + 1] == "/" {
                        blockCommentDepth -= 1
                        i += 2
                        continue
                    }
                    i += 1
                    continue
                }

                if inString {
                    code.append(chars[i])
                    if chars[i] == "\\" && i + 1 < chars.count {
                        code.append(chars[i + 1])
                        i += 2
                        continue
                    }
                    if chars[i] == "\"" {
                        inString = false
                    }
                    i += 1
                    continue
                }

                if chars[i] == "\"" {
                    inString = true
                    code.append(chars[i])
                    i += 1
                    continue
                }
                if i + 1 < chars.count && chars[i] == "/" && chars[i + 1] == "/" {
                    break
                }
                if i + 1 < chars.count && chars[i] == "/" && chars[i + 1] == "*" {
                    blockCommentDepth += 1
                    i += 2
                    continue
                }
                code.append(chars[i])
                i += 1
            }

            let trimmed = code.trimmingCharacters(in: .whitespaces)
            if !trimmed.isEmpty {
                result.append((index + 1, trimmed))
            }
        }

        return result
    }

    private static func declaresSwiftUIView(_ codeLine: String) -> Bool {
        guard codeLine.contains("struct ") || codeLine.contains("class ") else {
            return false
        }
        return codeLine.range(
            of: #"\b(struct|class)\s+\w+(?:<[^>]+>)?\s*:[^{]*\b(?:SwiftUI\.)?View\b"#,
            options: .regularExpression
        ) != nil
    }
}
