import Carbon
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

    /// Detects whether macOS launched the app automatically as a login item
    /// (`SMAppService.mainApp` / Open at Login) via the current `kAEOpenApplication` Apple Event.
    public static func isLaunchedAsLoginItem(
        appleEvent: NSAppleEventDescriptor? = NSAppleEventManager.shared().currentAppleEvent
    ) -> Bool {
        guard let event = appleEvent,
              event.eventClass == AEEventClass(kCoreEventClass),
              event.eventID == AEEventID(kAEOpenApplication),
              let propData = event.paramDescriptor(forKeyword: AEKeyword(keyAEPropData))
        else {
            return false
        }
        return propData.enumCodeValue == DescType(keyAELaunchedAsLogInItem)
    }
}
