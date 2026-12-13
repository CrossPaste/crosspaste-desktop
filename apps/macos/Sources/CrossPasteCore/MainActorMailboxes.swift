import CrossPasteFFI
import Foundation

/// Thread-safe latest-value coalescing mailbox bridging background Rust callbacks onto `@MainActor`.
///
/// Rapid pushes overwrite any undrained older value and schedule at most one `@MainActor` wakeup.
/// Calling `invalidate()` synchronously marks the mailbox inactive and drops any buffered value so
/// a detached store or closed window never receives stale updates.
public final class MainActorCoalescingMailbox<Value: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var pending: Value?
    private var drainScheduled = false
    private var active = true
    private let onDeliver: @MainActor (Value) -> Void

    public init(onDeliver: @escaping @MainActor (Value) -> Void) {
        self.onDeliver = onDeliver
    }

    public var isActive: Bool {
        lock.lock()
        defer { lock.unlock() }
        return active
    }

    public func push(_ value: Value) {
        let shouldSchedule: Bool = {
            lock.lock()
            defer { lock.unlock() }
            guard active else { return false }
            pending = value
            if drainScheduled {
                return false
            }
            drainScheduled = true
            return true
        }()

        guard shouldSchedule else { return }

        Task { @MainActor [weak self] in
            self?.drainOnMainActor()
        }
    }

    public func invalidate() {
        lock.lock()
        active = false
        pending = nil
        lock.unlock()
    }

    @MainActor
    private func drainOnMainActor() {
        while true {
            let next: Value? = {
                lock.lock()
                defer { lock.unlock() }
                guard active else {
                    pending = nil
                    drainScheduled = false
                    return nil
                }
                if let value = pending {
                    pending = nil
                    return value
                }
                drainScheduled = false
                return nil
            }()

            guard let value = next else { return }
            onDeliver(value)
        }
    }
}

/// Thread-safe FIFO event queue with single-wakeup coalescing bridging discrete background Rust
/// event streams (such as `NotificationListener`) onto `@MainActor`.
///
/// Unlike `MainActorCoalescingMailbox`, pushing a new event never overwrites earlier undrained
/// events. Calling `invalidate()` synchronously drops all buffered events and stops delivery even
/// if triggered from inside an `onDeliver` callback.
public final class MainActorEventQueue<Event: Sendable>: @unchecked Sendable {
    private let lock = NSLock()
    private var queue: [Event] = []
    private var headIndex = 0
    private var drainScheduled = false
    private var active = true
    private let onDeliver: @MainActor (Event) -> Void

    public init(onDeliver: @escaping @MainActor (Event) -> Void) {
        self.onDeliver = onDeliver
    }

    public var isActive: Bool {
        lock.lock()
        defer { lock.unlock() }
        return active
    }

    public func push(_ event: Event) {
        let shouldSchedule: Bool = {
            lock.lock()
            defer { lock.unlock() }
            guard active else { return false }
            queue.append(event)
            if drainScheduled {
                return false
            }
            drainScheduled = true
            return true
        }()

        guard shouldSchedule else { return }

        Task { @MainActor [weak self] in
            self?.drainOnMainActor()
        }
    }

    public func invalidate() {
        lock.lock()
        active = false
        queue.removeAll(keepingCapacity: false)
        headIndex = 0
        lock.unlock()
    }

    @MainActor
    private func drainOnMainActor() {
        while true {
            let next: Event? = {
                lock.lock()
                defer { lock.unlock() }
                guard active else {
                    queue.removeAll(keepingCapacity: false)
                    headIndex = 0
                    drainScheduled = false
                    return nil
                }
                guard headIndex < queue.count else {
                    if !queue.isEmpty {
                        queue.removeAll(keepingCapacity: false)
                        headIndex = 0
                    }
                    drainScheduled = false
                    return nil
                }
                let event = queue[headIndex]
                headIndex += 1
                if headIndex == queue.count {
                    queue.removeAll(keepingCapacity: false)
                    headIndex = 0
                } else if headIndex >= 64 && headIndex * 2 >= queue.count {
                    queue.removeFirst(headIndex)
                    headIndex = 0
                }
                return event
            }()

            guard let event = next else { return }
            onDeliver(event)
        }
    }
}

// MARK: - Thin FFI Listener Bridges

/// Coalescing bridge for `HistoryListener`.
final class HistoryListenerBridge: HistoryListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<HistorySnapshot>

    init(onDeliver: @escaping @MainActor (HistorySnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onSnapshot(snapshot: HistorySnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `SyncProgressListener`.
final class SyncProgressListenerBridge: SyncProgressListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<SyncProgressSnapshot>

    init(onDeliver: @escaping @MainActor (SyncProgressSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onSnapshot(snapshot: SyncProgressSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `DevicesListener`.
final class DevicesListenerBridge: DevicesListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<DevicesSnapshot>

    init(onDeliver: @escaping @MainActor (DevicesSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onDevicesChanged(snapshot: DevicesSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `SettingsListener`.
final class SettingsListenerBridge: SettingsListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<SettingsSnapshot>

    init(onDeliver: @escaping @MainActor (SettingsSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onSnapshot(snapshot: SettingsSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `NetworkInterfacesListener`.
final class NetworkInterfacesListenerBridge: NetworkInterfacesListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<NetworkInterfacesSnapshot>

    init(onDeliver: @escaping @MainActor (NetworkInterfacesSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onSnapshot(snapshot: NetworkInterfacesSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `LocaleListener`.
final class LocaleListenerBridge: LocaleListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<LocaleSnapshot>

    init(onDeliver: @escaping @MainActor (LocaleSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onLocaleChanged(snapshot: LocaleSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `ShortcutsListener`.
final class ShortcutsListenerBridge: ShortcutsListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<ShortcutsSnapshot>

    init(onDeliver: @escaping @MainActor (ShortcutsSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onSnapshot(snapshot: ShortcutsSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `NotificationCenterListener`.
final class NotificationCenterListenerBridge: NotificationCenterListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<NotificationCenterSnapshot>

    init(onDeliver: @escaping @MainActor (NotificationCenterSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onSnapshot(snapshot: NotificationCenterSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `PluginsListener`.
final class PluginsListenerBridge: PluginsListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<PluginListSnapshot>

    init(onDeliver: @escaping @MainActor (PluginListSnapshot) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onPluginsChanged(snapshot: PluginListSnapshot) {
        mailbox.push(snapshot)
    }
}

/// Coalescing bridge for `TransferProgressListener`.
final class TransferProgressListenerBridge: TransferProgressListener, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<Double>

    init(onUpdate: @escaping @MainActor (Double) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onUpdate)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func onProgress(progress: Float) {
        let clamped = progress.isFinite ? Double(min(max(progress, 0), 1)) : 0.0
        mailbox.push(clamped)
    }
}

/// Ordered FIFO event bridge for discrete `NotificationListener` events.
final class NotificationListenerBridge: NotificationListener, @unchecked Sendable {
    private let queue: MainActorEventQueue<UiNotification>

    init(onDeliver: @escaping @MainActor (UiNotification) -> Void) {
        self.queue = MainActorEventQueue(onDeliver: onDeliver)
    }

    func invalidate() {
        queue.invalidate()
    }

    func onNotification(notification: UiNotification) {
        queue.push(notification)
    }
}
