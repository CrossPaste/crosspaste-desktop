using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Shared observable store for Windows network profile &amp; firewall discovery diagnostics
/// (1:1 port of Kotlin <c>NetworkProfileService</c> / <c>DesktopNetworkProfileService</c>).
/// </summary>
public sealed class NetworkProfileStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private ICrossPasteHost? _host;
    private INetworkProfileSubscriptionHandle? _subscription;
    private NetworkProfileListenerBridge? _listenerBridge;
    private NetworkProfileSnapshot _snapshot;
    private ulong _appliedRevision;
    private bool _hasAppliedHostSnapshot;
    private bool _isMainWindowVisible;

    public NetworkProfileStore(
        IUiDispatcher dispatcher,
        NetworkProfileSnapshot? initialSnapshot = null)
    {
        _dispatcher = dispatcher;
        _snapshot = initialSnapshot ?? DefaultSnapshot();
    }

    public event Action<NetworkProfileSnapshot>? StateChanged;

    public NetworkProfileSnapshot Snapshot => _snapshot;
    public bool IsAttached => _host is not null;
    public bool IsLikelyBlocking => _snapshot.IsLikelyBlocking;
    public bool IsWarningDismissed => _snapshot.IsWarningDismissed;
    public bool IsWarningDialogVisible => _snapshot.IsWarningDialogVisible && _snapshot.IsLikelyBlocking;

    public static NetworkProfileSnapshot DefaultSnapshot() => new(
        Revision: 0,
        Profile: NetworkProfile.NotApplicable,
        MdnsAllowed: null,
        IsLikelyBlocking: false,
        IsWarningDismissed: false,
        IsWarningDialogVisible: false);

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;

        try
        {
            var initial = host.CurrentNetworkProfile();
            ApplySnapshot(initial);

            var bridge = new NetworkProfileListenerBridge(_dispatcher, ApplySnapshot);
            _listenerBridge = bridge;
            _subscription = host.SubscribeNetworkProfile(bridge);

            if (_isMainWindowVisible)
            {
                host.SetMainWindowVisible(true);
            }
        }
        catch
        {
            // Retain last known snapshot if host is stopping.
        }
    }

    public void Detach()
    {
        _listenerBridge?.Invalidate();
        _listenerBridge = null;

        if (_subscription is not null)
        {
            try
            {
                _subscription.Cancel();
            }
            catch
            {
                // Ignore teardown cancellation errors.
            }

            if (_subscription is IDisposable disposable)
            {
                try
                {
                    disposable.Dispose();
                }
                catch
                {
                    // Ignore teardown dispose errors.
                }
            }

            _subscription = null;
        }

        if (_host is not null && _isMainWindowVisible)
        {
            try
            {
                _host.SetMainWindowVisible(false);
            }
            catch
            {
                // Ignore teardown errors.
            }
        }

        _host = null;
        _hasAppliedHostSnapshot = false;
        _appliedRevision = 0;
    }

    public void SetMainWindowVisible(bool visible)
    {
        if (_isMainWindowVisible == visible)
        {
            return;
        }

        _isMainWindowVisible = visible;
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            host.SetMainWindowVisible(visible);
        }
        catch
        {
            // Ignore attention updates while host is stopping.
        }
    }

    public void Refresh()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            host.RefreshNetworkProfile();
        }
        catch
        {
            // Ignore refresh failures while host is stopping.
        }
    }

    public void ShowWarning()
    {
        var host = _host;
        if (host is null)
        {
            if (_snapshot.IsLikelyBlocking && !_snapshot.IsWarningDialogVisible)
            {
                ApplySnapshot(_snapshot with
                {
                    Revision = _snapshot.Revision + 1,
                    IsWarningDialogVisible = true,
                });
            }
            return;
        }

        try
        {
            host.ShowNetworkWarning();
        }
        catch
        {
            // Ignore show failures while host is stopping.
        }
    }

    public void DismissWarning()
    {
        var host = _host;
        if (host is null)
        {
            if (_snapshot.IsWarningDialogVisible || (_snapshot.IsLikelyBlocking && !_snapshot.IsWarningDismissed))
            {
                ApplySnapshot(_snapshot with
                {
                    Revision = _snapshot.Revision + 1,
                    IsWarningDialogVisible = false,
                    IsWarningDismissed = _snapshot.IsLikelyBlocking || _snapshot.IsWarningDismissed,
                });
            }
            return;
        }

        try
        {
            host.DismissNetworkWarning();
        }
        catch
        {
            // Ignore dismiss failures while host is stopping.
        }
    }

    public void OpenNetworkSettings()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            host.OpenNetworkSettings();
        }
        catch
        {
            // Ignore launch failures while host is stopping.
        }
    }

    /// <summary>
    /// Matches Kotlin <c>NetworkWarningDialogHost</c>: opens Windows Advanced Sharing Settings and
    /// dismisses the warning dialog.
    /// </summary>
    public void OpenNetworkSettingsAndDismiss()
    {
        OpenNetworkSettings();
        DismissWarning();
    }

    private void ApplySnapshot(NetworkProfileSnapshot next)
    {
        if (_hasAppliedHostSnapshot && next.Revision < _appliedRevision)
        {
            return;
        }

        _hasAppliedHostSnapshot = true;
        _appliedRevision = next.Revision;
        if (Equals(_snapshot, next))
        {
            return;
        }

        _snapshot = next;
        StateChanged?.Invoke(next);
    }

    public void Dispose()
    {
        Detach();
    }
}
