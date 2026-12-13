import AppKit
import CrossPasteFFI
import Foundation
import SwiftUI

public extension ShortcutAction {
    /// Localization key in `desktop.ftl` / `shortcut-keys.properties` (matching Kotlin `DesktopShortcutKeys`).
    var localizationKey: String {
        switch self {
        case .paste: return "paste"
        case .pastePlainText: return "paste_plain_text"
        case .pastePrimaryType: return "paste_primary_type"
        case .pasteLocalLast: return "paste_local_last"
        case .pasteRemoteLast: return "paste_remote_last"
        case .showMain: return "show_main"
        case .showSearch: return "show_search"
        case .showPastePanel: return "show_paste_panel"
        case .hideWindow: return "hide_window"
        case .togglePasteboardMonitoring: return "toggle_pasteboard_monitoring"
        case .toggleEncrypt: return "toggle_encrypt"
        }
    }

    static let pasteActions: [ShortcutAction] = [
        .pastePlainText,
        .pastePrimaryType,
        .pasteLocalLast,
        .pasteRemoteLast,
    ]

    static let toggleWindowActions: [ShortcutAction] = [
        .showMain,
        .showSearch,
        .showPastePanel,
        .hideWindow,
    ]

    static let quickActions: [ShortcutAction] = [
        .togglePasteboardMonitoring,
        .toggleEncrypt,
    ]
}

/// Shared observable global shortcuts store backed by Rust's `ShortcutKeysManager`
/// (`shortcut-keys.properties`).
@MainActor
public final class ShortcutsStore: ObservableObject {
    @Published public private(set) var snapshot: ShortcutsSnapshot
    @Published public private(set) var keyCatalog: [ShortcutKeyViewModel]
    @Published public private(set) var isAttached: Bool = false
    @Published public private(set) var registrationFailedActions: Set<ShortcutAction> = []
    @Published public var lastErrorMessage: String?

    /// Non-nil while `SetShortcutKeysDialog` is open for editing a specific action.
    @Published public var activeEditingAction: ShortcutAction? {
        didSet {
            let wasEditing = oldValue != nil
            let isEditing = activeEditingAction != nil
            if wasEditing != isEditing {
                onEditingModeChanged?(isEditing)
            }
        }
    }

    /// True while `GrantAccessibilityDialog` is displayed over the Main Window.
    @Published public var showGrantAccessibilityDialog: Bool = false

    /// Allows in-memory mutations when detached (unit tests & SwiftUI previews only).
    public let allowOfflineMutations: Bool

    /// Invoked on the main actor whenever the persisted shortcuts snapshot changes.
    public var onShortcutsChanged: ((ShortcutsSnapshot) -> Void)?

    /// Invoked when entering or leaving shortcut-capture edit mode so global hotkeys can be
    /// temporarily suspended while capturing a new combination.
    public var onEditingModeChanged: ((Bool) -> Void)?

    private weak var localeStore: LocaleStore?
    private var host: AppHostProtocol?
    private var subscription: ShortcutsSubscriptionHandle?
    private var listenerBridge: ShortcutsListenerBridge?
    private var appliedHostRevision: UInt64 = 0

    public init(
        initialSnapshot: ShortcutsSnapshot = CrossPasteFFI.defaultShortcutsSnapshot(),
        keyCatalog: [ShortcutKeyViewModel] = CrossPasteFFI.shortcutKeyCatalog(),
        allowOfflineMutations: Bool = false,
        localeStore: LocaleStore? = nil
    ) {
        self.snapshot = initialSnapshot
        self.keyCatalog = keyCatalog
        self.allowOfflineMutations = allowOfflineMutations
        self.localeStore = localeStore
    }

    public func binding(for action: ShortcutAction) -> ShortcutBindingViewModel? {
        snapshot.bindings.first { $0.action == action }
    }

    public func keys(for action: ShortcutAction) -> [ShortcutKeyViewModel] {
        binding(for: action)?.keys ?? []
    }

    public func isRegistrationFailed(_ action: ShortcutAction) -> Bool {
        registrationFailedActions.contains(action)
    }

    public func setRegistrationFailedActions(_ actions: Set<ShortcutAction>) {
        guard registrationFailedActions != actions else { return }
        registrationFailedActions = actions
    }

