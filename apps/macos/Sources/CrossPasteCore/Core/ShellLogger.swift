import CrossPasteFFI
import Foundation

/// Unified native shell logger routing macOS Swift diagnostics into CrossPaste's rolling
/// `<user_dir>/logs/crosspaste.log` via `crosspaste-ffi`, respecting live `enableDebugMode`
/// level switches without coupling callers to `AppHost`.
public enum ShellLogger {
    public static func error(_ component: String, _ message: String) {
        CrossPasteFFI.shellLog(level: .error, component: component, message: message)
    }

    public static func warn(_ component: String, _ message: String) {
        CrossPasteFFI.shellLog(level: .warn, component: component, message: message)
    }

    public static func info(_ component: String, _ message: String) {
        CrossPasteFFI.shellLog(level: .info, component: component, message: message)
    }

    public static func debug(_ component: String, _ message: String) {
        CrossPasteFFI.shellLog(level: .debug, component: component, message: message)
    }

    @discardableResult
    public static func recordCrashLog(_ summary: String) -> String? {
        CrossPasteFFI.recordShellCrashLog(summary: summary)
    }

    public static func currentLogFilePath() -> String {
        CrossPasteFFI.currentLogFilePath()
    }
}
