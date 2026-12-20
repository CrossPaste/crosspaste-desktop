import CrossPasteFFI
import Foundation

/// L2 user-facing formatter for `CrossPasteError` and general Swift `Error` values.
///
/// Mirrors Windows `FfiErrorFormatter.Describe` in `CrossPaste.Core/Bridges/ICrossPasteHost.cs`
/// so L2 stores never need to depend on L3 `AppLifecycleController`.
public enum CrossPasteErrorFormatter {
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

    public static func describe(_ error: Error) -> String {
        if let crossPasteError = error as? CrossPasteError {
            return describe(crossPasteError)
        }
        return error.localizedDescription
    }
}
