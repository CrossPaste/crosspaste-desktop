import AppKit
import ApplicationServices
import Carbon.HIToolbox
import CrossPasteFFI
import Darwin
import Foundation

/// Granular auto-paste / Accessibility trust scope for CrossPaste on macOS.
///
/// On macOS 27.3+, Apple split Accessibility into assistive-tech-only `Accessibility` and
/// `System & App Protection Override`, where users may grant either global control
/// (`.allApplications`) or per-app access via "Choose Apps" (`.selectedApplications`).
public enum AccessibilityTrustScope: Equatable, Sendable {
    /// Authorized to control all applications (on macOS < 27.3, equivalent to `AXIsProcessTrusted()`).
    case allApplications
    /// macOS 27.3+ per-app grant: authorized for at least one chosen app, not globally.
    case selectedApplications
    /// Not authorized to simulate paste keystrokes into other apps.
    case denied
}

/// Classifies the macOS System Settings Privacy & Security pane naming for
/// `kTCCServiceAccessibility` across OS releases so in-app instructions match the user's OS UI.
public enum MacOSAutoPastePermissionPane: Equatable, Sendable {
    /// macOS ≤ 26 (Tahoe and earlier): Privacy & Security > Accessibility.
    case accessibilityLegacy
    /// macOS 27.0 – 27.2: Privacy & Security > Device Control and Data Access.
    case deviceControlAndDataAccess
    /// macOS ≥ 27.3: Privacy & Security > System & App Protection Override.
    case systemAndAppProtectionOverride

    public static func resolve(
        for version: OperatingSystemVersion = ProcessInfo.processInfo.operatingSystemVersion
    ) -> Self {
        if version.majorVersion > 27 || (version.majorVersion == 27 && version.minorVersion >= 3) {
            return .systemAndAppProtectionOverride
        }
        if version.majorVersion == 27 {
            return .deviceControlAndDataAccess
        }
        return .accessibilityLegacy
    }

    public var settingsPathLocalizationKey: String {
        switch self {
        case .accessibilityLegacy:
            return "auto_paste_permission_path_legacy"
        case .deviceControlAndDataAccess:
            return "auto_paste_permission_path_macos27"
        case .systemAndAppProtectionOverride:
            return "auto_paste_permission_path_macos27_3"
        }
    }

    /// True on macOS 27.3+ where System Settings offers per-app ("Choose Apps") authorization
    /// alongside full system override.
    public var supportsPerAppSelection: Bool {
        self == .systemAndAppProtectionOverride
    }
}

/// Dynamically resolves macOS 27.3+ `AXUIElement.h` constants so CrossPaste compiles against older
/// macOS SDKs (14–26) while using the official system constants at runtime on macOS 27.3+.
private enum MacOS27AccessibilitySymbols {
    private static let rtldDefault = UnsafeMutableRawPointer(bitPattern: -2)

    static let targetBundleIdentifierKey: CFString? = loadCFStringConstant(
        "kAXTrustedCheckOptionTargetBundleIdentifier"
    )
    static let allApplicationsTarget: CFString? = loadCFStringConstant(
        "kAXTrustedCheckTargetAllApplications"
    )

    private static func loadCFStringConstant(_ symbolName: String) -> CFString? {
        guard let sym = dlsym(rtldDefault, symbolName) else { return nil }
        return sym
            .assumingMemoryBound(to: Unmanaged<CFString>?.self)
            .pointee?
            .takeUnretainedValue()
    }
}

public protocol AccessibilityPermissionChecking: Sendable {
    func isAccessibilityTrusted() -> Bool
    func isAccessibilityTrusted(forTargetBundleIdentifier bundleIdentifier: String?) -> Bool
    func accessibilityTrustScope() -> AccessibilityTrustScope
}

public extension AccessibilityPermissionChecking {
    func isAccessibilityTrusted(forTargetBundleIdentifier bundleIdentifier: String?) -> Bool {
        isAccessibilityTrusted()
    }

    func accessibilityTrustScope() -> AccessibilityTrustScope {
        isAccessibilityTrusted() ? .allApplications : .denied
    }
}

public struct SystemAccessibilityChecker: AccessibilityPermissionChecking {
    public init() {}

    public func isAccessibilityTrusted() -> Bool {
        AXIsProcessTrusted()
    }

