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

// MARK: - Managed Subscription Slot & Thin FFI Listener Bridges

/// Common invalidation contract for FFI callback bridges backed by a coalescing mailbox or FIFO
/// event queue.
protocol InvalidatableBridge: AnyObject, Sendable {
    func invalidate()
}

/// Shared base class for replaceable-snapshot FFI listener bridges backed by
/// `MainActorCoalescingMailbox<Value>`.
class CoalescingListenerBridge<Value: Sendable>: InvalidatableBridge, @unchecked Sendable {
    private let mailbox: MainActorCoalescingMailbox<Value>

    init(onDeliver: @escaping @MainActor (Value) -> Void) {
        self.mailbox = MainActorCoalescingMailbox(onDeliver: onDeliver)
    }

    func invalidate() {
        mailbox.invalidate()
    }

    func push(_ value: Value) {
        mailbox.push(value)
    }
}

/// Owns a paired `(listenerBridge, subscriptionHandle)` on `@MainActor`, enforcing uniform
/// `invalidate() -> cancel()` teardown ordering for both synchronous and async-attached
/// subscriptions (isomorphic with Windows `ManagedSubscription<THandle>` and Linux
/// `CoalescedSubscription<T, S>`).
@MainActor
final class ManagedSubscription<Handle: Sendable> {
    private let cancelHandle: @Sendable (Handle) -> Void
    private var bridge: (any InvalidatableBridge)?
    private(set) var handle: Handle?

    init(cancel: @escaping @Sendable (Handle) -> Void) {
        self.cancelHandle = cancel
    }

    var isAttached: Bool {
        handle != nil
    }

    /// Synchronously replaces any existing subscription with `bridge` and the handle returned by
    /// `subscribe`. If `subscribe` throws, the newly installed bridge is invalidated immediately.
    func attach(
        bridge: any InvalidatableBridge,
        subscribe: () throws -> Handle
    ) rethrows {
        detach()
        self.bridge = bridge
        do {
            self.handle = try subscribe()
        } catch {
            bridge.invalidate()
            if self.bridge === bridge {
                self.bridge = nil
            }
            throw error
        }
    }

    /// Installs `bridge` as the active pending listener before an asynchronous background
    /// `subscribe*` call completes, detaching any prior subscription first.
    func beginAsync(bridge: any InvalidatableBridge, cancelPreviousOn queue: DispatchQueue? = nil) {
        detach(cancelOn: queue)
        self.bridge = bridge
    }

    /// Commits an asynchronously created `handle` only if `bridge` is still the active bridge.
    /// Otherwise cancels `handle` immediately so detached or superseded stores never leak streams.
    @discardableResult
    func commitAsync(_ handle: Handle, for bridge: any InvalidatableBridge) -> Bool {
        guard self.bridge === bridge else {
            cancelHandle(handle)
            return false
        }
        self.handle = handle
        return true
    }

    /// Synchronously invalidates the listener bridge and cancels any active subscription handle.
    func detach(cancelOn queue: DispatchQueue? = nil) {
        bridge?.invalidate()
        bridge = nil
        let oldHandle = handle
        handle = nil
        guard let oldHandle else { return }
        let cancel = cancelHandle
        if let queue {
            queue.async {
                cancel(oldHandle)
            }
        } else {
            cancel(oldHandle)
        }
    }
}

/// Coalescing bridge for `HistoryListener`.
final class HistoryListenerBridge: CoalescingListenerBridge<HistorySnapshot>, HistoryListener, @unchecked Sendable {
    func onSnapshot(snapshot: HistorySnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `SyncProgressListener`.
final class SyncProgressListenerBridge: CoalescingListenerBridge<SyncProgressSnapshot>, SyncProgressListener, @unchecked Sendable {
    func onSnapshot(snapshot: SyncProgressSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `DevicesListener`.
final class DevicesListenerBridge: CoalescingListenerBridge<DevicesSnapshot>, DevicesListener, @unchecked Sendable {
    func onDevicesChanged(snapshot: DevicesSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `AccountListener`.
final class AccountListenerBridge: CoalescingListenerBridge<AccountSnapshot>, AccountListener, @unchecked Sendable {
    func onAccountChanged(snapshot: AccountSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `SettingsListener`.
final class SettingsListenerBridge: CoalescingListenerBridge<SettingsSnapshot>, SettingsListener, @unchecked Sendable {
    func onSnapshot(snapshot: SettingsSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `NetworkInterfacesListener`.
final class NetworkInterfacesListenerBridge: CoalescingListenerBridge<NetworkInterfacesSnapshot>, NetworkInterfacesListener, @unchecked Sendable {
    func onSnapshot(snapshot: NetworkInterfacesSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `LocaleListener`.
final class LocaleListenerBridge: CoalescingListenerBridge<LocaleSnapshot>, LocaleListener, @unchecked Sendable {
    func onLocaleChanged(snapshot: LocaleSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `ShortcutsListener`.
final class ShortcutsListenerBridge: CoalescingListenerBridge<ShortcutsSnapshot>, ShortcutsListener, @unchecked Sendable {
    func onSnapshot(snapshot: ShortcutsSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `NotificationCenterListener`.
final class NotificationCenterListenerBridge: CoalescingListenerBridge<NotificationCenterSnapshot>, NotificationCenterListener, @unchecked Sendable {
    func onSnapshot(snapshot: NotificationCenterSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `PluginsListener`.
final class PluginsListenerBridge: CoalescingListenerBridge<PluginListSnapshot>, PluginsListener, @unchecked Sendable {
    func onPluginsChanged(snapshot: PluginListSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `CrossMousePromoListener`.
final class CrossMousePromoListenerBridge: CoalescingListenerBridge<CrossMousePromoSnapshot>, CrossMousePromoListener, @unchecked Sendable {
    func onCrossmousePromoChanged(snapshot: CrossMousePromoSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `OfficialPluginsListener`.
final class OfficialPluginsListenerBridge: CoalescingListenerBridge<OfficialPluginsSnapshot>, OfficialPluginsListener, @unchecked Sendable {
    func onOfficialPluginsChanged(snapshot: OfficialPluginsSnapshot) {
        push(snapshot)
    }
}

/// Coalescing bridge for `TransferProgressListener`.
final class TransferProgressListenerBridge: CoalescingListenerBridge<Double>, TransferProgressListener, @unchecked Sendable {
    init(onUpdate: @escaping @MainActor (Double) -> Void) {
        super.init(onDeliver: onUpdate)
    }

    func onProgress(progress: Float) {
        let clamped = progress.isFinite ? Double(min(max(progress, 0), 1)) : 0.0
        push(clamped)
    }
}

/// Ordered FIFO event bridge for discrete `NotificationListener` events.
final class NotificationListenerBridge: NotificationListener, InvalidatableBridge, @unchecked Sendable {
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
