import AppKit
import Carbon.HIToolbox
import CrossPasteFFI
import Foundation

/// Carbon `RegisterEventHotKey` descriptor derived from a persisted `ShortcutBindingViewModel`.
public struct CarbonHotKeySpec: Equatable, Sendable {
    public let keyCode: UInt32
    public let modifiers: UInt32

    public init(keyCode: UInt32, modifiers: UInt32) {
        self.keyCode = keyCode
        self.modifiers = modifiers
    }
}

/// Pure, deterministic mapper between AppKit / Carbon / CGEvent key codes & modifier flags and
/// CrossPaste's shared `ShortcutKeyViewModel` catalog (`VC_*` codes).
public enum MacShortcutKeyMapper {
    public static let vcEscape: Int32 = 1
    public static let vcEnter: Int32 = 28
    public static let vcControl: Int32 = 29
    public static let vcShift: Int32 = 42
    public static let vcAlt: Int32 = 56
    public static let vcMeta: Int32 = 3675

    public static let relevantModifiers: NSEvent.ModifierFlags = [.control, .option, .shift, .command]

    /// Canonical display & persistence sort priority matching Rust/Kotlin `KeyboardKeys.getSortValue`.
    public static func sortValue(for code: Int32) -> Int32 {
        switch code {
        case vcControl: return -6
        case vcAlt: return -5
        case vcShift: return -4
        case vcMeta: return -3
        case vcEnter: return -2
        case vcEscape: return -1
        default: return code
        }
    }

    public static func normalize(
        codes: [Int32],
        catalog: [ShortcutKeyViewModel]
    ) -> [ShortcutKeyViewModel] {
        let byCode = Dictionary(uniqueKeysWithValues: catalog.map { ($0.code, $0) })
        var seen: Set<Int32> = []
        var result: [ShortcutKeyViewModel] = []
        for code in codes where seen.insert(code).inserted {
            if let key = byCode[code] {
                result.append(key)
            }
        }
        return result.sorted { sortValue(for: $0.code) < sortValue(for: $1.code) }
    }

    /// Resolves a macOS hardware keyCode (`NSEvent.keyCode` / `CGKeyCode`) into a non-modifier
    /// catalog entry, including keypad/PowerBook Enter aliases.
    public static func nonModifierKey(
        forMacKeyCode keyCode: UInt16,
        catalog: [ShortcutKeyViewModel]
    ) -> ShortcutKeyViewModel? {
        // Map keypad Enter (0x4C) and legacy PowerBook Enter (0x34) to Return (`VC_ENTER`).
        if keyCode == UInt16(kVK_ANSI_KeypadEnter) || keyCode == 0x34 {
            return catalog.first { $0.code == vcEnter }
        }
        let targetRaw = UInt32(keyCode)
        return catalog.first { !$0.isModifier && $0.rawCode == targetRaw }
    }

    /// Extracts sorted modifier keys present in `modifierFlags`.
    public static func modifierKeys(
        from modifierFlags: NSEvent.ModifierFlags,
        catalog: [ShortcutKeyViewModel]
    ) -> [ShortcutKeyViewModel] {
        let masked = modifierFlags.intersection(relevantModifiers)
        var codes: [Int32] = []
        if masked.contains(.control) { codes.append(vcControl) }
        if masked.contains(.option) { codes.append(vcAlt) }
        if masked.contains(.shift) { codes.append(vcShift) }
        if masked.contains(.command) { codes.append(vcMeta) }
        return normalize(codes: codes, catalog: catalog)
    }

    /// Captures a shortcut combination on `.keyDown` inside `SetShortcutKeysDialog`.
    public static func captureOnKeyDown(
        keyCode: UInt16,
        modifierFlags: NSEvent.ModifierFlags,
        catalog: [ShortcutKeyViewModel]
    ) -> [ShortcutKeyViewModel]? {
        guard let mainKey = nonModifierKey(forMacKeyCode: keyCode, catalog: catalog) else {
            return nil
        }
        var codes = modifierKeys(from: modifierFlags, catalog: catalog).map(\.code)
        codes.append(mainKey.code)
        return normalize(codes: codes, catalog: catalog)
    }

