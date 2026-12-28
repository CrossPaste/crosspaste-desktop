import AppKit
import Carbon.HIToolbox
import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class ShortcutKeysTests: XCTestCase {
    private let catalog = CrossPasteFFI.shortcutKeyCatalog()

    // MARK: - MacShortcutKeyMapper

    func testKeyCatalogContains81MacKeysIncludingModifiers() {
        XCTAssertEqual(catalog.count, 81)
        let modifiers = catalog.filter(\.isModifier)
        XCTAssertEqual(modifiers.count, 4)
        XCTAssertEqual(Set(modifiers.map(\.label)), Set(["⌃", "⌥", "⇧", "⌘"]))
    }

    func testCaptureOnKeyDownSortsModifiersBeforeKeyAndMapsEnterAliases() {
        // Shift + Command + Space -> [⇧, ⌘, Space]
        let combo = MacShortcutKeyMapper.captureOnKeyDown(
            keyCode: UInt16(kVK_Space),
            modifierFlags: [.command, .shift, .capsLock],
            catalog: catalog
        )
        XCTAssertEqual(combo?.map(\.label), ["⇧", "⌘", "Space"])

        // Ctrl + Option + Shift + Command + A -> canonical Ctrl < Alt < Shift < Cmd < Key
        let allMods = MacShortcutKeyMapper.captureOnKeyDown(
            keyCode: UInt16(kVK_ANSI_A),
            modifierFlags: [.command, .shift, .option, .control],
            catalog: catalog
        )
        XCTAssertEqual(allMods?.map(\.label), ["⌃", "⌥", "⇧", "⌘", "A"])

        // Keypad Enter (0x4C) and PowerBook Enter (0x34) both map to VC_ENTER ("⏎")
        let keypadEnter = MacShortcutKeyMapper.captureOnKeyDown(
            keyCode: UInt16(kVK_ANSI_KeypadEnter),
            modifierFlags: [.command],
            catalog: catalog
        )
        XCTAssertEqual(keypadEnter?.map(\.code), [MacShortcutKeyMapper.vcMeta, MacShortcutKeyMapper.vcEnter])

        let legacyEnter = MacShortcutKeyMapper.captureOnKeyDown(
            keyCode: 0x34,
            modifierFlags: [],
            catalog: catalog
        )
        XCTAssertEqual(legacyEnter?.map(\.code), [MacShortcutKeyMapper.vcEnter])
    }

    func testCaptureOnFlagsChangedOnlyUpdatesOnModifierPressNotRelease() {
        // Pressing Shift adds Shift.
        let step1 = MacShortcutKeyMapper.captureOnFlagsChanged(
            previousFlags: [],
            currentFlags: [.shift],
            catalog: catalog
        )
        XCTAssertEqual(step1?.map(\.label), ["⇧"])

        // Adding Command updates to [⇧, ⌘].
        let step2 = MacShortcutKeyMapper.captureOnFlagsChanged(
            previousFlags: [.shift],
            currentFlags: [.shift, .command],
            catalog: catalog
        )
        XCTAssertEqual(step2?.map(\.label), ["⇧", "⌘"])

        // Releasing Command returns nil so previously captured combo is preserved!
        let releaseCmd = MacShortcutKeyMapper.captureOnFlagsChanged(
            previousFlags: [.shift, .command],
            currentFlags: [.shift],
            catalog: catalog
        )
        XCTAssertNil(releaseCmd)

        // Releasing Shift returns nil as well.
        let releaseShift = MacShortcutKeyMapper.captureOnFlagsChanged(
            previousFlags: [.shift],
            currentFlags: [],
            catalog: catalog
        )
        XCTAssertNil(releaseShift)
    }

    func testCarbonSpecFiltersReservedHideWindowAndUnmodifiedTypingKeys() {
        let defaults = CrossPasteFFI.defaultShortcutsSnapshot()

        // Default ShowSearch (⇧⌘Space) produces a valid Carbon spec.
        let showSearch = defaults.bindings.first { $0.action == .showSearch }!
        let searchSpec = MacShortcutKeyMapper.carbonSpec(for: showSearch)
        XCTAssertEqual(
            searchSpec,
            CarbonHotKeySpec(
                keyCode: UInt32(kVK_Space),
                modifiers: UInt32(shiftKey | cmdKey)
            )
        )

        // Reserved `paste` and `hideWindow` (Esc) must NEVER register globally via Carbon.
        let paste = defaults.bindings.first { $0.action == .paste }!
        XCTAssertNil(MacShortcutKeyMapper.carbonSpec(for: paste))

        let hideWindow = defaults.bindings.first { $0.action == .hideWindow }!
        XCTAssertNil(MacShortcutKeyMapper.carbonSpec(for: hideWindow))

        // Hand-edited reserved-paste conflict must be skipped.
        let conflictBinding = ShortcutBindingViewModel(
            action: .pastePlainText,
            keys: paste.keys,
            hasReservedPasteConflict: true
        )
        XCTAssertNil(MacShortcutKeyMapper.carbonSpec(for: conflictBinding))

        // Bare typing key (unmodified 'A') must be skipped; bare F8 is allowed.
        let bareA = ShortcutBindingViewModel(
            action: .toggleEncrypt,
            keys: MacShortcutKeyMapper.normalize(codes: [30], catalog: catalog),
            hasReservedPasteConflict: false
        )
        XCTAssertNil(MacShortcutKeyMapper.carbonSpec(for: bareA))

        let bareF8 = ShortcutBindingViewModel(
            action: .toggleEncrypt,
            keys: MacShortcutKeyMapper.normalize(codes: [66], catalog: catalog),
            hasReservedPasteConflict: false
        )
        XCTAssertEqual(
            MacShortcutKeyMapper.carbonSpec(for: bareF8),
            CarbonHotKeySpec(keyCode: UInt32(kVK_F8), modifiers: 0)
        )
    }

    func testMatchesEventIgnoresCapsLockAndRespectsConflictFlag() {
        let defaults = CrossPasteFFI.defaultShortcutsSnapshot()
        let hideBinding = defaults.bindings.first { $0.action == .hideWindow }!

        XCTAssertTrue(
            MacShortcutKeyMapper.matchesEvent(
                binding: hideBinding,
                keyCode: UInt16(kVK_Escape),
                modifierFlags: [.capsLock],
                catalog: catalog
            )
        )
        XCTAssertFalse(
            MacShortcutKeyMapper.matchesEvent(
                binding: hideBinding,
                keyCode: UInt16(kVK_Escape),
                modifierFlags: [.command],
                catalog: catalog
            )
        )

        let conflicted = ShortcutBindingViewModel(
            action: .hideWindow,
            keys: hideBinding.keys,
            hasReservedPasteConflict: true
        )
        XCTAssertFalse(
            MacShortcutKeyMapper.matchesEvent(
                binding: conflicted,
                keyCode: UInt16(kVK_Escape),
                modifierFlags: [],
                catalog: catalog
            )
        )
    }

    func testCGEventSpecExtractsConfiguredPasteShortcut() {
        let defaults = CrossPasteFFI.defaultShortcutsSnapshot()
        let pasteKeys = defaults.bindings.first { $0.action == .paste }!.keys
        let spec = MacShortcutKeyMapper.cgEventSpec(for: pasteKeys)
        XCTAssertEqual(spec?.keyCode, CGKeyCode(kVK_ANSI_V))
        XCTAssertEqual(spec?.flags, .maskCommand)
    }

    // MARK: - ShortcutsStore

    @MainActor
    func testShortcutsStoreOfflineValidationAndEditingCallbacks() {
        let store = ShortcutsStore(allowOfflineMutations: true)
        var editingEvents: [Bool] = []
        store.onEditingModeChanged = { editingEvents.append($0) }

        XCTAssertEqual(store.pasteShortcutDisplayString, "⌘V")

        store.beginEditing(.pastePlainText)
        store.beginEditing(.pastePrimaryType)
        store.endEditing()
        XCTAssertEqual(editingEvents, [true, false])

        // Reject Cmd+V (reserved for paste) in either key order.
        let reserved = store.updateShortcut(action: .pastePlainText, keyCodes: [47, 3675])
        XCTAssertEqual(reserved, .reservedForPaste)

        // Reject duplicate with ShowSearch (Shift+Cmd+Space = 42, 3675, 57).
        let duplicate = store.updateShortcut(action: .pastePlainText, keyCodes: [57, 3675, 42])
        XCTAssertEqual(duplicate, .alreadyAssigned(conflictingAction: .showSearch))

        // Valid assignment persists and normalizes order.
        let updated = store.updateShortcut(action: .pastePlainText, keyCodes: [20, 3675, 42])
        if case let .updated(snapshot) = updated {
            XCTAssertEqual(snapshot.revision, 1)
            XCTAssertEqual(store.keys(for: .pastePlainText).map(\.label), ["⇧", "⌘", "T"])
        } else {
            XCTFail("Expected .updated, got \(String(describing: updated))")
        }

        // Clearing an editable action unassigns it.
        let cleared = store.updateShortcut(action: .pastePlainText, keyCodes: [])
        if case .updated = cleared {
            XCTAssertTrue(store.keys(for: .pastePlainText).isEmpty)
        } else {
            XCTFail("Expected .updated on clear")
        }
    }

    @MainActor
    func testSubmitCapturedKeysRejectsNonTriggerableMacBindingsAndKeepsOldBinding() {
        let localeStore = LocaleStore()
        let shortcutsStore = ShortcutsStore(allowOfflineMutations: true)
        let notificationStore = NotificationStore()

        let originalSearch = shortcutsStore.keys(for: .showSearch)
        XCTAssertFalse(originalSearch.isEmpty)

        // Bare letter 'A' cannot be registered globally via Carbon -> must be rejected.
        let bareA = MacShortcutKeyMapper.normalize(codes: [30], catalog: catalog)
        XCTAssertFalse(MacShortcutKeyMapper.isSupportedBinding(action: .showSearch, keys: bareA))
        let savedBareA = SetShortcutKeysDialogView.submitCapturedKeys(
            action: .showSearch,
            capturedKeys: bareA,
            localeStore: localeStore,
            shortcutsStore: shortcutsStore,
            notificationStore: notificationStore
        )
        XCTAssertFalse(savedBareA)
        XCTAssertEqual(shortcutsStore.keys(for: .showSearch), originalSearch)
        XCTAssertEqual(notificationStore.activeToasts.first?.messageType, .error)
        XCTAssertEqual(
            notificationStore.activeToasts.first?.title,
            localeStore.t("shortcut_invalid_combination")
        )

        // Modifier-only Shift cannot trigger either ShowSearch or HideWindow -> must be rejected.
        let onlyShift = MacShortcutKeyMapper.normalize(codes: [MacShortcutKeyMapper.vcShift], catalog: catalog)
        XCTAssertFalse(MacShortcutKeyMapper.isSupportedBinding(action: .showSearch, keys: onlyShift))
        XCTAssertFalse(MacShortcutKeyMapper.isSupportedBinding(action: .hideWindow, keys: onlyShift))
        let savedShift = SetShortcutKeysDialogView.submitCapturedKeys(
            action: .showSearch,
            capturedKeys: onlyShift,
            localeStore: localeStore,
            shortcutsStore: shortcutsStore,
            notificationStore: notificationStore
        )
        XCTAssertFalse(savedShift)
        XCTAssertEqual(shortcutsStore.keys(for: .showSearch), originalSearch)

        // Bare Esc is supported for HideWindow, bare F8 and modified Shift+Cmd+T are supported globally.
        let bareEsc = MacShortcutKeyMapper.normalize(codes: [MacShortcutKeyMapper.vcEscape], catalog: catalog)
        XCTAssertTrue(MacShortcutKeyMapper.isSupportedBinding(action: .hideWindow, keys: bareEsc))
        let bareF8 = MacShortcutKeyMapper.normalize(codes: [66], catalog: catalog)
        XCTAssertTrue(MacShortcutKeyMapper.isSupportedBinding(action: .showSearch, keys: bareF8))

        let shiftCmdT = MacShortcutKeyMapper.normalize(codes: [42, 3675, 20], catalog: catalog)
        XCTAssertTrue(
            SetShortcutKeysDialogView.submitCapturedKeys(
                action: .pastePlainText,
                capturedKeys: shiftCmdT,
                localeStore: localeStore,
                shortcutsStore: shortcutsStore,
                notificationStore: notificationStore
            )
        )
        XCTAssertEqual(shortcutsStore.keys(for: .pastePlainText).map(\.label), ["⇧", "⌘", "T"])

        // Clear button visibility & Confirm button enablement guards.
        XCTAssertFalse(SetShortcutKeysDialogView.canClear(action: .paste, existingKeys: originalSearch))
        XCTAssertFalse(SetShortcutKeysDialogView.canClear(action: .pastePlainText, existingKeys: []))
        XCTAssertTrue(SetShortcutKeysDialogView.canClear(action: .showSearch, existingKeys: originalSearch))
        XCTAssertFalse(SetShortcutKeysDialogView.canConfirm(capturedKeys: []))
        XCTAssertTrue(SetShortcutKeysDialogView.canConfirm(capturedKeys: originalSearch))

        // Empty capture clears the binding (invoked by the explicit Clear button).
        XCTAssertTrue(
            SetShortcutKeysDialogView.submitCapturedKeys(
                action: .pastePlainText,
                capturedKeys: [],
                localeStore: localeStore,
                shortcutsStore: shortcutsStore,
                notificationStore: notificationStore
            )
        )
        XCTAssertTrue(shortcutsStore.keys(for: .pastePlainText).isEmpty)
    }

    // MARK: - GlobalHotKeyManager

    func testGlobalHotKeyManagerAppliesSnapshotAndSuspendsDuringEdit() {
        let manager = GlobalHotKeyManager { _ in }
        defer { manager.unregisterAll() }

        let defaults = CrossPasteFFI.defaultShortcutsSnapshot()
        manager.apply(snapshot: defaults, catalog: catalog)

        // `paste` and `hideWindow` must never be registered as Carbon hotkeys.
        XCTAssertFalse(manager.registeredActions.contains(.paste))
        XCTAssertFalse(manager.registeredActions.contains(.hideWindow))

        // Suspending while editing must clear all active Carbon registrations.
        manager.setSuspended(true)
        XCTAssertTrue(manager.registeredActions.isEmpty)

        // Resuming re-applies the active snapshot.
        manager.setSuspended(false)
        XCTAssertFalse(manager.registeredActions.contains(.paste))
        XCTAssertFalse(manager.registeredActions.contains(.hideWindow))
    }

    // MARK: - ShortcutKeyReleaseWaiter

    func testShortcutKeyReleaseWaiterWaitsUntilModifiersClearAndTimesOutSafely() async {
        final class FlagBox: @unchecked Sendable {
            private let lock = NSLock()
            var flags: CGEventFlags = [.maskShift, .maskCommand]
            func read() -> CGEventFlags {
                lock.lock()
                defer { lock.unlock() }
                return flags
            }
            func clear() {
                lock.lock()
                flags = []
                lock.unlock()
            }
        }

        let box = FlagBox()
        let clearTask = Task {
            try? await Task.sleep(for: .milliseconds(30))
            box.clear()
        }
        await ShortcutKeyReleaseWaiter.waitUntilModifiersReleased(
            timeout: .milliseconds(300),
            pollInterval: .milliseconds(10),
            deliveryDelay: .milliseconds(10),
            readFlags: { box.read() }
        )
        await clearTask.value
        XCTAssertTrue(box.read().isEmpty)

        // Timeout path when flags never clear.
        let start = ContinuousClock.now
        await ShortcutKeyReleaseWaiter.waitUntilModifiersReleased(
            timeout: .milliseconds(40),
            pollInterval: .milliseconds(10),
            deliveryDelay: .zero,
            readFlags: { [.maskCommand] }
        )
        XCTAssertGreaterThanOrEqual(ContinuousClock.now - start, .milliseconds(35))
    }

    // MARK: - Shortcuts UI Rendering Smoke Tests

    @MainActor
    func testShortcutViewsAndDialogsRenderWithoutCrashInLightAndDarkThemes() {
        let localeStore = LocaleStore()
        let shortcutsStore = ShortcutsStore(allowOfflineMutations: true)
        let notificationStore = NotificationStore()

        for theme in [CrossPasteTheme.light, CrossPasteTheme.dark] {
            for scope in [
                AccessibilityTrustScope.denied,
                .selectedApplications,
                .allApplications,
            ] {
                let page = ShortcutKeysView(
                    localeStore: localeStore,
                    shortcutsStore: shortcutsStore,
                    permissionChecker: ScopedPermissionChecker(scope: scope)
                )
                .environment(\.crossPasteTheme, theme)

                let host = NSHostingView(rootView: page)
                host.frame = NSRect(x: 0, y: 0, width: 440, height: 636)
                host.layoutSubtreeIfNeeded()
                XCTAssertGreaterThan(host.fittingSize.height, 0)
                // Visiting Shortcuts must never auto-open the Auto-Paste guidance modal.
                XCTAssertFalse(shortcutsStore.showGrantAccessibilityDialog)
            }

            for action in [ShortcutAction.pastePlainText, ShortcutAction.showSearch] {
                let dialog = SetShortcutKeysDialogView(
                    localeStore: localeStore,
                    shortcutsStore: shortcutsStore,
                    notificationStore: notificationStore,
                    action: action,
                    onDismiss: {}
                )
                .environment(\.crossPasteTheme, theme)

                let dialogHost = NSHostingView(rootView: dialog)
                dialogHost.frame = NSRect(x: 0, y: 0, width: 380, height: 280)
                dialogHost.layoutSubtreeIfNeeded()
                XCTAssertGreaterThan(dialogHost.fittingSize.height, 0)
            }

            for pane in [
                MacOSAutoPastePermissionPane.accessibilityLegacy,
                .deviceControlAndDataAccess,
                .systemAndAppProtectionOverride,
            ] {
                let accessDialog = GrantAccessibilityDialogView(
                    localeStore: localeStore,
                    permissionChecker: ScopedPermissionChecker(scope: .denied),
                    permissionPane: pane,
                    onDismiss: {}
                )
                .environment(\.crossPasteTheme, theme)

                let accessHost = NSHostingView(rootView: accessDialog)
                accessHost.frame = NSRect(x: 0, y: 0, width: 380, height: 280)
                accessHost.layoutSubtreeIfNeeded()
                XCTAssertGreaterThan(accessHost.fittingSize.height, 0)
            }
        }
    }

    func testAutoPastePermissionPaneVersionResolutionAndTrustElevationLogic() {
        XCTAssertEqual(
            MacOSAutoPastePermissionPane.resolve(
                for: OperatingSystemVersion(majorVersion: 14, minorVersion: 6, patchVersion: 0)
            ),
            .accessibilityLegacy
        )
        XCTAssertEqual(
            MacOSAutoPastePermissionPane.resolve(
                for: OperatingSystemVersion(majorVersion: 26, minorVersion: 4, patchVersion: 0)
            ),
            .accessibilityLegacy
        )
        XCTAssertEqual(
            MacOSAutoPastePermissionPane.resolve(
                for: OperatingSystemVersion(majorVersion: 27, minorVersion: 0, patchVersion: 0)
            ),
            .deviceControlAndDataAccess
        )
        XCTAssertEqual(
            MacOSAutoPastePermissionPane.resolve(
                for: OperatingSystemVersion(majorVersion: 27, minorVersion: 2, patchVersion: 1)
            ),
            .deviceControlAndDataAccess
        )
        XCTAssertEqual(
            MacOSAutoPastePermissionPane.resolve(
                for: OperatingSystemVersion(majorVersion: 27, minorVersion: 3, patchVersion: 0)
            ),
            .systemAndAppProtectionOverride
        )
        XCTAssertEqual(
            MacOSAutoPastePermissionPane.resolve(
                for: OperatingSystemVersion(majorVersion: 28, minorVersion: 0, patchVersion: 0)
            ),
            .systemAndAppProtectionOverride
        )

        XCTAssertFalse(MacOSAutoPastePermissionPane.accessibilityLegacy.supportsPerAppSelection)
        XCTAssertFalse(MacOSAutoPastePermissionPane.deviceControlAndDataAccess.supportsPerAppSelection)
        XCTAssertTrue(MacOSAutoPastePermissionPane.systemAndAppProtectionOverride.supportsPerAppSelection)

        // Opened from denied: elevating to either selected apps or all apps flips to Confirm.
        XCTAssertFalse(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .denied, current: .denied))
        XCTAssertTrue(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .denied, current: .selectedApplications))
        XCTAssertTrue(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .denied, current: .allApplications))

        // Opened from selected apps (Manage): stays Open System Settings until elevated to all apps.
        XCTAssertFalse(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .selectedApplications, current: .denied))
        XCTAssertFalse(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .selectedApplications, current: .selectedApplications))
        XCTAssertTrue(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .selectedApplications, current: .allApplications))

        // Opened from all apps: stays Open System Settings so user can inspect or revoke access.
        XCTAssertFalse(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .allApplications, current: .allApplications))
        XCTAssertFalse(GrantAccessibilityDialogView.hasNewlyElevatedTrust(initial: .allApplications, current: .selectedApplications))
    }
}

private struct ScopedPermissionChecker: AccessibilityPermissionChecking {
    let scope: AccessibilityTrustScope
    func isAccessibilityTrusted() -> Bool { scope != .denied }
    func accessibilityTrustScope() -> AccessibilityTrustScope { scope }
}
