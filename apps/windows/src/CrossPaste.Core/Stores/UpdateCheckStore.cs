using System.Net;
using CrossPaste.FFI;

namespace CrossPaste.Core;

public enum ManualProxyResolutionStatus
{
    Disabled,
    Valid,
    Invalid,
}

public readonly record struct ManualProxyResolution(
    ManualProxyResolutionStatus Status,
    Uri? ProxyUri);

/// <summary>
/// Native Windows update coordinator powered by <see cref="NetSparkleUpdater.SparkleUpdater"/>
/// (for unpackaged builds configured with an Ed25519 public key), Microsoft Store deep-linking
/// (for packaged MSIX Store builds), and Kotlin-parity metadata fallback
/// (<c>metadata.properties</c> -> <c>https://crosspaste.com/api/desktop.json</c>).
/// </summary>
public sealed class UpdateCheckStore : IDisposable
{
    public static readonly TimeSpan DefaultPeriodicCheckInterval = TimeSpan.FromHours(2);

    private const int MaxResponseBytes = 256 * 1024;
    private static readonly TimeSpan DefaultRequestTimeout = TimeSpan.FromSeconds(12);

    private readonly IUiDispatcher _dispatcher;
    private readonly Action<string> _openUrl;
    private readonly Func<UpdateEndpoints> _getEndpoints;
    private readonly Func<SettingsSnapshot, string, CancellationToken, Task<string?>> _fetchTextAsync;
    private readonly Func<string, string, UpdateCheckEvaluation?> _evalMetadataProperties;
    private readonly Func<string, string, UpdateCheckEvaluation?> _evalVersionJson;
    private readonly INetSparkleUpdateDriver _sparkleDriver;
    private readonly bool _ownsSparkleDriver;

    private bool _isChecking;
    private UpdateCheckEvaluation? _latestEvaluation;
    private SparkleUpdateCandidate? _activeCandidate;
    private string? _downloadedFilePath;
    private string? _downloadedVersion;
    private UpdateInstallPhase _installPhase = UpdateInstallPhase.Idle;
    private int _downloadProgressPercent;
    private string? _failureReasonKey;
    private bool _showUpdateDialog;
    private string? _dismissedVersion;
    private CancellationTokenSource? _periodicCts;
    private int _downloadInFlight;
    private bool _disposed;

    public UpdateCheckStore(
        IUiDispatcher dispatcher,
        Action<string> openUrl,
        Func<UpdateEndpoints>? getEndpoints = null,
        Func<SettingsSnapshot, string, CancellationToken, Task<string?>>? fetchTextAsync = null,
        Func<string, string, UpdateCheckEvaluation?>? evalMetadataProperties = null,
        Func<string, string, UpdateCheckEvaluation?>? evalVersionJson = null,
        TimeSpan? requestTimeout = null,
        INetSparkleUpdateDriver? sparkleDriver = null)
    {
        _dispatcher = dispatcher;
        _openUrl = openUrl;
        _getEndpoints = getEndpoints ?? DefaultEndpoints;
        var effectiveTimeout = requestTimeout is TimeSpan t && t > TimeSpan.Zero
            ? t
            : DefaultRequestTimeout;
        _fetchTextAsync = fetchTextAsync
            ?? ((settings, url, ct) => FetchTextDefaultAsync(settings, url, effectiveTimeout, ct));
        _evalMetadataProperties = evalMetadataProperties ?? CrosspasteFfiMethods.EvaluateUpdateMetadataProperties;
        _evalVersionJson = evalVersionJson ?? CrosspasteFfiMethods.EvaluateUpdateVersionJson;
        if (sparkleDriver is not null)
        {
            _sparkleDriver = sparkleDriver;
            _ownsSparkleDriver = false;
        }
        else
        {
            _sparkleDriver = new NetSparkleUpdateDriver();
            _ownsSparkleDriver = true;
        }
    }

    public event Action? StateChanged;

    /// <summary>
    /// Called when an update is available (or ready to install) and the shell should ensure the Main Window is visible.
    /// </summary>
    public Action? OnRequestShowMainWindowForUpdate { get; set; }

    /// <summary>
    /// Called when a user-initiated check finds no newer version.
    /// </summary>
    public Action<string>? OnUserCheckUpToDate { get; set; }

    /// <summary>
    /// Called when a user-initiated check cannot proceed due to an invalid manual proxy configuration.
    /// </summary>
    public Action<string>? OnUserCheckError { get; set; }