    /// Human-readable representation of the configured system paste shortcut (default `"⌘V"`).
    public var pasteShortcutDisplayString: String {
        let pasteKeys = keys(for: .paste)
        guard !pasteKeys.isEmpty else { return "⌘V" }
        return pasteKeys.map(\.label).joined()
    }

    public func attach(host: AppHostProtocol) {
        detach()
        self.host = host
        self.isAttached = true
        self.appliedHostRevision = 0
        self.lastErrorMessage = nil
        let catalog = host.shortcutKeyCatalog()
        if !catalog.isEmpty {
            self.keyCatalog = catalog
        }
        if let initial = try? host.currentShortcuts() {
            applySnapshot(initial, enforceMonotonicRevision: true)
        }

        let bridge = ShortcutsListenerBridge { [weak self] next in
            self?.applySnapshot(next, enforceMonotonicRevision: true)
        }
        self.listenerBridge = bridge
        do {
            self.subscription = try host.subscribeShortcuts(listener: bridge)
        } catch {
            // Host may already be shutting down; retain the last known snapshot.
        }
    }

    public func detach() {
        listenerBridge?.invalidate()
        listenerBridge = nil
        subscription?.cancel()
        subscription = nil
        host = nil
        isAttached = false
        appliedHostRevision = 0
    }

    public func beginEditing(_ action: ShortcutAction) {
        activeEditingAction = action
    }

    public func endEditing() {
        activeEditingAction = nil
    }

    /// Persists an updated key combination for `action`, returning the Rust conflict/update outcome.
    @discardableResult
    public func updateShortcut(action: ShortcutAction, keyCodes: [Int32]) -> ShortcutUpdateResult? {
        guard let host else {
            if allowOfflineMutations {
                return applyOfflineUpdate(action: action, keyCodes: keyCodes)
            }
            lastErrorMessage = localeStore?.t("crosspaste_still_starting")
                ?? translateForLocale(locale: "en", key: "crosspaste_still_starting", args: [])
            return nil
        }

        do {
            let result = try host.updateShortcut(action: action, keyCodes: keyCodes)
            lastErrorMessage = nil
            if case let .updated(next) = result {
                applySnapshot(next, enforceMonotonicRevision: true)
            }
            return result
        } catch let error as CrossPasteError {
            lastErrorMessage = AppLifecycleController.describe(error)
            return nil
        } catch {
            lastErrorMessage = error.localizedDescription
            return nil
        }
    }

    private func applySnapshot(_ next: ShortcutsSnapshot, enforceMonotonicRevision: Bool = false) {
        if enforceMonotonicRevision {
            if next.revision < appliedHostRevision {
                return
            }
            appliedHostRevision = next.revision
        }
        let changed = next != snapshot
        snapshot = next
        if changed {
            onShortcutsChanged?(next)
        }
    }

    /// In-memory validation & mutation mirror for detached unit tests and SwiftUI previews.
    private func applyOfflineUpdate(action: ShortcutAction, keyCodes: [Int32]) -> ShortcutUpdateResult {
        let normalized = MacShortcutKeyMapper.normalize(codes: keyCodes, catalog: keyCatalog)
        let normalizedCodes = normalized.map(\.code).sorted()

        let pasteCodes = keys(for: .paste).map(\.code).sorted()
        if action != .paste, !normalizedCodes.isEmpty, !pasteCodes.isEmpty, normalizedCodes == pasteCodes {
            return .reservedForPaste
        }

        if !normalizedCodes.isEmpty {
            for binding in snapshot.bindings where binding.action != action {
                let otherCodes = binding.keys.map(\.code).sorted()
                if !otherCodes.isEmpty, otherCodes == normalizedCodes {
                    return .alreadyAssigned(conflictingAction: binding.action)
                }
            }
        }

        if action == .paste, normalized.isEmpty {
            return .updated(snapshot: snapshot)
        }

        let updatedBindings = snapshot.bindings.map { existing -> ShortcutBindingViewModel in
            if existing.action == action {
                return ShortcutBindingViewModel(
                    action: action,
                    keys: normalized,
                    hasReservedPasteConflict: false
                )
            }
            return existing
        }
        let next = ShortcutsSnapshot(revision: snapshot.revision + 1, bindings: updatedBindings)
        applySnapshot(next)
        return .updated(snapshot: next)
    }
}
