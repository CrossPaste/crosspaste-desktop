import AppKit
import CFNetwork
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import Vision
import XCTest

final class NotificationChangelogExtensionTests: XCTestCase {

    // MARK: - MainWindowRouter Parity

    @MainActor
    func testNotificationCenterPreservesPreviousSidebarRootAndSupportsBackNavigation() {
        let router = MainWindowRouter(initialRoute: .settings)
        router.navigate(to: .appearanceSettings)
        XCTAssertEqual(router.sidebarRoot, .settings)

        router.navigate(to: .notificationCenter)
        XCTAssertEqual(router.currentRoute, .notificationCenter)
        XCTAssertEqual(router.sidebarRoot, .settings)
        XCTAssertTrue(router.canNavigateBack)

        router.navigateBack()
        XCTAssertEqual(router.currentRoute, .appearanceSettings)
        XCTAssertEqual(router.sidebarRoot, .settings)
    }

    @MainActor
    func testExtensionSubRoutesHighlightExtensionSidebarRoot() {
        let router = MainWindowRouter(initialRoute: .extension)
        for subRoute in [MainWindowRoute.ocrSettings, .cliTool, .mcpSettings, .plugins] {
            router.navigateAndClearStack(to: .extension)
            router.navigate(to: subRoute)
            XCTAssertEqual(router.sidebarRoot, .extension)
            XCTAssertTrue(router.canNavigateBack)
        }
    }

    // MARK: - Changelog Inline Markdown Parser & Bundled Entries

    func testChangelogInlineParserHandlesBoldAndLinksWithTrailingPunctuation() {
        let input = "Built-in **Translate** plugin; see https://crosspaste.com/docs/cli."
        let segments = ChangelogInlineParser.parse(input)
        XCTAssertEqual(
            segments,
            [
                .text("Built-in "),
                .bold("Translate"),
                .text(" plugin; see "),
                .link(url: "https://crosspaste.com/docs/cli", display: "https://crosspaste.com/docs/cli"),
                .text("."),
            ]
        )
    }

    func testBundledChangelogsLoadForEnglishAndChinese() {
        let en = loadChangelogEntriesForLocale(locale: "en")
        let zh = loadChangelogEntriesForLocale(locale: "zh")
        XCTAssertFalse(en.isEmpty)
        XCTAssertFalse(zh.isEmpty)
        XCTAssertEqual(en.first?.version, "3.0.1")
        XCTAssertEqual(zh.first?.version, "3.0.1")
    }

    // MARK: - Update Evaluation & Proxy Session Configuration

    func testUpdateMetadataAndVersionJsonEvaluationViaFFI() {
        let props = "app.version=3.2.0\napp.revision=10\n"
        let eval = evaluateUpdateMetadataProperties(currentVersion: "3.0.0", body: props)
        XCTAssertEqual(eval?.hasUpdate, true)
        XCTAssertEqual(eval?.latestVersion, "3.2.0")
        XCTAssertEqual(eval?.latestTag, "3.2.0.10")

        let json = #"{"version":"2.3.1","revision":"1"}"#
        let older = evaluateUpdateVersionJson(currentVersion: "3.0.0", body: json)
        XCTAssertEqual(older?.hasUpdate, false)
    }

