using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Thread-safe latest-value coalescing mailbox bridging background Rust callbacks onto
/// <see cref="IUiDispatcher"/>. Rapid pushes overwrite any undrained older value and schedule at
/// most one UI wakeup. Calling <see cref="Invalidate"/> synchronously marks the mailbox inactive
/// and drops any buffered value so a detached store or closed window never receives stale updates.
/// </summary>
public sealed class UiCoalescingMailbox<T>
{
    private readonly object _gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<T> _onDeliver;

    private T _pending = default!;
    private bool _hasPending;
    private bool _drainScheduled;
    private bool _isActive = true;

    public UiCoalescingMailbox(IUiDispatcher dispatcher, Action<T> onDeliver)
    {
        _dispatcher = dispatcher ?? throw new ArgumentNullException(nameof(dispatcher));
        _onDeliver = onDeliver ?? throw new ArgumentNullException(nameof(onDeliver));
    }

    public bool IsActive
    {
        get
        {
            lock (_gate)
            {
                return _isActive;
            }
        }
    }

    public void Push(T value)
    {
        bool shouldSchedule;
        lock (_gate)
        {
            if (!_isActive)
            {
                return;
            }

            _pending = value;
            _hasPending = true;
            if (_drainScheduled)
            {
                return;
            }

            _drainScheduled = true;
            shouldSchedule = true;
        }

        if (!shouldSchedule)
        {
            return;
        }

        var enqueued = false;
        try
        {
            enqueued = _dispatcher.TryEnqueue(DrainOnUiThread);
        }
        finally
        {
            if (!enqueued)
            {
                lock (_gate)
                {
                    _drainScheduled = false;
                }
            }
        }
    }

    public void Invalidate()
    {
        lock (_gate)
        {
            _isActive = false;
            _hasPending = false;
            _pending = default!;
        }
    }

    private void DrainOnUiThread()
    {
        try
        {
            while (true)
            {
                T next;
                lock (_gate)
                {
                    if (!_isActive)
                    {
                        _hasPending = false;
                        _pending = default!;
                        _drainScheduled = false;
                        return;
                    }

                    if (_hasPending)
                    {
                        next = _pending;
                        _pending = default!;
                        _hasPending = false;
                    }
                    else
                    {
                        _drainScheduled = false;
                        return;
                    }
                }

                _onDeliver(next);
            }
        }
        catch
        {
            lock (_gate)
            {
                _drainScheduled = false;
            }
            throw;
        }
    }
}

/// <summary>
/// Thread-safe FIFO event queue with single-wakeup coalescing bridging discrete background Rust
/// event streams (such as <see cref="NotificationListener"/>) onto <see cref="IUiDispatcher"/>.
/// Unlike <see cref="UiCoalescingMailbox{T}"/>, pushing a new event never overwrites earlier
/// undrained events. Calling <see cref="Invalidate"/> synchronously clears buffered events and
/// stops delivery even if triggered inside an <c>onDeliver</c> callback.
/// </summary>
public sealed class UiEventQueue<T>
{
    private readonly object _gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<T> _onDeliver;
    private readonly Queue<T> _queue = new();

    private bool _drainScheduled;
    private bool _isActive = true;

    public UiEventQueue(IUiDispatcher dispatcher, Action<T> onDeliver)
    {
        _dispatcher = dispatcher ?? throw new ArgumentNullException(nameof(dispatcher));
        _onDeliver = onDeliver ?? throw new ArgumentNullException(nameof(onDeliver));
    }

    public bool IsActive
    {
        get
        {
            lock (_gate)
            {
                return _isActive;
            }
        }
    }

    public void Push(T item)
    {
        bool shouldSchedule;
        lock (_gate)
        {
            if (!_isActive)
            {
                return;
            }

            _queue.Enqueue(item);
            if (_drainScheduled)
            {
                return;
            }

            _drainScheduled = true;
            shouldSchedule = true;
        }

        if (!shouldSchedule)
        {
            return;
        }

        var enqueued = false;
        try
        {
            enqueued = _dispatcher.TryEnqueue(DrainOnUiThread);
        }
        finally
        {
            if (!enqueued)
            {
                lock (_gate)
                {
                    _drainScheduled = false;
                }
            }
        }
    }

    public void Invalidate()
    {
        lock (_gate)
        {
            _isActive = false;
            _queue.Clear();
        }
    }

    private void DrainOnUiThread()
    {
        try
        {
            while (true)
            {
                T next;
                lock (_gate)
                {
                    if (!_isActive)
                    {
                        _queue.Clear();
                        _drainScheduled = false;
                        return;
                    }

                    if (_queue.Count > 0)
                    {
                        next = _queue.Dequeue();
                    }
                    else
                    {
                        _drainScheduled = false;
                        return;
                    }
                }

                _onDeliver(next);
            }
        }
        catch
        {
            lock (_gate)
            {
                _drainScheduled = false;
            }
            throw;
        }
    }
}

// =========================================================================
// Thin FFI Listener Bridges
// =========================================================================

