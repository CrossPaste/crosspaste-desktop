using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Shared observable settings store backed by Rust's abstracted <c>ConfigStore</c> /
/// <c>ConfigManager</c>, mirroring macOS <c>SettingsStore.swift</c>.
/// </summary>
public sealed class SettingsStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly bool _allowOfflineMutations;
    private readonly LocaleStore? _localeStore;

    private ICrossPasteHost? _host;
    private readonly ManagedSubscription<ISettingsSubscriptionHandle> _settingsSubscription =
        new(static handle => handle.Cancel());
    private readonly ManagedSubscription<INetworkInterfacesSubscriptionHandle> _networkInterfacesSubscription =
        new(static handle => handle.Cancel());
    private readonly object _pendingUpdatesGate = new();
    private readonly HashSet<Task> _pendingUpdateTasks = new();
    private bool? _pendingAutoStartUp;
    private long _pendingAutoStartUpGeneration;
    private SettingsSnapshot _snapshot;
    private ulong _appliedHostRevision;
    private NetworkInterfaceViewModel[] _networkInterfaces = Array.Empty<NetworkInterfaceViewModel>();
    private bool _isLoadingNetworkInterfaces = true;
    private ulong _appliedNetworkInterfacesRevision;
    private string? _lastErrorMessage;

    public SettingsStore(
        IUiDispatcher dispatcher,
        SettingsSnapshot? initialSnapshot = null,
        bool allowOfflineMutations = false,
        LocaleStore? localeStore = null)
    {
        _dispatcher = dispatcher;
        _snapshot = initialSnapshot ?? DefaultSnapshot();
        _allowOfflineMutations = allowOfflineMutations;
        _localeStore = localeStore;
    }

    private string StillStartingMessage =>
        _localeStore?.T("crosspaste_still_starting") ?? "CrossPaste is still starting…";

    public event Action<SettingsSnapshot>? SettingsChanged;
    public event Action? NetworkInterfacesChanged;
    public event Action<string?>? ErrorChanged;
    public event Action? PendingUpdatesChanged;

    public SettingsSnapshot Snapshot => _snapshot;
    public IReadOnlyList<NetworkInterfaceViewModel> NetworkInterfaces => _networkInterfaces;
    public bool IsLoadingNetworkInterfaces => _isLoadingNetworkInterfaces;
    public bool IsAttached => _host is not null;
    public bool AllowOfflineMutations => _allowOfflineMutations;

    /// <summary>
    /// Whether an asynchronous <see cref="SettingsPatch.EnableAutoStartUp"/> update (for example,
    /// an MSIX <c>StartupTask</c> WinRT broker RPC) is currently in flight.
    /// </summary>
    public bool IsUpdatingAutoStartUp
    {
        get
        {
            lock (_pendingUpdatesGate)
            {
                return _pendingAutoStartUp.HasValue;
            }
        }
    }

    /// <summary>
    /// Returns the pending <see cref="SettingsPatch.EnableAutoStartUp"/> value while an async
    /// update is in flight, or the committed snapshot value otherwise, so rebuilt Settings views
    /// retain the user's in-progress selection.
    /// </summary>
    public bool EffectiveAutoStartUp
    {
        get
        {
            lock (_pendingUpdatesGate)
            {
                return _pendingAutoStartUp ?? _snapshot.EnableAutoStartUp;
            }
        }
    }

    public string? LastErrorMessage
    {
        get => _lastErrorMessage;
        set
        {
            if (!string.Equals(_lastErrorMessage, value, StringComparison.Ordinal))
            {
                _lastErrorMessage = value;
                ErrorChanged?.Invoke(value);
            }
        }
    }

    public static SettingsSnapshot DefaultSnapshot(string appVersion = "3.0.1") => new(
        Revision: 0,
        AppVersion: appVersion,
        LanguageCode: null,
        Font: string.Empty,
        ThemeMode: ThemeMode.System,
        EnableAutoStartUp: true,
        AutoDownloadUpdate: true,
        EnableDebugMode: false,
        SearchWindowHeight: (uint)SearchWindowMetrics.DefaultHeight,
        EnableSearchWindowAnimation: true,
        SearchWindowCoverTaskbar: false,
        ShowDockIcon: true,
        ShowPastePanelButton: false,
        PastePanelButtonSize: PastePanelButtonSize.Normal,
        EnablePasteboardListening: true,
        PastePrimaryTypeOnly: true,
        LegacySoftwareCompatibility: false,
        EnableUrlPreview: true,
        EnableSoundEffect: true,
        SourceExclusions: Array.Empty<string>(),
        SourceExclusionPatterns: Array.Empty<string>(),
        EnableRecordText: true,
        EnableRecordUrl: true,
        EnableRecordHtml: true,
        EnableRecordRtf: true,
        EnableRecordImage: true,
        EnableRecordFile: true,
        EnableRecordColor: true,
        MaxNonFilePasteSizeMib: 8,
        MaxBackupFileSizeMib: 32,
        LargeFileDestinationPath: string.Empty,
        ResolvedLargeFileDestinationPath: string.Empty,
        Port: 13129,
        EnableDiscovery: true,
        UseNetworkInterfaces: Array.Empty<string>(),
        UnresolvedLegacyNetworkInterfaces: Array.Empty<string>(),
        EnableEncryptSync: false,
        EnableClipboardRelay: false,
        EnableAutoPastePull: true,
        EnableAutoPullWriteClipboard: false,
        EnableRemoteShowPairingCode: true,
        EnableCloudSync: true,
        CloudAllowSend: true,
        CloudAllowReceive: true,
        EnableCloudHistoryBackup: false,
        AutoDownloadCloudOriginalImage: true,
        CloudAutoUploadMaxSizeMib: SyncSettingsSpec.DefaultCloudAutoUploadMaxSizeMib,
        EnableSyncText: true,
        EnableSyncUrl: true,
        EnableSyncHtml: true,
        EnableSyncRtf: true,
        EnableSyncImage: true,
        EnableSyncFile: true,
        EnableSyncColor: true,
        EnabledSyncFileSizeLimit: true,
        MaxSyncFileSizeMib: 512,
        UseDefaultStoragePath: true,
        StoragePath: string.Empty,
        EffectiveStoragePath: string.Empty,
        EnableExpirationCleanup: true,
        ImageCleanTimeIndex: 6,
        FileCleanTimeIndex: 6,
        TextRetentionMinutes: 0,
        ClearSystemClipboardOnExpire: false,
        EnableThresholdCleanup: true,
        MaxStorageMib: 2048,
        CleanupPercentage: 20,
        ShowTutorial: true,
        LastSeenChangelogVersion: string.Empty,
        ShowChangelogBadge: false,
        OcrLanguage: string.Empty,
        UseManualProxy: false,
        ProxyType: "HTTP",
        ProxyHost: "127.0.0.1",
        ProxyPort: "7890",
        ShowGrantAccessibility: true,
        ShowInstallCliPrompt: true,
        EnableMcpServer: false,
        McpServerPort: 13130);

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;
        _appliedHostRevision = 0;
        LastErrorMessage = null;

        try
        {
            ApplySnapshot(host.CurrentSettings(), enforceMonotonicRevision: true);
        }
        catch
        {
            // Keep default snapshot if host is still initializing or shutting down.
        }

        var bridge = new SettingsListenerBridge(
            _dispatcher,
            next => ApplySnapshot(next, enforceMonotonicRevision: true));
        try
        {
            _settingsSubscription.Attach(bridge, () => host.SubscribeSettings(bridge));
        }
        catch
        {
            // Host may already be shutting down; retain last known snapshot.
        }

        _isLoadingNetworkInterfaces = true;
        _appliedNetworkInterfacesRevision = 0;
        _networkInterfaces = Array.Empty<NetworkInterfaceViewModel>();
        var netBridge = new NetworkInterfacesListenerBridge(
            _dispatcher,
            ApplyNetworkInterfacesSnapshot);
        try
        {
            _networkInterfacesSubscription.Attach(netBridge, () => host.SubscribeNetworkInterfaces(netBridge));
        }
        catch
        {
            _isLoadingNetworkInterfaces = false;
            NetworkInterfacesChanged?.Invoke();
        }
    }

    public void Detach()
    {
        _settingsSubscription.Detach();
        _networkInterfacesSubscription.Detach();

        _host = null;
        _appliedHostRevision = 0;
        _networkInterfaces = Array.Empty<NetworkInterfaceViewModel>();
        _isLoadingNetworkInterfaces = true;
        _appliedNetworkInterfacesRevision = 0;

        bool clearedPendingAutoStart;
        lock (_pendingUpdatesGate)
        {
            clearedPendingAutoStart = _pendingAutoStartUp.HasValue;
            _pendingAutoStartUp = null;
            _pendingAutoStartUpGeneration++;
        }
        if (clearedPendingAutoStart)
        {
            PendingUpdatesChanged?.Invoke();
        }
    }

    public bool Update(SettingsPatch patch)
    {
        if (_host is null)
        {
            if (_allowOfflineMutations)
            {
                ApplyOfflinePatch(patch);
                return true;
            }

            LastErrorMessage = StillStartingMessage;
            return false;
        }

        try
        {
            var next = _host.UpdateSettings(patch);
            LastErrorMessage = null;
            ApplySnapshot(next, enforceMonotonicRevision: true);
            return true;
        }
        catch (CrossPasteException ex)
        {
            var message = FfiErrorFormatter.Describe(ex);
            ShellLogger.Warn("SettingsStore", $"Failed to update settings: {message}");
            LastErrorMessage = message;
            return false;
        }
        catch (Exception ex)
        {
            ShellLogger.Warn("SettingsStore", $"Failed to update settings: {ex.Message}");
            LastErrorMessage = ex.Message;
            return false;
        }
    }

    /// <summary>
    /// Runs a settings update off the UI thread (used for operations that perform socket bind/stop
    /// or cross-process WinRT broker RPCs, such as MCP server or MSIX StartupTask toggles) and
    /// publishes the result on the UI dispatcher while tracking in-flight tasks for graceful exit.
    /// </summary>
    public Task<bool> UpdateAsync(SettingsPatch patch, Action<bool>? completion = null)
    {
        var host = _host;
        if (host is null)
        {
            if (_allowOfflineMutations)
            {
                ApplyOfflinePatch(patch);
                completion?.Invoke(true);
                return Task.FromResult(true);
            }

            LastErrorMessage = StillStartingMessage;
            completion?.Invoke(false);
            return Task.FromResult(false);
        }

        long autoStartGeneration = 0;
        var workDone = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        lock (_pendingUpdatesGate)
        {
            if (patch.EnableAutoStartUp is bool pendingAutoStartUp)
            {
                if (_pendingAutoStartUp.HasValue)
                {
                    completion?.Invoke(false);
                    return Task.FromResult(false);
                }
                _pendingAutoStartUp = pendingAutoStartUp;
                autoStartGeneration = ++_pendingAutoStartUpGeneration;
            }
            _pendingUpdateTasks.Add(workDone.Task);
        }

        if (autoStartGeneration != 0)
        {
            PendingUpdatesChanged?.Invoke();
        }

        var tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        _ = Task.Run(() =>
        {
            SettingsSnapshot? next = null;
            string? error = null;
            try
            {
                next = host.UpdateSettings(patch);
            }
            catch (CrossPasteException ex)
            {
                error = FfiErrorFormatter.Describe(ex);
                ShellLogger.Warn("SettingsStore", $"Async settings update failed: {error}");
            }
            catch (Exception ex)
            {
                error = ex.Message;
                ShellLogger.Warn("SettingsStore", $"Async settings update failed: {error}");
            }
            finally
            {
                lock (_pendingUpdatesGate)
                {
                    _pendingUpdateTasks.Remove(workDone.Task);
                }
                workDone.TrySetResult();
            }

            if (!_dispatcher.TryEnqueue(() =>
            {
                var clearedAutoStart = false;
                if (autoStartGeneration != 0)
                {
                    lock (_pendingUpdatesGate)
                    {
                        if (_pendingAutoStartUpGeneration == autoStartGeneration)
                        {
                            _pendingAutoStartUp = null;
                            clearedAutoStart = true;
                        }
                    }
                }

                if (!ReferenceEquals(_host, host))
                {
                    if (clearedAutoStart)
                    {
                        PendingUpdatesChanged?.Invoke();
                    }
                    completion?.Invoke(next is not null);
                    tcs.TrySetResult(next is not null);
                    return;
                }

                if (next is not null)
                {
                    LastErrorMessage = null;
                    ApplySnapshot(next, enforceMonotonicRevision: true);
                    if (clearedAutoStart)
                    {
                        PendingUpdatesChanged?.Invoke();
                    }
                    completion?.Invoke(true);
                    tcs.TrySetResult(true);
                }
                else
                {
                    LastErrorMessage = error ?? "Settings update failed.";
                    if (clearedAutoStart)
                    {
                        PendingUpdatesChanged?.Invoke();
                    }
                    completion?.Invoke(false);
                    tcs.TrySetResult(false);
                }
            }))
            {
                if (autoStartGeneration != 0)
                {
                    lock (_pendingUpdatesGate)
                    {
                        if (_pendingAutoStartUpGeneration == autoStartGeneration)
                        {
                            _pendingAutoStartUp = null;
                        }
                    }
                }
                tcs.TrySetResult(false);
            }
        });

        return tcs.Task;
    }

    /// <summary>
    /// Waits off the UI thread (up to <paramref name="timeout"/>) for any in-flight
    /// <see cref="UpdateAsync"/> host calls to finish before tearing down the Rust host on exit.
    /// Safe to call after <see cref="Detach"/> / <see cref="Dispose"/>.
    /// </summary>
    public async Task DrainPendingUpdatesAsync(TimeSpan timeout)
    {
        Task[] pending;
        lock (_pendingUpdatesGate)
        {
            if (_pendingUpdateTasks.Count == 0)
            {
                return;
            }
            pending = _pendingUpdateTasks.ToArray();
        }

        try
        {
            await Task.WhenAll(pending).WaitAsync(timeout).ConfigureAwait(false);
        }
        catch (TimeoutException)
        {
            ShellLogger.Warn("SettingsStore", "Timed out waiting for pending async settings updates.");
        }
        catch (Exception ex)
        {
            ShellLogger.Warn("SettingsStore", $"Waiting for pending async settings updates failed: {ex.Message}");
        }
    }

    public void SeedChangelogVersionIfNeeded()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            var updated = host.SeedChangelogVersionIfNeeded();
            ApplySnapshot(updated, enforceMonotonicRevision: true);
        }
        catch
        {
            // Keep current snapshot if seeding fails.
        }
    }

    public string? PluginsDirectory()
    {
        var host = _host;
        if (host is null)
        {
            return null;
        }

        try
        {
            return host.PluginsDirectory();
        }
        catch
        {
            return null;
        }
    }

    public ChangelogEntry[] LoadChangelogEntries(string? localeFallback = null)
    {
        var host = _host;
        if (host is not null)
        {
            try
            {
                return host.LoadChangelogEntries();
            }
            catch
            {
                // Fall back to locale-based lookup below.
            }
        }

        if (!string.IsNullOrWhiteSpace(localeFallback))
        {
            try
            {
                return CrosspasteFfiMethods.LoadChangelogEntriesForLocale(localeFallback);
            }
            catch
            {
                // Ignore if native library is unavailable in offline unit tests.
            }
        }

        return Array.Empty<ChangelogEntry>();
    }

    public string[] DistinctPasteSources()
    {
        if (_host is null)
        {
            return Array.Empty<string>();
        }

        try
        {
            return _host.DistinctPasteSources();
        }
        catch
        {
            return Array.Empty<string>();
        }
    }

    public string? ResolveSourceIconPath(string source)
    {
        if (_host is null || string.IsNullOrEmpty(source))
        {
            return null;
        }

        try
        {
            return _host.ResolveSourceIconPath(source);
        }
        catch
        {
            return null;
        }
    }

    public NearbyDeviceViewModel[] LoadBlockedDevices()
    {
        if (_host is null)
        {
            return Array.Empty<NearbyDeviceViewModel>();
        }

        try
        {
            return _host.CurrentDevices().BlockedDevices;
        }
        catch
        {
            return Array.Empty<NearbyDeviceViewModel>();
        }
    }

    public bool UnblockDevice(string appInstanceId)
    {
        if (_host is null || string.IsNullOrWhiteSpace(appInstanceId))
        {
            return false;
        }

        try
        {
            return _host.UnblockDevice(appInstanceId);
        }
        catch (CrossPasteException ex)
        {
            var message = FfiErrorFormatter.Describe(ex);
            ShellLogger.Warn("SettingsStore", $"Failed to update settings: {message}");
            LastErrorMessage = message;
            return false;
        }
        catch (Exception ex)
        {
            ShellLogger.Warn("SettingsStore", $"Failed to update settings: {ex.Message}");
            LastErrorMessage = ex.Message;
            return false;
        }
    }

    public bool AddSourceExclusion(string source)
    {
        var trimmed = source.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            return false;
        }

        var current = _snapshot.SourceExclusions;
        if (current.Contains(trimmed, StringComparer.Ordinal))
        {
            return false;
        }

        var next = new string[current.Length + 1];
        Array.Copy(current, next, current.Length);
        next[current.Length] = trimmed;
        return Update(new SettingsPatch(SourceExclusions: next));
    }

    public bool RemoveSourceExclusion(string source)
    {
        var current = _snapshot.SourceExclusions;
        var next = current.Where(s => !string.Equals(s, source, StringComparison.Ordinal)).ToArray();
        if (next.Length == current.Length)
        {
            return false;
        }

        return Update(new SettingsPatch(SourceExclusions: next));
    }

    public bool AddSourceExclusionPattern(string pattern)
    {
        var trimmed = pattern.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            return false;
        }

        var current = _snapshot.SourceExclusionPatterns;
        if (current.Any(existing => string.Equals(existing, trimmed, StringComparison.OrdinalIgnoreCase)))
        {
            return false;
        }

        var next = new string[current.Length + 1];
        Array.Copy(current, next, current.Length);
        next[current.Length] = trimmed;
        return Update(new SettingsPatch(SourceExclusionPatterns: next));
    }

    public bool RemoveSourceExclusionPattern(string pattern)
    {
        var current = _snapshot.SourceExclusionPatterns;
        var next = current.Where(p => !string.Equals(p, pattern, StringComparison.Ordinal)).ToArray();
        if (next.Length == current.Length)
        {
            return false;
        }

        return Update(new SettingsPatch(SourceExclusionPatterns: next));
    }

    /// <summary>
    /// Toggles "Allow discovery by new devices" matching Kotlin <c>NetworkSettingsContentView.kt</c>
    /// and macOS <c>SettingsStore.setDiscoveryEnabled</c>:
    /// - Enabling selects the preferred available interface (or <c>[]</c> when offline so Rust
    ///   auto-selects once an interface comes up) and sets <c>EnableDiscovery = true</c>.
    /// - Disabling clears <c>UseNetworkInterfaces</c> to <c>[]</c> and turns <c>EnableDiscovery</c> off.
    /// </summary>
    public bool SetDiscoveryEnabled(bool enabled)
    {
        if (enabled)
        {
            var preferred = _networkInterfaces.Length > 0 ? _networkInterfaces[0].Name : null;
            var nextInterfaces = preferred is not null ? new[] { preferred } : Array.Empty<string>();
            return Update(new SettingsPatch(
                EnableDiscovery: true,
                UseNetworkInterfaces: nextInterfaces));
        }

        return Update(new SettingsPatch(
            EnableDiscovery: false,
            UseNetworkInterfaces: Array.Empty<string>()));
    }

    /// <summary>
    /// Toggles a single network interface checkbox matching Kotlin <c>NetworkSettingsContentView.kt</c>:
    /// adds or removes <paramref name="name"/> from <c>UseNetworkInterfaces</c> and sets
    /// <c>EnableDiscovery = newUseNetworkInterfaces.Length &gt; 0</c>.
    /// </summary>
    public bool ToggleNetworkInterface(string name, bool isChecked)
    {
        var list = new List<string>(_snapshot.UseNetworkInterfaces);
        if (_snapshot.UnresolvedLegacyNetworkInterfaces.Length > 0)
        {
            var unresolved = new HashSet<string>(_snapshot.UnresolvedLegacyNetworkInterfaces, StringComparer.Ordinal);
            list.RemoveAll(existing => unresolved.Contains(existing));
        }

        if (isChecked)
        {
            if (!list.Contains(name, StringComparer.Ordinal))
            {
                list.Add(name);
            }
        }
        else
        {
            list.RemoveAll(existing => string.Equals(existing, name, StringComparison.Ordinal));
        }

        var next = list.ToArray();
        return Update(new SettingsPatch(
            EnableDiscovery: next.Length > 0,
            UseNetworkInterfaces: next));
    }

    /// <summary>
    /// Test/preview helper to inject network interfaces without a live host.
    /// </summary>
    public void SetNetworkInterfacesForTesting(NetworkInterfaceViewModel[] interfaces)
    {
        _networkInterfaces = interfaces;
        _isLoadingNetworkInterfaces = false;
        NetworkInterfacesChanged?.Invoke();
    }

    private void ApplyNetworkInterfacesSnapshot(NetworkInterfacesSnapshot next)
    {
        if (next.Revision < _appliedNetworkInterfacesRevision)
        {
            return;
        }

        var changed = _isLoadingNetworkInterfaces
            || next.Revision != _appliedNetworkInterfacesRevision
            || !NetworkInterfacesEqual(_networkInterfaces, next.Interfaces);
        _appliedNetworkInterfacesRevision = next.Revision;
        _networkInterfaces = next.Interfaces;
        _isLoadingNetworkInterfaces = false;
        if (changed)
        {
            NetworkInterfacesChanged?.Invoke();
        }
    }

    private static bool NetworkInterfacesEqual(
        NetworkInterfaceViewModel[] a,
        NetworkInterfaceViewModel[] b)
    {
        if (a.Length != b.Length)
        {
            return false;
        }

        for (var i = 0; i < a.Length; i++)
        {
            if (a[i] != b[i])
            {
                return false;
            }
        }

        return true;
    }

    private void ApplySnapshot(SettingsSnapshot next, bool enforceMonotonicRevision)
    {
        if (enforceMonotonicRevision)
        {
            if (next.Revision < _appliedHostRevision)
            {
                return;
            }
            _appliedHostRevision = next.Revision;
        }

        var changed = !SnapshotsEqual(_snapshot, next);
        _snapshot = next;
        if (changed)
        {
            SettingsChanged?.Invoke(next);
        }
    }

    private void ApplyOfflinePatch(SettingsPatch patch)
    {
        var wasCloudSyncEnabled = _snapshot.EnableCloudSync;
        var nextEnableCloudSync = patch.EnableCloudSync ?? _snapshot.EnableCloudSync;
        var nextCloudAllowSend = patch.CloudAllowSend ?? _snapshot.CloudAllowSend;
        var nextCloudAllowReceive = patch.CloudAllowReceive ?? _snapshot.CloudAllowReceive;
        if (patch.EnableCloudSync == true
            && !nextCloudAllowSend
            && !nextCloudAllowReceive
            && patch.CloudAllowSend is null
            && patch.CloudAllowReceive is null)
        {
            nextCloudAllowSend = true;
            nextCloudAllowReceive = true;
        }
        else if (patch.EnableCloudSync is null
            && !wasCloudSyncEnabled
            && (patch.CloudAllowSend == true || patch.CloudAllowReceive == true))
        {
            nextEnableCloudSync = true;
            nextCloudAllowSend = patch.CloudAllowSend ?? false;
            nextCloudAllowReceive = patch.CloudAllowReceive ?? false;
        }

        var next = _snapshot with
        {
            Revision = _snapshot.Revision + 1,
            Font = patch.Font ?? _snapshot.Font,
            ThemeMode = patch.ThemeMode ?? _snapshot.ThemeMode,
            EnableAutoStartUp = patch.EnableAutoStartUp ?? _snapshot.EnableAutoStartUp,
            AutoDownloadUpdate = patch.AutoDownloadUpdate ?? _snapshot.AutoDownloadUpdate,
            EnableDebugMode = patch.EnableDebugMode ?? _snapshot.EnableDebugMode,
            SearchWindowHeight = patch.SearchWindowHeight ?? _snapshot.SearchWindowHeight,
            EnableSearchWindowAnimation = patch.EnableSearchWindowAnimation ?? _snapshot.EnableSearchWindowAnimation,
            SearchWindowCoverTaskbar = patch.SearchWindowCoverTaskbar ?? _snapshot.SearchWindowCoverTaskbar,
            ShowDockIcon = patch.ShowDockIcon ?? _snapshot.ShowDockIcon,
            ShowPastePanelButton = patch.ShowPastePanelButton ?? _snapshot.ShowPastePanelButton,
            PastePanelButtonSize = patch.PastePanelButtonSize ?? _snapshot.PastePanelButtonSize,
            EnablePasteboardListening = patch.EnablePasteboardListening ?? _snapshot.EnablePasteboardListening,
            PastePrimaryTypeOnly = patch.PastePrimaryTypeOnly ?? _snapshot.PastePrimaryTypeOnly,
            LegacySoftwareCompatibility = patch.LegacySoftwareCompatibility ?? _snapshot.LegacySoftwareCompatibility,
            EnableUrlPreview = patch.EnableUrlPreview ?? _snapshot.EnableUrlPreview,
            EnableSoundEffect = patch.EnableSoundEffect ?? _snapshot.EnableSoundEffect,
            SourceExclusions = patch.SourceExclusions ?? _snapshot.SourceExclusions,
            SourceExclusionPatterns = patch.SourceExclusionPatterns ?? _snapshot.SourceExclusionPatterns,
            EnableRecordText = patch.EnableRecordText ?? _snapshot.EnableRecordText,
            EnableRecordUrl = patch.EnableRecordUrl ?? _snapshot.EnableRecordUrl,
            EnableRecordHtml = patch.EnableRecordHtml ?? _snapshot.EnableRecordHtml,
            EnableRecordRtf = patch.EnableRecordRtf ?? _snapshot.EnableRecordRtf,
            EnableRecordImage = patch.EnableRecordImage ?? _snapshot.EnableRecordImage,
            EnableRecordFile = patch.EnableRecordFile ?? _snapshot.EnableRecordFile,
            EnableRecordColor = patch.EnableRecordColor ?? _snapshot.EnableRecordColor,
            MaxNonFilePasteSizeMib = patch.MaxNonFilePasteSizeMib ?? _snapshot.MaxNonFilePasteSizeMib,
            MaxBackupFileSizeMib = patch.MaxBackupFileSizeMib ?? _snapshot.MaxBackupFileSizeMib,
            LargeFileDestinationPath = patch.LargeFileDestinationPath ?? _snapshot.LargeFileDestinationPath,
            Port = patch.Port ?? _snapshot.Port,
            EnableDiscovery = patch.EnableDiscovery ?? _snapshot.EnableDiscovery,
            UseNetworkInterfaces = patch.UseNetworkInterfaces is not null
                ? DedupePreservingOrder(patch.UseNetworkInterfaces)
                : _snapshot.UseNetworkInterfaces,
            UnresolvedLegacyNetworkInterfaces = patch.EnableDiscovery == false
                ? Array.Empty<string>()
                : patch.UseNetworkInterfaces is not null
                    ? _snapshot.UnresolvedLegacyNetworkInterfaces
                        .Where(legacy => patch.UseNetworkInterfaces.Contains(legacy, StringComparer.Ordinal))
                        .ToArray()
                    : _snapshot.UnresolvedLegacyNetworkInterfaces,
            EnableEncryptSync = patch.EnableEncryptSync ?? _snapshot.EnableEncryptSync,
            EnableClipboardRelay = patch.EnableClipboardRelay ?? _snapshot.EnableClipboardRelay,
            EnableAutoPastePull = patch.EnableAutoPastePull ?? _snapshot.EnableAutoPastePull,
            EnableAutoPullWriteClipboard = patch.EnableAutoPullWriteClipboard ?? _snapshot.EnableAutoPullWriteClipboard,
            EnableRemoteShowPairingCode = patch.EnableRemoteShowPairingCode ?? _snapshot.EnableRemoteShowPairingCode,
            EnableCloudSync = nextEnableCloudSync,
            CloudAllowSend = nextCloudAllowSend,
            CloudAllowReceive = nextCloudAllowReceive,
            EnableCloudHistoryBackup = patch.EnableCloudHistoryBackup ?? _snapshot.EnableCloudHistoryBackup,
            AutoDownloadCloudOriginalImage = patch.AutoDownloadCloudOriginalImage ?? _snapshot.AutoDownloadCloudOriginalImage,
            CloudAutoUploadMaxSizeMib = patch.CloudAutoUploadMaxSizeMib is long threshold
                ? Math.Clamp(
                    threshold,
                    SyncSettingsSpec.MinCloudAutoUploadMaxSizeMib,
                    SyncSettingsSpec.MaxCloudAutoUploadMaxSizeMib)
                : _snapshot.CloudAutoUploadMaxSizeMib,
            EnableSyncText = patch.EnableSyncText ?? _snapshot.EnableSyncText,
            EnableSyncUrl = patch.EnableSyncUrl ?? _snapshot.EnableSyncUrl,
            EnableSyncHtml = patch.EnableSyncHtml ?? _snapshot.EnableSyncHtml,
            EnableSyncRtf = patch.EnableSyncRtf ?? _snapshot.EnableSyncRtf,
            EnableSyncImage = patch.EnableSyncImage ?? _snapshot.EnableSyncImage,
            EnableSyncFile = patch.EnableSyncFile ?? _snapshot.EnableSyncFile,
            EnableSyncColor = patch.EnableSyncColor ?? _snapshot.EnableSyncColor,
            EnabledSyncFileSizeLimit = patch.EnabledSyncFileSizeLimit ?? _snapshot.EnabledSyncFileSizeLimit,
            MaxSyncFileSizeMib = patch.MaxSyncFileSizeMib ?? _snapshot.MaxSyncFileSizeMib,
            EnableExpirationCleanup = patch.EnableExpirationCleanup ?? _snapshot.EnableExpirationCleanup,
            ImageCleanTimeIndex = patch.ImageCleanTimeIndex ?? _snapshot.ImageCleanTimeIndex,
            FileCleanTimeIndex = patch.FileCleanTimeIndex ?? _snapshot.FileCleanTimeIndex,
            TextRetentionMinutes = patch.TextRetentionMinutes ?? _snapshot.TextRetentionMinutes,
            ClearSystemClipboardOnExpire = patch.ClearSystemClipboardOnExpire ?? _snapshot.ClearSystemClipboardOnExpire,
            EnableThresholdCleanup = patch.EnableThresholdCleanup ?? _snapshot.EnableThresholdCleanup,
            MaxStorageMib = patch.MaxStorageMib ?? _snapshot.MaxStorageMib,
            CleanupPercentage = patch.CleanupPercentage ?? _snapshot.CleanupPercentage,
            ShowTutorial = patch.ShowTutorial ?? _snapshot.ShowTutorial,
            LastSeenChangelogVersion = patch.LastSeenChangelogVersion ?? _snapshot.LastSeenChangelogVersion,
            ShowChangelogBadge = patch.LastSeenChangelogVersion is not null
                ? !string.Equals(patch.LastSeenChangelogVersion, _snapshot.AppVersion, StringComparison.Ordinal)
                : _snapshot.ShowChangelogBadge,
            OcrLanguage = patch.OcrLanguage ?? _snapshot.OcrLanguage,
            UseManualProxy = patch.UseManualProxy ?? _snapshot.UseManualProxy,
            ProxyType = patch.ProxyType ?? _snapshot.ProxyType,
            ProxyHost = patch.ProxyHost ?? _snapshot.ProxyHost,
            ProxyPort = patch.ProxyPort ?? _snapshot.ProxyPort,
            ShowGrantAccessibility = patch.ShowGrantAccessibility ?? _snapshot.ShowGrantAccessibility,
            ShowInstallCliPrompt = patch.ShowInstallCliPrompt ?? _snapshot.ShowInstallCliPrompt,
            EnableMcpServer = patch.EnableMcpServer ?? _snapshot.EnableMcpServer,
            McpServerPort = patch.McpServerPort ?? _snapshot.McpServerPort,
        };
        ApplySnapshot(next, enforceMonotonicRevision: false);
    }

    private static bool SnapshotsEqual(SettingsSnapshot a, SettingsSnapshot b)
    {
        if (ReferenceEquals(a, b))
        {
            return true;
        }

        // Compare scalar properties + array sequences because record equality compares array references.
        return a.Revision == b.Revision
            && string.Equals(a.AppVersion, b.AppVersion, StringComparison.Ordinal)
            && string.Equals(a.LanguageCode, b.LanguageCode, StringComparison.Ordinal)
            && string.Equals(a.Font, b.Font, StringComparison.Ordinal)
            && a.ThemeMode == b.ThemeMode
            && a.EnableAutoStartUp == b.EnableAutoStartUp
            && a.AutoDownloadUpdate == b.AutoDownloadUpdate
            && a.EnableDebugMode == b.EnableDebugMode
            && a.SearchWindowHeight == b.SearchWindowHeight
            && a.EnableSearchWindowAnimation == b.EnableSearchWindowAnimation
            && a.SearchWindowCoverTaskbar == b.SearchWindowCoverTaskbar
            && a.ShowDockIcon == b.ShowDockIcon
            && a.ShowPastePanelButton == b.ShowPastePanelButton
            && a.PastePanelButtonSize == b.PastePanelButtonSize
            && a.EnablePasteboardListening == b.EnablePasteboardListening
            && a.PastePrimaryTypeOnly == b.PastePrimaryTypeOnly
            && a.LegacySoftwareCompatibility == b.LegacySoftwareCompatibility
            && a.EnableUrlPreview == b.EnableUrlPreview
            && a.EnableSoundEffect == b.EnableSoundEffect
            && a.SourceExclusions.SequenceEqual(b.SourceExclusions, StringComparer.Ordinal)
            && a.SourceExclusionPatterns.SequenceEqual(b.SourceExclusionPatterns, StringComparer.Ordinal)
            && a.EnableRecordText == b.EnableRecordText
            && a.EnableRecordUrl == b.EnableRecordUrl
            && a.EnableRecordHtml == b.EnableRecordHtml
            && a.EnableRecordRtf == b.EnableRecordRtf
            && a.EnableRecordImage == b.EnableRecordImage
            && a.EnableRecordFile == b.EnableRecordFile
            && a.EnableRecordColor == b.EnableRecordColor
            && a.MaxNonFilePasteSizeMib == b.MaxNonFilePasteSizeMib
            && a.MaxBackupFileSizeMib == b.MaxBackupFileSizeMib
            && string.Equals(a.LargeFileDestinationPath, b.LargeFileDestinationPath, StringComparison.Ordinal)
            && string.Equals(a.ResolvedLargeFileDestinationPath, b.ResolvedLargeFileDestinationPath, StringComparison.Ordinal)
            && a.Port == b.Port
            && a.EnableDiscovery == b.EnableDiscovery
            && a.UseNetworkInterfaces.SequenceEqual(b.UseNetworkInterfaces, StringComparer.Ordinal)
            && a.UnresolvedLegacyNetworkInterfaces.SequenceEqual(b.UnresolvedLegacyNetworkInterfaces, StringComparer.Ordinal)
            && a.EnableEncryptSync == b.EnableEncryptSync
            && a.EnableClipboardRelay == b.EnableClipboardRelay
            && a.EnableAutoPastePull == b.EnableAutoPastePull
            && a.EnableAutoPullWriteClipboard == b.EnableAutoPullWriteClipboard
            && a.EnableRemoteShowPairingCode == b.EnableRemoteShowPairingCode
            && a.EnableCloudSync == b.EnableCloudSync
            && a.CloudAllowSend == b.CloudAllowSend
            && a.CloudAllowReceive == b.CloudAllowReceive
            && a.EnableCloudHistoryBackup == b.EnableCloudHistoryBackup
            && a.AutoDownloadCloudOriginalImage == b.AutoDownloadCloudOriginalImage
            && a.CloudAutoUploadMaxSizeMib == b.CloudAutoUploadMaxSizeMib
            && a.EnableSyncText == b.EnableSyncText
            && a.EnableSyncUrl == b.EnableSyncUrl
            && a.EnableSyncHtml == b.EnableSyncHtml
            && a.EnableSyncRtf == b.EnableSyncRtf
            && a.EnableSyncImage == b.EnableSyncImage
            && a.EnableSyncFile == b.EnableSyncFile
            && a.EnableSyncColor == b.EnableSyncColor
            && a.EnabledSyncFileSizeLimit == b.EnabledSyncFileSizeLimit
            && a.MaxSyncFileSizeMib == b.MaxSyncFileSizeMib
            && a.UseDefaultStoragePath == b.UseDefaultStoragePath
            && string.Equals(a.StoragePath, b.StoragePath, StringComparison.Ordinal)
            && string.Equals(a.EffectiveStoragePath, b.EffectiveStoragePath, StringComparison.Ordinal)
            && a.EnableExpirationCleanup == b.EnableExpirationCleanup
            && a.ImageCleanTimeIndex == b.ImageCleanTimeIndex
            && a.FileCleanTimeIndex == b.FileCleanTimeIndex
            && a.TextRetentionMinutes == b.TextRetentionMinutes
            && a.ClearSystemClipboardOnExpire == b.ClearSystemClipboardOnExpire
            && a.EnableThresholdCleanup == b.EnableThresholdCleanup
            && a.MaxStorageMib == b.MaxStorageMib
            && a.CleanupPercentage == b.CleanupPercentage
            && a.ShowTutorial == b.ShowTutorial
            && string.Equals(a.LastSeenChangelogVersion, b.LastSeenChangelogVersion, StringComparison.Ordinal)
            && a.ShowChangelogBadge == b.ShowChangelogBadge
            && string.Equals(a.OcrLanguage, b.OcrLanguage, StringComparison.Ordinal)
            && a.UseManualProxy == b.UseManualProxy
            && string.Equals(a.ProxyType, b.ProxyType, StringComparison.Ordinal)
            && string.Equals(a.ProxyHost, b.ProxyHost, StringComparison.Ordinal)
            && string.Equals(a.ProxyPort, b.ProxyPort, StringComparison.Ordinal)
            && a.ShowGrantAccessibility == b.ShowGrantAccessibility
            && a.ShowInstallCliPrompt == b.ShowInstallCliPrompt
            && a.EnableMcpServer == b.EnableMcpServer
            && a.McpServerPort == b.McpServerPort;
    }

    private static string[] DedupePreservingOrder(string[] values)
    {
        var seen = new HashSet<string>(StringComparer.Ordinal);
        var result = new List<string>(values.Length);
        foreach (var value in values)
        {
            if (seen.Add(value))
            {
                result.Add(value);
            }
        }
        return result.ToArray();
    }

    public void Dispose()
    {
        Detach();
    }
}