    func testUpdateSessionAppliesHttpAndSocksProxyConfiguration() {
        var httpSettings = SettingsStore.defaultSnapshot()
        httpSettings.useManualProxy = true
        httpSettings.proxyType = "HTTP"
        httpSettings.proxyHost = "127.0.0.1"
        httpSettings.proxyPort = "7890"
        let httpSession = UpdateCheckStore.makeSession(from: httpSettings)
        defer { httpSession.invalidateAndCancel() }
        let httpProxy = httpSession.configuration.connectionProxyDictionary
        XCTAssertEqual(httpProxy?[kCFNetworkProxiesHTTPProxy as String] as? String, "127.0.0.1")
        XCTAssertEqual(httpProxy?[kCFNetworkProxiesHTTPPort as String] as? Int, 7890)
        XCTAssertEqual(httpProxy?[kCFNetworkProxiesHTTPSProxy as String] as? String, "127.0.0.1")

        var socksSettings = SettingsStore.defaultSnapshot()
        socksSettings.useManualProxy = true
        socksSettings.proxyType = " socks "
        socksSettings.proxyHost = "[::1]"
        socksSettings.proxyPort = "1080"
        XCTAssertTrue(UpdateCheckStore.hasValidManualProxy(socksSettings))
        let socksSession = UpdateCheckStore.makeSession(from: socksSettings)
        defer { socksSession.invalidateAndCancel() }
        let socksProxy = socksSession.configuration.connectionProxyDictionary
        XCTAssertEqual(socksProxy?[kCFNetworkProxiesSOCKSProxy as String] as? String, "::1")
        XCTAssertEqual(socksProxy?[kCFNetworkProxiesSOCKSPort as String] as? Int, 1080)

        for invalidHost in ["", "http://127.0.0.1", "127.0.0.1:7890", "fe80::1%12", "bad host"] {
            var badSettings = SettingsStore.defaultSnapshot()
            badSettings.useManualProxy = true
            badSettings.proxyType = "HTTP"
            badSettings.proxyHost = invalidHost
            badSettings.proxyPort = "7890"
            XCTAssertFalse(
                UpdateCheckStore.hasValidManualProxy(badSettings),
                "Expected invalid manual proxy host to be rejected: \(invalidHost)"
            )
            let session = UpdateCheckStore.makeSession(from: badSettings)
            defer { session.invalidateAndCancel() }
            XCTAssertNil(session.configuration.connectionProxyDictionary)
        }
    }

    func testSparkleLaunchConfigurationGuardsUnbundledTestAndMissingKey() {
        let validKey = Data(repeating: 0x42, count: 32).base64EncodedString()
        let endpoints = updateEndpoints()
        XCTAssertEqual(endpoints.macosAppcastUrl, "https://oss.crosspaste.com/site/appcast-macos.xml")

        let ready = SparkleLaunchConfiguration(
            isAppBundle: true,
            isRunningUnderTests: false,
            feedURLString: endpoints.macosAppcastUrl,
            publicEDKey: validKey,
            currentVersion: "3.0.0",
            releasesPageURL: endpoints.releasesUrl
        )
        XCTAssertTrue(ready.shouldStartSparkle)

        let unbundled = SparkleLaunchConfiguration(
            isAppBundle: false,
            isRunningUnderTests: false,
            feedURLString: endpoints.macosAppcastUrl,
            publicEDKey: validKey,
            currentVersion: "3.0.0",
            releasesPageURL: endpoints.releasesUrl
        )
        XCTAssertFalse(unbundled.shouldStartSparkle)

        let underTests = SparkleLaunchConfiguration(
            isAppBundle: true,
            isRunningUnderTests: true,
            feedURLString: endpoints.macosAppcastUrl,
            publicEDKey: validKey,
            currentVersion: "3.0.0",
            releasesPageURL: endpoints.releasesUrl
        )
        XCTAssertFalse(underTests.shouldStartSparkle)

        let missingKey = SparkleLaunchConfiguration(
            isAppBundle: true,
            isRunningUnderTests: false,
            feedURLString: endpoints.macosAppcastUrl,
            publicEDKey: "",
            currentVersion: "3.0.0",
            releasesPageURL: endpoints.releasesUrl
        )
        XCTAssertFalse(missingKey.shouldStartSparkle)

        let badKey = SparkleLaunchConfiguration(
            isAppBundle: true,
            isRunningUnderTests: false,
            feedURLString: endpoints.macosAppcastUrl,
            publicEDKey: "not-a-32-byte-key",
            currentVersion: "3.0.0",
            releasesPageURL: endpoints.releasesUrl
        )
        XCTAssertFalse(badKey.shouldStartSparkle)

        for badFeed in ["https://", "https:///appcast.xml", "https://crosspaste.com/\nappcast.xml", "file:///appcast.xml"] {
            let badFeedConfig = SparkleLaunchConfiguration(
                isAppBundle: true,
                isRunningUnderTests: false,
                feedURLString: badFeed,
                publicEDKey: validKey,
                currentVersion: "3.0.0",
                releasesPageURL: endpoints.releasesUrl
            )
            XCTAssertFalse(
                badFeedConfig.shouldStartSparkle,
                "Expected invalid Sparkle feed URL to be rejected: \(badFeed)"
            )
        }
    }

