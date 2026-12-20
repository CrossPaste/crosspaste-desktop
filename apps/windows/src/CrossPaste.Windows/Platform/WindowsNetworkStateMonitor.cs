using System.Net.NetworkInformation;
using CrossPaste.Core;

namespace CrossPaste.Windows;

/// <summary>
/// Event-driven Windows network state &amp; sleep/wake monitor mirroring macOS
/// <c>MacOSNetworkStateMonitor</c>. Listens to OS IP address/availability transitions via
/// <see cref="NetworkChange"/> and receives <c>WM_POWERBROADCAST</c> resume messages from the
/// long-lived application HWND, forwarding both off the UI thread into Rust's
/// <c>notify_network_changed</c> and <c>notify_system_wake</c> hooks.
/// </summary>
internal sealed class WindowsNetworkStateMonitor : IDisposable
{
    private readonly object _gate = new();
    private readonly NetworkStateMonitorCoordinator _coordinator = new();
    private bool _subscribed;
    private bool _disposed;

    public void Start(Action onNetworkChanged, Action onSystemWake)
    {
        lock (_gate)
        {
            if (_disposed)
            {
                return;
            }

            _coordinator.Start(onNetworkChanged, onSystemWake);
            if (!_subscribed)
            {
                NetworkChange.NetworkAddressChanged += OnNetworkAddressChanged;
                NetworkChange.NetworkAvailabilityChanged += OnNetworkAvailabilityChanged;
                _subscribed = true;
            }
        }
    }

    public void Stop()
    {
        lock (_gate)
        {
            UnsubscribeLocked();
            _coordinator.Stop();
        }
    }

    public void HandlePowerBroadcast(nuint wParam)
    {
        _ = _coordinator.HandlePowerBroadcast(wParam);
    }

    private void OnNetworkAddressChanged(object? sender, EventArgs e)
    {
        _ = _coordinator.HandleNetworkChanged();
    }

    private void OnNetworkAvailabilityChanged(object? sender, NetworkAvailabilityEventArgs e)
    {
        _ = _coordinator.HandleNetworkChanged();
    }

    private void UnsubscribeLocked()
    {
        if (!_subscribed)
        {
            return;
        }

        _subscribed = false;
        try
        {
            NetworkChange.NetworkAddressChanged -= OnNetworkAddressChanged;
            NetworkChange.NetworkAvailabilityChanged -= OnNetworkAvailabilityChanged;
        }
        catch
        {
            // Ignore OS network listener teardown errors during process shutdown.
        }
    }

    public void Dispose()
    {
        lock (_gate)
        {
            if (_disposed)
            {
                return;
            }

            _disposed = true;
            UnsubscribeLocked();
            _coordinator.Dispose();
        }
    }
}
