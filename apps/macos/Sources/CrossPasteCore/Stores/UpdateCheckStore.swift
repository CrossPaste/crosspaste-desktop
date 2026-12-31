import AppKit
import CFNetwork
import Combine
import CrossPasteFFI
import Foundation

/// Native macOS update store backed by Sparkle 2 (`SPUStandardUpdaterController`) when running
/// from a signed `.app` bundle with an Ed25519 public key (`SUPublicEDKey`), with automatic
/// fallback to Kotlin-parity metadata checks (`metadata.properties` -> `desktop.json`) in
/// unbundled or unsigned development builds.
@MainActor
public final class UpdateCheckStore: ObservableObject {
    public nonisolated static let defaultPeriodicIntervalSeconds: TimeInterval = 7_200

    @Published public private(set) var isChecking: Bool = false
    @Published public private(set) var latestEvaluation: UpdateCheckEvaluation?
    @Published public var showUpdateDialog: Bool = false

    /// Called when an update is available and the shell should ensure the Main Window is visible.
    public var onRequestShowMainWindowForUpdate: (() -> Void)?
    /// Called when a user-initiated check finds no newer version (allows showing HUD if Main Window is hidden).
    public var onUserCheckUpToDate: ((String) -> Void)?

    private let sparkleController: (any SparkleUpdaterControlling)?
    private var lastAppliedUseManualProxy: Bool = false
    private var dismissedVersion: String?
    private var periodicCheckTask: Task<Void, Never>?

    public init(sparkleController: (any SparkleUpdaterControlling)? = nil) {
        let resolvedController = sparkleController ?? SparkleUpdaterBridge.makeDefault()
        self.sparkleController = resolvedController
        resolvedController.onUpdateAvailabilityChanged = { [weak self] evaluation in
            guard let self else { return }
            self.latestEvaluation = evaluation
        }
    }

    /// True when Sparkle 2 is actively managing appcast checks, Ed25519 verification,
    /// delta downloads, and relaunch installation.
    public var usesSparkleUpdater: Bool {
        sparkleController?.isActive ?? false
    }

    /// Sparkle 2's built-in downloader uses the system `URLSessionConfiguration` and does not
    /// honor CrossPaste's manual HTTP/SOCKS proxy settings. Bypass Sparkle while manual proxy
    /// is enabled so update checks continue using CrossPaste's proxy-aware session.
    public func shouldDelegateToSparkle(for settings: SettingsSnapshot) -> Bool {
        usesSparkleUpdater && !settings.useManualProxy
    }

    public func applySettings(_ settings: SettingsSnapshot) {
        lastAppliedUseManualProxy = settings.useManualProxy
        let sparkleCanRun = shouldDelegateToSparkle(for: settings)
        sparkleController?.setAutomaticallyChecksForUpdates(sparkleCanRun)
        sparkleController?.setAutomaticallyDownloadsUpdates(sparkleCanRun && settings.autoDownloadUpdate)
    }