    @MainActor
    func testUpdateCheckStoreDelegatesToActiveSparkleControllerAndSyncsAutoDownload() {
        final class FakeSparkleController: SparkleUpdaterControlling {
            var isActive: Bool = true
            var canCheckForUpdates: Bool = true
            var interactiveCheckCount = 0
            var backgroundCheckCount = 0
            var autoCheckValues: [Bool] = []
            var autoDownloadValues: [Bool] = []
            var onUpdateAvailabilityChanged: ((UpdateCheckEvaluation?) -> Void)?

            func checkForUpdates() {
                interactiveCheckCount += 1
            }

            func checkForUpdatesInBackground() {
                backgroundCheckCount += 1
            }

            func setAutomaticallyChecksForUpdates(_ enabled: Bool) {
                autoCheckValues.append(enabled)
            }

            func setAutomaticallyDownloadsUpdates(_ enabled: Bool) {
                autoDownloadValues.append(enabled)
            }
        }

        let fake = FakeSparkleController()
        let store = UpdateCheckStore(sparkleController: fake)
        let localeStore = LocaleStore()
        let notificationStore = NotificationStore()
        var settings = SettingsStore.defaultSnapshot()
        settings.autoDownloadUpdate = false

        XCTAssertTrue(store.usesSparkleUpdater)
        XCTAssertTrue(store.shouldDelegateToSparkle(for: settings))
        store.checkForUpdates(
            settings: settings,
            localeStore: localeStore,
            notificationStore: notificationStore,
            userInitiated: true
        )
        XCTAssertEqual(fake.interactiveCheckCount, 1)
        XCTAssertEqual(fake.backgroundCheckCount, 0)
        XCTAssertEqual(fake.autoCheckValues.last, true)
        XCTAssertEqual(fake.autoDownloadValues.last, false)

        settings.autoDownloadUpdate = true
        store.checkForUpdates(
            settings: settings,
            localeStore: localeStore,
            notificationStore: notificationStore,
            userInitiated: false
        )
        XCTAssertEqual(fake.backgroundCheckCount, 1)
        XCTAssertEqual(fake.autoCheckValues.last, true)
        XCTAssertEqual(fake.autoDownloadValues.last, true)

        // When manual proxy is enabled, Sparkle must be paused and bypassed so the manual
        // proxy configuration is never silently ignored.
        settings.useManualProxy = true
        settings.proxyHost = ""
        settings.proxyPort = ""
        XCTAssertFalse(store.shouldDelegateToSparkle(for: settings))
        store.checkForUpdates(
            settings: settings,
            localeStore: localeStore,
            notificationStore: notificationStore,
            userInitiated: true
        )
        XCTAssertEqual(fake.interactiveCheckCount, 1)
        XCTAssertEqual(fake.autoCheckValues.last, false)
        XCTAssertEqual(fake.autoDownloadValues.last, false)

        // Turning manual proxy back off restores Sparkle delegation.
        settings.useManualProxy = false
        store.applySettings(settings)
        XCTAssertEqual(fake.autoCheckValues.last, true)
        XCTAssertEqual(fake.autoDownloadValues.last, true)

        let discovered = UpdateCheckEvaluation(
            hasUpdate: true,
            currentVersion: "3.0.0",
            latestVersion: "3.1.0",
            latestTag: "3.1.0.1",
            releaseUrl: "https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.1.0.1"
        )
        fake.onUpdateAvailabilityChanged?(discovered)
        XCTAssertEqual(store.latestEvaluation, discovered)

        store.triggerUpdateAction()
        XCTAssertEqual(fake.interactiveCheckCount, 2)
    }