    /// Captures modifier-only feedback on `.flagsChanged` ONLY when at least one modifier was added
    /// (pressing down), never when releasing modifiers after a key combo has been captured.
    public static func captureOnFlagsChanged(
        previousFlags: NSEvent.ModifierFlags,
        currentFlags: NSEvent.ModifierFlags,
        catalog: [ShortcutKeyViewModel]
    ) -> [ShortcutKeyViewModel]? {
        let prev = previousFlags.intersection(relevantModifiers)
        let curr = currentFlags.intersection(relevantModifiers)
        let added = curr.subtracting(prev)
        guard !added.isEmpty else {
            return nil
        }
        return modifierKeys(from: curr, catalog: catalog)
    }

    /// Converts a persisted binding into a Carbon `RegisterEventHotKey` spec.
    ///
    /// Returns `nil` for:
    /// - empty bindings or reserved-paste conflicts,
    /// - `hideWindow` (never globally swallowed via Carbon so bare `Esc` never breaks other apps),
    /// - modifier-only bindings or multi-non-modifier bindings (Carbon requires 1 trigger key),
    /// - bare unmodified typing keys other than function keys (`F1..F20`).
    public static func carbonSpec(for binding: ShortcutBindingViewModel) -> CarbonHotKeySpec? {
        guard binding.action != .paste,
              binding.action != .hideWindow,
              !binding.hasReservedPasteConflict,
              !binding.keys.isEmpty
        else {
            return nil
        }

        let nonModifiers = binding.keys.filter { !$0.isModifier }
        guard nonModifiers.count == 1, let triggerKey = nonModifiers.first else {
            return nil
        }

        var carbonModifiers: UInt32 = 0
        for key in binding.keys where key.isModifier {
            switch key.code {
            case vcControl: carbonModifiers |= UInt32(controlKey)
            case vcAlt: carbonModifiers |= UInt32(optionKey)
            case vcShift: carbonModifiers |= UInt32(shiftKey)
            case vcMeta: carbonModifiers |= UInt32(cmdKey)
            default: break
            }
        }

        let isFunctionKey = isFunctionKeyCode(triggerKey.code)
        guard carbonModifiers != 0 || isFunctionKey else {
            return nil
        }

        return CarbonHotKeySpec(keyCode: triggerKey.rawCode, modifiers: carbonModifiers)
    }

    /// Whether `keys` can actually be dispatched at runtime on macOS for `action`.
    ///
    /// - Empty is always supported (unassigns/clears the action).
    /// - `hideWindow` is observed via `.keyDown` monitors, so it requires exactly one non-modifier
    ///   key (with or without modifiers, e.g. `Esc` or `⇧⌘H`).
    /// - All other editable global actions use Carbon `RegisterEventHotKey`, so they must yield a
    ///   valid `CarbonHotKeySpec` (one non-modifier key with at least one modifier, or `F1..F20`).
    public static func isSupportedBinding(
        action: ShortcutAction,
        keys: [ShortcutKeyViewModel]
    ) -> Bool {
        if keys.isEmpty {
            return true
        }
        if action == .hideWindow {
            return keys.filter { !$0.isModifier }.count == 1
        }
        let probe = ShortcutBindingViewModel(
            action: action,
            keys: keys,
            hasReservedPasteConflict: false
        )
        return carbonSpec(for: probe) != nil
    }

    /// Checks whether a local/passive AppKit `.keyDown` event exactly matches `binding`.
    public static func matchesEvent(
        binding: ShortcutBindingViewModel,
        keyCode: UInt16,
        modifierFlags: NSEvent.ModifierFlags,
        catalog: [ShortcutKeyViewModel]
    ) -> Bool {
        guard !binding.keys.isEmpty, !binding.hasReservedPasteConflict else {
            return false
        }
        guard let pressed = captureOnKeyDown(
            keyCode: keyCode,
            modifierFlags: modifierFlags,
            catalog: catalog
        ) else {
            return false
        }
        let pressedCodes = pressed.map(\.code).sorted()
        let bindingCodes = binding.keys.map(\.code).sorted()
        return pressedCodes == bindingCodes
    }