    public func startPeriodicChecks(
        settingsProvider: @escaping @MainActor () -> SettingsSnapshot,
        localeStore: LocaleStore,
        notificationStore: NotificationStore,
        intervalSeconds: TimeInterval = UpdateCheckStore.defaultPeriodicIntervalSeconds
    ) {
        stopPeriodicChecks()

        let safeInterval = max(60, intervalSeconds)
        periodicCheckTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                let snapshot = settingsProvider()
                self.applySettings(snapshot)
                // When Sparkle 2 is actively handling updates (manual proxy off), Sparkle's own
                // 2-hour scheduler owns periodic checks; otherwise run our proxy-aware check.
                if !self.shouldDelegateToSparkle(for: snapshot) {
                    self.checkForUpdates(
                        settings: snapshot,
                        localeStore: localeStore,
                        notificationStore: notificationStore,
                        userInitiated: false
                    )
                }
                try? await Task.sleep(nanoseconds: UInt64(safeInterval * 1_000_000_000))
            }
        }
    }

    public func stopPeriodicChecks() {
        periodicCheckTask?.cancel()
        periodicCheckTask = nil
    }

    public func dismissDialog() {
        if let latest = latestEvaluation?.latestVersion {
            dismissedVersion = latest
        }
        showUpdateDialog = false
    }

    public nonisolated static func validatedReleasePageURL(candidate: String?, fallback: String) -> URL? {
        if let valid = SparkleUpdaterBridge.validatedHttpURLString(from: candidate),
           let url = URL(string: valid)
        {
            return url
        }
        if let validFallback = SparkleUpdaterBridge.validatedHttpURLString(from: fallback),
           let url = URL(string: validFallback)
        {
            return url
        }
        return nil
    }

    public func openReleasePage() {
        if let url = Self.validatedReleasePageURL(
            candidate: latestEvaluation?.releaseUrl,
            fallback: updateEndpoints().releasesUrl
        ) {
            NSWorkspace.shared.open(url)
        }
        showUpdateDialog = false
    }

    /// Triggers the primary update action from the ChangeLog banner or update modal.
    /// Delegates to Sparkle's native download/install UI when active and manual proxy is off,
    /// or opens the release page.
    public func triggerUpdateAction() {
        if usesSparkleUpdater && !lastAppliedUseManualProxy {
            showUpdateDialog = false
            sparkleController?.checkForUpdates()
            return
        }
        openReleasePage()
    }

    /// Triggers an update check. When Sparkle 2 is active and manual proxy is disabled, delegates
    /// interactive checks to Sparkle's native updater UI (or background checks quietly). When
    /// Sparkle is inactive or manual proxy is enabled, runs the proxy-aware metadata check.
    public func checkForUpdates(
        settings: SettingsSnapshot,
        localeStore: LocaleStore,
        notificationStore: NotificationStore,
        userInitiated: Bool
    ) {
        applySettings(settings)

        if shouldDelegateToSparkle(for: settings) {
            if userInitiated {
                sparkleController?.checkForUpdates()
            } else {
                sparkleController?.checkForUpdatesInBackground()
            }
            return
        }

        if settings.useManualProxy && !Self.hasValidManualProxy(settings) {
            if userInitiated {
                notificationStore.pushLocal(
                    title: localeStore.t("add_device_check_address"),
                    messageType: .error,
                    durationMs: 4_000
                )
            }
            return
        }

        guard !isChecking else { return }
        isChecking = true

        let endpoints = updateEndpoints()
        let currentVersion = settings.appVersion
        let session = Self.makeSession(from: settings)

        Task { [weak self] in
            defer {
                session.finishTasksAndInvalidate()
            }
            let evaluation = await Self.fetchAndEvaluate(
                session: session,
                endpoints: endpoints,
                currentVersion: currentVersion
            )

            await MainActor.run { [weak self] in
                guard let self else { return }
                self.isChecking = false

                guard let evaluation else {
                    ShellLogger.warn(
                        "UpdateCheckStore",
                        "Update check failed to fetch valid metadata (userInitiated=\(userInitiated))"
                    )
                    if userInitiated {
                        if let url = URL(string: endpoints.releasesUrl) {
                            NSWorkspace.shared.open(url)
                        }
                    }
                    return
                }

                self.latestEvaluation = evaluation
                if evaluation.hasUpdate {
                    ShellLogger.info(
                        "UpdateCheckStore",
                        "Update available: current=\(currentVersion), latest=\(evaluation.latestVersion)"
                    )
                    if userInitiated || self.dismissedVersion != evaluation.latestVersion {
                        self.showUpdateDialog = true
                        self.onRequestShowMainWindowForUpdate?()
                    }
                } else if userInitiated {
                    ShellLogger.info("UpdateCheckStore", "Application is up to date (\(currentVersion))")
                    let upToDateText = localeStore.t("no_new_version_available")
                    notificationStore.pushLocal(
                        title: upToDateText,
                        messageType: .info,
                        durationMs: 3_000
                    )
                    self.onUserCheckUpToDate?(upToDateText)
                }
            }
        }
    }

    public nonisolated static func hasValidManualProxy(_ settings: SettingsSnapshot) -> Bool {
        let host = settings.proxyHost.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !host.isEmpty,
              let port = Int(settings.proxyPort.trimmingCharacters(in: .whitespacesAndNewlines)),
              port > 0, port <= 65535
        else {
            return false
        }
        return true
    }

    /// Builds an ephemeral `URLSession` honoring manual HTTP/SOCKS proxy settings.
    public nonisolated static func makeSession(from settings: SettingsSnapshot) -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 10
        config.timeoutIntervalForResource = 15
        config.requestCachePolicy = .reloadIgnoringLocalCacheData

        if settings.useManualProxy {
            let host = settings.proxyHost.trimmingCharacters(in: .whitespacesAndNewlines)
            if !host.isEmpty, let port = Int(settings.proxyPort.trimmingCharacters(in: .whitespacesAndNewlines)), port > 0, port <= 65535 {
                if settings.proxyType.uppercased() == "SOCKS" {
                    config.connectionProxyDictionary = [
                        kCFNetworkProxiesSOCKSEnable as String: true,
                        kCFNetworkProxiesSOCKSProxy as String: host,
                        kCFNetworkProxiesSOCKSPort as String: port,
                    ]
                } else {
                    config.connectionProxyDictionary = [
                        kCFNetworkProxiesHTTPEnable as String: true,
                        kCFNetworkProxiesHTTPProxy as String: host,
                        kCFNetworkProxiesHTTPPort as String: port,
                        kCFNetworkProxiesHTTPSEnable as String: true,
                        kCFNetworkProxiesHTTPSProxy as String: host,
                        kCFNetworkProxiesHTTPSPort as String: port,
                    ]
                }
            }
        }
        return URLSession(configuration: config)
    }

    private nonisolated static func fetchAndEvaluate(
        session: URLSession,
        endpoints: UpdateEndpoints,
        currentVersion: String
    ) async -> UpdateCheckEvaluation? {
        if let body = await fetchText(session: session, urlString: endpoints.metadataPropertiesUrl),
           let eval = evaluateUpdateMetadataProperties(currentVersion: currentVersion, body: body)
        {
            return eval
        }
        if let body = await fetchText(session: session, urlString: endpoints.versionApiUrl),
           let eval = evaluateUpdateVersionJson(currentVersion: currentVersion, body: body)
        {
            return eval
        }
        return nil
    }

    private nonisolated static func fetchText(session: URLSession, urlString: String) async -> String? {
        guard let url = URL(string: urlString) else { return nil }
        do {
            let (data, response) = try await session.data(from: url)
            guard let http = response as? HTTPURLResponse,
                  (200 ... 299).contains(http.statusCode),
                  data.count <= 256 * 1024
            else {
                return nil
            }
            return String(data: data, encoding: .utf8)
        } catch {
            ShellLogger.debug(
                "UpdateCheckStore",
                "Failed fetching update metadata from \(urlString): \(error.localizedDescription)"
            )
            return nil
        }
    }
}
