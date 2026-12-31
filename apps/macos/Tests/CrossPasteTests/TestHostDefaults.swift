import CrossPasteFFI
import Foundation

/// Default test stubs for Windows-only `NetworkProfile` host methods so macOS test probe
/// hosts do not need to duplicate unused boilerplate.
extension AppHostProtocol {
    public func currentNetworkProfile() throws -> NetworkProfileSnapshot {
        NetworkProfileSnapshot(
            revision: 1,
            profile: .unknown,
            mdnsAllowed: nil,
            isLikelyBlocking: false,
            isWarningDismissed: false,
            isWarningDialogVisible: false
        )
    }

    public func subscribeNetworkProfile(
        listener: NetworkProfileListener
    ) throws -> NetworkProfileSubscriptionHandle {
        throw NSError(domain: "CrossPasteTests", code: 0)
    }

    public func refreshNetworkProfile() throws {}
    public func setMainWindowVisible(visible: Bool) throws {}
    public func showNetworkWarning() throws {}
    public func dismissNetworkWarning() throws {}
    public func openNetworkSettings() throws {}
    public func releaseIdleMemory() {}
    public func refreshLaunchAtLogin() throws -> SettingsSnapshot {
        try currentSettings()
    }
}
