import AppKit
@testable import CrossPasteCore
import CrossPasteFFI
import XCTest

final class PastePanelAndTrayTests: XCTestCase {
    // MARK: - Placement & Geometry (1:1 with Kotlin PastePanelPlacementTest.kt)

    // In Kotlin's top-down coordinates: screen = (0, 25) .. (1440, 900), height = 875.
    // Equivalent AppKit bottom-left Y-up usableFrame on a 1440×900 display (25 pt menu bar at top):
    // origin = (0, 0), size = (1440, 875), so minY = 0 (bottom), maxY = 875 (below menu bar).
    private let screen = NSRect(x: 0, y: 0, width: 1440, height: 875)
    private let panel = NSSize(width: 300, height: 420)

    /// Helper converting Kotlin top-down `(x, topY)` on a 900 pt display into an AppKit `NSRect`.
    private func buttonAtTopDown(x: CGFloat, topY: CGFloat, size: CGFloat = 48) -> NSRect {
        let appKitMinY = 900 - topY - size
        return NSRect(x: x, y: appKitMinY, width: size, height: size)
    }

    func testPanelOpensToLeftOfButtonTopAligned() {
        let btn = buttonAtTopDown(x: 1376, topY: 200)
        let result = PastePanelMetrics.panelFrameBeside(
            buttonFrame: btn,
            usableFrame: screen,
            panelSize: panel,
            gap: PastePanelMetrics.panelGap
        )
        XCTAssertEqual(result.minX, 1376 - 16 - 300)
        // Top-aligned: panel.maxY == btn.maxY == 900 - 200 == 700.
        XCTAssertEqual(result.maxY, btn.maxY)
        XCTAssertEqual(result.size, panel)
    }

    func testPanelOpensToRightWhenLeftWouldLeaveScreen() {
        let btn = buttonAtTopDown(x: 100, topY: 200)
        let result = PastePanelMetrics.panelFrameBeside(
            buttonFrame: btn,
            usableFrame: screen,
            panelSize: panel,
            gap: PastePanelMetrics.panelGap
        )
        XCTAssertEqual(result.minX, 148 + 16)
        XCTAssertEqual(result.maxY, btn.maxY)
    }

    func testPanelIsPushedUpNearBottomEdge() {
        // topY = 800 on 900 pt display -> only 100 pt below button top; panel height 420 must clamp to minY = 0.
        let btn = buttonAtTopDown(x: 1376, topY: 800)
        let result = PastePanelMetrics.panelFrameBeside(
            buttonFrame: btn,
            usableFrame: screen,
            panelSize: panel,
            gap: PastePanelMetrics.panelGap
        )
        XCTAssertEqual(result.minY, 0)
        // In top-down coords, top = 900 - 420 = 480 (exact Kotlin PastePanelPlacementTest assertion).
        XCTAssertEqual(900 - result.maxY, 480)
    }

    func testPanelIsPushedDownBelowMenuBarNearTopEdge() {
        // topY = 0 (above menu bar); usable maxY = 875 (below 25 pt menu bar).
        let btn = buttonAtTopDown(x: 1376, topY: 0)
        let result = PastePanelMetrics.panelFrameBeside(
            buttonFrame: btn,
            usableFrame: screen,
            panelSize: panel,
            gap: PastePanelMetrics.panelGap
        )
        XCTAssertEqual(result.maxY, 875)
        // In top-down coords, top = 900 - 875 = 25 (exact Kotlin PastePanelPlacementTest assertion).
        XCTAssertEqual(900 - result.maxY, 25)
    }

    func testDefaultButtonFrameDocksRightEdgeVerticallyCentered() {
        let normal = PastePanelMetrics.defaultButtonFrame(
            in: screen,
            size: PastePanelMetrics.buttonSize(for: .normal)
        )
        XCTAssertEqual(normal.width, 48)
        XCTAssertEqual(normal.height, 48)
        XCTAssertEqual(normal.minX, 1440 - 48 - 16)
        XCTAssertEqual(normal.minY, floor((875 - 48) / 2.0))

        let small = PastePanelMetrics.defaultButtonFrame(
            in: screen,
            size: PastePanelMetrics.buttonSize(for: .small)
        )
        XCTAssertEqual(small.width, 36)
        XCTAssertEqual(small.height, 36)
        XCTAssertEqual(small.minX, 1440 - 36 - 16)
    }

    func testResizeButtonPreservesTopLeftCorner() {
        let original = NSRect(x: 1376, y: 400, width: 48, height: 48)
        let shrunk = PastePanelMetrics.resizedButtonFrame(from: original, newSize: 36)
        XCTAssertEqual(shrunk.minX, original.minX)
        XCTAssertEqual(shrunk.maxY, original.maxY)
        XCTAssertEqual(shrunk.width, 36)
        XCTAssertEqual(shrunk.height, 36)

        let restored = PastePanelMetrics.resizedButtonFrame(from: shrunk, newSize: 48)
        XCTAssertEqual(restored, original)
    }

    func testIsFrameOnAnyDisplayDetectsUnpluggedMonitor() {
        let primary = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let external = NSRect(x: 1440, y: 0, width: 1920, height: 1080)
        let onExternal = NSRect(x: 3300, y: 500, width: 48, height: 48)

        XCTAssertTrue(PastePanelMetrics.isFrameOnAnyDisplay(onExternal, displayFrames: [primary, external]))
        XCTAssertFalse(PastePanelMetrics.isFrameOnAnyDisplay(onExternal, displayFrames: [primary]))
    }

    // MARK: - Fullscreen Probe & Coordinate Conversion

    func testAppKitToCoreGraphicsRectConversion() {
        let primaryHeight: CGFloat = 900
        // Top-right button 25 pt below top edge in AppKit: maxY = 875, minY = 827.
        let appKitRect = NSRect(x: 1376, y: 827, width: 48, height: 48)
        let cg = PastePanelMetrics.cgRect(fromAppKitRect: appKitRect, primaryScreenHeight: primaryHeight)
        XCTAssertEqual(cg, CGRect(x: 1376, y: 25, width: 48, height: 48))

        // Bottom-left corner in AppKit (minY = 0, height = 48) -> CG y = 852.
        let bottomRect = NSRect(x: 0, y: 0, width: 48, height: 48)
        let cgBottom = PastePanelMetrics.cgRect(fromAppKitRect: bottomRect, primaryScreenHeight: primaryHeight)
        XCTAssertEqual(cgBottom, CGRect(x: 0, y: 852, width: 48, height: 48))
    }