    public func isAccessibilityTrusted(forTargetBundleIdentifier bundleIdentifier: String?) -> Bool {
        guard let targetKey = MacOS27AccessibilitySymbols.targetBundleIdentifierKey,
              let allAppsValue = MacOS27AccessibilitySymbols.allApplicationsTarget
        else {
            return AXIsProcessTrusted()
        }
        let targetValue: CFString
        if let bundleIdentifier, !bundleIdentifier.isEmpty {
            targetValue = bundleIdentifier as CFString
        } else {
            // Unbundled processes cannot be added via macOS 27.3 "Choose Apps", so auto-paste
            // requires global control (`kAXTrustedCheckTargetAllApplications`).
            targetValue = allAppsValue
        }
        let options = [targetKey: targetValue] as CFDictionary
        return AXIsProcessTrustedWithOptions(options)
    }

    public func accessibilityTrustScope() -> AccessibilityTrustScope {
        guard let targetKey = MacOS27AccessibilitySymbols.targetBundleIdentifierKey,
              let allAppsValue = MacOS27AccessibilitySymbols.allApplicationsTarget
        else {
            return AXIsProcessTrusted() ? .allApplications : .denied
        }
        let allAppsOptions = [targetKey: allAppsValue] as CFDictionary
        if AXIsProcessTrustedWithOptions(allAppsOptions) {
            return .allApplications
        }
        // Per macOS 27.3 `AXUIElement.h`, `AXIsProcessTrusted()` returns true if the user allowed
        // at least one target application even when global override is disabled.
        return AXIsProcessTrusted() ? .selectedApplications : .denied
    }
}

public protocol PasteKeystrokeDispatching: Sendable {
    func sendCommandV()
    func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags)
}

public extension PasteKeystrokeDispatching {
    func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags) {
        sendCommandV()
    }
}

public struct SystemPasteKeystrokeDispatcher: PasteKeystrokeDispatching {
    public init() {}

    /// Adds the left-hand device-dependent modifier bits (matching hardware and Kotlin
    /// `MacosApi.swift` `simulatePasteCommand`) so target apps and event taps observe standard
    /// modifier flags without injecting separate modifier keyDown/keyUp events.
    public static func withDeviceModifierBits(_ flags: CGEventFlags) -> CGEventFlags {
        var effective = flags
        if effective.contains(.maskCommand) {
            effective.insert(CGEventFlags(rawValue: 0x08))
        }
        if effective.contains(.maskShift) {
            effective.insert(CGEventFlags(rawValue: 0x02))
        }
        if effective.contains(.maskAlternate) {
            effective.insert(CGEventFlags(rawValue: 0x20))
        }
        if effective.contains(.maskControl) {
            effective.insert(CGEventFlags(rawValue: 0x01))
        }
        return effective
    }

    public func sendCommandV() {
        sendPasteKeystroke(keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand)
    }

    public func sendPasteKeystroke(keyCode: CGKeyCode, flags: CGEventFlags) {
        let effectiveFlags = Self.withDeviceModifierBits(flags)
        let source = CGEventSource(stateID: .combinedSessionState)
        // Hold back local keyboard events while the synthetic paste chord goes out so user key
        // presses cannot slip between keyDown and keyUp and alter the shortcut (Kotlin
        // `MacosApi.swift` `simulatePasteCommand`).
        source?.setLocalEventsFilterDuringSuppressionState(
            [.permitLocalMouseEvents, .permitSystemDefinedEvents],
            state: .eventSuppressionStateSuppressionInterval
        )
        guard
            let keyDown = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: true),
            let keyUp = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: false)
        else {
            return
        }
        keyDown.flags = effectiveFlags
        keyUp.flags = effectiveFlags
        keyDown.post(tap: .cghidEventTap)
        keyUp.post(tap: .cghidEventTap)
    }
}

/// Waits until no hardware modifier keys (`⌃`, `⌥`, `⇧`, `⌘`) are held down, then waits a brief
/// delivery settle window (50 ms), matching Kotlin `DesktopShortcutKeysListener.awaitKeysReleased`.
/// Prevents held shortcut modifiers from merging into a simulated paste keystroke.
public enum ShortcutKeyReleaseWaiter {
    public static let trackedModifierFlags: CGEventFlags = [
        .maskShift,
        .maskControl,
        .maskAlternate,
        .maskCommand,
    ]

