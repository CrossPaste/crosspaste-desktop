import AppKit
import CrossPasteCore
import CrossPasteFFI
import Foundation
import SwiftUI
import XCTest

final class SearchWindowAndPanelTests: XCTestCase {
    func testIMECommandRouterProtectsActiveComposition() {
        let commands: [Selector] = [
            #selector(NSResponder.moveUp(_:)),
            #selector(NSResponder.moveDown(_:)),
            #selector(NSResponder.insertNewline(_:)),
            #selector(NSResponder.cancelOperation(_:)),
        ]
        for selector in commands {
            XCTAssertNil(
                IMECommandRouter.route(selector: selector, hasMarkedText: true, shiftPressed: false),
                "Active IME composition must not be intercepted for \(selector)"
            )
        }

        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.moveUp(_:)), hasMarkedText: false, shiftPressed: false),
            .moveUp
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.moveDown(_:)), hasMarkedText: false, shiftPressed: false),
            .moveDown
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.insertNewline(_:)), hasMarkedText: false, shiftPressed: false),
            .submit(primaryOnly: false)
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.insertNewline(_:)), hasMarkedText: false, shiftPressed: true),
            .submit(primaryOnly: true)
        )
        XCTAssertEqual(
            IMECommandRouter.route(selector: #selector(NSResponder.cancelOperation(_:)), hasMarkedText: false, shiftPressed: false),
            .cancel
        )
    }

    @MainActor
    func testCrossPastePanelUsesNonActivatingStyleAndCanBecomeKey() {
        let panel = CrossPastePanel(contentRect: NSRect(x: 0, y: 0, width: 480, height: 540))
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        XCTAssertTrue(panel.canBecomeKey)
        XCTAssertFalse(panel.canBecomeMain)
        XCTAssertTrue(panel.isFloatingPanel)
        XCTAssertFalse(panel.hidesOnDeactivate)
        let popUpMenuLevel = Int(CGWindowLevelForKey(.popUpMenuWindow))
        let dockLevel = Int(CGWindowLevelForKey(.dockWindow))
        XCTAssertEqual(panel.level.rawValue, popUpMenuLevel)
        XCTAssertGreaterThan(panel.level.rawValue, dockLevel)
    }

    func testSearchWindowMetricsMatchKotlinDesktopAppSizeOneToOne() {
        let defaults = SearchWindowMetrics()
        XCTAssertEqual(defaults.windowHeight, 332)
        XCTAssertEqual(defaults.cardSize, 252)
        XCTAssertEqual(defaults.cardTitleHeight, 60, accuracy: 0.01)
        XCTAssertEqual(defaults.cardContentHeight, 192, accuracy: 0.01)

        // Clamping matches Kotlin MIN_SEARCH_WINDOW_HEIGHT (250) and MAX_SEARCH_WINDOW_HEIGHT (420).
        XCTAssertEqual(SearchWindowMetrics(searchWindowHeight: 100).windowHeight, 250)
        XCTAssertEqual(SearchWindowMetrics(searchWindowHeight: 999).windowHeight, 420)

        // Bottom-docked full-width frame on a 1920x1080 secondary display offset at (1440, 0).
        let frame = SearchWindowMetrics.bottomDockedFrame(
            screenFrame: NSRect(x: 1440, y: 0, width: 1920, height: 1080),
            searchWindowHeight: 332
        )
        XCTAssertEqual(frame, NSRect(x: 1440, y: 0, width: 1920, height: 332))
    }

    func testSearchWindowMetricsScaleCardTitleAndTimeTypographyProportionally() {
        let defaults = SearchWindowMetrics()
        XCTAssertEqual(defaults.cardTitleFontSize, 15, accuracy: 0.01)
        XCTAssertEqual(defaults.cardTimeFontSize, 12, accuracy: 0.01)
        XCTAssertEqual(defaults.cardTitleSpacing, 2, accuracy: 0.01)
        XCTAssertEqual(defaults.cardTitleEditorHeight, 21, accuracy: 0.01)

        for height in [SearchWindowMetrics.minHeight, 290, SearchWindowMetrics.defaultHeight, 380, SearchWindowMetrics.maxHeight] {
            let m = SearchWindowMetrics(searchWindowHeight: height)
            let expectedScale = m.cardTitleHeight / SearchWindowMetrics.defaultCardTitleHeight
            XCTAssertEqual(m.cardTitleFontSize, 15 * expectedScale, accuracy: 0.01)
            XCTAssertEqual(m.cardTimeFontSize, 12 * expectedScale, accuracy: 0.01)
            XCTAssertEqual(m.cardTitleSpacing, 2 * expectedScale, accuracy: 0.01)
            XCTAssertGreaterThan(m.cardTitleEditorHeight, m.cardTitleFontSize)
            XCTAssertLessThan(m.cardTitleEditorHeight + m.cardTimeFontSize, m.cardTitleHeight)
        }

        let tall = SearchWindowMetrics(searchWindowHeight: SearchWindowMetrics.maxHeight)
        XCTAssertEqual(tall.cardTitleFontSize, 15 * (340.0 / 252.0), accuracy: 0.01)
        XCTAssertEqual(tall.cardTimeFontSize, 12 * (340.0 / 252.0), accuracy: 0.01)
        XCTAssertGreaterThan(tall.cardTitleFontSize, defaults.cardTitleFontSize)
        XCTAssertGreaterThan(tall.cardTimeFontSize, defaults.cardTimeFontSize)
        XCTAssertGreaterThan(tall.cardTitleEditorHeight, defaults.cardTitleEditorHeight)
    }

    func testPanelKeyShortcutRouterProtectsTextEditingAndIgnoresCapsLock() {
        // Cmd+Backspace must not delete history while editing text in search field or popover.
        XCTAssertNil(PanelKeyShortcutRouter.route(
            modifierFlags: [.command],
            keyCode: 51,
            charactersIgnoringModifiers: "\u{7f}",
            isEditingText: true,
            hasMarkedText: false,
            hasAttachedSheet: false,
            isPanelKeyWindow: true
        ))
        XCTAssertEqual(
            PanelKeyShortcutRouter.route(
                modifierFlags: [.command],
                keyCode: 51,
                charactersIgnoringModifiers: "\u{7f}",
                isEditingText: false,
                hasMarkedText: false,
                hasAttachedSheet: false,
                isPanelKeyWindow: true
            ),
            .deleteSelected
        )

        // Caps Lock must not break Ctrl+1..9 or Top-9 badge visibility.
        XCTAssertTrue(PanelKeyShortcutRouter.shouldShowTop9Badges(modifierFlags: [.control, .capsLock]))
        XCTAssertEqual(
            PanelKeyShortcutRouter.route(
                modifierFlags: [.control, .capsLock],
                keyCode: 18,
                charactersIgnoringModifiers: "1",
                isEditingText: true,
                hasMarkedText: false,
                hasAttachedSheet: false,
                isPanelKeyWindow: true
            ),
            .quickPaste(index: 0)
        )

        // Sheet or active IME composition suppresses panel shortcuts.
        XCTAssertNil(PanelKeyShortcutRouter.route(
            modifierFlags: [.control],
            keyCode: 18,
            charactersIgnoringModifiers: "1",
            isEditingText: true,
            hasMarkedText: true,
            hasAttachedSheet: false,
            isPanelKeyWindow: true
        ))
        XCTAssertNil(PanelKeyShortcutRouter.route(
            modifierFlags: [.command],
            keyCode: 16,
            charactersIgnoringModifiers: "y",
            isEditingText: false,
            hasMarkedText: false,
            hasAttachedSheet: true,
            isPanelKeyWindow: true
        ))
    }

    @MainActor
    func testFloatingPanelControllerAppliesExactBottomDockedFrameAcrossHeights() {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController(hostFactory: { host })
        let store = HistoryStore(pageSize: 10)
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        let screen = NSRect(x: 0, y: 0, width: 1920, height: 1080)

        for height in [CGFloat(250), CGFloat(332), CGFloat(420)] {
            controller.applyBottomDockedFrame(screenFrame: screen, height: height)
            XCTAssertEqual(
                controller.panelFrame,
                NSRect(x: 0, y: 0, width: 1920, height: height)
            )
        }
    }

    func testSearchWindowKeyRouter5ZoneTabAndArrows() {
        // Forward Tab cycle: searchInput -> typeFilter -> tagBar -> settings -> pasteList -> searchInput
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusTypeFilter
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusTagBar
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusSettings
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .settings),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusPasteList
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .tab)
            ),
            .focusSearchInput
        )

        // Reverse Shift+Tab from settings enters tagBar at its right end ("+" chip).
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .settings),
                stroke: SearchKeyStroke(key: .tab, isShiftPressed: true)
            ),
            .focusTagBarEnd
        )

        // Right arrow in searchInput only leaves to typeFilter when caret is at end with no modifiers.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput, isSearchCaretAtEnd: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTypeFilter
        )
        XCTAssertNil(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput, isSearchCaretAtEnd: false),
                stroke: SearchKeyStroke(key: .right)
            )
        )

        // Type menu open routes up/down/enter and consumes unrelated keys.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isTypeMenuOpen: true),
                stroke: SearchKeyStroke(key: .down)
            ),
            .highlightNextType
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isTypeMenuOpen: true),
                stroke: SearchKeyStroke(key: .enter)
            ),
            .confirmType
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isTypeMenuOpen: true),
                stroke: SearchKeyStroke(key: .other)
            ),
            .consume
        )
    }

    func testSearchWindowKeyRouterFlipsHorizontalArrowsInRtlLayout() {
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .left)
            ),
            .selectNext
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .selectPrev
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .left)
            ),
            .highlightNextTag
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .highlightPrevTag
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(
                    zone: .searchInput,
                    isSearchCaretAtEnd: true,
                    isSearchEmpty: true,
                    isRightToLeft: true
                ),
                stroke: SearchKeyStroke(key: .left)
            ),
            .focusTypeFilter
        )
        XCTAssertNil(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(
                    zone: .searchInput,
                    isSearchCaretAtEnd: true,
                    isSearchEmpty: false,
                    isRightToLeft: true
                ),
                stroke: SearchKeyStroke(key: .left)
            ),
            "Non-empty RTL search field must leave physical left arrow to AppKit for bidirectional editing"
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusSearchInput
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .settings, isRightToLeft: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTagBarEnd
        )
    }

    @MainActor
    func testImeSearchFieldUpdatesPlaceholderWhenLocaleChanges() {
        func findTextField(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField { return field }
            for subview in view.subviews {
                if let found = findTextField(in: subview) { return found }
            }
            return nil
        }

        let hostView = NSHostingView(
            rootView: IMESearchField(
                text: .constant(""),
                placeholder: "Search clipboard",
                focusToken: 0,
                isFocused: false,
                onCommand: { _ in }
            )
        )
        hostView.frame = NSRect(x: 0, y: 0, width: 300, height: 36)
        hostView.layoutSubtreeIfNeeded()
        let field = findTextField(in: hostView)
        XCTAssertEqual(field?.placeholderString, "Search clipboard")

        hostView.rootView = IMESearchField(
            text: .constant(""),
            placeholder: "搜索剪贴板",
            focusToken: 0,
            isFocused: false,
            onCommand: { _ in }
        )
        hostView.layoutSubtreeIfNeeded()
        XCTAssertEqual(field?.placeholderString, "搜索剪贴板")
    }

    @MainActor
    func testSearchWindowDefaultsFocusToPasteListAndSupportsArrowNavigation() {
        let store = HistoryStore()
        XCTAssertEqual(store.focusedZone, .pasteList)

        store.focusZone(.searchInput)
        XCTAssertEqual(store.focusedZone, .searchInput)
        store.resetSearch()
        XCTAssertEqual(store.focusedZone, .pasteList)

        // From pasteList: Left/Right switch cards, Up focuses searchInput.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .left)
            ),
            .selectPrev
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .right)
            ),
            .selectNext
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .bubble,
                state: SearchKeyState(zone: .pasteList),
                stroke: SearchKeyStroke(key: .up)
            ),
            .focusSearchInput
        )

        // From searchInput -> typeFilter -> tagBar via Right, and back via Left.
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .searchInput, isSearchCaretAtEnd: true),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTypeFilter
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter),
                stroke: SearchKeyStroke(key: .right)
            ),
            .focusTagBar
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .typeFilter),
                stroke: SearchKeyStroke(key: .left)
            ),
            .focusSearchInput
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar),
                stroke: SearchKeyStroke(key: .left)
            ),
            .highlightPrevTag
        )
        XCTAssertEqual(
            SearchWindowKeyRouter.resolve(
                phase: .preview,
                state: SearchKeyState(zone: .tagBar),
                stroke: SearchKeyStroke(key: .right)
            ),
            .highlightNextTag
        )
    }

    @MainActor
    func testTypeFilterMenuPresenterAlignsRightEdgeClampsScreenAndRendersOpaque() {
        let searchFrame = CGRect(x: 300, y: 12, width: 600, height: 40)
        let parentFrame = NSRect(x: 0, y: 0, width: 1200, height: 332)
        let screenFrame = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let menuSize = TypeFilterMenuPresenter.menuSize()

        let frame = TypeFilterMenuPresenter.panelFrame(
            searchFieldFrame: searchFrame,
            parentPanelFrame: parentFrame,
            screenFrame: screenFrame,
            menuSize: menuSize
        )
        XCTAssertEqual(frame.maxX, parentFrame.minX + searchFrame.maxX, accuracy: 0.01)
        XCTAssertEqual(frame.maxY, parentFrame.maxY - (searchFrame.maxY + 4), accuracy: 0.01)
        XCTAssertEqual(frame.size.width, menuSize.width, accuracy: 0.01)
        XCTAssertEqual(frame.size.height, menuSize.height, accuracy: 0.01)

        // When the search window is at minimum height (250pt), the menu flips above the search
        // field instead of overlapping the search field or its type-filter trigger button.
        let shortParent = NSRect(x: 0, y: 0, width: 1200, height: 250)
        let flipped = TypeFilterMenuPresenter.panelFrame(
            searchFieldFrame: searchFrame,
            parentPanelFrame: shortParent,
            screenFrame: screenFrame,
            menuSize: menuSize
        )
        let searchFieldScreenRect = NSRect(
            x: shortParent.minX + searchFrame.minX,
            y: shortParent.maxY - searchFrame.maxY,
            width: searchFrame.width,
            height: searchFrame.height
        )
        XCTAssertFalse(flipped.intersects(searchFieldScreenRect), "Flipped menu must not overlap search field/trigger")
        XCTAssertEqual(flipped.minY, searchFieldScreenRect.maxY + 4, accuracy: 0.01)
        XCTAssertEqual(flipped.maxX, shortParent.minX + searchFrame.maxX, accuracy: 0.01)

        // Verify the rendered menu surface is opaque (no Liquid Glass bleed-through).
        _ = NSApplication.shared
        let store = HistoryStore()
        store.selectKind(nil)
        let view = TypeFilterMenuContentView(store: store, onSelect: { _ in })
        let window = NSWindow(
            contentRect: NSRect(origin: NSPoint(x: -2000, y: -2000), size: menuSize),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear
        let hosting = NSHostingView(rootView: view)
        hosting.frame = NSRect(origin: .zero, size: menuSize)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else {
            XCTFail("Failed to allocate bitmap image rep")
            return
        }
        hosting.cacheDisplay(in: hosting.bounds, to: rep)
        let interiorAlpha: CGFloat = rep.colorAt(x: rep.pixelsWide / 2, y: rep.pixelsHigh / 2)?.alphaComponent ?? 0
        XCTAssertGreaterThan(interiorAlpha, 0.98, "Type filter menu background must be opaque")
    }

    @MainActor
    func testTypeFilterMenuKeyboardNavigationStartsFromSelectedKind() {
        _ = NSApplication.shared
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: 332),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        window.orderFrontRegardless()
        defer { window.orderOut(nil) }

        let store = HistoryStore()
        store.selectKind(.image)
        let imageIndex = SearchWindowMetrics.filterTypeChoices.firstIndex(of: .image)!

        let presenter = TypeFilterMenuPresenter()
        store.openTypeMenu()
        presenter.present(
            store: store,
            searchFieldFrame: CGRect(x: 300, y: 12, width: 600, height: 40),
            in: window,
            onSelect: { store.selectKind($0) },
            onDismiss: { store.closeTypeMenu() }
        )
        defer { presenter.dismiss(notify: false) }

        XCTAssertTrue(presenter.isPresented)
        XCTAssertEqual(store.highlightedTypeIndex, imageIndex)

        // Starting from .image (index 5), moving Down + confirming must select .file (index 6).
        store.moveHighlightedType(delta: 1)
        XCTAssertEqual(store.highlightedTypeIndex, imageIndex + 1)
        store.confirmHighlightedType()
        presenter.dismiss(notify: false)

        XCTAssertEqual(store.selectedKind, .file)
        XCTAssertFalse(store.isTypeMenuOpen)
        XCTAssertFalse(presenter.isPresented)
    }

    @MainActor
    func testTypeFilterMenuBlocksDeleteShortcutAndDismissesOnTab() async throws {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController { host }
        let startExp = expectation(description: "lifecycle started")
        lifecycle.start { _ in startExp.fulfill() }
        await fulfillment(of: [startExp], timeout: 2.0)

        let store = HistoryStore()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        controller.showPanel()
        defer { controller.hidePanel(restoreFocus: false) }
        try await Task.sleep(for: .milliseconds(40))

        store.applySnapshot(HistorySnapshot(
            revision: 1,
            queryGeneration: store.currentGeneration,
            items: [makeTestCard(id: 42, preview: "keep me")],
            nextCursor: nil,
            hasMore: false
        ))
        XCTAssertEqual(store.selectedPasteId, 42)

        // Focus typeFilter and open menu via Enter.
        store.focusZone(.typeFilter)
        guard let panelWindow = NSApp.windows.first(where: { $0 is CrossPastePanel }) else {
            XCTFail("Expected CrossPastePanel")
            return
        }
        panelWindow.makeKey()
        try await Task.sleep(for: .milliseconds(30))

        func sendKey(keyCode: UInt16, modifiers: NSEvent.ModifierFlags = [], chars: String = "") {
            guard let event = NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: modifiers,
                timestamp: ProcessInfo.processInfo.systemUptime,
                windowNumber: panelWindow.windowNumber,
                context: nil,
                characters: chars,
                charactersIgnoringModifiers: chars,
                isARepeat: false,
                keyCode: keyCode
            ) else { return }
            NSApp.sendEvent(event)
        }

        // Open type menu with Return.
        sendKey(keyCode: 36, chars: "\r")
        XCTAssertTrue(store.isTypeMenuOpen)
        XCTAssertTrue(controller.isTypeFilterMenuPresented)

        // Pressing Cmd+Backspace while type menu is open must NOT delete the card behind it.
        sendKey(keyCode: 51, modifiers: [.command], chars: "\u{7f}")
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertTrue(host.deletedPasteIds.isEmpty, "Cmd+Backspace must not delete card while type menu is open")
        XCTAssertTrue(store.isTypeMenuOpen)
        XCTAssertTrue(controller.isTypeFilterMenuPresented)

        // Pressing Tab while type menu is open must dismiss the floating menu panel and move focus to tagBar.
        sendKey(keyCode: 48, chars: "\t")
        XCTAssertFalse(store.isTypeMenuOpen)
        XCTAssertFalse(controller.isTypeFilterMenuPresented, "Tab must dismiss the type menu child panel")
        XCTAssertEqual(store.focusedZone, .tagBar)
    }

    @MainActor
    func testOpenTypeFilterMenuUpdatesAppearanceOnThemeModeAndSystemNotification() async throws {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController { host }
        let startExp = expectation(description: "lifecycle started")
        lifecycle.start { _ in startExp.fulfill() }
        await fulfillment(of: [startExp], timeout: 2.0)

        let previousAppAppearance = NSApp.appearance
        defer { NSApp.appearance = previousAppAppearance }

        let store = HistoryStore()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        controller.updateThemeMode(.light)
        controller.showPanel()
        defer { controller.hidePanel(restoreFocus: false) }
        try await Task.sleep(for: .milliseconds(40))

        store.focusZone(.typeFilter)
        guard let panelWindow = NSApp.windows.first(where: { $0 is CrossPastePanel && $0.isVisible }) else {
            XCTFail("Expected visible CrossPastePanel")
            return
        }
        panelWindow.makeKey()
        try await Task.sleep(for: .milliseconds(30))

        guard let openEvent = NSEvent.keyEvent(
            with: .keyDown,
            location: .zero,
            modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: panelWindow.windowNumber,
            context: nil,
            characters: "\r",
            charactersIgnoringModifiers: "\r",
            isARepeat: false,
            keyCode: 36
        ) else {
            XCTFail("Failed to construct Return key event")
            return
        }
        NSApp.sendEvent(openEvent)
        XCTAssertTrue(controller.isTypeFilterMenuPresented)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .aqua)

        // Switching explicit ThemeMode updates both the parent panel and open menu panel.
        controller.updateThemeMode(.dark)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantDark)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .darkAqua)

        // Under `.system`, a macOS appearance change notification updates both panels together.
        NSApp.appearance = NSAppearance(named: .aqua)
        controller.updateThemeMode(.system)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .aqua)

        NSApp.appearance = NSAppearance(named: .darkAqua)
        DistributedNotificationCenter.default().post(
            name: Notification.Name("AppleInterfaceThemeChangedNotification"),
            object: nil
        )
        try await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(controller.panelAppearanceName, .vibrantDark)
        XCTAssertEqual(controller.typeFilterMenuAppearanceName, .darkAqua)
    }

    @MainActor
    func testFloatingPanelControllerShowPanelKeepsInitialFocusOnPasteList() throws {
        let host = FakeAppHost()
        let lifecycle = AppLifecycleController { host }
        let startExp = expectation(description: "lifecycle started")
        lifecycle.start { _ in startExp.fulfill() }
        wait(for: [startExp], timeout: 2.0)

        let store = HistoryStore()
        let controller = FloatingPanelController(
            store: store,
            lifecycle: lifecycle,
            permissionChecker: FakePermissionChecker(trusted: true)
        )
        controller.showPanel()
        defer { controller.hidePanel(restoreFocus: false) }
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(store.focusedZone, .pasteList)
    }

    func testHorizontalScrollbarMetricsCalculatesThumbWidthOffsetAndReverseMapping() {
        let nonScrollable = HorizontalScrollbarMetrics(
            contentOffsetX: 0,
            viewportWidth: 1000,
            contentWidth: 900,
            trackWidth: 992
        )
        XCTAssertFalse(nonScrollable.isScrollable)
        XCTAssertEqual(nonScrollable.thumbWidth, 0)
        XCTAssertEqual(nonScrollable.thumbOffsetX, 0)

        let atStart = HorizontalScrollbarMetrics(
            contentOffsetX: 0,
            viewportWidth: 500,
            contentWidth: 2000,
            trackWidth: 1000
        )
        XCTAssertTrue(atStart.isScrollable)
        XCTAssertEqual(atStart.maxScrollOffset, 1500, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbWidth, 250, accuracy: 0.01)
        XCTAssertEqual(atStart.thumbOffsetX, 0, accuracy: 0.01)

        let atMid = HorizontalScrollbarMetrics(
            contentOffsetX: 750,
            viewportWidth: 500,
            contentWidth: 2000,
            trackWidth: 1000
        )
        XCTAssertEqual(atMid.thumbOffsetX, 375, accuracy: 0.01)

        let atEnd = HorizontalScrollbarMetrics(
            contentOffsetX: 1500,
            viewportWidth: 500,
            contentWidth: 2000,
            trackWidth: 1000
        )
        XCTAssertEqual(atEnd.thumbOffsetX, 750, accuracy: 0.01)

        // Very long content clamps thumb to minThumbWidth (16pt).
        let clampedThumb = HorizontalScrollbarMetrics(
            contentOffsetX: 0,
            viewportWidth: 100,
            contentWidth: 100_000,
            trackWidth: 1000
        )
        XCTAssertEqual(clampedThumb.thumbWidth, HorizontalScrollbarMetrics.minThumbWidth, accuracy: 0.01)

        // Reverse mapping from thumb position back to content offset.
        XCTAssertEqual(
            HorizontalScrollbarMetrics.contentOffsetX(
                forThumbOffsetX: 375,
                thumbWidth: 250,
                trackWidth: 1000,
                maxScrollOffset: 1500
            ),
            750,
            accuracy: 0.01
        )
        XCTAssertEqual(
            HorizontalScrollbarMetrics.contentOffsetX(
                forThumbOffsetX: -50,
                thumbWidth: 250,
                trackWidth: 1000,
                maxScrollOffset: 1500
            ),
            0,
            accuracy: 0.01
        )
        XCTAssertEqual(
            HorizontalScrollbarMetrics.contentOffsetX(
                forThumbOffsetX: 9999,
                thumbWidth: 250,
                trackWidth: 1000,
                maxScrollOffset: 1500
            ),
            1500,
            accuracy: 0.01
        )
    }

    @MainActor
    func testHorizontalScrollControllerStaysHiddenAtRestRevealsOnScrollAndAutoHides() async throws {
        let controller = HorizontalScrollController(hideDelayNanoseconds: 60_000_000)

        // Initial layout metrics must not flash the scrollbar when resting at x = 0.
        controller.updateMetrics(contentOffsetX: 0, viewportWidth: 1000, contentWidth: 3000)
        XCTAssertTrue(controller.isScrollable)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Scrolling reveals the scrollbar and schedules auto-hide.
        controller.updateMetrics(contentOffsetX: 120, viewportWidth: 1000, contentWidth: 3000)
        XCTAssertTrue(controller.isScrollbarVisible)

        try await Task.sleep(for: .milliseconds(120))
        XCTAssertFalse(controller.isScrollbarVisible)

        // Hover keeps it visible until pointer leaves, then auto-hides.
        controller.setHovered(true)
        XCTAssertTrue(controller.isScrollbarVisible)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(controller.isScrollbarVisible)

        controller.setHovered(false)
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertFalse(controller.isScrollbarVisible)

        // Non-scrollable content always hides the scrollbar immediately.
        controller.setHovered(true)
        XCTAssertTrue(controller.isScrollbarVisible)
        controller.updateMetrics(contentOffsetX: 0, viewportWidth: 1000, contentWidth: 800)
        XCTAssertFalse(controller.isScrollable)
        XCTAssertFalse(controller.isScrollbarVisible)
    }

    @MainActor
    func testHorizontalScrollControllerFilterRecoveryReattachAndAccessibilitySteps() async throws {
        func makeScrollView(viewportWidth: CGFloat, contentWidth: CGFloat) -> NSScrollView {
            let sv = NSScrollView(frame: NSRect(x: 0, y: 0, width: viewportWidth, height: 268))
            let doc = NSView(frame: NSRect(x: 0, y: 0, width: contentWidth, height: 268))
            sv.documentView = doc
            sv.layoutSubtreeIfNeeded()
            return sv
        }

        let controller = HorizontalScrollController(hideDelayNanoseconds: 60_000_000)
        let firstSV = makeScrollView(viewportWidth: 500, contentWidth: 2000)
        controller.attach(scrollView: firstSV)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Scroll away from start -> reveals scrollbar.
        controller.scrollTo(offsetX: 900)
        XCTAssertEqual(controller.contentOffsetX, 900, accuracy: 0.5)
        XCTAssertTrue(controller.isScrollbarVisible)

        // Simulate filter yielding empty results (unmounting scroll view) and clearing filter
        // (attaching a fresh NSScrollView starting at x = 0): scrollbar must stay hidden.
        controller.resetVisibility()
        let secondSV = makeScrollView(viewportWidth: 500, contentWidth: 2000)
        controller.attach(scrollView: secondSV)
        XCTAssertEqual(controller.contentOffsetX, 0, accuracy: 0.5)
        XCTAssertFalse(controller.isScrollbarVisible)

        // Accessibility increment/decrement steps scroll the attached NSScrollView.
        controller.scrollByAccessibilityStep(increment: true)
        XCTAssertEqual(controller.contentOffsetX, 400, accuracy: 0.5)
        XCTAssertEqual(secondSV.contentView.bounds.origin.x, 400, accuracy: 0.5)
        XCTAssertTrue(controller.isScrollbarVisible)

        controller.scrollByAccessibilityStep(increment: false)
        XCTAssertEqual(controller.contentOffsetX, 0, accuracy: 0.5)
        XCTAssertEqual(secondSV.contentView.bounds.origin.x, 0, accuracy: 0.5)

        // Verify observer defers initial metric publishing off the synchronous attach/update turn.
        let deferredController = HorizontalScrollController(hideDelayNanoseconds: 60_000_000)
        let thirdSV = makeScrollView(viewportWidth: 600, contentWidth: 2400)
        let observerView = HorizontalScrollObserver.ObserverNSView()
        let coordinator = HorizontalScrollObserver.Coordinator(controller: deferredController)
        observerView.onAttach = { [weak coordinator] view in
            coordinator?.attachIfNeeded(from: view)
        }
        thirdSV.documentView?.addSubview(observerView)
        // Must still be 0 synchronously right after addSubview/attachIfNeeded.
        XCTAssertEqual(deferredController.viewportWidth, 0)
        XCTAssertEqual(deferredController.contentWidth, 0)

        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(deferredController.viewportWidth, 600, accuracy: 0.5)
        XCTAssertEqual(deferredController.contentWidth, 2400, accuracy: 0.5)
        XCTAssertFalse(deferredController.isScrollbarVisible)
    }

    @MainActor
    func testFirstHeightPreviewUsesRequestedHeightInsteadOfPersistedHeight() {
        let fakeHost = FakeAppHost()
        let lifecycle = AppLifecycleController(hostFactory: { fakeHost })
        let started = expectation(description: "host started")
        lifecycle.start { _ in started.fulfill() }
        wait(for: [started], timeout: 2.0)

        let historyStore = HistoryStore()
        let controller = FloatingPanelController(store: historyStore, lifecycle: lifecycle)

        controller.showHeightPreview(height: 400)
        XCTAssertEqual(historyStore.searchWindowHeight, 400)

        // Persisted height updates arriving during preview must not override the dragged preview height.
        controller.updateConfiguredHeight(332)
        XCTAssertEqual(historyStore.searchWindowHeight, 400)

        controller.hideHeightPreview(restoringHeight: 332)
        XCTAssertEqual(historyStore.searchWindowHeight, 332)
    }
}