    func testHasFullscreenWindowPredicate() {
        let displayBounds = CGRect(x: 0, y: 0, width: 1440, height: 900)
        let ownPid: Int32 = 100

        // Own window filling display does NOT count as fullscreen suppression.
        XCTAssertFalse(
            PastePanelMetrics.hasFullscreenWindow(
                windowEntries: [.init(layer: 0, ownerPid: ownPid, bounds: displayBounds)],
                displayBounds: displayBounds,
                ownPid: ownPid
            )
        )

        // Non-zero layer (e.g., overlay / wallpaper) does NOT count.
        XCTAssertFalse(
            PastePanelMetrics.hasFullscreenWindow(
                windowEntries: [.init(layer: 25, ownerPid: 200, bounds: displayBounds)],
                displayBounds: displayBounds,
                ownPid: ownPid
            )
        )

        // Partial window (below menu bar) does NOT count.
        XCTAssertFalse(
            PastePanelMetrics.hasFullscreenWindow(
                windowEntries: [.init(layer: 0, ownerPid: 200, bounds: CGRect(x: 0, y: 25, width: 1440, height: 875))],
                displayBounds: displayBounds,
                ownPid: ownPid
            )
        )

        // Another app's layer-0 window matching exact display bounds DOES count.
        XCTAssertTrue(
            PastePanelMetrics.hasFullscreenWindow(
                windowEntries: [
                    .init(layer: 3, ownerPid: 200, bounds: CGRect(x: 0, y: 0, width: 1440, height: 40)),
                    .init(layer: 0, ownerPid: 200, bounds: displayBounds),
                ],
                displayBounds: displayBounds,
                ownPid: ownPid
            )
        )
    }

    // MARK: - Row Formatting

    func testRowTitleFormattingMatchesKotlinPriorityAndWhitespaceCollapse() {
        let editedCard = makeCard(id: 1, kind: .text, preview: "body text", title: "My Snippet")
        XCTAssertEqual(
            PastePanelRowFormatter.rowTitle(for: editedCard, localizedTypeName: "Text"),
            "My Snippet"
        )

        let multilineCard = makeCard(id: 2, kind: .text, preview: "  hello\n\t  world\r\nfoo  ", title: nil)
        XCTAssertEqual(
            PastePanelRowFormatter.rowTitle(for: multilineCard, localizedTypeName: "Text"),
            "hello world foo"
        )

        let loadingCard = makeCard(id: 3, kind: .image, preview: "ignored", title: nil, isLoading: true)
        XCTAssertEqual(
            PastePanelRowFormatter.rowTitle(for: loadingCard, localizedTypeName: "Image"),
            "Image"
        )

        let blankPreviewCard = makeCard(id: 4, kind: .html, preview: "   \n\t  ", title: nil)
        XCTAssertEqual(
            PastePanelRowFormatter.rowTitle(for: blankPreviewCard, localizedTypeName: "HTML"),
            "HTML"
        )
    }

    // MARK: - Non-Activating Panels

    @MainActor
    func testFloatingButtonAndListPanelsAreStrictlyNonActivating() {
        let buttonPanel = PastePanelButtonPanel(contentRect: NSRect(x: 0, y: 0, width: 48, height: 48))
        XCTAssertFalse(buttonPanel.canBecomeKey)
        XCTAssertFalse(buttonPanel.canBecomeMain)
        XCTAssertTrue(buttonPanel.styleMask.contains(.nonactivatingPanel))
        XCTAssertEqual(buttonPanel.title, PastePanelMetrics.buttonWindowTitle)
        XCTAssertEqual(
            buttonPanel.level.rawValue,
            Int(CGWindowLevelForKey(.popUpMenuWindow))
        )

        let listPanel = PastePanelListPanel(contentRect: NSRect(x: 0, y: 0, width: 300, height: 420))
        XCTAssertFalse(listPanel.canBecomeKey)
        XCTAssertFalse(listPanel.canBecomeMain)
        XCTAssertTrue(listPanel.styleMask.contains(.nonactivatingPanel))
        XCTAssertEqual(listPanel.title, PastePanelMetrics.panelWindowTitle)
        XCTAssertEqual(
            listPanel.level.rawValue,
            Int(CGWindowLevelForKey(.popUpMenuWindow))
        )
    }

    // MARK: - PastePanelStore (1:1 with Kotlin PastePanelViewModelTest.kt)

