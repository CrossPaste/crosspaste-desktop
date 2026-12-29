using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Context menu entry contributed by one runnable plugin (matches Kotlin
/// <c>PluginMenuContributor</c> and macOS <c>PluginContributedMenuItem</c>).
/// </summary>
public sealed record PluginContributedMenuItem(
    string DirectoryPath,
    string Label,
    IReadOnlyList<PluginActionViewModel> Actions);

/// <summary>
/// Helpers for plugin consent dialogs and manifest approval validation, matching Kotlin
/// <c>PluginsContentView.kt</c> and macOS <c>PluginsExtensionView</c>.
/// </summary>
public static class PluginApprovalMatcher
{
    public static PluginEnableApproval? CreateApproval(PluginItemViewModel plugin)
    {
        if (string.IsNullOrEmpty(plugin.Id) || string.IsNullOrEmpty(plugin.Version))
        {
            return null;
        }

        return new PluginEnableApproval(
            Id: plugin.Id,
            Version: plugin.Version,
            Runtime: plugin.Runtime,
            PasteTypes: plugin.PasteTypes,
            Hosts: plugin.Hosts,
            Capabilities: plugin.Capabilities);
    }

    /// <summary>
    /// Returns whether <paramref name="latest"/> still matches the exact reviewed manifest
    /// metadata of <paramref name="pending"/> and remains toggleable.
    /// </summary>
    public static bool StillValid(PluginItemViewModel pending, PluginItemViewModel? latest) =>
        latest is not null && CrosspasteFfiMethods.PluginMatchesApproval(pending, latest);

    public static string FormatMetadataLine(PluginItemViewModel plugin) =>
        CrosspasteFfiMethods.FormatPluginMetadataLine(plugin);
}

/// <summary>
/// Observable store for local plugins, mirroring Kotlin <c>PluginRepository</c> +
/// <c>PluginMenuContributor</c> + <c>ProcessPluginRunner</c> invocation and macOS
/// <c>PluginsStore.swift</c>.
/// </summary>
public sealed class PluginsStore : IDisposable
{
    public const string CrossMousePluginId = "com.crosspaste.mouse";

    private readonly IUiDispatcher _dispatcher;
    private readonly Action<string>? _urlOpener;
    private readonly SemaphoreSlim _managementGate = new(1, 1);

    private ICrossPasteHost? _host;
    private readonly ManagedSubscription<IPluginsSubscriptionHandle> _subscription =
        new(static handle => handle.Cancel());
    private readonly ManagedSubscription<ICrossMousePromoSubscriptionHandle> _promoSubscription =
        new(static handle => handle.Cancel());
    private readonly ManagedSubscription<IOfficialPluginsSubscriptionHandle> _officialSubscription =
        new(static handle => handle.Cancel());
    private int _attachEpoch;
    private ulong _appliedRevision;
    private ulong _appliedPromoRevision;
    private ulong _appliedOfficialRevision;
    private string _pluginsDirectory = string.Empty;
    private IReadOnlyList<PluginItemViewModel> _plugins = Array.Empty<PluginItemViewModel>();
    private CrossMousePromoSnapshot _crossMousePromo = DefaultCrossMousePromoSnapshot();
    private OfficialPluginsSnapshot _officialPlugins = DefaultOfficialPluginsSnapshot();
    private bool _isReloading;

    public static CrossMousePromoSnapshot DefaultCrossMousePromoSnapshot() => new(
        Revision: 0,
        CrossmouseInstalled: false,
        CrossmouseBundled: false,
        HasCrossmouseEntitlement: false,
        OnlineDesktopCount: 1,
        ShowExtensionsBadge: false,
        ShowMainWindowNotice: false,
        NoticeKind: CrossMousePromoKind.None,
        DevicesBannerKind: CrossMousePromoKind.None,
        PluginsCardKind: CrossMousePromoKind.None,
        InstallUrl: "https://crosspaste.com/en/crossmouse");

    public static OfficialPluginsSnapshot DefaultOfficialPluginsSnapshot() => new(
        Revision: 0,
        CheckingUpdates: false,
        Plugins: Array.Empty<OfficialPluginViewModel>());

    public PluginsStore(
        IUiDispatcher dispatcher,
        Action<string>? urlOpener = null,
        PluginListSnapshot? initialSnapshot = null,
        CrossMousePromoSnapshot? initialPromoSnapshot = null,
        OfficialPluginsSnapshot? initialOfficialSnapshot = null)
    {
        _dispatcher = dispatcher;
        _urlOpener = urlOpener;
        if (initialSnapshot is not null)
        {
            ApplySnapshotCore(initialSnapshot);
        }
        if (initialPromoSnapshot is not null)
        {
            ApplyPromoSnapshotCore(initialPromoSnapshot);
        }
        if (initialOfficialSnapshot is not null)
        {
            ApplyOfficialPluginsSnapshotCore(initialOfficialSnapshot);
        }
    }

    public event Action? PluginsChanged;
    public event Action? CrossMousePromoChanged;
    public event Action? OfficialPluginsChanged;
    public event Action<PluginItemViewModel>? EnableConsentRequested;

    public string PluginsDirectory => _pluginsDirectory;
    public IReadOnlyList<PluginItemViewModel> Plugins => _plugins;
    public CrossMousePromoSnapshot CrossMousePromo => _crossMousePromo;
    public OfficialPluginsSnapshot OfficialPlugins => _officialPlugins;
    public OfficialPluginViewModel? CrossMouseOfficialPlugin => OfficialPlugin(CrossMousePluginId);
    public bool IsReloading => _isReloading;
    public bool IsAttached => _host is not null;

    public OfficialPluginViewModel? OfficialPlugin(string? pluginId)
    {
        if (string.IsNullOrEmpty(pluginId))
        {
            return null;
        }

        return _officialPlugins.Plugins.FirstOrDefault(p =>
            string.Equals(p.PluginId, pluginId, StringComparison.Ordinal));
    }

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;
        var epoch = Interlocked.Increment(ref _attachEpoch);
        _appliedRevision = 0;
        _appliedPromoRevision = 0;
        _appliedOfficialRevision = 0;

        try
        {
            var dir = host.PluginsDirectory();
            if (!string.IsNullOrEmpty(dir))
            {
                _pluginsDirectory = dir;
            }
        }
        catch
        {
            // Ignore; snapshot subscription will populate plugins directory when available.
        }

        try
        {
            var current = host.CurrentPlugins();
            ApplySnapshotCore(current);
        }
        catch
        {
            // Ignore initial query failure; subscription will still deliver updates if attached.
        }

        try
        {
            var currentPromo = host.CurrentCrossmousePromo();
            ApplyPromoSnapshotCore(currentPromo);
        }
        catch
        {
            // Ignore initial promo query failure; subscription will still deliver updates if attached.
        }

        try
        {
            var currentOfficial = host.CurrentOfficialPlugins();
            ApplyOfficialPluginsSnapshotCore(currentOfficial);
        }
        catch
        {
            // Ignore initial official catalog query failure; subscription will deliver updates.
        }

        var bridge = new PluginsListenerBridge(_dispatcher, snapshot =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }

            if (ApplySnapshotCore(snapshot))
            {
                PluginsChanged?.Invoke();
            }
        });

        try
        {
            _subscription.Attach(bridge, () => host.SubscribePlugins(bridge));
        }
        catch
        {
            // Ignore subscription failure; retain initial snapshot if loaded.
        }

        var promoBridge = new CrossMousePromoListenerBridge(_dispatcher, snapshot =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }

            if (ApplyPromoSnapshotCore(snapshot))
            {
                CrossMousePromoChanged?.Invoke();
            }
        });

        try
        {
            _promoSubscription.Attach(promoBridge, () => host.SubscribeCrossmousePromo(promoBridge));
        }
        catch
        {
            // Ignore promo subscription failure; retain initial snapshot if loaded.
        }

        var officialBridge = new OfficialPluginsListenerBridge(_dispatcher, snapshot =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }

            if (ApplyOfficialPluginsSnapshotCore(snapshot))
            {
                OfficialPluginsChanged?.Invoke();
            }
        });

        try
        {
            _officialSubscription.Attach(officialBridge, () => host.SubscribeOfficialPlugins(officialBridge));
        }
        catch
        {
            // Ignore official catalog subscription failure; retain initial snapshot if loaded.
        }

        PluginsChanged?.Invoke();
        CrossMousePromoChanged?.Invoke();
        OfficialPluginsChanged?.Invoke();
    }

    public void Detach()
    {
        Interlocked.Increment(ref _attachEpoch);
        _subscription.Detach();
        _promoSubscription.Detach();
        _officialSubscription.Detach();
        _host = null;
        _appliedRevision = 0;
        _appliedPromoRevision = 0;
        _appliedOfficialRevision = 0;
        _isReloading = false;
    }

    public void Dispose()
    {
        Detach();
    }

    /// <summary>
    /// Rescans the plugins directory, rechecks executable dependencies off the UI thread, and
    /// refreshes the official plugin catalog.
    /// </summary>
    public void Reload(bool refreshCatalogForce = false)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _isReloading = true;
        PluginsChanged?.Invoke();

        _ = Task.Run(async () =>
        {
            string? dir = null;
            PluginListSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    dir = host.PluginsDirectory();
                }
                catch
                {
                    // Non-fatal.
                }

                try
                {
                    snapshot = host.ReloadPlugins();
                }
                catch
                {
                    // Non-fatal; UI will keep previous snapshot and clear reloading indicator.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                _isReloading = false;
                if (!string.IsNullOrEmpty(dir))
                {
                    _pluginsDirectory = dir;
                }

                if (snapshot is not null)
                {
                    ApplySnapshotCore(snapshot);
                }

                PluginsChanged?.Invoke();
            });
        });

        RefreshOfficialPlugins(force: refreshCatalogForce);
    }

    /// <summary>
    /// Refreshes the official plugin catalog off the UI thread.
    /// </summary>
    public void RefreshOfficialPlugins(bool force = false)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(() =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }

            OfficialPluginsSnapshot? snapshot;
            try
            {
                snapshot = host.RefreshOfficialPlugins(force);
            }
            catch
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplyOfficialPluginsSnapshotCore(snapshot))
                {
                    OfficialPluginsChanged?.Invoke();
                }
            });
        });
    }

    /// <summary>
    /// Downloads, verifies, and installs or upgrades an official plugin off the UI thread.
    /// Runs outside <see cref="_managementGate"/> so cancellation and enable actions never block
    /// behind an in-flight download.
    /// </summary>
    public void InstallOrUpdateOfficialPlugin(string pluginId)
    {
        var host = _host;
        if (host is null || string.IsNullOrWhiteSpace(pluginId))
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(() =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }

            OfficialPluginInstallOutcome? outcome;
            try
            {
                outcome = host.InstallOrUpdateOfficialPlugin(pluginId);
            }
            catch
            {
                // Host updates official plugin state and emits a localized toast notification.
                return;
            }

            if (outcome.RequiresEnableConsent && outcome.PluginForConsent is PluginItemViewModel pluginForConsent)
            {
                _dispatcher.TryEnqueue(() =>
                {
                    if (epoch != Volatile.Read(ref _attachEpoch))
                    {
                        return;
                    }

                    EnableConsentRequested?.Invoke(pluginForConsent);
                });
            }
        });
    }

    /// <summary>
    /// Cancels an active official plugin install/update off the UI thread without acquiring
    /// <see cref="_managementGate"/>.
    /// </summary>
    public void CancelOfficialPluginInstall(string pluginId)
    {
        var host = _host;
        if (host is null || string.IsNullOrWhiteSpace(pluginId))
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(() =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }

            try
            {
                host.CancelOfficialPluginInstall(pluginId);
            }
            catch
            {
                // Non-fatal.
            }
        });
    }

    /// <summary>
    /// Stops, deletes, and cleans up an installed official plugin off the UI thread.
    /// When <paramref name="expectedDirectory"/> is supplied, verifies after rescanning that the
    /// active installation still matches that directory.
    /// </summary>
    public void UninstallOfficialPlugin(string pluginId, string? expectedDirectory = null)
    {
        var host = _host;
        if (host is null || string.IsNullOrWhiteSpace(pluginId))
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(async () =>
        {
            PluginListSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    snapshot = host.UninstallOfficialPlugin(pluginId, expectedDirectory);
                }
                catch
                {
                    // Host already emits a localized error notification.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            if (snapshot is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplySnapshotCore(snapshot))
                {
                    PluginsChanged?.Invoke();
                }
            });
        });
    }

    /// <summary>
    /// Activates CrossMouse via the zero-download local enable-consent dialog when it is already
    /// bundled/installed and disabled, or falls back to remote one-click install/update otherwise.
    /// </summary>
    public void ActivateOrInstallCrossMouse()
    {
        if (CrossMouseOfficialPlugin is OfficialPluginViewModel official)
        {
            PerformOfficialPluginPrimaryAction(official);
            return;
        }

        var bundled = _plugins.FirstOrDefault(p =>
            string.Equals(p.Id, CrossMousePluginId, StringComparison.Ordinal)
            && !p.Enabled
            && p.Toggleable);
        if (bundled is not null)
        {
            EnableConsentRequested?.Invoke(bundled);
            return;
        }

        InstallOrUpdateOfficialPlugin(CrossMousePluginId);
    }

    /// <summary>
    /// Dispatches the primary CTA action for an official plugin card or banner.
    /// </summary>
    public void PerformOfficialPluginPrimaryAction(OfficialPluginViewModel item)
    {
        switch (item.Action)
        {
            case OfficialPluginAction.Install:
            case OfficialPluginAction.Update:
            case OfficialPluginAction.Retry:
                InstallOrUpdateOfficialPlugin(item.PluginId);
                break;
            case OfficialPluginAction.Enable:
                var target = _plugins.FirstOrDefault(p =>
                    (!string.IsNullOrEmpty(item.InstalledDirectory)
                        && string.Equals(p.DirectoryPath, item.InstalledDirectory, StringComparison.Ordinal))
                    || string.Equals(p.Id, item.PluginId, StringComparison.Ordinal));
                if (target is not null && target.Toggleable)
                {
                    EnableConsentRequested?.Invoke(target);
                }
                break;
            case OfficialPluginAction.OpenSettings:
                if (!string.IsNullOrEmpty(item.InstalledDirectory))
                {
                    OpenSettings(item.InstalledDirectory);
                }
                break;
            case OfficialPluginAction.Restart:
                if (!string.IsNullOrEmpty(item.InstalledDirectory))
                {
                    RestartServicePlugin(item.InstalledDirectory);
                }
                break;
            case OfficialPluginAction.Installed:
            case OfficialPluginAction.Starting:
            case OfficialPluginAction.Busy:
            case OfficialPluginAction.Incompatible:
                break;
        }
    }

    /// <summary>
    /// Persists the enable/disable decision for <paramref name="directoryPath"/>.
    /// Enabling passes the exact manifest fields (<paramref name="approval"/>) shown in the
    /// confirmation dialog so a background reload cannot authorize an unreviewed version or
    /// permission set.
    /// </summary>
    public void SetEnabled(
        string directoryPath,
        bool enabled,
        PluginEnableApproval? approval = null)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(async () =>
        {
            PluginListSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    snapshot = host.SetPluginEnabled(directoryPath, enabled, approval);
                }
                catch
                {
                    // Non-fatal.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            if (snapshot is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplySnapshotCore(snapshot))
                {
                    PluginsChanged?.Invoke();
                }
            });
        });
    }

    /// <summary>
    /// Opens a running service plugin's own settings UI off the UI thread.
    /// </summary>
    public void OpenSettings(string directoryPath)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(() =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }

            try
            {
                host.OpenServicePluginSettings(directoryPath);
            }
            catch
            {
                // Host already emits a localized error notification.
            }
        });
    }

    /// <summary>
    /// Restarts an enabled service plugin off the UI thread and applies the refreshed snapshot.
    /// </summary>
    public void RestartServicePlugin(string directoryPath)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(async () =>
        {
            PluginListSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    snapshot = host.RestartServicePlugin(directoryPath);
                }
                catch
                {
                    // Host already emits a localized error notification.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            if (snapshot is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplySnapshotCore(snapshot))
                {
                    PluginsChanged?.Invoke();
                }
            });
        });
    }

    /// <summary>
    /// Returns contributed context-menu entries for <paramref name="kind"/>, reading only the
    /// cached plugin list (matching Kotlin <c>PluginMenuContributor.contribute</c>).
    /// </summary>
    public IReadOnlyList<PluginContributedMenuItem> ContributedMenuItems(PasteKind kind)
    {
        if (_plugins.Count == 0)
        {
            return Array.Empty<PluginContributedMenuItem>();
        }

        var result = new List<PluginContributedMenuItem>();
        foreach (var plugin in _plugins)
        {
            if (!plugin.Runnable || plugin.IsService)
            {
                continue;
            }

            if (!plugin.SupportedKinds.Contains(kind))
            {
                continue;
            }

            result.Add(new PluginContributedMenuItem(
                DirectoryPath: plugin.DirectoryPath,
                Label: plugin.DisplayName,
                Actions: plugin.Actions));
        }

        return result;
    }

    /// <summary>
    /// Executes a runnable plugin on <paramref name="pasteId"/> (with optional submenu
    /// <paramref name="actionId"/>) off the UI thread so slow plugins never block the UI,
    /// invoking <see cref="_urlOpener"/> on the UI thread for <c>openUrl</c> outputs.
    /// </summary>
    public void RunPlugin(string directoryPath, long pasteId, string? actionId = null)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(() =>
        {
            PluginRunResult? result;
            try
            {
                result = host.RunPluginOnPaste(directoryPath, pasteId, actionId);
            }
            catch
            {
                return;
            }

            var openedUrl = result?.OpenedUrl;
            if (string.IsNullOrWhiteSpace(openedUrl) || _urlOpener is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                _urlOpener(openedUrl);
            });
        });
    }

    public void MarkCrossMousePluginsPageViewed()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(async () =>
        {
            CrossMousePromoSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    snapshot = host.MarkCrossmousePluginsPageViewed();
                }
                catch
                {
                    // Non-fatal.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            if (snapshot is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplyPromoSnapshotCore(snapshot))
                {
                    CrossMousePromoChanged?.Invoke();
                }
            });
        });
    }

    public void DismissCrossMouseNotice()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(async () =>
        {
            CrossMousePromoSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    snapshot = host.DismissCrossmouseNotice();
                }
                catch
                {
                    // Non-fatal.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            if (snapshot is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplyPromoSnapshotCore(snapshot))
                {
                    CrossMousePromoChanged?.Invoke();
                }
            });
        });
    }

    public void CompleteCrossMouseNoticeAction()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(async () =>
        {
            CrossMousePromoSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    snapshot = host.CompleteCrossmouseNoticeAction();
                }
                catch
                {
                    // Non-fatal.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            if (snapshot is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplyPromoSnapshotCore(snapshot))
                {
                    CrossMousePromoChanged?.Invoke();
                }
            });
        });
    }

    public void DismissCrossMouseOwnedPrompt()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var epoch = Volatile.Read(ref _attachEpoch);
        _ = Task.Run(async () =>
        {
            CrossMousePromoSnapshot? snapshot = null;
            await _managementGate.WaitAsync().ConfigureAwait(false);
            try
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                try
                {
                    snapshot = host.DismissCrossmouseOwnedPrompt();
                }
                catch
                {
                    // Non-fatal.
                }
            }
            finally
            {
                _managementGate.Release();
            }

            if (snapshot is null)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != Volatile.Read(ref _attachEpoch))
                {
                    return;
                }

                if (ApplyPromoSnapshotCore(snapshot))
                {
                    CrossMousePromoChanged?.Invoke();
                }
            });
        });
    }

    public void OpenCrossMouseInstallUrl()
    {
        if (!string.IsNullOrWhiteSpace(_crossMousePromo.InstallUrl))
        {
            _urlOpener?.Invoke(_crossMousePromo.InstallUrl);
        }
    }

    private bool ApplySnapshotCore(PluginListSnapshot snapshot)
    {
        if (snapshot.Revision < _appliedRevision)
        {
            return false;
        }

        _appliedRevision = snapshot.Revision;
        if (!string.IsNullOrEmpty(snapshot.PluginsDirectory))
        {
            _pluginsDirectory = snapshot.PluginsDirectory;
        }

        _plugins = snapshot.Plugins;
        return true;
    }

    private bool ApplyPromoSnapshotCore(CrossMousePromoSnapshot snapshot)
    {
        if (snapshot.Revision < _appliedPromoRevision)
        {
            return false;
        }

        if (snapshot.Revision == _appliedPromoRevision && Equals(_crossMousePromo, snapshot))
        {
            return false;
        }

        _appliedPromoRevision = snapshot.Revision;
        _crossMousePromo = snapshot;
        return true;
    }

    private bool ApplyOfficialPluginsSnapshotCore(OfficialPluginsSnapshot snapshot)
    {
        if (snapshot.Revision < _appliedOfficialRevision)
        {
            return false;
        }

        if (snapshot.Revision == _appliedOfficialRevision
            && _officialPlugins.CheckingUpdates == snapshot.CheckingUpdates
            && _officialPlugins.Plugins.SequenceEqual(snapshot.Plugins))
        {
            return false;
        }

        _appliedOfficialRevision = snapshot.Revision;
        _officialPlugins = snapshot;
        return true;
    }
}