    func testSparkleAndUpdateCheckStoreRejectNonHttpReleaseURLs() {
        XCTAssertEqual(
            SparkleUpdaterBridge.validatedHttpURLString(from: "https://crosspaste.com/releases"),
            "https://crosspaste.com/releases"
        )
        XCTAssertEqual(
            SparkleUpdaterBridge.validatedHttpURLString(from: "http://example.test/notes"),
            "http://example.test/notes"
        )

        for rejected in [
            nil,
            "",
            "   ",
            "file:///Applications/Calculator.app",
            "javascript:alert(1)",
            "smb://host/share",
            "ftp://files.example.com/pub",
            "https://",
            "https://crosspaste.com/\nfoo",
        ] {
            XCTAssertNil(
                SparkleUpdaterBridge.validatedHttpURLString(from: rejected),
                "Expected release URL to be rejected: \(String(describing: rejected))"
            )
        }

        let fallback = "https://github.com/CrossPaste/crosspaste-desktop/releases"
        XCTAssertEqual(
            UpdateCheckStore.validatedReleasePageURL(
                candidate: "file:///Applications/Calculator.app",
                fallback: fallback
            ),
            URL(string: fallback)
        )
        XCTAssertEqual(
            UpdateCheckStore.validatedReleasePageURL(
                candidate: "https://crosspaste.com/releases/3.1.0",
                fallback: fallback
            ),
            URL(string: "https://crosspaste.com/releases/3.1.0")
        )
    }

    // MARK: - Native macOS Vision OCR

    func testImageOCRServiceDefaultsToSystemAutomaticLanguageDetection() {
        let request = ImageOCRService.makeRecognitionRequest(
            config: MacOSOCRConfig(mode: .auto, preferredLanguages: [], usesLanguageCorrection: true)
        )
        XCTAssertEqual(request.recognitionLevel, .accurate)
        XCTAssertTrue(request.usesLanguageCorrection)
        XCTAssertTrue(request.automaticallyDetectsLanguage)
    }

