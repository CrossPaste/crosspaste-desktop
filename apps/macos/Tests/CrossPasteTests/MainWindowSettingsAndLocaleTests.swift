import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import XCTest

final class MainWindowSettingsAndLocaleTests: XCTestCase {
    @MainActor
    func testLocaleStoreLoadsTenLocalesSupportsRtlAndFormatsArgs() throws {
        let localeStore = LocaleStore()
        XCTAssertEqual(localeStore.supportedLocales.count, 10)
        XCTAssertEqual(localeStore.snapshot.locale, "en")
        XCTAssertEqual(localeStore.swiftUILayoutDirection, .leftToRight)
        XCTAssertEqual(localeStore.t("character_count", ["count": "18"]), "18 characters")

        try localeStore.setLocale("zh_hant")
        XCTAssertEqual(localeStore.snapshot.locale, "zh-Hant")
        XCTAssertEqual(localeStore.snapshot.legacyCode, "zh_hant")
        XCTAssertEqual(localeStore.t("current_language"), "繁體中文")

        try localeStore.setLocale("fa")
        XCTAssertEqual(localeStore.snapshot.locale, "fa")
        XCTAssertEqual(localeStore.swiftUILayoutDirection, .rightToLeft)
        XCTAssertEqual(localeStore.appKitLayoutDirection, .rightToLeft)
        XCTAssertEqual(localeStore.t("quick_preview"), "پیش‌نمایش سریع")
    }

    func testMainWindowMetricsClampsHeightAndPreservesWidth() {
        let normal = MainWindowMetrics.clampedSize(forUsableScreenHeight: 900)
        XCTAssertEqual(normal.width, 600)
        XCTAssertEqual(normal.height, 700)

        let small = MainWindowMetrics.clampedSize(forUsableScreenHeight: 600)
        XCTAssertEqual(small.width, 600)
        XCTAssertEqual(small.height, 568) // 600 - 32

        let centered = MainWindowMetrics.centeredFrame(in: NSRect(x: 0, y: 0, width: 1440, height: 900))
        XCTAssertEqual(centered, NSRect(x: 420, y: 100, width: 600, height: 700))

        // Re-clamp on a smaller screen while preserving top-left position when in bounds.
        let dragged = NSRect(x: 120, y: 200, width: 600, height: 700)
        let reclamped = MainWindowMetrics.reclampedFrame(
            preservingTopLeftOf: dragged,
            in: NSRect(x: 0, y: 0, width: 1280, height: 640)
        )
        XCTAssertEqual(reclamped.width, 600)
        XCTAssertEqual(reclamped.height, 608)
        XCTAssertEqual(reclamped.origin.x, 120)
        XCTAssertGreaterThanOrEqual(reclamped.origin.y, 0)
        XCTAssertLessThanOrEqual(reclamped.maxY, 640)
    }