    public static func waitUntilModifiersReleased(
        timeout: Duration = .milliseconds(500),
        pollInterval: Duration = .milliseconds(15),
        deliveryDelay: Duration = .milliseconds(50),
        readFlags: @Sendable () -> CGEventFlags = {
            CGEventSource.flagsState(.hidSystemState)
        }
    ) async {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: timeout)
        while !readFlags().intersection(trackedModifierFlags).isEmpty && clock.now < deadline {
            try? await Task.sleep(for: pollInterval)
        }
        if deliveryDelay > .zero {
            try? await Task.sleep(for: deliveryDelay)
        }
    }

    /// Waits for held modifier keys (such as `⌃` during `⌃+1..9` quick paste) to release before
    /// posting a synthetic paste shortcut. Returns immediately with zero delay when no tracked
    /// modifiers are currently down (e.g. `Enter` or double-click).
    public static func waitIfModifiersHeld(
        timeout: Duration = .milliseconds(500),
        pollInterval: Duration = .milliseconds(15),
        deliveryDelay: Duration = .milliseconds(50),
        readFlags: @Sendable () -> CGEventFlags = {
            CGEventSource.flagsState(.hidSystemState)
        }
    ) async {
        guard !readFlags().intersection(trackedModifierFlags).isEmpty else {
            return
        }
        await waitUntilModifiersReleased(
            timeout: timeout,
            pollInterval: pollInterval,
            deliveryDelay: deliveryDelay,
            readFlags: readFlags
        )
    }
}

/// Lightweight snapshot of the frontmost target application captured when a paste command starts
/// and re-verified right before dispatching synthetic paste keystrokes.
public struct FrontmostApplicationIdentity: Equatable, Sendable {
    public let processIdentifier: pid_t
    public let bundleIdentifier: String?

    public init(processIdentifier: pid_t, bundleIdentifier: String?) {
        self.processIdentifier = processIdentifier
        self.bundleIdentifier = bundleIdentifier
    }

    @MainActor
    public static func current() -> Self? {
        guard let app = NSWorkspace.shared.frontmostApplication, !app.isTerminated else {
            return nil
        }
        return Self(
            processIdentifier: app.processIdentifier,
            bundleIdentifier: app.bundleIdentifier
        )
    }
}

public enum GlobalShortcutPasteResult: Equatable, Sendable {
    case noOp
    case pastedAutomatically
    case copiedManualPasteRequired
    case failed
}

public enum PasteDispatchResult: Equatable, Sendable {
    case pastedAutomatically(pasteId: Int64)
    case copiedManualPasteRequired(pasteId: Int64)
    case failed(message: String)
}

/// Shared serial queue for UI-initiated clipboard writes (`pasteSelected`, `copyPaste`, `cutPaste`,
/// and global shortcut paste) so a newly triggered copy/cut/paste always executes strictly after
/// any already-running FFI write from a cancelled sequential paste batch.
public enum ClipboardWriteQueue {
    public static let shared = DispatchQueue(
        label: "com.crosspaste.macos.clipboard-write",
        qos: .userInitiated
    )
}

private final class PasteCancellationTokenBox: @unchecked Sendable {
    private let lock = NSLock()
    private var currentToken: UInt64 = 0

    func advance() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        currentToken &+= 1
        return currentToken
    }

    func isCurrent(_ token: UInt64) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return currentToken == token
    }
}

/// Coordinates writing a selected paste via `AppHost.copyPaste(..., updateCreateTime: true)`
/// (matching Kotlin Search Window paste semantics), hiding the panel, restoring focus to the
/// previously active application, waiting for held modifiers (such as `⌃` in `⌃+1..9`) to release,
/// verifying that the captured target is actually frontmost before posting the configured paste
/// shortcut, and degrading to clipboard-only copy when Accessibility permission or target focus
/// cannot be confirmed.
///
/// Only one paste operation may be in flight at a time so overlapping submissions cannot overwrite
/// each other's clipboard contents before the paste keystroke is dispatched.
@MainActor
public final class PasteActionController {
    public private(set) var isPasteInFlight: Bool = false

    private let workQueue: DispatchQueue
    private let permissionChecker: AccessibilityPermissionChecking
    private let keystrokeDispatcher: PasteKeystrokeDispatching
    private let waitForModifiersRelease: @Sendable () async -> Void
    private let focusRestoreDelay: Duration
    private let focusPollInterval: Duration
    private let focusRestoreTimeout: Duration
    private let sequentialPasteInterval: Duration
    private var activePasteTask: Task<Void, Never>?
    private var activePasteToken: UInt64 = 0
    private let tokenBox = PasteCancellationTokenBox()

