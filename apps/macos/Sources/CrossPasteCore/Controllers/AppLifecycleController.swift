import CrossPasteFFI
import Foundation

public enum HostLifecycleState: Sendable {
    case idle
    case starting
    case running(syncStatus: SyncStatus, appInstanceId: String)
    case alreadyRunning(runningPid: String?)
    case failed(message: String)
    case stopped
}

/// Manages `AppHost` startup and shutdown off the main thread so AppKit never blocks during
/// bootstrap, while ensuring `shutdown()` runs synchronously to completion on quit so `app.lock`
/// is always released.
public final class AppLifecycleController: @unchecked Sendable {
    public typealias HostFactory = @Sendable () throws -> AppHostProtocol

    private let queue = DispatchQueue(label: "com.crosspaste.macos.host-lifecycle", qos: .userInitiated)
    private let lock = NSLock()
    private let hostFactory: HostFactory

    private var host: AppHostProtocol?
    private var didShutdown = false

    public init(hostFactory: @escaping HostFactory = { try AppHost.start() }) {
        self.hostFactory = hostFactory
    }

    public var activeHost: AppHostProtocol? {
        lock.lock()
        defer { lock.unlock() }
        return host
    }

    public func start(completion: @escaping @MainActor (HostLifecycleState) -> Void) {
        queue.async { [weak self] in
            guard let self else { return }
            do {
                let startedHost = try self.hostFactory()
                let status = startedHost.syncStatus()
                let instanceId = startedHost.appInstanceId()

                self.lock.lock()
                if self.didShutdown {
                    self.lock.unlock()
                    startedHost.shutdown()
                    Task { @MainActor in
                        completion(.stopped)
                    }
                    return
                }
                self.host = startedHost
                self.lock.unlock()

                Task { @MainActor in
                    completion(.running(syncStatus: status, appInstanceId: instanceId))
                }
            } catch let error as CrossPasteError {
                switch error {
                case let .AlreadyRunning(runningPid):
                    Task { @MainActor in
                        completion(.alreadyRunning(runningPid: runningPid))
                    }
                default:
                    Task { @MainActor in
                        completion(.failed(message: Self.describe(error)))
                    }
                }
            } catch {
                Task { @MainActor in
                    completion(.failed(message: error.localizedDescription))
                }
            }
        }
    }

    /// Replaces a stopped host (for example, after a post-shutdown storage migration failure where
    /// the origin store was rolled back intact and `app.lock` was released) with a fresh host.
    public func restart(completion: @escaping @MainActor (HostLifecycleState) -> Void) {
        lock.lock()
        didShutdown = false
        host = nil
        lock.unlock()
        start(completion: completion)
    }

    /// Synchronously shuts down the host on the dedicated lifecycle queue so `app.lock` is released
    /// before the process exits. Safe to call multiple times.
    public func shutdownSynchronously() {
        let hostToStop: AppHostProtocol? = {
            lock.lock()
            defer { lock.unlock() }
            didShutdown = true
            let current = host
            host = nil
            return current
        }()

        guard let hostToStop else { return }

        let semaphore = DispatchSemaphore(value: 0)
        queue.async {
            hostToStop.shutdown()
            semaphore.signal()
        }
        _ = semaphore.wait(timeout: .now() + .seconds(10))
    }

    public static func describe(_ error: CrossPasteError) -> String {
        switch error {
        case let .AlreadyRunning(runningPid):
            if let pid = runningPid {
                return "Another CrossPaste instance is already running (PID \(pid))."
            }
            return "Another CrossPaste instance is already running."
        case let .StartupFailed(message):
            return "CrossPaste failed to start: \(message)"
        case .HostStopped:
            return "CrossPaste host is stopped."
        case let .Database(message):
            return "Database error: \(message)"
        case let .PasteNotFound(pasteId):
            return "Paste item \(pasteId) was not found."
        case let .TagNotFound(tagId):
            return "Tag \(tagId) was not found."
        case let .InvalidInput(message):
            return message
        case .PasteboardUnavailable:
            return "System clipboard is unavailable."
        case let .ClipboardWriteFailed(message):
            return "Failed to write to clipboard: \(message)"
        case let .SyncFailed(message):
            return "Sync failed: \(message)"
        }
    }
}
