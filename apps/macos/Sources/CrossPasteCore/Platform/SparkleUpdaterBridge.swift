import AppKit
import CrossPasteFFI
import Foundation
import Sparkle

/// Abstraction over Sparkle 2 (`SPUStandardUpdaterController`) so `UpdateCheckStore`
/// can be deterministically unit-tested without instantiating Sparkle XPC services.
@MainActor
public protocol SparkleUpdaterControlling: AnyObject {
    /// Whether Sparkle is active for this running app bundle (has valid `.app` bundle,
    /// feed URL, and Ed25519 public key).
    var isActive: Bool { get }
    /// Whether Sparkle can currently initiate an interactive update check.
    var canCheckForUpdates: Bool { get }
    /// Triggers Sparkle's interactive "Check for Updates…" UI flow.
    func checkForUpdates()
    /// Triggers a quiet background update check via Sparkle.
    func checkForUpdatesInBackground()
    /// Controls whether Sparkle's built-in 2-hour scheduler runs (paused while manual proxy is enabled).
    func setAutomaticallyChecksForUpdates(_ enabled: Bool)
    /// Syncs CrossPaste's `autoDownloadUpdate` setting into Sparkle.
    func setAutomaticallyDownloadsUpdates(_ enabled: Bool)
    /// Callback invoked whenever Sparkle discovers or clears an available update so
    /// in-app surfaces (such as the Changelog banner) stay in sync.
    var onUpdateAvailabilityChanged: ((UpdateCheckEvaluation?) -> Void)? { get set }
}

/// Resolved launch configuration determining whether Sparkle 2 should be activated.
public struct SparkleLaunchConfiguration: Equatable, Sendable {
    public static let defaultCheckIntervalSeconds: TimeInterval = 7_200

    public let isAppBundle: Bool
    public let isRunningUnderTests: Bool
    public let feedURLString: String?
    public let publicEDKey: String?
    public let currentVersion: String
    public let releasesPageURL: String

    public init(
        isAppBundle: Bool,
        isRunningUnderTests: Bool,
        feedURLString: String?,
        publicEDKey: String?,
        currentVersion: String,
        releasesPageURL: String
    ) {
        self.isAppBundle = isAppBundle
        self.isRunningUnderTests = isRunningUnderTests
        self.feedURLString = feedURLString
        self.publicEDKey = publicEDKey
        self.currentVersion = currentVersion
        self.releasesPageURL = releasesPageURL
    }

    /// Sparkle 2 requires running from a real `.app` bundle with a valid feed URL and
    /// an EdDSA (`SUPublicEDKey`) public key. Unbundled `swift run` builds, XCTest runs,
    /// and dev builds without a release signing key safely fall back to metadata checks.
    public var shouldStartSparkle: Bool {
        guard isAppBundle, !isRunningUnderTests else { return false }
        guard let key = publicEDKey?.trimmingCharacters(in: .whitespacesAndNewlines),
              !key.isEmpty,
              let keyData = Data(base64Encoded: key),
              keyData.count == 32
        else {
            return false
        }
        guard let rawFeed = feedURLString?.trimmingCharacters(in: .whitespacesAndNewlines),
              let url = URL(string: rawFeed),
              let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              url.host != nil
        else {
            return false
        }
        return true
    }