    @MainActor
    func testPastePanelStoreAutoPastesHighlightsAndGuardsDoubleClick() async {
        let localeStore = LocaleStore(initialLocale: "en")
        let notificationStore = NotificationStore()
        let keystrokeSpy = RecordingPasteKeystrokeDispatcher()
        let host = PastePanelProbeHost()
        let store = PastePanelStore(
            localeStore: localeStore,
            notificationStore: notificationStore,
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: keystrokeSpy,
            repeatPressGuardNanoseconds: 250_000_000
        )
        store.attachHostForTesting(host)

        let item1 = makeCard(id: 101, kind: .text, preview: "First")
        let item2 = makeCard(id: 102, kind: .text, preview: "Second")
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 1, queryGeneration: 1, items: [item1, item2], nextCursor: nil, hasMore: false)
        )

        let firstDone = expectation(description: "first paste completes")
        var firstOutcome: PastePanelPasteOutcome?
        store.paste(item: item2) { outcome in
            firstOutcome = outcome
            firstDone.fulfill()
        }

        // Immediate second click (double click) must be dropped by repeat-press guard.
        var secondOutcome: PastePanelPasteOutcome?
        store.paste(item: item2) { outcome in
            secondOutcome = outcome
        }
        XCTAssertEqual(secondOutcome, .ignoredBusy)

        await fulfillment(of: [firstDone], timeout: 2.0)
        XCTAssertEqual(firstOutcome, .pastedAutomatically(pasteId: 102))
        XCTAssertEqual(store.highlightedPasteId, 102)
        XCTAssertEqual(store.highlightedIndex, 1)
        XCTAssertEqual(keystrokeSpy.commandVCount, 1)
        XCTAssertEqual(host.pastedIds, [102])
        XCTAssertTrue(notificationStore.activeToasts.isEmpty)

        // When a new item arrives at index 0, highlight stays on pasteId 102 (now index 2).
        let item3 = makeCard(id: 103, kind: .text, preview: "Newest")
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 2, queryGeneration: 1, items: [item3, item1, item2], nextCursor: nil, hasMore: false)
        )
        XCTAssertEqual(store.highlightedPasteId, 102)
        XCTAssertEqual(store.highlightedIndex, 2)
    }

    @MainActor
    func testPastePanelStoreShowsManualPasteToastWithoutAccessibility() async {
        let localeStore = LocaleStore(initialLocale: "en")
        let notificationStore = NotificationStore()
        let keystrokeSpy = RecordingPasteKeystrokeDispatcher()
        let host = PastePanelProbeHost()
        let store = PastePanelStore(
            localeStore: localeStore,
            notificationStore: notificationStore,
            permissionChecker: StaticAccessibilityChecker(trusted: false),
            keystrokeDispatcher: keystrokeSpy,
            repeatPressGuardNanoseconds: 0
        )
        store.attachHostForTesting(host)

        let item = makeCard(id: 201, kind: .text, preview: "Manual fallback")
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 1, queryGeneration: 1, items: [item], nextCursor: nil, hasMore: false)
        )

        let done = expectation(description: "manual fallback paste completes")
        var outcome: PastePanelPasteOutcome?
        store.paste(item: item) { result in
            outcome = result
            done.fulfill()
        }
        await fulfillment(of: [done], timeout: 2.0)

        XCTAssertEqual(outcome, .copiedManualPasteRequired(pasteId: 201))
        XCTAssertEqual(keystrokeSpy.commandVCount, 0)
        XCTAssertEqual(store.highlightedPasteId, 201)
        XCTAssertEqual(notificationStore.activeToasts.count, 1)
        XCTAssertEqual(notificationStore.activeToasts.first?.title, localeStore.t("copy_successful"))
        XCTAssertTrue(notificationStore.activeToasts.first?.message?.contains("⌘V") == true)
    }

    @MainActor
    func testPastePanelStoreUsesCustomPasteShortcutAndSuppressionWhilePreservingOrder() async {
        let localeStore = LocaleStore(initialLocale: "en")
        let dispatcher = RecordingPasteKeystrokeDispatcher()
        let host = PastePanelProbeHost()
        var suppressCalls = 0
        let store = PastePanelStore(
            localeStore: localeStore,
            permissionChecker: StaticAccessibilityChecker(trusted: true),
            keystrokeDispatcher: dispatcher,
            repeatPressGuardNanoseconds: 0
        )
        store.pasteShortcutProvider = { (keyCode: 9, flags: [.maskCommand, .maskShift], display: "⇧⌘V") }
        store.onBeforeSendPasteKeystroke = { suppressCalls += 1 }
        store.attachHostForTesting(host)

        let item = makeCard(id: 55, kind: .text, preview: "Panel Item")
        let done = expectation(description: "panel custom paste completed")
        store.paste(item: item) { outcome in
            XCTAssertEqual(outcome, .pastedAutomatically(pasteId: 55))
            done.fulfill()
        }
        await fulfillment(of: [done], timeout: 2.0)

        // Paste Panel calls pasteSelected (updateCreateTime = false) and dispatches configured paste spec.
        XCTAssertEqual(host.pastedIds, [55])
        XCTAssertEqual(suppressCalls, 1)
        XCTAssertEqual(dispatcher.specs.count, 1)
        XCTAssertEqual(dispatcher.specs[0].0, 9)
        XCTAssertEqual(dispatcher.specs[0].1, [.maskCommand, .maskShift])
    }

    @MainActor
    func testPerTargetBundleIdentifierAutoPasteGatingForSelectedApps() async {
        // Simulates macOS 27.3 "Choose Apps" mode where AXIsProcessTrusted() is true (at least
        // one app allowed), Safari is allowed, and Terminal / unbundled processes are disallowed.
        let perAppChecker = PerTargetAccessibilityChecker(allowedBundleIds: ["com.apple.Safari"])
        let localeStore = LocaleStore(initialLocale: "en")
        let host = PastePanelProbeHost(
            shortcutPasteOutcome: PasteWriteOutcome(
                pasteId: 301,
                writtenToClipboard: true,
                readyToPaste: true
            )
        )
        let item = makeCard(id: 301, kind: .text, preview: "Scoped paste")

        // 1. PastePanelStore: allowed frontmost app pastes automatically.
        let safariApp = FrontmostApplicationIdentity(processIdentifier: 101, bundleIdentifier: "com.apple.Safari")
        let terminalApp = FrontmostApplicationIdentity(processIdentifier: 202, bundleIdentifier: "com.apple.Terminal")
        let allowedSpy = RecordingPasteKeystrokeDispatcher()
        let allowedStore = PastePanelStore(
            localeStore: localeStore,
            permissionChecker: perAppChecker,
            keystrokeDispatcher: allowedSpy,
            frontmostApplicationProvider: { safariApp },
            repeatPressGuardNanoseconds: 0
        )
        allowedStore.attachHostForTesting(host)
        let allowedExp = expectation(description: "allowed target auto-pastes")
        allowedStore.paste(item: item) { outcome in
            XCTAssertEqual(outcome, .pastedAutomatically(pasteId: 301))
            allowedExp.fulfill()
        }
        await fulfillment(of: [allowedExp], timeout: 2.0)
        XCTAssertEqual(allowedSpy.commandVCount, 1)

        // 2. PastePanelStore: disallowed frontmost app degrades cleanly to manual paste.
        let deniedSpy = RecordingPasteKeystrokeDispatcher()
        let deniedStore = PastePanelStore(
            localeStore: localeStore,
            permissionChecker: perAppChecker,
            keystrokeDispatcher: deniedSpy,
            frontmostApplicationProvider: { terminalApp },
            repeatPressGuardNanoseconds: 0
        )
        deniedStore.attachHostForTesting(host)
        let deniedExp = expectation(description: "disallowed target degrades to manual paste")
        deniedStore.paste(item: item) { outcome in
            XCTAssertEqual(outcome, .copiedManualPasteRequired(pasteId: 301))
            deniedExp.fulfill()
        }
        await fulfillment(of: [deniedExp], timeout: 2.0)
        XCTAssertEqual(deniedSpy.commandVCount, 0)

        // 3. PastePanelStore: focus switches from allowed Safari to disallowed Terminal during
        // async clipboard write -> must skip synthetic keystroke and surface manual-paste toast.
        let switchNotifications = NotificationStore()
        let switchedPanelSpy = RecordingPasteKeystrokeDispatcher()
        var panelFrontmostCalls = 0
        let switchedStore = PastePanelStore(
            localeStore: localeStore,
            notificationStore: switchNotifications,
            permissionChecker: perAppChecker,
            keystrokeDispatcher: switchedPanelSpy,
            frontmostApplicationProvider: {
                panelFrontmostCalls += 1
                return panelFrontmostCalls == 1 ? safariApp : terminalApp
            },
            repeatPressGuardNanoseconds: 0
        )
        switchedStore.attachHostForTesting(host)
        let switchedPanelExp = expectation(description: "paste panel degrades on focus switch")
        switchedStore.paste(item: item) { outcome in
            XCTAssertEqual(outcome, .copiedManualPasteRequired(pasteId: 301))
            switchedPanelExp.fulfill()
        }
        await fulfillment(of: [switchedPanelExp], timeout: 2.0)
        XCTAssertEqual(switchedPanelSpy.commandVCount, 0)
        XCTAssertEqual(switchNotifications.activeToasts.count, 1)

        // 4. Global shortcut paste: focus switches from allowed Safari to disallowed Terminal
        // while waiting for shortcut modifiers to release -> skips keystroke & returns manual fallback.
        let globalSpy = RecordingPasteKeystrokeDispatcher()
        var activeGlobalTarget: FrontmostApplicationIdentity? = safariApp
        var globalSuppressCount = 0
        let globalSwitchedExp = expectation(description: "global shortcut paste degrades on focus switch")
        PasteActionController.executeGlobalShortcutPaste(
            kind: .plainText,
            host: host,
            pasteSpec: (keyCode: 9, flags: .maskCommand),
            permissionChecker: perAppChecker,
            keystrokeDispatcher: globalSpy,
            frontmostApplicationProvider: { activeGlobalTarget },
            waitForModifiersRelease: {
                await MainActor.run {
                    activeGlobalTarget = terminalApp
                }
            },
            onBeforeSendKeystroke: { globalSuppressCount += 1 },
            onComplete: { result in
                XCTAssertEqual(result, .copiedManualPasteRequired)
                globalSwitchedExp.fulfill()
            }
        )
        await fulfillment(of: [globalSwitchedExp], timeout: 2.0)
        XCTAssertEqual(globalSpy.commandVCount, 0)
        XCTAssertEqual(globalSuppressCount, 0)

        // 5. Global shortcut paste: stays on allowed Safari -> dispatches synthetic paste.
        activeGlobalTarget = safariApp
        let globalAllowedExp = expectation(description: "global shortcut paste succeeds when focus stays")
        PasteActionController.executeGlobalShortcutPaste(
            kind: .plainText,
            host: host,
            pasteSpec: (keyCode: 9, flags: .maskCommand),
            permissionChecker: perAppChecker,
            keystrokeDispatcher: globalSpy,
            frontmostApplicationProvider: { activeGlobalTarget },
            waitForModifiersRelease: {},
            onBeforeSendKeystroke: { globalSuppressCount += 1 },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically)
                globalAllowedExp.fulfill()
            }
        )
        await fulfillment(of: [globalAllowedExp], timeout: 2.0)
        XCTAssertEqual(globalSpy.commandVCount, 1)
        XCTAssertEqual(globalSuppressCount, 1)

        // 6. PasteActionController: enforces targetBundleIdentifier for allowed vs disallowed/nil targets.
        let controllerSpy = RecordingPasteKeystrokeDispatcher()
        let controller = PasteActionController(
            permissionChecker: perAppChecker,
            keystrokeDispatcher: controllerSpy,
            focusRestoreDelay: .zero,
            focusPollInterval: .milliseconds(1),
            focusRestoreTimeout: .milliseconds(50),
            waitForModifiersRelease: {}
        )

        let allowedControllerExp = expectation(description: "controller auto-pastes into allowed app")
        controller.performPaste(
            pasteId: 301,
            mode: .default,
            host: host,
            onBeforeFocusRestore: {},
            restoreFocus: { true },
            isTargetFrontmost: { true },
            onComplete: { result in
                XCTAssertEqual(result, .pastedAutomatically(pasteId: 301))
                allowedControllerExp.fulfill()
            },
            targetBundleIdentifier: "com.apple.Safari"
        )
        await fulfillment(of: [allowedControllerExp], timeout: 2.0)
        XCTAssertEqual(controllerSpy.commandVCount, 1)

        for disallowedTarget in ["com.apple.Terminal", nil] as [String?] {
            let deniedControllerExp = expectation(description: "controller degrades for \(disallowedTarget ?? "nil")")
            controller.performPaste(
                pasteId: 301,
                mode: .default,
                host: host,
                onBeforeFocusRestore: {},
                restoreFocus: { true },
                isTargetFrontmost: { true },
                onComplete: { result in
                    XCTAssertEqual(result, .copiedManualPasteRequired(pasteId: 301))
                    deniedControllerExp.fulfill()
                },
                targetBundleIdentifier: disallowedTarget
            )
            await fulfillment(of: [deniedControllerExp], timeout: 2.0)
        }
        XCTAssertEqual(controllerSpy.commandVCount, 1)
    }

    @MainActor
    func testPastePanelStorePaginationAppendsAndDeduplicates() async {
        let localeStore = LocaleStore(initialLocale: "en")
        let item1 = makeCard(id: 1, kind: .text, preview: "One")
        let item2 = makeCard(id: 2, kind: .text, preview: "Two")
        let item3 = makeCard(id: 3, kind: .text, preview: "Three")
        let cursor1 = HistoryCursor(createdAtMs: 1_000, id: 2)
        let host = PastePanelProbeHost(
            nextPage: HistorySnapshot(
                revision: 1,
                queryGeneration: 1,
                items: [item2, item3], // item2 intentionally overlaps to verify deduplication
                nextCursor: nil,
                hasMore: false
            )
        )
        let store = PastePanelStore(localeStore: localeStore, pageSize: 2, repeatPressGuardNanoseconds: 0)
        store.attachHostForTesting(host)
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 1, queryGeneration: 1, items: [item1, item2], nextCursor: cursor1, hasMore: true)
        )
        XCTAssertTrue(store.hasMore)
        XCTAssertEqual(store.items.map(\.id), [1, 2])

        store.loadMore()
        try? await Task.sleep(nanoseconds: 100_000_000)

        XCTAssertEqual(store.items.map(\.id), [1, 2, 3])
        XCTAssertFalse(store.hasMore)
    }

    @MainActor
    func testPastePanelStoreFirstPaginationRetriesWithRefreshedCursorOnConcurrentLiveUpdate() async {
        let localeStore = LocaleStore(initialLocale: "en")
        let item4 = makeCard(id: 4, kind: .text, preview: "Four")
        let item3 = makeCard(id: 3, kind: .text, preview: "Three")
        let item2 = makeCard(id: 2, kind: .text, preview: "Two")
        let item1 = makeCard(id: 1, kind: .text, preview: "One")
        let cursor2 = HistoryCursor(createdAtMs: item2.createdAtMs, id: item2.id)
        let cursor3 = HistoryCursor(createdAtMs: item3.createdAtMs, id: item3.id)

        let staleQueryStarted = DispatchSemaphore(value: 0)
        let releaseStaleQuery = DispatchSemaphore(value: 0)
        let refreshedQueryDone = expectation(description: "refreshed pagination completes")

        let host = PastePanelProbeHost(onQueryPage: { query in
            if query.after == cursor2 {
                staleQueryStarted.signal()
                _ = releaseStaleQuery.wait(timeout: .now() + 2.0)
                return HistorySnapshot(
                    revision: 1,
                    queryGeneration: query.generation,
                    items: [item1],
                    nextCursor: nil,
                    hasMore: false
                )
            }
            if query.after == cursor3 {
                defer { refreshedQueryDone.fulfill() }
                return HistorySnapshot(
                    revision: 2,
                    queryGeneration: query.generation,
                    items: [item2, item1],
                    nextCursor: nil,
                    hasMore: false
                )
            }
            return HistorySnapshot(
                revision: 2,
                queryGeneration: query.generation,
                items: [],
                nextCursor: nil,
                hasMore: false
            )
        })

        let store = PastePanelStore(localeStore: localeStore, pageSize: 2, repeatPressGuardNanoseconds: 0)
        store.attachHostForTesting(host)
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 1, queryGeneration: 1, items: [item3, item2], nextCursor: cursor2, hasMore: true)
        )

        // Start page-2 query against cursor2, wait until it is in flight.
        store.loadMore()
        XCTAssertEqual(staleQueryStarted.wait(timeout: .now() + 2.0), .success)

        // Live refresh pushes item2 off page 1 while the old page-2 query is still in flight.
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 2, queryGeneration: 1, items: [item4, item3], nextCursor: cursor3, hasMore: true)
        )

        // Release the stale query; its `[item1]` response must be discarded while the retried
        // cursor3 query fills `[item2, item1]`, leaving no gap.
        releaseStaleQuery.signal()
        await fulfillment(of: [refreshedQueryDone], timeout: 2.0)
        try? await Task.sleep(nanoseconds: 100_000_000)

        XCTAssertEqual(store.items.map(\.id), [4, 3, 2, 1])
        XCTAssertFalse(store.hasMore)
    }

    @MainActor
    func testPastePanelStoreDefersLoadMoreUntilTailRefreshSettles() async {
        let localeStore = LocaleStore(initialLocale: "en")
        let item5 = makeCard(id: 5, kind: .text, preview: "Five")
        let item4 = makeCard(id: 4, kind: .text, preview: "Four")
        let item3 = makeCard(id: 3, kind: .text, preview: "Three")
        let item2 = makeCard(id: 2, kind: .text, preview: "Two")
        let item1 = makeCard(id: 1, kind: .text, preview: "One")
        let cursor3 = HistoryCursor(createdAtMs: item3.createdAtMs, id: item3.id)
        let cursor4 = HistoryCursor(createdAtMs: item4.createdAtMs, id: item4.id)
        let cursor2 = HistoryCursor(createdAtMs: item2.createdAtMs, id: item2.id)

        let tailRefreshStarted = DispatchSemaphore(value: 0)
        let releaseTailRefresh = DispatchSemaphore(value: 0)
        let deferredPageLoaded = expectation(description: "deferred loadMore completes after tail refresh")

        let host = PastePanelProbeHost(onQueryPage: { query in
            if query.after == cursor3 {
                return HistorySnapshot(
                    revision: 1,
                    queryGeneration: query.generation,
                    items: [item2],
                    nextCursor: cursor2,
                    hasMore: true
                )
            }
            if query.after == cursor4 {
                tailRefreshStarted.signal()
                _ = releaseTailRefresh.wait(timeout: .now() + 2.0)
                return HistorySnapshot(
                    revision: 2,
                    queryGeneration: query.generation,
                    items: [item3, item2],
                    nextCursor: cursor2,
                    hasMore: true
                )
            }
            if query.after == cursor2 {
                defer { deferredPageLoaded.fulfill() }
                return HistorySnapshot(
                    revision: 2,
                    queryGeneration: query.generation,
                    items: [item1],
                    nextCursor: nil,
                    hasMore: false
                )
            }
            return HistorySnapshot(revision: 2, queryGeneration: query.generation, items: [], nextCursor: nil, hasMore: false)
        })

        let store = PastePanelStore(localeStore: localeStore, pageSize: 2, repeatPressGuardNanoseconds: 0)
        store.attachHostForTesting(host)
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 1, queryGeneration: 1, items: [item4, item3], nextCursor: cursor3, hasMore: true)
        )

        // Load page 2 (`item2`) so extraPageItems is non-empty.
        store.loadMore()
        try? await Task.sleep(nanoseconds: 100_000_000)
        XCTAssertEqual(store.items.map(\.id), [4, 3, 2])

        // Live refresh arrives and triggers tail refresh starting at cursor4.
        store.applySnapshotForTesting(
            HistorySnapshot(revision: 2, queryGeneration: 1, items: [item5, item4], nextCursor: cursor4, hasMore: true)
        )
        XCTAssertEqual(tailRefreshStarted.wait(timeout: .now() + 2.0), .success)

        // User scrolls to bottom while tail refresh is in flight; loadMore must defer until reconciled.
        store.loadMore()
        releaseTailRefresh.signal()

        await fulfillment(of: [deferredPageLoaded], timeout: 2.0)
        try? await Task.sleep(nanoseconds: 100_000_000)

        XCTAssertEqual(store.items.map(\.id), [5, 4, 3, 2, 1])
        XCTAssertFalse(store.hasMore)
    }

    @MainActor
    func testPastePanelStoreLiveCapturesKeepLoadedWindowBounded() async {
        let localeStore = LocaleStore(initialLocale: "en")
        let pageSize = 5
        // Seed 20 items (ids 20 down to 1), newest first.
        let lock = NSLock()
        var allItems = (1...20).reversed().map { id in
            makeCard(id: Int64(id), kind: .text, preview: "Item \(id)")
        }
        var pageQueryCount = 0

        let host = PastePanelProbeHost(onQueryPage: { query in
            lock.lock()
            pageQueryCount += 1
            let snapshotItems = allItems
            lock.unlock()

            let filtered: [PasteCardViewModel]
            if let after = query.after {
                filtered = snapshotItems.filter { item in
                    item.createdAtMs < after.createdAtMs
                        || (item.createdAtMs == after.createdAtMs && item.id < after.id)
                }
            } else {
                filtered = snapshotItems
            }

            let limit = Int(query.limit)
            let page = Array(filtered.prefix(limit))
            let hasMore = filtered.count > page.count
            let nextCursor = hasMore ? page.last.map { HistoryCursor(createdAtMs: $0.createdAtMs, id: $0.id) } : nil
            return HistorySnapshot(
                revision: 1,
                queryGeneration: query.generation,
                items: page,
                nextCursor: nextCursor,
                hasMore: hasMore
            )
        })

        let store = PastePanelStore(
            localeStore: localeStore,
            pageSize: UInt32(pageSize),
            repeatPressGuardNanoseconds: 0
        )
        store.attachHostForTesting(host)

        func makeFirstPageSnapshot(revision: UInt64) -> HistorySnapshot {
            let current = lock.withLock { allItems }
            let first = Array(current.prefix(pageSize))
            let hasMore = current.count > first.count
            let cursor = hasMore ? first.last.map { HistoryCursor(createdAtMs: $0.createdAtMs, id: $0.id) } : nil
            return HistorySnapshot(
                revision: revision,
                queryGeneration: 1,
                items: first,
                nextCursor: cursor,
                hasMore: hasMore
            )
        }

        store.applySnapshotForTesting(makeFirstPageSnapshot(revision: 1))
        XCTAssertEqual(store.items.count, pageSize)

        // User scrolls once to load page 2 -> window size is now 10 (`pageSize * 2`).
        store.loadMore()
        try? await Task.sleep(nanoseconds: 80_000_000)
        XCTAssertEqual(store.items.count, pageSize * 2)
        XCTAssertEqual(store.items.map(\.id), Array((11...20).reversed()).map(Int64.init))

        // Reset counter and inject 15 live single-item captures without any further scrolling.
        lock.withLock {
            pageQueryCount = 0
        }

        for offset in 1...15 {
            let newId = Int64(20 + offset)
            let newItem = makeCard(id: newId, kind: .text, preview: "Item \(newId)")
            lock.withLock {
                allItems.insert(newItem, at: 0)
            }

            store.applySnapshotForTesting(makeFirstPageSnapshot(revision: UInt64(1 + offset)))
            try? await Task.sleep(nanoseconds: 25_000_000)
        }

        // Window must remain strictly bounded at 10 items (ids 35..26), with exactly 1 tail query
        // per refresh rather than growing linearly with each capture.
        XCTAssertEqual(store.items.count, pageSize * 2)
        XCTAssertEqual(store.items.map(\.id), Array((26...35).reversed()).map(Int64.init))
        XCTAssertTrue(store.hasMore)

        let queriesFor15Refreshes = lock.withLock { pageQueryCount }
        XCTAssertEqual(queriesFor15Refreshes, 15)

        // Explicit `loadMore()` still seamlessly fetches the next contiguous page (ids 25..21).
        store.loadMore()
        try? await Task.sleep(nanoseconds: 80_000_000)
        XCTAssertEqual(store.items.map(\.id), Array((21...35).reversed()).map(Int64.init))
    }

    // MARK: - Context Menu & Tray Menu Parity

    @MainActor
    func testFloatingButtonContextMenuMatchesKotlinOrderAndLocalizes() {
        XCTAssertEqual(
            PastePanelButtonMenuEntry.orderedEntries,
            [
                .showMain,
                .settings,
                .shortcutKeys,
                .separator,
                .hidePastePanelButton,
                .separator,
                .quit,
            ]
        )

        let localeStore = LocaleStore(initialLocale: "en")
        for entry in PastePanelButtonMenuEntry.orderedEntries {
            if let key = entry.localizationKey {
                let translated = localeStore.t(key)
                XCTAssertFalse(translated.isEmpty)
                XCTAssertNotEqual(translated, key, "Missing localization for \(key)")
            }
        }
    }

    @MainActor
    func testMacOSTrayMenuMatchesKotlinOrderRoutesAndLocalizes() {
        XCTAssertEqual(
            TrayMenuEntry.macOSOrderedEntries,
            [
                .devices,
                .settings,
                .extension,
                .shortcutKeys,
                .about,
                .checkForUpdates,
                .faq,
                .separator,
                .quit,
            ]
        )

        XCTAssertEqual(TrayMenuEntry.devices.mainWindowRoute, .devices)
        XCTAssertEqual(TrayMenuEntry.settings.mainWindowRoute, .settings)
        XCTAssertEqual(TrayMenuEntry.extension.mainWindowRoute, .extension)
        XCTAssertEqual(TrayMenuEntry.shortcutKeys.mainWindowRoute, .shortcutKeys)
        XCTAssertEqual(TrayMenuEntry.about.mainWindowRoute, .about)
        XCTAssertNil(TrayMenuEntry.checkForUpdates.mainWindowRoute)
        XCTAssertNil(TrayMenuEntry.faq.mainWindowRoute)
        XCTAssertNil(TrayMenuEntry.quit.mainWindowRoute)

        let localeStore = LocaleStore(initialLocale: "zh")
        for entry in TrayMenuEntry.macOSOrderedEntries {
            if let key = entry.localizationKey {
                let translated = localeStore.t(key)
                XCTAssertFalse(translated.isEmpty)
                XCTAssertNotEqual(translated, key, "Missing localization for \(key)")
            }
        }
    }

    func testCrossPasteWebURLBuilderResolvesLocalePaths() {
        XCTAssertEqual(
            CrossPasteWebURLBuilder.faqURL(localeCode: "zh")?.absoluteString,
            "https://crosspaste.com/FAQ"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.faqURL(localeCode: "en")?.absoluteString,
            "https://crosspaste.com/en/FAQ"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.faqURL(localeCode: "ja")?.absoluteString,
            "https://crosspaste.com/ja/FAQ"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.faqURL(localeCode: "es")?.absoluteString,
            "https://crosspaste.com/es/FAQ"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.faqURL(localeCode: "zh-Hant")?.absoluteString,
            "https://crosspaste.com/en/FAQ"
        )
        XCTAssertEqual(
            CrossPasteWebURLBuilder.faqURL(localeCode: "fa")?.absoluteString,
            "https://crosspaste.com/en/FAQ"
        )
    }

    @MainActor
    func testFullscreenSuppressionIgnoredWhileDisabledAndTracksStateWhenEnabled() {
        let controller = PastePanelWindowController(
            lifecycle: AppLifecycleController(),
            localeStore: LocaleStore(initialLocale: "en"),
            notificationStore: NotificationStore(),
            fullscreenPollIntervalNanoseconds: 0,
            fullscreenProbe: { _, _ in false }
        )
        defer { controller.shutdown() }

        // While disabled, suppression updates must not poison state for future enables.
        controller.setSuppressedForFullscreen(true)
        XCTAssertFalse(controller.isSuppressedForFullscreen)

        controller.applySettings(
            showButton: true,
            buttonSize: .normal,
            themeMode: .system,
            fontURI: ""
        )
        XCTAssertFalse(controller.isSuppressedForFullscreen)
        XCTAssertEqual(controller.buttonFrame.size, NSSize(width: 48, height: 48))

        controller.setSuppressedForFullscreen(true)
        XCTAssertTrue(controller.isSuppressedForFullscreen)
        XCTAssertFalse(controller.isButtonVisible)

        controller.setSuppressedForFullscreen(false)
        XCTAssertFalse(controller.isSuppressedForFullscreen)

        // Resizing while enabled anchors top-left corner and updates size to 36×36.
        let beforeTopY = controller.buttonFrame.maxY
        let beforeMinX = controller.buttonFrame.minX
        controller.applySettings(
            showButton: true,
            buttonSize: .small,
            themeMode: .dark,
            fontURI: ""
        )
        XCTAssertEqual(controller.buttonFrame.size, NSSize(width: 36, height: 36))
        XCTAssertEqual(controller.buttonFrame.minX, beforeMinX, accuracy: 0.5)
        XCTAssertEqual(controller.buttonFrame.maxY, beforeTopY, accuracy: 0.5)

        // Disabling resets suppression cleanly.
        controller.setSuppressedForFullscreen(true)
        controller.applySettings(
            showButton: false,
            buttonSize: .small,
            themeMode: .dark,
            fontURI: ""
        )
        XCTAssertFalse(controller.isSuppressedForFullscreen)
        XCTAssertFalse(controller.isButtonVisible)
    }

    // MARK: - Helpers

    private func makeCard(
        id: Int64,
        kind: PasteKind,
        preview: String,
        title: String? = nil,
        isLoading: Bool = false
    ) -> PasteCardViewModel {
        PasteCardViewModel(
            id: id,
            createdAtMs: 1_700_000_000_000 + id,
            kind: kind,
            preview: preview,
            title: title,
            sourceApp: nil,
            sourceIconPath: nil,
            thumbnailPath: nil,
            colorArgb: nil,
            fileCount: nil,
            charCount: UInt32(preview.count),
            urlTitle: nil,
            urlRaw: nil,
            primaryFileName: nil,
            primaryFilePath: nil,
            externalFolderName: nil,
            isRefFiles: false,
            imageWidth: nil,
            imageHeight: nil,
            richBackgroundArgb: nil,
            richPreviewHtml: nil,
            richPreviewRtf: nil,
            sizeBytes: Int64(preview.utf8.count),
            favorite: false,
            isRemote: false,
            isLoading: isLoading
        )
    }
}