    func testMainWindowDockIconPolicyMatchesKotlin() {
        XCTAssertTrue(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: true, showDockIconConfig: true))
        XCTAssertFalse(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: true, showDockIconConfig: false))
        XCTAssertFalse(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: false, showDockIconConfig: true))
        XCTAssertFalse(MainWindowMetrics.shouldShowDockIcon(mainWindowVisible: false, showDockIconConfig: false))
    }

    @MainActor
    func testMainWindowRouterNavigationAndSidebarRootHighlight() {
        let router = MainWindowRouter(initialRoute: .settings)
        XCTAssertFalse(router.canNavigateBack)
        XCTAssertEqual(router.sidebarRoot, .settings)

        router.navigate(to: .appearanceSettings)
        XCTAssertTrue(router.canNavigateBack)
        XCTAssertEqual(router.currentRoute, .appearanceSettings)
        XCTAssertEqual(router.sidebarRoot, .settings)

        router.navigateBack()
        XCTAssertFalse(router.canNavigateBack)
        XCTAssertEqual(router.currentRoute, .settings)

        router.navigateAndClearStack(to: .about)
        XCTAssertFalse(router.canNavigateBack)
        XCTAssertEqual(router.currentRoute, .about)
        XCTAssertEqual(router.sidebarRoot, .about)
    }

    @MainActor
    func testSettingsStoreUpdatesFieldsAndClampsSearchWindowHeight() {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertEqual(store.snapshot.themeMode, .system)
        XCTAssertTrue(store.snapshot.showDockIcon)

        XCTAssertTrue(store.update(SettingsPatch(
            themeMode: .dark,
            searchWindowHeight: 500,
            showDockIcon: false,
            pastePanelButtonSize: .small
        )))
        XCTAssertEqual(store.snapshot.themeMode, .dark)
        XCTAssertEqual(store.snapshot.searchWindowHeight, UInt32(SearchWindowMetrics.maxHeight))
        XCTAssertFalse(store.snapshot.showDockIcon)
        XCTAssertEqual(store.snapshot.pastePanelButtonSize, .small)
    }

    @MainActor
    func testSettingsStoreRejectsDetachedUpdatesByDefault() {
        let store = SettingsStore()
        XCTAssertFalse(store.isAttached)
        XCTAssertFalse(store.update(SettingsPatch(themeMode: .dark)))
        XCTAssertEqual(store.snapshot.themeMode, .system)
        XCTAssertNotNil(store.lastErrorMessage)
    }

    func testVerticalScrollbarMetricsCalculatesThumbHeightOffsetAndReverseMapping() {
        let nonScrollable = VerticalScrollbarMetrics(
            contentOffsetY: 0,
            viewportHeight: 636,
            contentHeight: 560,
            trackHeight: 628
        )
        XCTAssertFalse(nonScrollable.isScrollable)
        XCTAssertEqual(nonScrollable.thumbHeight, 0)
        XCTAssertEqual(nonScrollable.thumbOffsetY, 0)

        let atStart = VerticalScrollbarMetrics(
            contentOffsetY: 0,
            viewportHeight: 500,
            contentHeight: 1000,
            trackHeight: 400
        )
        XCTAssertTrue(atStart.isScrollable)
        XCTAssertEqual(atStart.maxScrollOffset, 500, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbHeight, 200, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbOffsetY, 0, accuracy: 0.01)

        let atMid = VerticalScrollbarMetrics(
            contentOffsetY: 250,
            viewportHeight: 500,
            contentHeight: 1000,
            trackHeight: 400
        )
        XCTAssertEqual(atMid.thumbOffsetY, 100, accuracy: 0.01)

        let atEnd = VerticalScrollbarMetrics(
            contentOffsetY: 500,
            viewportHeight: 500,
            contentHeight: 1000,
            trackHeight: 400
        )
        XCTAssertEqual(atEnd.thumbOffsetY, 200, accuracy: 0.01)

        let clamped = VerticalScrollbarMetrics(
            contentOffsetY: 0,
            viewportHeight: 200,
            contentHeight: 20000,
            trackHeight: 400
        )
        XCTAssertEqual(clamped.thumbHeight, VerticalScrollbarMetrics.minThumbHeight, accuracy: 0.01)

        XCTAssertEqual(
            VerticalScrollbarMetrics.contentOffsetY(
                forThumbOffsetY: 100,
                thumbHeight: 200,
                trackHeight: 400,
                maxScrollOffset: 500
            ),
            250,
            accuracy: 0.01
        )
    }

    @MainActor
    func testVerticalScrollControllerStaysHiddenAtRestAndRevealsOnlyOnScroll() async throws {
        let controller = VerticalScrollController(hideDelayNanoseconds: 40_000_000)

        // Overflowing initial layout must NOT show the scrollbar by default.
        controller.updateMetrics(contentOffsetY: 0, viewportHeight: 500, contentHeight: 1200)
        XCTAssertTrue(controller.isScrollable)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Hovering at rest must NOT reveal the scrollbar.
        controller.setHovered(true)
        XCTAssertFalse(controller.isScrollbarVisible)
        controller.setHovered(false)

        // Scrolling reveals the scrollbar and auto-hides after delay.
        controller.updateMetrics(contentOffsetY: 120, viewportHeight: 500, contentHeight: 1200)
        XCTAssertTrue(controller.isScrollbarVisible)
        try await Task.sleep(nanoseconds: 120_000_000)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Attaching a fresh NSScrollView suppresses native scrollers and stays hidden at rest.
        let scrollView = NSScrollView(frame: NSRect(x: 0, y: 0, width: 440, height: 500))
        scrollView.hasVerticalScroller = true
        scrollView.documentView = NSView(frame: NSRect(x: 0, y: 0, width: 440, height: 1200))
        controller.attach(scrollView: scrollView)
        XCTAssertFalse(scrollView.hasVerticalScroller)
        XCTAssertFalse(scrollView.hasHorizontalScroller)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Live scroll reveals the scrollbar.
        controller.handleLiveScroll()
        XCTAssertTrue(controller.isScrollbarVisible)

        // Accessibility step scrolls down and back up within bounds.
        controller.scrollTo(offsetY: 0)
        XCTAssertEqual(controller.contentOffsetY, 0, accuracy: 0.5)
        controller.scrollByAccessibilityStep(increment: true)
        XCTAssertEqual(controller.contentOffsetY, 400, accuracy: 0.5)
        controller.scrollByAccessibilityStep(increment: false)
        XCTAssertEqual(controller.contentOffsetY, 0, accuracy: 0.5)

        // Non-scrollable content immediately hides it.
        controller.updateMetrics(contentOffsetY: 0, viewportHeight: 636, contentHeight: 560)
        XCTAssertFalse(controller.isScrollbarVisible)
    }

    @MainActor
    func testRecordSettingsStoreSourceExclusionsAndPatterns() {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(store.snapshot.enablePasteboardListening)
        XCTAssertTrue(store.snapshot.enableUrlPreview)
        XCTAssertTrue(store.snapshot.enableSoundEffect)
        XCTAssertTrue(store.snapshot.pastePrimaryTypeOnly)
        XCTAssertEqual(store.snapshot.sourceExclusions, [])
        XCTAssertEqual(store.snapshot.sourceExclusionPatterns, [])

        store.addSourceExclusion("1Password")
        store.addSourceExclusion("1Password")
        store.addSourceExclusion("Bitwarden")
        XCTAssertEqual(store.snapshot.sourceExclusions, ["1Password", "Bitwarden"])

        store.removeSourceExclusion("1Password")
        XCTAssertEqual(store.snapshot.sourceExclusions, ["Bitwarden"])

        XCTAssertFalse(store.addSourceExclusionPattern("   "))
        XCTAssertTrue(store.addSourceExclusionPattern("  bitw  "))
        XCTAssertFalse(store.addSourceExclusionPattern("BITW"))
        XCTAssertTrue(store.addSourceExclusionPattern("keepass"))
        XCTAssertEqual(store.snapshot.sourceExclusionPatterns, ["bitw", "keepass"])

        store.removeSourceExclusionPattern("bitw")
        XCTAssertEqual(store.snapshot.sourceExclusionPatterns, ["keepass"])
    }

    func testMacAppSourceResolverCandidatesAndAppURLResolution() {
        let merged = MacAppSourceResolver.mergedCandidates(
            historySources: ["Safari", "1Password", "Notes"],
            runningApps: ["Notes", "Terminal", "Bitwarden"],
            exclusions: ["1Password", "Bitwarden"]
        )
        XCTAssertEqual(merged, ["Notes", "Safari", "Terminal"])

        XCTAssertNil(MacAppSourceResolver.resolveAppSource(at: URL(fileURLWithPath: "/tmp/not-an-app.txt")))
        XCTAssertEqual(
            MacAppSourceResolver.resolveAppSource(at: URL(fileURLWithPath: "/Applications/FakeApp.app")),
            "FakeApp"
        )
        let calculatorURL = URL(fileURLWithPath: "/System/Applications/Calculator.app")
        if FileManager.default.fileExists(atPath: calculatorURL.path) {
            XCTAssertEqual(
                MacAppSourceResolver.resolveAppSource(at: calculatorURL, preferredLanguages: ["zh-Hans"]),
                "计算器"
            )
            XCTAssertEqual(
                MacAppSourceResolver.resolveAppSource(at: calculatorURL, preferredLanguages: ["en"]),
                "Calculator"
            )
        }
        XCTAssertEqual(MainWindowRoute.sourceControl.titleKey, "source_control_settings")
        XCTAssertEqual(MainWindowRoute.sourceControl.sidebarRoot, .settings)
    }

    func testRichTextCacheKeyChangesOnEqualLengthEditsAndProxyRejectsScopedIpv6() {
        let keyA = CrossPasteFFI.computeRichTextPreviewCacheKey(
            cardId: 42,
            sizeBytes: 12,
            html: "<p>AAAA</p>",
            rtf: nil
        )
        let keyB = CrossPasteFFI.computeRichTextPreviewCacheKey(
            cardId: 42,
            sizeBytes: 12,
            html: "<p>BBBB</p>",
            rtf: nil
        )
        XCTAssertNotEqual(keyA, keyB)

        // IPv6 scope IDs (`%...`) must be rejected centrally to align with `reqwest::Proxy`.
        XCTAssertNil(CrossPasteFFI.validateManualProxy(rawHost: "fe80::1%12", rawPort: "7890"))
        XCTAssertNil(CrossPasteFFI.validateManualProxy(rawHost: "[fe80::1%12]", rawPort: "7890"))
        XCTAssertNotNil(CrossPasteFFI.validateManualProxy(rawHost: "::1", rawPort: "1080"))
    }
}