    public init(
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        keystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher(),
        focusRestoreDelay: Duration = .milliseconds(40),
        focusPollInterval: Duration = .milliseconds(15),
        focusRestoreTimeout: Duration = .milliseconds(250),
        sequentialPasteInterval: Duration = .milliseconds(1000),
        workQueue: DispatchQueue = ClipboardWriteQueue.shared,
        waitForModifiersRelease: @escaping @Sendable () async -> Void = {
            await ShortcutKeyReleaseWaiter.waitIfModifiersHeld()
        }
    ) {
        self.permissionChecker = permissionChecker
        self.keystrokeDispatcher = keystrokeDispatcher
        self.focusRestoreDelay = focusRestoreDelay
        self.focusPollInterval = focusPollInterval
        self.focusRestoreTimeout = focusRestoreTimeout
        self.sequentialPasteInterval = sequentialPasteInterval
        self.workQueue = workQueue
        self.waitForModifiersRelease = waitForModifiersRelease
    }

    @discardableResult
    public func performPaste(
        pasteId: Int64,
        mode: PasteWriteMode,
        host: AppHostProtocol,
        onBeforeFocusRestore: @escaping @MainActor () -> Void,
        restoreFocus: @escaping @MainActor () -> Bool,
        isTargetFrontmost: @escaping @MainActor () -> Bool,
        onComplete: @escaping @MainActor (PasteDispatchResult) -> Void,
        updateCreateTime: Bool = true,
        pasteSpec: (keyCode: CGKeyCode, flags: CGEventFlags)? = nil,
        targetBundleIdentifier: String? = nil,
        onBeforeSendKeystroke: (@MainActor () -> Void)? = nil
    ) -> Bool {
        performSequentialPaste(
            pasteIds: [pasteId],
            mode: mode,
            host: host,
            onBeforeFocusRestore: onBeforeFocusRestore,
            restoreFocus: restoreFocus,
            isTargetFrontmost: isTargetFrontmost,
            onComplete: onComplete,
            updateCreateTime: updateCreateTime,
            pasteSpec: pasteSpec,
            targetBundleIdentifier: targetBundleIdentifier,
            onBeforeSendKeystroke: onBeforeSendKeystroke
        )
    }

    /// Cancels any in-flight sequential paste batch (for example when the user reopens the Search
    /// Window to start a new selection/paste) so remaining queued items stop immediately.
    public func cancelPendingSequence() {
        activePasteToken = tokenBox.advance()
        activePasteTask?.cancel()
        activePasteTask = nil
        isPasteInFlight = false
    }