private struct StaticAccessibilityChecker: AccessibilityPermissionChecking {
    let trusted: Bool
    func isAccessibilityTrusted() -> Bool { trusted }
}

private struct PerTargetAccessibilityChecker: AccessibilityPermissionChecking {
    let allowedBundleIds: Set<String>
    func isAccessibilityTrusted() -> Bool { !allowedBundleIds.isEmpty }
    func isAccessibilityTrusted(forTargetBundleIdentifier bundleIdentifier: String?) -> Bool {
        guard let bundleIdentifier else { return false }
        return allowedBundleIds.contains(bundleIdentifier)
    }
    func accessibilityTrustScope() -> AccessibilityTrustScope {
        allowedBundleIds.isEmpty ? .denied : .selectedApplications
    }
}

private final class RecordingPasteKeystrokeDispatcher: PasteKeystrokeDispatching, @unchecked Sendable {
    private let lock = NSLock()
    private var _count = 0
    private var _specs: [(CGKeyCode, CGEventFlags)] = []

    var commandVCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _count
    }

    var specs: [(CGKeyCode, CGEventFlags)] {
        lock.lock()
        defer { lock.unlock() }
        return _specs
    }

    func sendCommandV() {
        lock.lock()
        _count += 1
        lock.unlock()
    }

    func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags) {
        lock.lock()
        _specs.append((keyCode, flags))
        lock.unlock()
        sendCommandV()
    }
}