    func testVisionOCRLanguageStrategyPreventsDroppingNonLatinAndMultiScriptLanguages() {
        let supported = [
            "en-US", "de-DE", "zh-Hans", "ja-JP", "ko-KR", "ru-RU", "vi-VT", "hi-IN", "mr-IN", "el-GR",
        ]

        // English ahead of Simplified Chinese must reorder Chinese first so Vision does not drop CJK.
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["en-US", "zh-Hans"],
                supportedLanguages: supported
            ),
            .preferred(["zh-Hans", "en-US"])
        )

        // Relative order inside the CJK group is preserved while moving CJK ahead of English.
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["en-US", "ja-JP", "zh-Hans"],
                supportedLanguages: supported
            ),
            .preferred(["ja-JP", "zh-Hans", "en-US"])
        )

        // Pure Latin/Cyrillic lists preserve exact user order.
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["de-DE", "en-US"],
                supportedLanguages: supported
            ),
            .preferred(["de-DE", "en-US"])
        )

        // Pure Devanagari stays in explicit preferred mode, while Devanagari or unknown scripts
        // paired with English fall back to automatic detection so English is never dropped.
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["hi-IN"],
                supportedLanguages: supported
            ),
            .preferred(["hi-IN"])
        )
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["en-US", "hi-IN"],
                supportedLanguages: supported
            ),
            .automaticMultiScriptFallback(["en-US", "hi-IN"])
        )
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["en-US", "mr-IN"],
                supportedLanguages: supported
            ),
            .automaticMultiScriptFallback(["en-US", "mr-IN"])
        )
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["en-US", "el-GR"],
                supportedLanguages: supported
            ),
            .automaticMultiScriptFallback(["en-US", "el-GR"])
        )

        // Incompatible script families fall back to automatic detection instead of silently dropping text.
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["zh-Hans", "ko-KR"],
                supportedLanguages: supported
            ),
            .automaticMultiScriptFallback(["zh-Hans", "ko-KR"])
        )
        XCTAssertEqual(
            VisionOCRLanguageCatalog.resolveRequestStrategy(
                mode: .custom,
                preferredLanguages: ["zh-Hans", "de-DE"],
                supportedLanguages: supported
            ),
            .automaticMultiScriptFallback(["zh-Hans", "de-DE"])
        )

        let multiScriptReq = ImageOCRService.makeRecognitionRequest(
            config: MacOSOCRConfig(
                mode: .custom,
                preferredLanguages: ["zh-Hans", "ko-KR"],
                usesLanguageCorrection: false
            ),
            supportedLanguages: supported
        )
        XCTAssertTrue(multiScriptReq.automaticallyDetectsLanguage)
        XCTAssertFalse(multiScriptReq.usesLanguageCorrection)

        // Apple Vision's non-standard "vi-VT" code resolves to a human-readable language name.
        let viName = VisionOCRLanguageCatalog.displayName(for: "vi-VT", localeCode: "en")
        XCTAssertNotEqual(viName.lowercased(), "vi-vt")

        // System Vision reports non-empty built-in language list on macOS.
        let systemLanguages = VisionOCRLanguageCatalog.systemSupportedLanguages()
        XCTAssertTrue(systemLanguages.contains("en-US"))
        XCTAssertTrue(systemLanguages.contains("zh-Hans"))
    }

    func testMacOSOCRPreferencesIsolatesFromLegacyKotlinConfigAndMigratesReadOnly() {
        let suiteName = "CrossPasteTests.OCRPreferences.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }
        let supported = ["en-US", "zh-Hans", "ja-JP"]

        // Unconfigured defaults migrate legacy Kotlin Tesseract string read-only without mutating it.
        XCTAssertFalse(MacOSOCRPreferences.hasExplicitLanguagePreference(in: defaults))
        let migrated = MacOSOCRPreferences.load(
            legacyOcrLanguage: "eng + chi_sim + fas",
            in: defaults,
            supportedLanguages: supported
        )
        XCTAssertEqual(migrated.mode, .custom)
        XCTAssertEqual(migrated.preferredLanguages, ["en-US", "zh-Hans"])
        XCTAssertTrue(migrated.usesLanguageCorrection)

        // Saving macOS Vision languages takes precedence over legacy config on future loads.
        MacOSOCRPreferences.savePreferredLanguages(
            ["ja-JP", "en-US"],
            in: defaults,
            supportedLanguages: supported
        )
        XCTAssertTrue(MacOSOCRPreferences.hasExplicitLanguagePreference(in: defaults))
        let afterCustom = MacOSOCRPreferences.load(
            legacyOcrLanguage: "eng+chi_sim",
            in: defaults,
            supportedLanguages: supported
        )
        XCTAssertEqual(afterCustom.mode, .custom)
        XCTAssertEqual(afterCustom.preferredLanguages, ["ja-JP", "en-US"])

        // Switching to auto mode persists auto while preserving preferred languages list.
        MacOSOCRPreferences.saveMode(
            .auto,
            preservingLanguages: afterCustom.preferredLanguages,
            in: defaults,
            supportedLanguages: supported
        )
        let afterAuto = MacOSOCRPreferences.load(
            legacyOcrLanguage: "eng+chi_sim",
            in: defaults,
            supportedLanguages: supported
        )
        XCTAssertEqual(afterAuto.mode, .auto)
        XCTAssertEqual(afterAuto.preferredLanguages, ["ja-JP", "en-US"])

        // Language correction toggle round-trips cleanly.
        MacOSOCRPreferences.setUsesLanguageCorrection(false, in: defaults)
        XCTAssertFalse(MacOSOCRPreferences.usesLanguageCorrection(in: defaults))
        MacOSOCRPreferences.setUsesLanguageCorrection(true, in: defaults)
        XCTAssertTrue(MacOSOCRPreferences.usesLanguageCorrection(in: defaults))
    }

    @MainActor
    func testImageOCRServiceRecognizesMixedChineseEnglishWhenEnglishIsListedFirst() async throws {
        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-ocr-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        let imageURL = tempDir.appendingPathComponent("mixed.png")
        try Self.writeTestTextImage(
            "Hello World\n你好世界",
            size: NSSize(width: 600, height: 180),
            to: imageURL
        )

        let suiteName = "CrossPasteTests.OCRMixed.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suiteName)!
        defer { defaults.removePersistentDomain(forName: suiteName) }

        // Migrated Kotlin "eng+chi_sim" puts English before Chinese; Vision must still extract both lines.
        let legacyText: String = try await withCheckedThrowingContinuation { continuation in
            ImageOCRService.recognizeText(
                atPath: imageURL.path,
                legacyOcrLanguage: "eng+chi_sim",
                defaults: defaults
            ) { result in
                continuation.resume(with: result)
            }
        }
        XCTAssertTrue(legacyText.contains("Hello"), "Expected English line, got: \(legacyText)")
        XCTAssertTrue(legacyText.contains("你好世界"), "Expected Chinese line, got: \(legacyText)")

        // Multi-script custom selection (Chinese + Korean) falls back to auto-detect without losing either script.
        let koreanChineseURL = tempDir.appendingPathComponent("zh-ko.png")
        try Self.writeTestTextImage(
            "안녕하세요\n你好世界",
            size: NSSize(width: 600, height: 180),
            to: koreanChineseURL
        )
        let multiText: String = try await withCheckedThrowingContinuation { continuation in
            ImageOCRService.recognizeText(
                atPath: koreanChineseURL.path,
                config: MacOSOCRConfig(
                    mode: .custom,
                    preferredLanguages: ["zh-Hans", "ko-KR"],
                    usesLanguageCorrection: true
                )
            ) { result in
                continuation.resume(with: result)
            }
        }
        XCTAssertTrue(multiText.contains("안녕하세요"), "Expected Korean line preserved, got: \(multiText)")
        XCTAssertTrue(multiText.contains("你好世界"), "Expected Chinese line preserved, got: \(multiText)")
    }

    @MainActor
    func testImageOCRServiceRecognizesEnglishAndHindiWhenSystemSupportsHindi() async throws {
        try XCTSkipUnless(
            VisionOCRLanguageCatalog.systemSupportedLanguages().contains("hi-IN"),
            "Apple Vision does not support Hindi (hi-IN) on this macOS version."
        )

        let tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("crosspaste-ocr-hi-test-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tempDir) }

        // English + Hindi falls back to auto-detect so neither English nor Hindi is dropped/corrupted.
        let englishHindiURL = tempDir.appendingPathComponent("en-hi.png")
        try Self.writeTestTextImage(
            "Hello World\nनमस्ते दुनिया",
            size: NSSize(width: 600, height: 180),
            to: englishHindiURL
        )
        let enHiText: String = try await withCheckedThrowingContinuation { continuation in
            ImageOCRService.recognizeText(
                atPath: englishHindiURL.path,
                config: MacOSOCRConfig(
                    mode: .custom,
                    preferredLanguages: ["en-US", "hi-IN"],
                    usesLanguageCorrection: true
                )
            ) { result in
                continuation.resume(with: result)
            }
        }
        XCTAssertTrue(enHiText.contains("Hello World"), "Expected English line preserved, got: \(enHiText)")
        XCTAssertTrue(enHiText.contains("नमस्ते"), "Expected Hindi line preserved, got: \(enHiText)")
    }

    private static func writeTestTextImage(_ text: String, size: NSSize, to url: URL) throws {
        let image = NSImage(size: size)
        image.lockFocus()
        NSColor.white.setFill()
        NSRect(origin: .zero, size: size).fill()
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 32, weight: .medium),
            .foregroundColor: NSColor.black,
        ]
        (text as NSString).draw(at: NSPoint(x: 24, y: 40), withAttributes: attrs)
        image.unlockFocus()

        guard let tiff = image.tiffRepresentation,
              let rep = NSBitmapImageRep(data: tiff),
              let png = rep.representation(using: .png, properties: [:])
        else {
            throw NSError(domain: "CrossPasteTests", code: 1)
        }
        try png.write(to: url)
    }

    // MARK: - NotificationStore Saved Notifications State

    @MainActor
    func testNotificationStoreTracksSavedNotificationsAndClearOffline() {
        let store = NotificationStore()
        XCTAssertFalse(store.hasSavedNotifications)

        store.setSavedNotificationsForTesting([
            SavedNotificationViewModel(
                id: "n-1",
                titleKey: "new_version_available",
                title: "New version available",
                message: nil,
                messageType: .info,
                createdAtMs: 1_000,
                relativeTime: "Just now"
            ),
        ])
        XCTAssertTrue(store.hasSavedNotifications)
        XCTAssertEqual(store.savedNotifications.count, 1)

        store.clearSavedNotifications()
        XCTAssertFalse(store.hasSavedNotifications)
        XCTAssertTrue(store.savedNotifications.isEmpty)
    }

    // MARK: - CLI Tool FFI Probe

    func testInspectCliToolReturnsValidStatusWithoutShellProbe() {
        let status = inspectCliTool(probeShells: false)
        XCTAssertEqual(status.commandName, "crosspaste")
        XCTAssertEqual(status.linkPath, "/usr/local/bin/crosspaste")
        XCTAssertTrue(status.shells.isEmpty)
    }

    // MARK: - Reusable Animated Segmented Control

    func testAnimatedSegmentedControlMetricsMatchKotlinTokens() {
        XCTAssertEqual(AnimatedSegmentedControlMetrics.trackCornerRadius, 12)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.trackPadding, 4)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.indicatorCornerRadius, 8)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.itemHorizontalPadding, 16)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.itemVerticalPadding, 8)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.labelFontSize, 12)
        XCTAssertEqual(AnimatedSegmentedControlMetrics.springDampingFraction, 0.8)
        XCTAssertTrue(AnimatedSegmentedControlMetrics.usesGeometricSlide(reduceMotion: false))
        XCTAssertFalse(AnimatedSegmentedControlMetrics.usesGeometricSlide(reduceMotion: true))
    }

    @MainActor
    func testAnimatedSegmentedControlRendersCompactlyInLightAndDarkThemes() {
        for mode in [ThemeMode.light, ThemeMode.dark] {
            let theme = CrossPasteTheme.resolve(themeMode: mode, systemColorScheme: .light)
            let view = CrossPasteAnimatedSegmentedControl(
                items: ["HTTP", "SOCKS"],
                selectedItem: "SOCKS",
                label: { $0 },
                onSelect: { _ in }
            )
            .environment(\.crossPasteTheme, theme)

            let hosting = NSHostingView(rootView: view)
            let fitting = hosting.fittingSize
            XCTAssertGreaterThan(fitting.width, 80)
            XCTAssertLessThan(fitting.width, 260)
            XCTAssertGreaterThan(fitting.height, 24)
        }
    }

    func testAnimatedSegmentedControlIndicatorAnimationRespectsReduceMotion() {
        let standard = AnimatedSegmentedControlMetrics.indicatorAnimation(reduceMotion: false)
        let reduced = AnimatedSegmentedControlMetrics.indicatorAnimation(reduceMotion: true)
        XCTAssertNotEqual(standard, reduced)
        XCTAssertEqual(
            standard,
            .spring(
                response: AnimatedSegmentedControlMetrics.springResponse,
                dampingFraction: AnimatedSegmentedControlMetrics.springDampingFraction
            )
        )
        XCTAssertEqual(
            reduced,
            .easeInOut(duration: AnimatedSegmentedControlMetrics.reducedMotionDuration)
        )
    }

    // MARK: - MCP Settings View & Command Formatting

    @MainActor
    func testMcpExtensionViewFormatsClaudeCommandAndRenders() {
        let defaultSnap = SettingsStore.defaultSnapshot()
        XCTAssertFalse(defaultSnap.enableMcpServer)
        XCTAssertEqual(defaultSnap.mcpServerPort, 13130)
        XCTAssertEqual(
            McpExtensionView.claudeCommand(port: 0),
            "claude mcp add --transport http crosspaste http://127.0.0.1:13130/mcp"
        )
        XCTAssertEqual(
            McpExtensionView.claudeCommand(port: 14567),
            "claude mcp add --transport http crosspaste http://127.0.0.1:14567/mcp"
        )

        let localeStore = LocaleStore(initialLocale: "en")
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        let notificationStore = NotificationStore()
        let theme = CrossPasteTheme.resolve(themeMode: .light, systemColorScheme: .light)
        let view = McpExtensionView(
            localeStore: localeStore,
            settingsStore: settingsStore,
            notificationStore: notificationStore
        )
        .environment(\.crossPasteTheme, theme)

        let hosting = NSHostingView(rootView: view)
        XCTAssertGreaterThan(hosting.fittingSize.height, 40)
    }
}