    /// <summary>
    /// Called AFTER Ed25519 signature verification succeeds and IMMEDIATELY BEFORE launching
    /// the downloaded installer. Implementations should atomically check that exit is allowed
    /// (e.g. not migrating storage) on the UI thread and block new migrations from starting.
    /// Returning <c>false</c> aborts the launch and restores <see cref="UpdateInstallPhase.ReadyToInstall"/>.
    /// </summary>
    public Func<Task<bool>>? TryBeginExitForUpdateAsync { get; set; }

    /// <summary>
    /// Called if the installer process failed to spawn after <see cref="TryBeginExitForUpdateAsync"/>
    /// already reserved exit, allowing the host to lift its exit reservation.
    /// </summary>
    public Action? OnAbortExitForUpdate { get; set; }

    /// <summary>
    /// Called by NetSparkleUpdater right after spawning the verified installer so the WinUI shell
    /// can cleanly dispose platform hooks, shut down Rust services, and exit the process.
    /// </summary>
    public Func<Task>? OnRequestExitApplicationForUpdate { get; set; }

    public WindowsUpdateChannel Channel => _sparkleDriver.Channel;
    public bool UsesSparkleUpdater => _sparkleDriver.IsSparkleActive;
    public bool SupportsAutoDownloadSetting => Channel != WindowsUpdateChannel.Store;
    public bool CanApplyUpdateWithSettings(SettingsSnapshot settings) =>
        _sparkleDriver.CanApplyUpdateWithSettings(settings);

    public bool IsChecking => _isChecking;
    public UpdateCheckEvaluation? LatestEvaluation => _latestEvaluation;
    public UpdateInstallPhase InstallPhase => _installPhase;
    public int DownloadProgressPercent => _downloadProgressPercent;
    public string? FailureReasonKey => _failureReasonKey;
    public string? DownloadedFilePath => _downloadedFilePath;
    public bool ShowUpdateDialog => _showUpdateDialog;
    public bool HasReadyInstaller =>
        _installPhase == UpdateInstallPhase.ReadyToInstall
        && !string.IsNullOrWhiteSpace(_downloadedFilePath)
        && _activeCandidate is not null;

    /// <summary>
    /// True when running as a Windows portable ZIP and a newer version has been discovered,
    /// matching Kotlin <c>SideSearchInputView.kt</c>'s <c>update_now</c> top-bar button condition.
    /// </summary>
    public bool HasPortableZipUpdateAvailable =>
        Channel == WindowsUpdateChannel.PortableZip
        && _latestEvaluation is { HasUpdate: true };

    /// <summary>
    /// Formats the portable ZIP tray menu label (<c>Update to vX.Y.Z</c>, matching Kotlin
    /// <c>TrayView.kt</c>), or returns <c>null</c> when no portable ZIP update is available.
    /// </summary>
    public string? FormatPortableUpdateTrayLabel(LocaleStore localeStore)
    {
        if (!HasPortableZipUpdateAvailable)
        {
            return null;
        }

        var rawVersion = (_latestEvaluation?.LatestVersion ?? string.Empty).Trim();
        var normalizedVersion = rawVersion.StartsWith('v') || rawVersion.StartsWith('V')
            ? rawVersion[1..]
            : rawVersion;
        var prefix = localeStore.T("update_to");
        return string.IsNullOrEmpty(normalizedVersion)
            ? prefix
            : $"{prefix} v{normalizedVersion}";
    }

    /// <summary>
    /// Returns true when invoking <see cref="TriggerPrimaryUpdateAction"/> will start or join an
    /// in-app download/verification flow (as opposed to immediately installing a ready package or
    /// falling back to the external Releases page), so callers such as the Search Window top-bar
    /// update button can open <c>MainWindowRoute.ChangeLog</c> to show progress and cancellation.
    /// </summary>
    public bool ShouldOpenChangeLogForPrimaryUpdateAction(SettingsSnapshot settings)
    {
        if (Channel == WindowsUpdateChannel.Store
            || HasReadyInstaller
            || _installPhase == UpdateInstallPhase.Installing)
        {
            return false;
        }

        if (_installPhase is UpdateInstallPhase.Downloading or UpdateInstallPhase.Verifying
            || Volatile.Read(ref _downloadInFlight) != 0)
        {
            return true;
        }

        return UsesSparkleUpdater
            && _activeCandidate is not null
            && _sparkleDriver.CanApplyUpdateWithSettings(settings)
            && ResolveManualProxy(settings).Status != ManualProxyResolutionStatus.Invalid;
    }