    /// Converts the configured `paste` shortcut (default `⌘V`) into a `CGEvent` keyCode + flags.
    public static func cgEventSpec(
        for keys: [ShortcutKeyViewModel]
    ) -> (keyCode: CGKeyCode, flags: CGEventFlags)? {
        let nonModifiers = keys.filter { !$0.isModifier }
        guard let trigger = nonModifiers.first else {
            return nil
        }
        var flags: CGEventFlags = []
        for key in keys where key.isModifier {
            switch key.code {
            case vcControl: flags.insert(.maskControl)
            case vcAlt: flags.insert(.maskAlternate)
            case vcShift: flags.insert(.maskShift)
            case vcMeta: flags.insert(.maskCommand)
            default: break
            }
        }
        return (CGKeyCode(trigger.rawCode), flags)
    }

    public static func isFunctionKeyCode(_ code: Int32) -> Bool {
        (59...68).contains(code) || code == 87 || code == 88 || (91...93).contains(code) || (99...103).contains(code)
    }
}

/// Manages system-wide macOS hotkeys via Carbon `RegisterEventHotKey` (zero Accessibility prompt
/// required for window/action toggles) plus non-swallowing `hide_window` observation.
///
/// Dynamically tracks the persisted `ShortcutsSnapshot`, automatically unregisters all Carbon
/// hotkeys while `SetShortcutKeysDialog` is capturing a new binding, and suppresses re-entrant
/// triggers during simulated paste keystroke injection (issue #4500).
public final class GlobalHotKeyManager {
    /// Legacy display constant retained for diagnostic logging.
    public static let defaultDisplayString = "⇧⌘Space"

    private let onAction: (ShortcutAction) -> Void
    private var eventHandlerRef: EventHandlerRef?
    private var registeredHotKeyRefs: [ShortcutAction: EventHotKeyRef] = [:]
    private var actionByHotKeyID: [UInt32: ShortcutAction] = [:]
    private var nextHotKeyID: UInt32 = 1

    private var currentSnapshot: ShortcutsSnapshot?
    private var currentCatalog: [ShortcutKeyViewModel] = []
    private var isSuspended: Bool = false
    private var suppressUntilUptime: TimeInterval = 0

    public private(set) var registeredActions: Set<ShortcutAction> = []
    public private(set) var failedActions: Set<ShortcutAction> = []
    /// Invoked after active hotkey registrations finish syncing with the current set of actions
    /// that failed to register with the OS.
    public var onFailedActionsChanged: ((Set<ShortcutAction>) -> Void)?

    /// Convenience initializer for legacy single-action callers.
    public convenience init(onTrigger: @escaping () -> Void) {
        self.init { action in
            if action == .showSearch {
                onTrigger()
            }
        }
    }

    public init(onAction: @escaping (ShortcutAction) -> Void) {
        self.onAction = onAction
    }

    deinit {
        unregisterAll()
    }

    /// Applies a new persisted shortcuts snapshot, re-registering all eligible Carbon hotkeys.
    public func apply(snapshot: ShortcutsSnapshot, catalog: [ShortcutKeyViewModel]) {
        self.currentSnapshot = snapshot
        self.currentCatalog = catalog
        syncRegistrations()
    }

    /// Suspends or resumes global hotkey firing (used while `SetShortcutKeysDialog` is capturing
    /// keyboard input so pressing an existing shortcut records it instead of triggering it).
    public func setSuspended(_ suspended: Bool) {
        guard isSuspended != suspended else { return }
        isSuspended = suspended
        syncRegistrations()
    }

    /// Temporarily suppresses global hotkey dispatch while CrossPaste injects a simulated paste
    /// keystroke (issue #4500 safety net).
    public func suppressTemporarily(for duration: TimeInterval = 0.25) {
        let deadline = ProcessInfo.processInfo.systemUptime + duration
        if deadline > suppressUntilUptime {
            suppressUntilUptime = deadline
        }
    }

    /// Legacy single-hotkey registration entry point retained for compatibility with existing tests.
    @discardableResult
    public func register(
        keyCode: UInt32 = UInt32(kVK_Space),
        modifiers: UInt32 = UInt32(shiftKey | cmdKey)
    ) -> Bool {
        unregisterAll()
        guard installEventHandlerIfNeeded() else { return false }
        let ok = registerHotKey(
            action: .showSearch,
            spec: CarbonHotKeySpec(keyCode: keyCode, modifiers: modifiers)
        )
        if !ok {
            unregisterAll()
        }
        return ok
    }

    public func unregister() {
        unregisterAll()
    }

