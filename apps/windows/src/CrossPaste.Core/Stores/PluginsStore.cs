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
            PasteTypes: plugin.PasteTypes,
            Hosts: plugin.Hosts);
    }

    /// <summary>
    /// Returns whether <paramref name="latest"/> still matches the exact reviewed manifest
    /// metadata of <paramref name="pending"/> and remains toggleable.
    /// </summary>
    public static bool StillValid(PluginItemViewModel pending, PluginItemViewModel? latest)
    {
        if (latest is null || !latest.Toggleable)
        {
            return false;
        }

        return string.Equals(latest.DirectoryPath, pending.DirectoryPath, StringComparison.Ordinal)
            && string.Equals(latest.Id, pending.Id, StringComparison.Ordinal)
            && string.Equals(latest.Version, pending.Version, StringComparison.Ordinal)
            && latest.PasteTypes.SequenceEqual(pending.PasteTypes, StringComparer.Ordinal)
            && latest.Hosts.SequenceEqual(pending.Hosts, StringComparer.Ordinal);
    }

    public static string FormatMetadataLine(PluginItemViewModel plugin)
    {
        var idPart = !string.IsNullOrEmpty(plugin.Id) ? plugin.Id : plugin.DirectoryName;
        var versionPart = !string.IsNullOrEmpty(plugin.Version) ? $" {plugin.Version}" : string.Empty;
        var typesPart = string.Join(", ", plugin.PasteTypes);
        return $"{idPart}{versionPart} · {typesPart}";
    }
}

/// <summary>
/// Observable store for local plugins, mirroring Kotlin <c>PluginRepository</c> +
/// <c>PluginMenuContributor</c> + <c>ProcessPluginRunner</c> invocation and macOS
/// <c>PluginsStore.swift</c>.
/// </summary>
public sealed class PluginsStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<string>? _urlOpener;
    private readonly SemaphoreSlim _managementGate = new(1, 1);

    private ICrossPasteHost? _host;
    private IPluginsSubscriptionHandle? _subscription;
    private PluginsListenerBridge? _listenerBridge;
    private int _attachEpoch;
    private ulong _appliedRevision;
    private string _pluginsDirectory = string.Empty;
    private IReadOnlyList<PluginItemViewModel> _plugins = Array.Empty<PluginItemViewModel>();
    private bool _isReloading;

    public PluginsStore(
        IUiDispatcher dispatcher,
        Action<string>? urlOpener = null,
        PluginListSnapshot? initialSnapshot = null)
    {
        _dispatcher = dispatcher;
        _urlOpener = urlOpener;
        if (initialSnapshot is not null)
        {
            ApplySnapshotCore(initialSnapshot);
        }
    }

    public event Action? PluginsChanged;

    public string PluginsDirectory => _pluginsDirectory;
    public IReadOnlyList<PluginItemViewModel> Plugins => _plugins;
    public bool IsReloading => _isReloading;
    public bool IsAttached => _host is not null;

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;
        var epoch = Interlocked.Increment(ref _attachEpoch);
        _appliedRevision = 0;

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

        _listenerBridge = new PluginsListenerBridge(_dispatcher, snapshot =>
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
            _subscription = host.SubscribePlugins(_listenerBridge);
        }
        catch
        {
            _subscription = null;
        }

        PluginsChanged?.Invoke();
    }

    public void Detach()
    {
        Interlocked.Increment(ref _attachEpoch);
        _listenerBridge?.Invalidate();
        _listenerBridge = null;
        try
        {
            _subscription?.Cancel();
        }
        catch
        {
            // Ignore cancel errors during detach/shutdown.
        }

        (_subscription as IDisposable)?.Dispose();
        _subscription = null;
        _host = null;
        _appliedRevision = 0;
        _isReloading = false;
    }

    public void Dispose()
    {
        Detach();
    }

    /// <summary>
    /// Rescans the plugins directory and rechecks executable dependencies off the UI thread.
    /// </summary>
    public void Reload()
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
            if (!plugin.Runnable)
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
}