    /// Pastes one or more selected items in order into the previously active application,
    /// matching Kotlin `MacAppWindowManager.hideSearchWindowAndPaste(size, preparePaste)`:
    /// writes item 0 (with `updateCreateTime = true` by default for Search Window parity), hides
    /// the search window and activates the previous app, waits for any held shortcut modifiers to
    /// release, pastes item 0 using the configured paste shortcut, and then pastes each remaining
    /// item after `sequentialPasteInterval` (1000 ms).
    @discardableResult
    public func performSequentialPaste(
        pasteIds: [Int64],
        mode: PasteWriteMode,
        host: AppHostProtocol,
        onBeforeFocusRestore: @escaping @MainActor () -> Void,
        restoreFocus: @escaping @MainActor () -> Bool,
        isTargetFrontmost: @escaping @MainActor () -> Bool,
        onComplete: @escaping @MainActor (PasteDispatchResult) -> Void,
        updateCreateTime: Bool = true,
        pasteSpec: (keyCode: CGKeyCode, flags: CGEventFlags)? = nil,
        targetBundleIdentifier: String? = nil,
        onBeforeSendKeystroke: (@MainActor () -> Void)? = nil
    ) -> Bool {
        guard !isPasteInFlight, let firstId = pasteIds.first else {
            return false
        }
        isPasteInFlight = true
        let token = tokenBox.advance()
        activePasteToken = token
        let effectiveSpec = pasteSpec ?? (keyCode: CGKeyCode(kVK_ANSI_V), flags: .maskCommand)

        activePasteTask = Task { @MainActor [weak self, permissionChecker, keystrokeDispatcher] in
            guard let self else { return }

            @MainActor
            func finish(_ result: PasteDispatchResult) {
                guard self.activePasteToken == token else { return }
                self.activePasteTask = nil
                self.isPasteInFlight = false
                onComplete(result)
            }

            guard let firstResult = await self.writePasteOffMain(
                pasteId: firstId,
                mode: mode,
                updateCreateTime: updateCreateTime,
                host: host,
                token: token
            ) else {
                return
            }
            guard self.activePasteToken == token, !Task.isCancelled else { return }

            let firstOutcome: PasteWriteOutcome
            switch firstResult {
            case let .success(outcome):
                guard outcome.writtenToClipboard else {
                    ShellLogger.warn("PasteActionController", "Failed to write paste \(firstId) to clipboard")
                    finish(.failed(message: "Failed to write item to clipboard."))
                    return
                }
                firstOutcome = outcome
            case let .failure(error):
                let detail = if let cpError = error as? CrossPasteError {
                    AppLifecycleController.describe(cpError)
                } else {
                    error.localizedDescription
                }
                ShellLogger.warn("PasteActionController", "Paste \(firstId) failed: \(detail)")
                finish(.failed(message: detail))
                return
            }

            let accessibilityTrusted = permissionChecker.isAccessibilityTrusted(
                forTargetBundleIdentifier: targetBundleIdentifier
            )
            let canAutoPaste = firstOutcome.readyToPaste && accessibilityTrusted

            onBeforeFocusRestore()
            let activationRequested = restoreFocus()

            guard canAutoPaste, activationRequested else {
                ShellLogger.debug(
                    "PasteActionController",
                    "Degrading paste \(firstId) to manual paste (readyToPaste=\(firstOutcome.readyToPaste), accessibilityTrusted=\(accessibilityTrusted), activationRequested=\(activationRequested))"
                )
                finish(.copiedManualPasteRequired(pasteId: firstId))
                return
            }

            let focused = await self.waitForTargetFocus(isTargetFrontmost: isTargetFrontmost)
            guard self.activePasteToken == token, !Task.isCancelled else { return }
            guard focused else {
                ShellLogger.debug(
                    "PasteActionController",
                    "Target app did not regain focus in time for paste \(firstId); falling back to manual paste"
                )
                finish(.copiedManualPasteRequired(pasteId: firstId))
                return
            }

            // Give the target app a brief settle moment, wait for any held shortcut modifiers
            // (e.g. `Ctrl` during `Ctrl+1..9`) to clear, then re-verify focus right before
            // posting the synthetic paste keystroke.
            try? await Task.sleep(for: self.focusRestoreDelay)
            guard self.activePasteToken == token, !Task.isCancelled else { return }
            await self.waitForModifiersRelease()
            guard self.activePasteToken == token, !Task.isCancelled else { return }
            guard isTargetFrontmost() else {
                finish(.copiedManualPasteRequired(pasteId: firstId))
                return
            }

            onBeforeSendKeystroke?()
            keystrokeDispatcher.sendPasteKeystroke(
                keyCode: effectiveSpec.keyCode,
                flags: effectiveSpec.flags
            )
            var lastPastedId = firstId

            if pasteIds.count > 1 {
                for nextId in pasteIds.dropFirst() {
                    try? await Task.sleep(for: self.sequentialPasteInterval)
                    guard self.activePasteToken == token, !Task.isCancelled else { return }
                    guard isTargetFrontmost() else {
                        finish(.pastedAutomatically(pasteId: lastPastedId))
                        return
                    }
                    guard let nextResult = await self.writePasteOffMain(
                        pasteId: nextId,
                        mode: mode,
                        updateCreateTime: updateCreateTime,
                        host: host,
                        token: token
                    ) else {
                        return
                    }
                    guard self.activePasteToken == token, !Task.isCancelled else { return }
                    guard case let .success(outcome) = nextResult,
                          outcome.writtenToClipboard,
                          outcome.readyToPaste
                    else {
                        continue
                    }
                    guard isTargetFrontmost() else {
                        finish(.copiedManualPasteRequired(pasteId: nextId))
                        return
                    }
                    onBeforeSendKeystroke?()
                    keystrokeDispatcher.sendPasteKeystroke(
                        keyCode: effectiveSpec.keyCode,
                        flags: effectiveSpec.flags
                    )
                    lastPastedId = nextId
                }
            }

            finish(.pastedAutomatically(pasteId: lastPastedId))
        }

        return true
    }