    public func unregisterAll() {
        for ref in registeredHotKeyRefs.values {
            UnregisterEventHotKey(ref)
        }
        registeredHotKeyRefs.removeAll()
        actionByHotKeyID.removeAll()
        registeredActions.removeAll()
        failedActions.removeAll()
        if let eventHandlerRef {
            RemoveEventHandler(eventHandlerRef)
            self.eventHandlerRef = nil
        }
    }

    private func syncRegistrations() {
        unregisterAll()
        guard !isSuspended, let snapshot = currentSnapshot else {
            return
        }
        defer {
            onFailedActionsChanged?(failedActions)
        }

        let specs: [(ShortcutAction, CarbonHotKeySpec)] = snapshot.bindings.compactMap { binding in
            guard let spec = MacShortcutKeyMapper.carbonSpec(for: binding) else {
                return nil
            }
            return (binding.action, spec)
        }
        guard !specs.isEmpty else {
            return
        }
        guard installEventHandlerIfNeeded() else {
            failedActions = Set(specs.map(\.0))
            ShellLogger.warn(
                "GlobalHotKeyManager",
                "Failed to install Carbon hotkey event handler; \(failedActions.count) shortcut(s) unavailable"
            )
            return
        }

        for (action, spec) in specs {
            if registerHotKey(action: action, spec: spec) {
                registeredActions.insert(action)
            } else {
                failedActions.insert(action)
                ShellLogger.warn(
                    "GlobalHotKeyManager",
                    "Failed to register global hotkey for \(action.localizationKey) (keyCode=\(spec.keyCode), modifiers=\(spec.modifiers))"
                )
            }
        }
        ShellLogger.debug(
            "GlobalHotKeyManager",
            "Synced Carbon hotkeys (registered=\(registeredActions.count), failed=\(failedActions.count))"
        )
    }

    private func installEventHandlerIfNeeded() -> Bool {
        if eventHandlerRef != nil {
            return true
        }
        var eventType = EventTypeSpec(
            eventClass: OSType(kEventClassKeyboard),
            eventKind: UInt32(kEventHotKeyPressed)
        )
        let userData = Unmanaged.passUnretained(self).toOpaque()
        let status = InstallEventHandler(
            GetApplicationEventTarget(),
            { _, eventRef, userData in
                guard let userData, let eventRef else { return noErr }
                var hotKeyID = EventHotKeyID()
                let paramStatus = GetEventParameter(
                    eventRef,
                    EventParamName(kEventParamDirectObject),
                    EventParamType(typeEventHotKeyID),
                    nil,
                    MemoryLayout<EventHotKeyID>.size,
                    nil,
                    &hotKeyID
                )
                guard paramStatus == noErr else { return noErr }
                let manager = Unmanaged<GlobalHotKeyManager>.fromOpaque(userData).takeUnretainedValue()
                manager.handleHotKeyPressed(id: hotKeyID.id)
                return noErr
            },
            1,
            &eventType,
            userData,
            &eventHandlerRef
        )
        return status == noErr
    }

    private func registerHotKey(action: ShortcutAction, spec: CarbonHotKeySpec) -> Bool {
        let id = nextHotKeyID
        nextHotKeyID &+= 1
        if nextHotKeyID == 0 {
            nextHotKeyID = 1
        }
        let hotKeyID = EventHotKeyID(signature: OSType(0x4350_484B), id: id) // 'CPHK'
        var hotKeyRef: EventHotKeyRef?
        let status = RegisterEventHotKey(
            spec.keyCode,
            spec.modifiers,
            hotKeyID,
            GetApplicationEventTarget(),
            0,
            &hotKeyRef
        )
        guard status == noErr, let hotKeyRef else {
            return false
        }
        registeredHotKeyRefs[action] = hotKeyRef
        actionByHotKeyID[id] = action
        return true
    }

    private func handleHotKeyPressed(id: UInt32) {
        guard !isSuspended else { return }
        if ProcessInfo.processInfo.systemUptime < suppressUntilUptime {
            return
        }
        guard let action = actionByHotKeyID[id] else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self, !self.isSuspended else { return }
            if ProcessInfo.processInfo.systemUptime < self.suppressUntilUptime {
                return
            }
            self.onAction(action)
        }
    }
}