/// <summary>
/// Latest-value coalescing bridge for <see cref="HistoryListener"/>.
/// </summary>
public sealed class HistoryListenerBridge : HistoryListener
{
    private readonly UiCoalescingMailbox<HistorySnapshot> _mailbox;

    public HistoryListenerBridge(IUiDispatcher dispatcher, Action<HistorySnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<HistorySnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnSnapshot(HistorySnapshot snapshot) => _mailbox.Push(snapshot);
}

/// <summary>
/// Latest-value coalescing bridge for <see cref="SyncProgressListener"/>, matching macOS
/// <c>SyncProgressListenerBridge</c> and Kotlin <c>PasteSyncProgressManager</c>.
/// </summary>
public sealed class SyncProgressListenerBridge : SyncProgressListener
{
    public const uint ProgressFillArgb = 0xFFC3_FF93u;

    private readonly UiCoalescingMailbox<SyncProgressSnapshot> _mailbox;

    public SyncProgressListenerBridge(IUiDispatcher dispatcher, Action<SyncProgressSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<SyncProgressSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnSnapshot(SyncProgressSnapshot snapshot) => _mailbox.Push(snapshot);

    public static double? ComputeProgressFraction(PasteSyncProgressItem? item)
    {
        if (item is null || !float.IsFinite(item.Progress))
        {
            return null;
        }
        return Math.Clamp(item.Progress, 0.0, 1.0);
    }
}

internal sealed class DevicesListenerBridge : DevicesListener
{
    private readonly UiCoalescingMailbox<DevicesSnapshot> _mailbox;

    public DevicesListenerBridge(IUiDispatcher dispatcher, Action<DevicesSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<DevicesSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnDevicesChanged(DevicesSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class SettingsListenerBridge : SettingsListener
{
    private readonly UiCoalescingMailbox<SettingsSnapshot> _mailbox;

    public SettingsListenerBridge(IUiDispatcher dispatcher, Action<SettingsSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<SettingsSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnSnapshot(SettingsSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class NetworkInterfacesListenerBridge : NetworkInterfacesListener
{
    private readonly UiCoalescingMailbox<NetworkInterfacesSnapshot> _mailbox;

    public NetworkInterfacesListenerBridge(
        IUiDispatcher dispatcher,
        Action<NetworkInterfacesSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<NetworkInterfacesSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnSnapshot(NetworkInterfacesSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class NetworkProfileListenerBridge : NetworkProfileListener
{
    private readonly UiCoalescingMailbox<NetworkProfileSnapshot> _mailbox;

    public NetworkProfileListenerBridge(
        IUiDispatcher dispatcher,
        Action<NetworkProfileSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<NetworkProfileSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnSnapshot(NetworkProfileSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class LocaleListenerBridge : LocaleListener
{
    private readonly UiCoalescingMailbox<LocaleSnapshot> _mailbox;

    public LocaleListenerBridge(IUiDispatcher dispatcher, Action<LocaleSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<LocaleSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnLocaleChanged(LocaleSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class ShortcutsListenerBridge : ShortcutsListener
{
    private readonly UiCoalescingMailbox<ShortcutsSnapshot> _mailbox;

    public ShortcutsListenerBridge(IUiDispatcher dispatcher, Action<ShortcutsSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<ShortcutsSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnSnapshot(ShortcutsSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class NotificationCenterListenerBridge : NotificationCenterListener
{
    private readonly UiCoalescingMailbox<NotificationCenterSnapshot> _mailbox;

    public NotificationCenterListenerBridge(
        IUiDispatcher dispatcher,
        Action<NotificationCenterSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<NotificationCenterSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnSnapshot(NotificationCenterSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class PluginsListenerBridge : PluginsListener
{
    private readonly UiCoalescingMailbox<PluginListSnapshot> _mailbox;

    public PluginsListenerBridge(IUiDispatcher dispatcher, Action<PluginListSnapshot> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<PluginListSnapshot>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnPluginsChanged(PluginListSnapshot snapshot) => _mailbox.Push(snapshot);
}

internal sealed class TransferProgressListenerBridge : TransferProgressListener
{
    private readonly UiCoalescingMailbox<double> _mailbox;

    public TransferProgressListenerBridge(IUiDispatcher dispatcher, Action<double> onUpdate)
    {
        _mailbox = new UiCoalescingMailbox<double>(dispatcher, onUpdate);
    }

    public void Invalidate() => _mailbox.Invalidate();

    public void OnProgress(float progress)
    {
        var clamped = float.IsFinite(progress)
            ? Math.Clamp((double)progress, 0.0, 1.0)
            : 0.0;
        _mailbox.Push(clamped);
    }
}

/// <summary>
/// Ordered FIFO event bridge for discrete <see cref="NotificationListener"/> events.
/// </summary>
internal sealed class NotificationListenerBridge : NotificationListener
{
    private readonly UiEventQueue<UiNotification> _queue;

    public NotificationListenerBridge(IUiDispatcher dispatcher, Action<UiNotification> onDeliver)
    {
        _queue = new UiEventQueue<UiNotification>(dispatcher, onDeliver);
    }

    public void Invalidate() => _queue.Invalidate();

    public void OnNotification(UiNotification notification) => _queue.Push(notification);
}
