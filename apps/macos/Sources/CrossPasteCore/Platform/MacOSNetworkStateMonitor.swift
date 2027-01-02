import AppKit
import Foundation
import Network

/// Event-driven macOS network state & sleep/wake monitor matching Kotlin `MacosApi.swift`
/// (`NWPathMonitor`) plus `NSWorkspace.didWakeNotification` recovery.
///
/// All `NWPathMonitor` and callback state is serialized on a dedicated background queue so
/// updates never block the main thread and `start`/`stop` never race with path callbacks.
public final class MacOSNetworkStateMonitor: @unchecked Sendable {
    private let queue = DispatchQueue(
        label: "com.crosspaste.macos.network-state-monitor",
        qos: .utility
    )
    private let notificationCenter: NotificationCenter
    private let enablePathMonitor: Bool

    private var pathMonitor: NWPathMonitor?
    private var wakeObserver: NSObjectProtocol?
    private var onNetworkChange: (@Sendable () -> Void)?
    private var onSystemWake: (@Sendable () -> Void)?

    public init(
        notificationCenter: NotificationCenter = NSWorkspace.shared.notificationCenter,
        enablePathMonitor: Bool = true
    ) {
        self.notificationCenter = notificationCenter
        self.enablePathMonitor = enablePathMonitor
    }

    deinit {
        stop()
    }

    /// Starts observing OS network path changes (`NWPathMonitor`) and sleep/wake transitions
    /// (`NSWorkspace.didWakeNotification`). Calling `start` while already running replaces the
    /// previous monitor cleanly without leaking observers.
    public func start(
        onNetworkChange: @escaping @Sendable () -> Void,
        onSystemWake: @escaping @Sendable () -> Void
    ) {
        queue.sync {
            stopLocked()
            self.onNetworkChange = onNetworkChange
            self.onSystemWake = onSystemWake

            if enablePathMonitor {
                let monitor = NWPathMonitor()
                monitor.pathUpdateHandler = { [weak self] path in
                    ShellLogger.debug("MacOSNetworkStateMonitor", "Network path updated (status=\(path.status))")
                    self?.onNetworkChange?()
                }
                monitor.start(queue: queue)
                self.pathMonitor = monitor
            }

            let wakeToken = notificationCenter.addObserver(
                forName: NSWorkspace.didWakeNotification,
                object: nil,
                queue: nil
            ) { [weak self] _ in
                guard let self else { return }
                self.queue.async {
                    ShellLogger.info("MacOSNetworkStateMonitor", "Received NSWorkspace.didWakeNotification")
                    self.onSystemWake?()
                }
            }
            self.wakeObserver = wakeToken
        }
    }

    /// Stops the network monitor and removes the wake observer synchronously.
    public func stop() {
        queue.sync {
            stopLocked()
        }
    }

    private func stopLocked() {
        pathMonitor?.cancel()
        pathMonitor = nil
        if let observer = wakeObserver {
            notificationCenter.removeObserver(observer)
            wakeObserver = nil
        }
        onNetworkChange = nil
        onSystemWake = nil
    }
}