    private func writePasteOffMain(
        pasteId: Int64,
        mode: PasteWriteMode,
        updateCreateTime: Bool,
        host: AppHostProtocol,
        token: UInt64
    ) async -> Result<PasteWriteOutcome, Error>? {
        let tokenBox = self.tokenBox
        return await withCheckedContinuation { continuation in
            workQueue.async {
                guard tokenBox.isCurrent(token) else {
                    continuation.resume(returning: nil)
                    return
                }
                do {
                    let outcome = try host.copyPaste(
                        pasteId: pasteId,
                        mode: mode,
                        updateCreateTime: updateCreateTime
                    )
                    continuation.resume(returning: .success(outcome))
                } catch {
                    continuation.resume(returning: .failure(error))
                }
            }
        }
    }

    private func waitForTargetFocus(isTargetFrontmost: @MainActor () -> Bool) async -> Bool {
        if isTargetFrontmost() {
            return true
        }
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: focusRestoreTimeout)
        while clock.now < deadline {
            try? await Task.sleep(for: focusPollInterval)
            if isTargetFrontmost() {
                return true
            }
        }
        return isTargetFrontmost()
    }

    public static func openAccessibilitySettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
            NSWorkspace.shared.open(url)
        }
    }

    /// Executes a global shortcut paste (`pastePlainText`, `pastePrimaryType`, `pasteLocalLast`,
    /// `pasteRemoteLast`), verifying that the originally authorized frontmost target application
    /// is still frontmost after the asynchronous clipboard write and modifier-release wait before
    /// posting the synthetic paste keystroke.
    public static func executeGlobalShortcutPaste(
        kind: ShortcutPasteKind,
        host: AppHostProtocol,
        pasteSpec: (keyCode: CGKeyCode, flags: CGEventFlags),
        permissionChecker: AccessibilityPermissionChecking = SystemAccessibilityChecker(),
        keystrokeDispatcher: PasteKeystrokeDispatching = SystemPasteKeystrokeDispatcher(),
        workQueue: DispatchQueue = ClipboardWriteQueue.shared,
        frontmostApplicationProvider: @escaping @MainActor () -> FrontmostApplicationIdentity? = {
            FrontmostApplicationIdentity.current()
        },
        waitForModifiersRelease: @escaping @Sendable () async -> Void = {
            await ShortcutKeyReleaseWaiter.waitUntilModifiersReleased()
        },
        onBeforeSendKeystroke: (@MainActor () -> Void)? = nil,
        onComplete: @escaping @MainActor (GlobalShortcutPasteResult) -> Void
    ) {
        let initialTarget = frontmostApplicationProvider()

        workQueue.async {
            do {
                let outcome = try host.prepareShortcutPaste(kind: kind)
                guard let outcome, outcome.writtenToClipboard else {
                    Task { @MainActor in
                        onComplete(.noOp)
                    }
                    return
                }

                let isTrusted: Bool
                if let initialTarget {
                    isTrusted = permissionChecker.isAccessibilityTrusted(
                        forTargetBundleIdentifier: initialTarget.bundleIdentifier
                    )
                } else {
                    isTrusted = false
                }

                Task { @MainActor in
                    guard outcome.readyToPaste, isTrusted, let initialTarget else {
                        onComplete(.copiedManualPasteRequired)
                        return
                    }

                    // Wait for the user's held shortcut modifiers to release before injecting
                    // the paste keystroke (matching Kotlin `awaitShortcutReleased`).
                    await waitForModifiersRelease()

                    // Re-verify that the same authorized target app is still frontmost right
                    // before posting synthetic keystrokes so focus changes during clipboard write
                    // or modifier release degrade cleanly to manual paste.
                    guard frontmostApplicationProvider() == initialTarget else {
                        onComplete(.copiedManualPasteRequired)
                        return
                    }

                    onBeforeSendKeystroke?()
                    keystrokeDispatcher.sendPasteKeystroke(
                        keyCode: pasteSpec.keyCode,
                        flags: pasteSpec.flags
                    )
                    onComplete(.pastedAutomatically)
                }
            } catch {
                Task { @MainActor in
                    onComplete(.failed)
                }
            }
        }
    }
}