    public void StartPeriodicChecks(
        Func<SettingsSnapshot> settingsProvider,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        TimeSpan? interval = null,
        Func<bool>? isReadyProvider = null)
    {
        StopPeriodicChecks();
        if (_disposed)
        {
            return;
        }

        SurfacePreviousApplyFailureIfAny(localeStore, notificationStore);

        var period = interval is TimeSpan custom && custom >= TimeSpan.FromSeconds(1)
            ? custom
            : DefaultPeriodicCheckInterval;
        var cts = new CancellationTokenSource();
        _periodicCts = cts;

        void EnqueuePeriodicCheck(CancellationToken token)
        {
            _dispatcher.TryEnqueue(() =>
            {
                if (token.IsCancellationRequested || _disposed)
                {
                    return;
                }
                if (isReadyProvider is not null && !isReadyProvider())
                {
                    return;
                }

                _ = CheckForUpdatesAsync(
                    settingsProvider(),
                    localeStore,
                    notificationStore,
                    userInitiated: false,
                    cancellationToken: token);
            });
        }

        _ = Task.Run(async () =>
        {
            using var timer = new PeriodicTimer(period);
            try
            {
                EnqueuePeriodicCheck(cts.Token);

                while (await timer.WaitForNextTickAsync(cts.Token).ConfigureAwait(false))
                {
                    EnqueuePeriodicCheck(cts.Token);
                }
            }
            catch (OperationCanceledException)
            {
                // Expected on shutdown.
            }
        }, cts.Token);
    }

    public void StopPeriodicChecks()
    {
        var cts = Interlocked.Exchange(ref _periodicCts, null);
        if (cts is not null)
        {
            try
            {
                cts.Cancel();
            }
            catch
            {
                // Ignore cancel races.
            }
            cts.Dispose();
        }
    }

    /// <summary>
    /// Surfaces any failure marker left behind by a rolled-back portable ZIP self-update so
    /// an unsuccessful apply never appears to have succeeded silently on relaunch.
    /// </summary>
    public bool SurfacePreviousApplyFailureIfAny(LocaleStore localeStore, NotificationStore notificationStore)
    {
        var failureDetail = _sparkleDriver.ConsumePreviousApplyFailure();
        if (string.IsNullOrWhiteSpace(failureDetail))
        {
            return false;
        }

        ShellLogger.Warn("UpdateCheckStore", $"Previous portable update apply failed: {failureDetail}");

        _dispatcher.TryEnqueue(() =>
        {
            if (_disposed)
            {
                return;
            }

            _failureReasonKey = "update_apply_failed";
            if (_installPhase == UpdateInstallPhase.Idle)
            {
                _installPhase = UpdateInstallPhase.Failed;
            }

            notificationStore.PushLocal(
                title: localeStore.T("update_apply_failed"),
                messageType: NotificationMessageType.Error,
                durationMs: 6_000);
            StateChanged?.Invoke();
        });

        return true;
    }

    public void DismissDialog()
    {
        if (_latestEvaluation is not null)
        {
            _dismissedVersion = ResolveEvaluationVersionKey(_latestEvaluation);
        }

        if (_showUpdateDialog)
        {
            _showUpdateDialog = false;
            StateChanged?.Invoke();
        }
    }

    private static string ResolveEvaluationVersionKey(UpdateCheckEvaluation evaluation) =>
        !string.IsNullOrWhiteSpace(evaluation.LatestTag)
            ? evaluation.LatestTag.Trim()
            : evaluation.LatestVersion.Trim();

    private static string ResolveCandidateVersionKey(SparkleUpdateCandidate candidate) =>
        !string.IsNullOrWhiteSpace(candidate.Tag)
            ? candidate.Tag.Trim()
            : candidate.Version.Trim();

    /// <summary>
    /// Validates an external update/release URL, allowing only absolute <c>http://</c> or
    /// <c>https://</c> URIs with a non-empty host and no control characters.
    /// </summary>
    public static bool TryValidateHttpUrl(string? rawUrl, out string normalizedUrl)
    {
        normalizedUrl = string.Empty;
        var trimmed = rawUrl?.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            return false;
        }

        foreach (var ch in trimmed)
        {
            if (char.IsControl(ch))
            {
                return false;
            }
        }