final class PastePanelProbeHost: AppHostProtocol, @unchecked Sendable {
    private let lock = NSLock()
    private var _pastedIds: [Int64] = []
    private var _releaseIdleMemoryCount: Int = 0
    private let nextPage: HistorySnapshot?
    private let onQueryPage: (@Sendable (HistoryQuery) -> HistorySnapshot)?
    private let shortcutPasteOutcome: PasteWriteOutcome?

    init(
        nextPage: HistorySnapshot? = nil,
        onQueryPage: (@Sendable (HistoryQuery) -> HistorySnapshot)? = nil,
        shortcutPasteOutcome: PasteWriteOutcome? = nil
    ) {
        self.nextPage = nextPage
        self.onQueryPage = onQueryPage
        self.shortcutPasteOutcome = shortcutPasteOutcome
    }

    var pastedIds: [Int64] {
        lock.lock()
        defer { lock.unlock() }
        return _pastedIds
    }

    var releaseIdleMemoryCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return _releaseIdleMemoryCount
    }

    func releaseIdleMemory() {
        lock.lock()
        _releaseIdleMemoryCount += 1
        lock.unlock()
    }

    func pasteSelected(pasteId: Int64, mode: PasteWriteMode) throws -> PasteWriteOutcome {
        lock.lock()
        _pastedIds.append(pasteId)
        lock.unlock()
        return PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }

    func queryHistoryPage(query: HistoryQuery) throws -> HistorySnapshot {
        if let onQueryPage {
            return onQueryPage(query)
        }
        return nextPage ?? HistorySnapshot(
            revision: 1,
            queryGeneration: query.generation,
            items: [],
            nextCursor: nil,
            hasMore: false
        )
    }

    func addDeviceManually(ip: String, port: UInt16) throws -> AddDeviceOutcome {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func appInstanceId() -> String { "probe" }
    func appVersion() -> String { "3.0.0" }
    func isFirstLaunch() -> Bool { false }
    func blockNearbyDevice(appInstanceId: String) throws {}
    func cancelCut(pasteId: Int64) throws {}
    func copyPaste(pasteId: Int64, mode: PasteWriteMode, updateCreateTime: Bool) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func createTag(name: String, color: Int64) throws -> PasteTagViewModel {
        PasteTagViewModel(id: 1, name: name, color: color, sortOrder: 1)
    }
    func currentDevices() throws -> DevicesSnapshot { DevicesStore.defaultSnapshot() }
    func currentLocale() -> LocaleSnapshot {
        LocaleSnapshot(
            locale: "en",
            legacyCode: "en",
            displayName: "English",
            layoutDirection: .leftToRight,
            revision: 1
        )
    }
    func currentSettings() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func cutPaste(pasteId: Int64, undoDelayMs: Int64) throws -> PasteWriteOutcome {
        PasteWriteOutcome(pasteId: pasteId, writtenToClipboard: true, readyToPaste: true)
    }
    func deletePaste(pasteId: Int64) throws {}
    func deleteTag(tagId: Int64) throws {}
    func distinctPasteSources() throws -> [String] { [] }
    func formatRelativeTimes(timestampsMs: [Int64]) -> [RelativeTime] { [] }
    func getPasteDetail(pasteId: Int64) throws -> PasteDetailViewModel {
        throw CrossPasteError.PasteNotFound(pasteId: pasteId)
    }
    func getPasteTags(pasteId: Int64) throws -> [Int64] { [] }
    func ignoreVerifyDevice(appInstanceId: String) throws {}
    func isRunning() -> Bool { true }
    func listConnectedDevices() throws -> [ConnectedDeviceViewModel] { [] }
    func listTags() throws -> [PasteTagViewModel] { [] }
    func loadPasteForEdit(pasteId: Int64) throws -> PasteEditSession {
        throw CrossPasteError.PasteNotFound(pasteId: pasteId)
    }
    func pairNearbyDevice(appInstanceId: String) throws {}
    func pairingQrStart() throws {}
    func pairingQrStop() throws {}
    func pairingV3Cancel(sessionId: String) throws -> Bool { false }
    func pairingV3CloseAcceptanceWindow() throws {}
    func pairingV3Dismiss(sessionId: String) throws -> Bool { false }
    func pairingV3OpenAcceptanceWindow() throws {}
    func pairingV3Recover(sessionId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func pairingV3Reject(sessionId: String) throws -> Bool { false }
    func pairingV3RenewAcceptanceWindow() throws {}
    func pairingV3Restart(sessionId: String, peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func pairingV3Start(peerAppInstanceId: String) throws -> PairingV3UiResult {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func pairingV3SubmitPin(sessionId: String, pin: String) throws -> PairingV3UiResult {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func refreshAllDevices() throws {}
    func refreshDevice(appInstanceId: String) throws {}
    func refreshNearbyDevices() throws {}
    func removeDevice(appInstanceId: String) throws {}
    func renameTag(tagId: Int64, name: String) throws {}
    func reorderTags(orderedIds: [Int64]) throws {}
    func resolveSourceIconPath(source: String) throws -> String? { nil }
    func searchWindowHeight() -> UInt32 { 332 }
    func sendNotification(title: String, message: String?, messageType: NotificationMessageType, durationMs: UInt64?) throws {}
    func setLocale(locale: String) throws -> LocaleSnapshot { currentLocale() }
    func checkStorageMigrationPath(path: String) throws -> String? { nil }
    func clearUntaggedPastes() throws -> UInt64 { 0 }
    func exportPastes(request: ExportRequest, listener: TransferProgressListener?) throws -> ExportResult { .empty }
    func getStorageStatistics(taggedOnly: Bool) throws -> StorageStatisticsViewModel {
        StorageStatisticsViewModel(
            pasteCount: 0, pasteSizeBytes: 0, pasteSizeFormatted: "0 B",
            textCount: 0, textSizeBytes: 0, textSizeFormatted: "0 B",
            colorCount: 0, colorSizeBytes: 0, colorSizeFormatted: "0 B",
            urlCount: 0, urlSizeBytes: 0, urlSizeFormatted: "0 B",
            htmlCount: 0, htmlSizeBytes: 0, htmlSizeFormatted: "0 B",
            rtfCount: 0, rtfSizeBytes: 0, rtfSizeFormatted: "0 B",
            imageCount: 0, imageSizeBytes: 0, imageSizeFormatted: "0 B",
            fileCount: 0, fileSizeBytes: 0, fileSizeFormatted: "0 B"
        )
    }
    func importPastes(archivePath: String, listener: TransferProgressListener?) throws -> ImportResult {
        .completed(successCount: 0, totalCount: 0)
    }
    func migrateStorageAndShutdown(targetPath: String) throws {}
    func validateLargeFileDestination(path: String) throws -> String? { nil }
    func shutdown() {}
    func subscribeDevices(listener: DevicesListener) throws -> DevicesSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func subscribeHistory(initialQuery: HistoryQuery, listener: HistoryListener) throws -> SubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func subscribeLocale(listener: LocaleListener) throws -> LocaleSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func subscribeNotifications(listener: NotificationListener) throws -> NotificationSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func loadSavedNotifications() throws -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func currentSavedNotifications() -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 1, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func saveNotification(titleKey: String, messageKey: String?, messageType: NotificationMessageType, onceKey: String?, messageArgs: [String]) throws -> Bool { false }
    func clearSavedNotifications() throws -> NotificationCenterSnapshot {
        NotificationCenterSnapshot(revision: 2, loaded: true, entries: [], hasSavedNotifications: false)
    }
    func subscribeSavedNotifications(listener: NotificationCenterListener) throws -> NotificationCenterSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func seedChangelogVersionIfNeeded() throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func loadChangelogEntries() -> [ChangelogEntry] { [] }
    func pluginsDirectory() throws -> String { "/tmp/plugins" }
    func currentPlugins() throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func reloadPlugins() throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 2, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func setPluginEnabled(directoryPath: String, enabled: Bool, approval: PluginEnableApproval?) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 3, pluginsDirectory: "/tmp/plugins", plugins: [])
    }
    func subscribePlugins(listener: PluginsListener) throws -> PluginsSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func runPluginOnPaste(directoryPath: String, pasteId: Int64, actionId: String?) throws -> PluginRunResult {
        PluginRunResult(openedUrl: nil)
    }
    func openServicePluginSettings(directoryPath: String) throws {}
    func restartServicePlugin(directoryPath: String) throws -> PluginListSnapshot {
        PluginListSnapshot(revision: 1, pluginsDirectory: "", plugins: [])
    }
    func consumeDroppedContent(payload: DroppedPastePayload) throws -> Int64? { nil }
    func subscribeSettings(listener: SettingsListener) throws -> SettingsSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func currentNetworkInterfaces() throws -> NetworkInterfacesSnapshot {
        NetworkInterfacesSnapshot(revision: 1, interfaces: [])
    }
    func subscribeNetworkInterfaces(listener: NetworkInterfacesListener) throws -> NetworkInterfacesSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func currentSyncProgress() throws -> SyncProgressSnapshot {
        SyncProgressSnapshot(revision: 1, items: [])
    }
    func subscribeSyncProgress(listener: SyncProgressListener) throws -> SyncProgressSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func notifyNetworkChanged() throws {}
    func notifySystemWake() throws {}
    func supportedLocales() -> [LocaleInfo] { [] }
    func syncPasteToDevice(pasteId: Int64, targetAppInstanceId: String) throws {}
    func syncStatus() -> SyncStatus { .running(port: 12345) }
    func toVerifyDevice(appInstanceId: String) throws {}
    func togglePasteTag(pasteId: Int64, tagId: Int64) throws -> [Int64] { [] }
    func translate(key: String, args: [TextArg]) -> String { key }
    func unblockDevice(appInstanceId: String) throws -> Bool { false }
    func updateDeviceAllowReceive(appInstanceId: String, allowReceive: Bool) throws {}
    func updateDeviceAllowSend(appInstanceId: String, allowSend: Bool) throws {}
    func updateDeviceNoteName(appInstanceId: String, noteName: String) throws {}
    func updatePasteRichTextContent(pasteId: Int64, document: RichTextDocument, originalContentHash: String) throws -> PasteEditOutcome {
        .updated
    }
    func updatePasteColor(pasteId: Int64, newColorArgb: Int32, originalColorArgb: Int32) throws -> PasteEditOutcome {
        .updated
    }
    func prepareRtfTempFile(pasteId: Int64) throws -> String {
        ""
    }
    func recordExtractedText(text: String) throws -> PasteWriteOutcome? {
        nil
    }
    func updatePasteTextContent(pasteId: Int64, text: String, originalContentHash: String) throws -> PasteEditOutcome {
        .updated
    }
    func updatePasteTitle(pasteId: Int64, title: String) throws {}
    func updateSettings(patch: SettingsPatch) throws -> SettingsSnapshot { SettingsStore.defaultSnapshot() }
    func updateTagColor(tagId: Int64, color: Int64) throws {}
    func shortcutKeyCatalog() -> [ShortcutKeyViewModel] { CrossPasteFFI.shortcutKeyCatalog() }
    func currentShortcuts() throws -> ShortcutsSnapshot { CrossPasteFFI.defaultShortcutsSnapshot() }
    func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) throws -> ShortcutUpdateResult {
        .updated(snapshot: CrossPasteFFI.defaultShortcutsSnapshot())
    }
    func subscribeShortcuts(listener: ShortcutsListener) throws -> ShortcutsSubscriptionHandle {
        throw NSError(domain: "PastePanelProbeHost", code: 0)
    }
    func prepareShortcutPaste(kind: ShortcutPasteKind) throws -> PasteWriteOutcome? {
        shortcutPasteOutcome
    }
}
