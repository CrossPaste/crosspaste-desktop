import Foundation

public struct LaunchOptions: Equatable, Sendable {
    public let startMinimized: Bool

    public init(startMinimized: Bool) {
        self.startMinimized = startMinimized
    }

    public static func parse(arguments: [String]) -> LaunchOptions {
        let minimized = arguments.dropFirst().contains("--minimize")
        return LaunchOptions(startMinimized: minimized)
    }
}