        if (Uri.TryCreate(trimmed, UriKind.Absolute, out var uri)
            && (uri.Scheme.Equals(Uri.UriSchemeHttp, StringComparison.OrdinalIgnoreCase)
                || uri.Scheme.Equals(Uri.UriSchemeHttps, StringComparison.OrdinalIgnoreCase))
            && !string.IsNullOrEmpty(uri.Host))
        {
            normalizedUrl = uri.AbsoluteUri;
            return true;
        }

        return false;
    }

    public void OpenReleasePage()
    {
        if (!TryValidateHttpUrl(_latestEvaluation?.ReleaseUrl, out var url))
        {
            TryValidateHttpUrl(_getEndpoints().ReleasesUrl, out url);
        }
        if (!string.IsNullOrEmpty(url))
        {
            _openUrl(url);
        }

        if (_showUpdateDialog)
        {
            _showUpdateDialog = false;
            StateChanged?.Invoke();
        }
    }

    public void OpenMicrosoftStore()
    {
        var uri = _getEndpoints().MicrosoftStoreUri;
        if (string.IsNullOrWhiteSpace(uri))
        {
            uri = "ms-windows-store://pdp?productId=9P6X7D7DMCCR";
        }
        _openUrl(uri);

        if (_showUpdateDialog)
        {
            _showUpdateDialog = false;
            StateChanged?.Invoke();
        }
    }

    /// <summary>
    /// Executes the primary update action from the modal dialog or ChangeLog banner:
    /// - Store channel: deep-link to Microsoft Store.
    /// - NetSparkle ready-to-install: re-verify Ed25519 signature, launch installer, and exit.
    /// - NetSparkle available/failed: start in-app download + Ed25519 verification.
    /// - Manual fallback: open GitHub Releases page in the default browser.
    /// </summary>
    public Task TriggerPrimaryUpdateActionAsync(
        SettingsSnapshot settings,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        CancellationToken cancellationToken = default)
    {
        if (Channel == WindowsUpdateChannel.Store)
        {
            OpenMicrosoftStore();
            return Task.CompletedTask;
        }

        if (HasReadyInstaller)
        {
            if (!_sparkleDriver.CanApplyUpdateWithSettings(settings))
            {
                ClearReadyUpdateState();
                OpenReleasePage();
                return Task.CompletedTask;
            }

            return InstallDownloadedUpdateAsync(settings, localeStore, notificationStore, cancellationToken);
        }

        if (UsesSparkleUpdater && _activeCandidate is not null)
        {
            if (!_sparkleDriver.CanApplyUpdateWithSettings(settings))
            {
                ClearReadyUpdateState();
                OpenReleasePage();
                return Task.CompletedTask;
            }

            return DownloadCandidateAsync(
                settings,
                _activeCandidate,
                localeStore,
                notificationStore,
                manual: true,
                cancellationToken: cancellationToken);
        }

        OpenReleasePage();
        return Task.CompletedTask;
    }

    public void TriggerPrimaryUpdateAction(
        SettingsSnapshot settings,
        LocaleStore localeStore,
        NotificationStore notificationStore)
    {
        _ = TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
    }

    public void CancelActiveDownload()
    {
        if (_installPhase is UpdateInstallPhase.Downloading or UpdateInstallPhase.Verifying)
        {
            _sparkleDriver.CancelDownload();
        }
    }

    public void CheckForUpdates(
        SettingsSnapshot settings,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        bool userInitiated)
    {
        _ = CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated);
    }

    public Task CheckForUpdatesAsync(
        SettingsSnapshot settings,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        bool userInitiated,
        CancellationToken cancellationToken = default)
    {
        if (_isChecking || _installPhase is UpdateInstallPhase.Downloading or UpdateInstallPhase.Verifying or UpdateInstallPhase.Installing)
        {
            if (userInitiated && _latestEvaluation is { HasUpdate: true })
            {
                _showUpdateDialog = true;
                StateChanged?.Invoke();
                OnRequestShowMainWindowForUpdate?.Invoke();
            }
            return Task.CompletedTask;
        }

        // Never bypass an explicitly enabled manual proxy when saved settings are malformed.
        var proxyResolution = ResolveManualProxy(settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            if (userInitiated)
            {
                var errorText = localeStore.T("add_device_check_address");
                notificationStore.PushLocal(
                    title: errorText,
                    messageType: NotificationMessageType.Error,
                    durationMs: 4_000);
                OnUserCheckError?.Invoke(errorText);
            }
            return Task.CompletedTask;
        }

        _isChecking = true;
        if (_installPhase == UpdateInstallPhase.Idle)
        {
            _installPhase = UpdateInstallPhase.Checking;
        }
        StateChanged?.Invoke();

        var endpoints = _getEndpoints();
        var currentVersion = settings.AppVersion;

        return Task.Run(async () =>
        {
            SparkleCheckOutcome? sparkleOutcome = null;
            UpdateCheckEvaluation? evaluation = null;

            try
            {
                if (UsesSparkleUpdater)
                {
                    sparkleOutcome = await _sparkleDriver.CheckForUpdatesAsync(
                        settings,
                        endpoints.WindowsAppcastUrl,
                        endpoints.ReleasesUrl,
                        cancellationToken).ConfigureAwait(false);

                    if (sparkleOutcome.Succeeded)
                    {
                        if (sparkleOutcome.HasUpdate && sparkleOutcome.Candidate is SparkleUpdateCandidate candidate)
                        {
                            var safeReleaseUrl = TryValidateHttpUrl(candidate.ReleaseUrl, out var validatedReleaseUrl)
                                ? validatedReleaseUrl
                                : endpoints.ReleasesUrl;
                            evaluation = new UpdateCheckEvaluation(
                                HasUpdate: true,
                                CurrentVersion: currentVersion,
                                LatestVersion: candidate.Version,
                                LatestTag: candidate.Tag,
                                ReleaseUrl: safeReleaseUrl);
                        }
                        else
                        {
                            evaluation = new UpdateCheckEvaluation(
                                HasUpdate: false,
                                CurrentVersion: currentVersion,
                                LatestVersion: currentVersion,
                                LatestTag: string.Empty,
                                ReleaseUrl: endpoints.ReleasesUrl);
                        }
                    }
                }

                if (evaluation is null)
                {
                    evaluation = await FetchAndEvaluateAsync(
                        settings,
                        endpoints,
                        currentVersion,
                        cancellationToken).ConfigureAwait(false);
                }
            }
            catch
            {
                evaluation = null;
            }

            Task? followUpDownloadTask = null;

            _dispatcher.TryEnqueue(() =>
            {
                _isChecking = false;

                if (evaluation is null)
                {
                    if (_installPhase == UpdateInstallPhase.Checking)
                    {
                        _installPhase = UpdateInstallPhase.Idle;
                    }
                    StateChanged?.Invoke();
                    if (userInitiated)
                    {
                        if (Channel == WindowsUpdateChannel.Store)
                        {
                            OpenMicrosoftStore();
                        }
                        else if (!string.IsNullOrWhiteSpace(endpoints.ReleasesUrl))
                        {
                            _openUrl(endpoints.ReleasesUrl);
                        }
                    }
                    return;
                }

                _latestEvaluation = evaluation;
                var discoveredCandidate = sparkleOutcome is { Succeeded: true, HasUpdate: true }
                    ? sparkleOutcome.Candidate
                    : null;

                if (evaluation.HasUpdate)
                {
                    var evaluationVersionKey = ResolveEvaluationVersionKey(evaluation);
                    var canApply = _sparkleDriver.CanApplyUpdateWithSettings(settings);
                    _activeCandidate = canApply ? discoveredCandidate : null;
                    var alreadyReadyForThisVersion =
                        canApply
                        && _downloadedVersion is not null
                        && string.Equals(_downloadedVersion, evaluationVersionKey, StringComparison.Ordinal)
                        && !string.IsNullOrWhiteSpace(_downloadedFilePath)
                        && File.Exists(_downloadedFilePath);

                    if (alreadyReadyForThisVersion)
                    {
                        _installPhase = UpdateInstallPhase.ReadyToInstall;
                        _downloadProgressPercent = 100;
                        _failureReasonKey = null;
                        if (userInitiated
                            || !string.Equals(_dismissedVersion, evaluationVersionKey, StringComparison.Ordinal))
                        {
                            _showUpdateDialog = true;
                            StateChanged?.Invoke();
                            OnRequestShowMainWindowForUpdate?.Invoke();
                            return;
                        }
                    }
                    else if (discoveredCandidate is not null && settings.AutoDownloadUpdate)
                    {
                        _downloadedFilePath = null;
                        _downloadedVersion = null;
                        _failureReasonKey = null;
                        _installPhase = UpdateInstallPhase.Available;
                        if (userInitiated)
                        {
                            _showUpdateDialog = true;
                        }
                        StateChanged?.Invoke();
                        if (userInitiated)
                        {
                            OnRequestShowMainWindowForUpdate?.Invoke();
                        }
                        followUpDownloadTask = DownloadCandidateAsync(
                            settings,
                            discoveredCandidate,
                            localeStore,
                            notificationStore,
                            manual: userInitiated,
                            cancellationToken: cancellationToken);
                        return;
                    }
                    else
                    {
                        _downloadedFilePath = null;
                        _downloadedVersion = null;
                        _failureReasonKey = null;
                        _installPhase = UpdateInstallPhase.Available;
                        if (userInitiated
                            || !string.Equals(_dismissedVersion, evaluationVersionKey, StringComparison.Ordinal))
                        {
                            _showUpdateDialog = true;
                            StateChanged?.Invoke();
                            OnRequestShowMainWindowForUpdate?.Invoke();
                            return;
                        }
                    }
                }
                else
                {
                    _activeCandidate = null;
                    _downloadedFilePath = null;
                    _downloadedVersion = null;
                    _failureReasonKey = null;
                    _installPhase = UpdateInstallPhase.Idle;
                    if (userInitiated)
                    {
                        var upToDateText = localeStore.T("no_new_version_available");
                        notificationStore.PushLocal(
                            title: upToDateText,
                            messageType: NotificationMessageType.Info,
                            durationMs: 3_000);
                        StateChanged?.Invoke();
                        OnUserCheckUpToDate?.Invoke(upToDateText);
                        return;
                    }
                }

                StateChanged?.Invoke();
            });

            if (followUpDownloadTask is not null)
            {
                await followUpDownloadTask.ConfigureAwait(false);
            }
        }, cancellationToken);
    }

    private Task DownloadCandidateAsync(
        SettingsSnapshot settings,
        SparkleUpdateCandidate candidate,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        bool manual,
        CancellationToken cancellationToken)
    {
        if (!UsesSparkleUpdater)
        {
            return Task.CompletedTask;
        }

        if (Interlocked.CompareExchange(ref _downloadInFlight, 1, 0) != 0)
        {
            return Task.CompletedTask;
        }

        if (_installPhase is UpdateInstallPhase.Downloading or UpdateInstallPhase.Verifying or UpdateInstallPhase.Installing)
        {
            Interlocked.Exchange(ref _downloadInFlight, 0);
            return Task.CompletedTask;
        }

        var proxyResolution = ResolveManualProxy(settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            Interlocked.Exchange(ref _downloadInFlight, 0);
            if (manual)
            {
                var errorText = localeStore.T("add_device_check_address");
                notificationStore.PushLocal(
                    title: errorText,
                    messageType: NotificationMessageType.Error,
                    durationMs: 4_000);
                OnUserCheckError?.Invoke(errorText);
            }
            return Task.CompletedTask;
        }

        _dispatcher.TryEnqueue(() =>
        {
            _installPhase = UpdateInstallPhase.Downloading;
            _downloadProgressPercent = 0;
            _failureReasonKey = null;
            StateChanged?.Invoke();
        });

        return Task.Run(async () =>
        {
            SparkleDownloadOutcome outcome;
            try
            {
                outcome = await _sparkleDriver.DownloadUpdateAsync(
                    settings,
                    candidate,
                    onProgressPercent: pct =>
                    {
                        _dispatcher.TryEnqueue(() =>
                        {
                            if (_installPhase == UpdateInstallPhase.Downloading && _downloadProgressPercent != pct)
                            {
                                _downloadProgressPercent = pct;
                                if (pct >= 100)
                                {
                                    _installPhase = UpdateInstallPhase.Verifying;
                                }
                                StateChanged?.Invoke();
                            }
                        });
                    },
                    cancellationToken: cancellationToken).ConfigureAwait(false);
            }
            finally
            {
                Interlocked.Exchange(ref _downloadInFlight, 0);
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (outcome.Succeeded && !string.IsNullOrWhiteSpace(outcome.DownloadedFilePath))
                {
                    var candidateVersionKey = ResolveCandidateVersionKey(candidate);
                    _downloadedFilePath = outcome.DownloadedFilePath;
                    _downloadedVersion = candidateVersionKey;
                    _downloadProgressPercent = 100;
                    _failureReasonKey = null;
                    _installPhase = UpdateInstallPhase.ReadyToInstall;

                    if (manual || !string.Equals(_dismissedVersion, candidateVersionKey, StringComparison.Ordinal))
                    {
                        _showUpdateDialog = true;
                        StateChanged?.Invoke();
                        OnRequestShowMainWindowForUpdate?.Invoke();
                        return;
                    }
                }
                else if (outcome.Canceled)
                {
                    _installPhase = UpdateInstallPhase.Available;
                    _downloadProgressPercent = 0;
                    _failureReasonKey = null;
                }
                else
                {
                    _downloadedFilePath = null;
                    _downloadedVersion = null;
                    _downloadProgressPercent = 0;
                    _failureReasonKey = outcome.SignatureInvalid
                        ? "update_checksum_mismatch"
                        : "update_download_failed";
                    _installPhase = UpdateInstallPhase.Failed;

                    if (manual)
                    {
                        _showUpdateDialog = true;
                        StateChanged?.Invoke();
                        OnRequestShowMainWindowForUpdate?.Invoke();
                        return;
                    }
                }

                StateChanged?.Invoke();
            });
        }, cancellationToken);
    }

    private void ClearReadyUpdateState()
    {
        _activeCandidate = null;
        _downloadedFilePath = null;
        _downloadedVersion = null;
        _downloadProgressPercent = 0;
        _failureReasonKey = null;
        if (_installPhase == UpdateInstallPhase.ReadyToInstall)
        {
            _installPhase = UpdateInstallPhase.Available;
        }
        StateChanged?.Invoke();
    }

    private Task InstallDownloadedUpdateAsync(
        SettingsSnapshot settings,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        CancellationToken cancellationToken)
    {
        if (!HasReadyInstaller || _activeCandidate is null || string.IsNullOrWhiteSpace(_downloadedFilePath))
        {
            return Task.CompletedTask;
        }

        var candidate = _activeCandidate;
        var path = _downloadedFilePath;

        _dispatcher.TryEnqueue(() =>
        {
            _installPhase = UpdateInstallPhase.Installing;
            _failureReasonKey = null;
            StateChanged?.Invoke();
        });

        return Task.Run(async () =>
        {
            var result = await _sparkleDriver.InstallUpdateAsync(
                candidate,
                path,
                tryBeginExitForUpdateAsync: async () =>
                {
                    var reserve = TryBeginExitForUpdateAsync;
                    if (reserve is null)
                    {
                        return true;
                    }
                    return await reserve().ConfigureAwait(false);
                },
                onAbortExitForUpdate: () => OnAbortExitForUpdate?.Invoke(),
                closeApplicationAsync: async () =>
                {
                    var exitCallback = OnRequestExitApplicationForUpdate;
                    if (exitCallback is not null)
                    {
                        await exitCallback().ConfigureAwait(false);
                    }
                },
                cancellationToken: cancellationToken,
                currentSettings: settings).ConfigureAwait(false);

            if (result == SparkleInstallResult.DeferredByApp)
            {
                _dispatcher.TryEnqueue(() =>
                {
                    _installPhase = UpdateInstallPhase.ReadyToInstall;
                    _failureReasonKey = null;
                    StateChanged?.Invoke();
                });
            }
            else if (result == SparkleInstallResult.Failed)
            {
                _dispatcher.TryEnqueue(() =>
                {
                    _installPhase = UpdateInstallPhase.Failed;
                    _failureReasonKey = "update_apply_failed";
                    _showUpdateDialog = true;
                    notificationStore.PushLocal(
                        title: localeStore.T("update_apply_failed"),
                        messageType: NotificationMessageType.Error,
                        durationMs: 4_000);
                    StateChanged?.Invoke();
                });
            }
        }, cancellationToken);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        StopPeriodicChecks();
        _sparkleDriver.CancelDownload();
        if (_ownsSparkleDriver)
        {
            _sparkleDriver.Dispose();
        }
    }

    /// <summary>
    /// Distinguishes manual proxy disabled, valid, and invalid configurations so callers never
    /// silently fall back to direct/system connections when manual proxy is enabled with bad data.
    /// </summary>
    public static ManualProxyResolution ResolveManualProxy(SettingsSnapshot settings)
    {
        if (!settings.UseManualProxy)
        {
            return new ManualProxyResolution(ManualProxyResolutionStatus.Disabled, null);
        }

        return ProxySettingsHelper.TryBuildManualProxyUri(
            settings.ProxyType,
            settings.ProxyHost,
            settings.ProxyPort,
            out var uri)
            ? new ManualProxyResolution(ManualProxyResolutionStatus.Valid, uri)
            : new ManualProxyResolution(ManualProxyResolutionStatus.Invalid, null);
    }

    /// <summary>
    /// Builds a proxy URI when manual proxy settings are enabled and valid, or <c>null</c> otherwise.
    /// </summary>
    public static Uri? TryBuildManualProxyUri(SettingsSnapshot settings) =>
        ResolveManualProxy(settings).ProxyUri;

    private static UpdateEndpoints DefaultEndpoints()
    {
        try
        {
            return CrosspasteFfiMethods.UpdateEndpoints();
        }
        catch
        {
            return new UpdateEndpoints(
                MetadataPropertiesUrl: "https://oss.crosspaste.com/site/metadata.properties",
                VersionApiUrl: "https://crosspaste.com/api/desktop.json",
                ReleasesUrl: "https://github.com/CrossPaste/crosspaste-desktop/releases",
                MacosAppcastUrl: "https://oss.crosspaste.com/site/appcast-macos.xml",
                WindowsAppcastUrl: "https://oss.crosspaste.com/site/appcast-windows.xml",
                MicrosoftStoreUri: "ms-windows-store://pdp?productId=9P6X7D7DMCCR");
        }
    }

    private async Task<UpdateCheckEvaluation?> FetchAndEvaluateAsync(
        SettingsSnapshot settings,
        UpdateEndpoints endpoints,
        string currentVersion,
        CancellationToken cancellationToken)
    {
        var metadataBody = await _fetchTextAsync(settings, endpoints.MetadataPropertiesUrl, cancellationToken)
            .ConfigureAwait(false);
        if (!string.IsNullOrEmpty(metadataBody))
        {
            var evaluated = _evalMetadataProperties(currentVersion, metadataBody);
            if (evaluated is not null)
            {
                return evaluated;
            }
        }

        var jsonBody = await _fetchTextAsync(settings, endpoints.VersionApiUrl, cancellationToken)
            .ConfigureAwait(false);
        if (!string.IsNullOrEmpty(jsonBody))
        {
            var evaluated = _evalVersionJson(currentVersion, jsonBody);
            if (evaluated is not null)
            {
                return evaluated;
            }
        }

        return null;
    }

    private static async Task<string?> FetchTextDefaultAsync(
        SettingsSnapshot settings,
        string urlString,
        TimeSpan requestTimeout,
        CancellationToken cancellationToken)
    {
        if (!Uri.TryCreate(urlString, UriKind.Absolute, out var uri))
        {
            return null;
        }

        var proxyResolution = ResolveManualProxy(settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            return null;
        }

        var connectTimeout = requestTimeout < TimeSpan.FromSeconds(10)
            ? requestTimeout
            : TimeSpan.FromSeconds(10);

        using var handler = new SocketsHttpHandler
        {
            ConnectTimeout = connectTimeout,
            AllowAutoRedirect = true,
            AutomaticDecompression = DecompressionMethods.GZip | DecompressionMethods.Deflate,
        };

        if (proxyResolution.Status == ManualProxyResolutionStatus.Valid && proxyResolution.ProxyUri is Uri proxyUri)
        {
            handler.UseProxy = true;
            handler.Proxy = new WebProxy(proxyUri);
        }

        using var client = new HttpClient(handler, disposeHandler: false)
        {
            // Enforce one end-to-end deadline (headers + body reads) through requestCts.
            Timeout = Timeout.InfiniteTimeSpan,
        };
        client.DefaultRequestHeaders.CacheControl = new System.Net.Http.Headers.CacheControlHeaderValue
        {
            NoCache = true,
            NoStore = true,
        };

        using var requestCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        requestCts.CancelAfter(requestTimeout);
        var effectiveToken = requestCts.Token;

        try
        {
            using var response = await client.GetAsync(
                uri,
                HttpCompletionOption.ResponseHeadersRead,
                effectiveToken).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode)
            {
                return null;
            }

            if (response.Content.Headers.ContentLength is long contentLength && contentLength > MaxResponseBytes)
            {
                return null;
            }

            await using var stream = await response.Content.ReadAsStreamAsync(effectiveToken).ConfigureAwait(false);
            using var memory = new MemoryStream();
            var buffer = new byte[4096];
            int read;
            while ((read = await stream.ReadAsync(buffer, effectiveToken).ConfigureAwait(false)) > 0)
            {
                if (memory.Length + read > MaxResponseBytes)
                {
                    return null;
                }
                memory.Write(buffer, 0, read);
            }

            return System.Text.Encoding.UTF8.GetString(memory.ToArray());
        }
        catch
        {
            return null;
        }
    }
}
