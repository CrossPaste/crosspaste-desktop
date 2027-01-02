import CrossPasteFFI
import Darwin
import Foundation

/// Dispatches direct CLI host modes (`--headless`, hidden `send-file`) before AppKit /
/// `NSApplication.shared` initialization so the thin macOS `crosspaste-cli` binary can `exec`
/// `CrossPaste` without bundling a duplicate copy of `crosspaste-app`.
public enum DirectCliRunner {
    public enum DirectCommand: Equatable, Sendable {
        case headless
        case sendFile(pasteId: Int64, peerId: String)
        case invalidSendFileUsage
    }

    /// Parses direct CLI modes from `CommandLine.arguments`, or returns `nil` for normal GUI launch.
    public static func parse(arguments: [String]) -> DirectCommand? {
        let args = Array(arguments.dropFirst())
        if args == ["--headless"] {
            return .headless
        }
        if args.first == "send-file" {
            guard args.count == 3,
                  let pasteId = Int64(args[1]),
                  pasteId > 0,
                  !args[2].trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            else {
                return .invalidSendFileUsage
            }
            return .sendFile(pasteId: pasteId, peerId: args[2])
        }
        return nil
    }

    /// Runs a direct CLI mode and terminates the process if `arguments` match one; otherwise
    /// returns so the caller proceeds with normal GUI startup.
    public static func exitIfDirectCommand(arguments: [String]) {
        guard let command = parse(arguments: arguments) else {
            return
        }
        switch command {
        case .headless:
            Darwin.exit(CrossPasteFFI.cliRunHeadless())
        case let .sendFile(pasteId, peerId):
            Darwin.exit(CrossPasteFFI.cliRunSendFile(pasteId: pasteId, peerId: peerId))
        case .invalidSendFileUsage:
            fputs(
                "Error: usage: crosspaste send-file <paste-id> <peer-id>\n"
                    + "Run the headless service first and wait for the target device to connect.\n",
                stderr
            )
            Darwin.exit(2)
        }
    }
}