    public static func resolve(
        bundle: Bundle = .main,
        environment: [String: String] = ProcessInfo.processInfo.environment,
        endpoints: UpdateEndpoints = updateEndpoints()
    ) -> SparkleLaunchConfiguration {
        let isAppBundle = bundle.bundleURL.pathExtension.caseInsensitiveCompare("app") == .orderedSame
        let isRunningUnderTests = environment["XCTestConfigurationFilePath"] != nil
            || environment["XCTestBundlePath"] != nil

        let envFeed = environment["CROSSPASTE_SPARKLE_APPCAST_URL"]?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let plistFeed = (bundle.object(forInfoDictionaryKey: "SUFeedURL") as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let feedURL: String? = {
            if let envFeed, !envFeed.isEmpty { return envFeed }
            if let plistFeed, !plistFeed.isEmpty { return plistFeed }
            return endpoints.macosAppcastUrl
        }()

        let plistKey = (bundle.object(forInfoDictionaryKey: "SUPublicEDKey") as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let publicKey: String? = (plistKey?.isEmpty == false) ? plistKey : nil

        let currentVersion = (bundle.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            ?? "3.0.0"

        return SparkleLaunchConfiguration(
            isAppBundle: isAppBundle,
            isRunningUnderTests: isRunningUnderTests,
            feedURLString: feedURL,
            publicEDKey: publicKey,
            currentVersion: currentVersion,
            releasesPageURL: endpoints.releasesUrl
        )
    }
}

/// Live Sparkle 2 bridge backed by `SPUStandardUpdaterController`.
@MainActor
public final class SparkleUpdaterBridge: NSObject, SparkleUpdaterControlling {
    private nonisolated let config: SparkleLaunchConfiguration
    private var controller: SPUStandardUpdaterController?
    public private(set) var isActive: Bool = false
    public var onUpdateAvailabilityChanged: ((UpdateCheckEvaluation?) -> Void)?

    public init(config: SparkleLaunchConfiguration) {
        self.config = config
        super.init()

        guard config.shouldStartSparkle else {
            return
        }

        let controller = SPUStandardUpdaterController(
            startingUpdater: false,
            updaterDelegate: self,
            userDriverDelegate: self
        )
        // Defer automatic background checks until persisted settings load so a saved manual
        // proxy configuration is never bypassed on startup.
        controller.updater.automaticallyChecksForUpdates = false
        controller.updater.updateCheckInterval = SparkleLaunchConfiguration.defaultCheckIntervalSeconds
        controller.startUpdater()
        self.controller = controller
        self.isActive = true
    }

    public static func makeDefault() -> SparkleUpdaterBridge {
        SparkleUpdaterBridge(config: .resolve())
    }

    public var canCheckForUpdates: Bool {
        guard isActive, let updater = controller?.updater else { return false }
        return updater.canCheckForUpdates
    }

    public func checkForUpdates() {
        guard isActive, let controller else { return }
        // CrossPaste runs as LSUIElement; activate so Sparkle's sheet appears in foreground.
        NSApp.activate(ignoringOtherApps: true)
        controller.checkForUpdates(nil)
    }

    public func checkForUpdatesInBackground() {
        guard isActive, let updater = controller?.updater else { return }
        updater.checkForUpdatesInBackground()
    }

    public func setAutomaticallyChecksForUpdates(_ enabled: Bool) {
        guard isActive, let updater = controller?.updater else { return }
        updater.automaticallyChecksForUpdates = enabled
    }

    public func setAutomaticallyDownloadsUpdates(_ enabled: Bool) {
        guard isActive, let updater = controller?.updater else { return }
        updater.automaticallyDownloadsUpdates = enabled
    }
}

extension SparkleUpdaterBridge: SPUUpdaterDelegate {
    nonisolated public func feedURLString(for updater: SPUUpdater) -> String? {
        config.feedURLString
    }

    /// Validates an external update/release page URL from Sparkle appcast or metadata feeds,
    /// allowing only absolute `http://` or `https://` URLs with a non-empty host.
    public nonisolated static func validatedHttpURLString(from raw: String?) -> String? {
        guard let trimmed = raw?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty,
              !trimmed.unicodeScalars.contains(where: { CharacterSet.controlCharacters.contains($0) }),
              let url = URL(string: trimmed),
              let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http",
              let host = url.host,
              !host.isEmpty
        else {
            return nil
        }
        return url.absoluteString
    }

    nonisolated public func updater(_ updater: SPUUpdater, didFindValidUpdate item: SUAppcastItem) {
        let displayVersion = item.displayVersionString
        let versionString = item.versionString
        let validatedURL = Self.validatedHttpURLString(from: item.infoURL?.absoluteString)
            ?? Self.validatedHttpURLString(from: item.releaseNotesURL?.absoluteString)

        Task { @MainActor [weak self] in
            guard let self else { return }
            let eval = UpdateCheckEvaluation(
                hasUpdate: true,
                currentVersion: self.config.currentVersion,
                latestVersion: displayVersion.isEmpty ? versionString : displayVersion,
                latestTag: versionString,
                releaseUrl: validatedURL ?? self.config.releasesPageURL
            )
            self.onUpdateAvailabilityChanged?(eval)
        }
    }

    nonisolated public func updaterDidNotFindUpdate(_ updater: SPUUpdater, error: any Error) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            let eval = UpdateCheckEvaluation(
                hasUpdate: false,
                currentVersion: self.config.currentVersion,
                latestVersion: self.config.currentVersion,
                latestTag: "",
                releaseUrl: self.config.releasesPageURL
            )
            self.onUpdateAvailabilityChanged?(eval)
        }
    }
}

extension SparkleUpdaterBridge: SPUStandardUserDriverDelegate {
    nonisolated public func standardUserDriverWillHandleShowingUpdate(
        _ handleShowingUpdate: Bool,
        forUpdate update: SUAppcastItem,
        state: SPUUserUpdateState
    ) {
        guard handleShowingUpdate else { return }
        Task { @MainActor in
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    nonisolated public func standardUserDriverShouldHandleShowingScheduledUpdate(
        _ update: SUAppcastItem,
        andInImmediateFocus immediateFocus: Bool
    ) -> Bool {
        true
    }
}
