using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Common invalidation contract for FFI callback bridges backed by a coalescing mailbox or FIFO
/// event queue.
/// </summary>
public interface IInvalidatableBridge
{
    void Invalidate();
}

/// <summary>
/// Shared thread-safe wakeup-coalescing drain scheduler for <see cref="UiCoalescingMailbox{T}"/>
/// and <see cref="UiEventQueue{T}"/>, guaranteeing single-wakeup scheduling, safe rollback on
/// rejected UI enqueue, and synchronous cancellation via <see cref="Invalidate"/>.
/// </summary>
public abstract class UiDrainScheduler<T>
{
    protected readonly object Gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<T> _onDeliver;

    private bool _drainScheduled;
    private bool _isActive = true;

    protected UiDrainScheduler(IUiDispatcher dispatcher, Action<T> onDeliver)
    {
        _dispatcher = dispatcher ?? throw new ArgumentNullException(nameof(dispatcher));
        _onDeliver = onDeliver ?? throw new ArgumentNullException(nameof(onDeliver));
    }

    public bool IsActive
    {
        get
        {
            lock (Gate)
            {
                return _isActive;
            }
        }
    }

    public void Push(T value)
    {
        bool shouldSchedule;
        lock (Gate)
        {
            if (!_isActive)
            {
                return;
            }

            StoreLocked(value);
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
                lock (Gate)
                {
                    _drainScheduled = false;
                }
            }
        }
    }

    public void Invalidate()
    {
        lock (Gate)
        {
            _isActive = false;
            ClearLocked();
        }
    }

    protected abstract void StoreLocked(T value);

    protected abstract bool TryTakeLocked(out T value);

    protected abstract void ClearLocked();

    private void DrainOnUiThread()
    {
        try
        {
            while (true)
            {
                T next;
                lock (Gate)
                {
                    if (!_isActive)
                    {
                        ClearLocked();
                        _drainScheduled = false;
                        return;
                    }

                    if (!TryTakeLocked(out next))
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
            lock (Gate)
            {
                _drainScheduled = false;
            }
            throw;
        }
    }
}

/// <summary>
/// Thread-safe latest-value coalescing mailbox bridging background Rust callbacks onto
/// <see cref="IUiDispatcher"/>. Rapid pushes overwrite any undrained older value and schedule at
/// most one UI wakeup. Calling <see cref="UiDrainScheduler{T}.Invalidate"/> synchronously marks
/// the mailbox inactive and drops any buffered value so a detached store or closed window never
/// receives stale updates.
/// </summary>
public sealed class UiCoalescingMailbox<T> : UiDrainScheduler<T>
{
    private T _pending = default!;
    private bool _hasPending;

    public UiCoalescingMailbox(IUiDispatcher dispatcher, Action<T> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    protected override void StoreLocked(T value)
    {
        _pending = value;
        _hasPending = true;
    }

    protected override bool TryTakeLocked(out T value)
    {
        if (_hasPending)
        {
            value = _pending;
            _pending = default!;
            _hasPending = false;
            return true;
        }

        value = default!;
        return false;
    }

    protected override void ClearLocked()
    {
        _hasPending = false;
        _pending = default!;
    }
}

/// <summary>
/// Thread-safe FIFO event queue with single-wakeup coalescing bridging discrete background Rust
/// event streams (such as <see cref="NotificationListener"/>) onto <see cref="IUiDispatcher"/>.
/// Unlike <see cref="UiCoalescingMailbox{T}"/>, pushing a new event never overwrites earlier
/// undrained events. Calling <see cref="UiDrainScheduler{T}.Invalidate"/> synchronously clears
/// buffered events and stops delivery even if triggered inside an <c>onDeliver</c> callback.
/// </summary>
public sealed class UiEventQueue<T> : UiDrainScheduler<T>
{
    private readonly Queue<T> _queue = new();

    public UiEventQueue(IUiDispatcher dispatcher, Action<T> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    protected override void StoreLocked(T value) => _queue.Enqueue(value);

    protected override bool TryTakeLocked(out T value)
    {
        if (_queue.Count > 0)
        {
            value = _queue.Dequeue();
            return true;
        }

        value = default!;
        return false;
    }

    protected override void ClearLocked() => _queue.Clear();
}

/// <summary>
/// Owns a paired <c>(IInvalidatableBridge, THandle)</c> subscription slot, enforcing uniform
/// <c>Invalidate() -&gt; Cancel() -&gt; Dispose()</c> teardown ordering for both synchronous and
/// async-attached stores (isomorphic with macOS <c>ManagedSubscription&lt;Handle&gt;</c> and
/// Linux <c>CoalescedSubscription&lt;T, S&gt;</c>).
/// </summary>
public sealed class ManagedSubscription<THandle> : IDisposable
    where THandle : class
{
    private readonly Action<THandle> _cancel;
    private IInvalidatableBridge? _bridge;
    private THandle? _handle;

    public ManagedSubscription(Action<THandle> cancel)
    {
        _cancel = cancel ?? throw new ArgumentNullException(nameof(cancel));
    }

    public THandle? Handle => _handle;
    public bool IsAttached => _handle is not null;

    /// <summary>
    /// Synchronously replaces any active subscription with <paramref name="bridge"/> and the handle
    /// returned by <paramref name="subscribe"/>. If <paramref name="subscribe"/> throws, the newly
    /// installed bridge is invalidated immediately before rethrowing.
    /// </summary>
    public void Attach(IInvalidatableBridge bridge, Func<THandle> subscribe)
    {
        Detach();
        _bridge = bridge;
        try
        {
            _handle = subscribe();
        }
        catch
        {
            bridge.Invalidate();
            if (ReferenceEquals(_bridge, bridge))
            {
                _bridge = null;
            }
            throw;
        }
    }

    /// <summary>
    /// Installs <paramref name="bridge"/> as the pending listener before an async background
    /// subscription completes, detaching any prior subscription first.
    /// </summary>
    public void BeginAsync(IInvalidatableBridge bridge, bool cancelPreviousInBackground = false)
    {
        Detach(cancelInBackground: cancelPreviousInBackground);
        _bridge = bridge;
    }

    /// <summary>
    /// Commits an asynchronously created <paramref name="handle"/> only when
    /// <paramref name="bridge"/> is still the active pending bridge; otherwise cancels and
    /// disposes <paramref name="handle"/> immediately.
    /// </summary>
    public bool TryCommitAsync(IInvalidatableBridge bridge, THandle handle)
    {
        if (!ReferenceEquals(_bridge, bridge))
        {
            SafeCancelAndDispose(handle);
            return false;
        }

        _handle = handle;
        return true;
    }

    /// <summary>
    /// Synchronously invalidates the listener bridge and cancels + disposes any active handle.
    /// </summary>
    public void Detach(bool cancelInBackground = false)
    {
        _bridge?.Invalidate();
        _bridge = null;

        var oldHandle = _handle;
        _handle = null;
        if (oldHandle is null)
        {
            return;
        }

        if (cancelInBackground)
        {
            _ = Task.Run(() => SafeCancelAndDispose(oldHandle));
        }
        else
        {
            SafeCancelAndDispose(oldHandle);
        }
    }

    public void Dispose() => Detach();

    /// <summary>
    /// Best-effort cancels and disposes a detached or uncommitted subscription handle using the
    /// same teardown path as <see cref="Detach"/> and <see cref="TryCommitAsync"/>.
    /// </summary>
    public void CancelAndDispose(THandle handle) => SafeCancelAndDispose(handle);

    private void SafeCancelAndDispose(THandle handle)
    {
        try
        {
            _cancel(handle);
        }
        catch
        {
            // Best-effort cancellation during teardown.
        }

        if (handle is IDisposable disposable)
        {
            try
            {
                disposable.Dispose();
            }
            catch
            {
                // Best-effort disposal during teardown.
            }
        }
    }
}

// =========================================================================
// Thin FFI Listener Bridges
// =========================================================================

/// <summary>
/// Shared base class for replaceable-snapshot FFI listener bridges backed by
/// <see cref="UiCoalescingMailbox{T}"/>.
/// </summary>
public abstract class CoalescingListenerBridge<T> : IInvalidatableBridge
{
    private readonly UiCoalescingMailbox<T> _mailbox;

    protected CoalescingListenerBridge(IUiDispatcher dispatcher, Action<T> onDeliver)
    {
        _mailbox = new UiCoalescingMailbox<T>(dispatcher, onDeliver);
    }

    public void Invalidate() => _mailbox.Invalidate();

    protected void Push(T value) => _mailbox.Push(value);
}

/// <summary>
/// Latest-value coalescing bridge for <see cref="HistoryListener"/>.
/// </summary>
public sealed class HistoryListenerBridge : CoalescingListenerBridge<HistorySnapshot>, HistoryListener
{
    public HistoryListenerBridge(IUiDispatcher dispatcher, Action<HistorySnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnSnapshot(HistorySnapshot snapshot) => Push(snapshot);
}

/// <summary>
/// Latest-value coalescing bridge for <see cref="SyncProgressListener"/>, matching macOS
/// <c>SyncProgressListenerBridge</c> and Kotlin <c>PasteSyncProgressManager</c>.
/// </summary>
public sealed class SyncProgressListenerBridge : CoalescingListenerBridge<SyncProgressSnapshot>, SyncProgressListener
{
    public const uint ProgressFillArgb = 0xFFC3_FF93u;

    public SyncProgressListenerBridge(IUiDispatcher dispatcher, Action<SyncProgressSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnSnapshot(SyncProgressSnapshot snapshot) => Push(snapshot);

    public static double? ComputeProgressFraction(PasteSyncProgressItem? item)
    {
        if (item is null || !float.IsFinite(item.Progress))
        {
            return null;
        }
        return Math.Clamp(item.Progress, 0.0, 1.0);
    }
}

internal sealed class DevicesListenerBridge : CoalescingListenerBridge<DevicesSnapshot>, DevicesListener
{
    public DevicesListenerBridge(IUiDispatcher dispatcher, Action<DevicesSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnDevicesChanged(DevicesSnapshot snapshot) => Push(snapshot);
}

internal sealed class SettingsListenerBridge : CoalescingListenerBridge<SettingsSnapshot>, SettingsListener
{
    public SettingsListenerBridge(IUiDispatcher dispatcher, Action<SettingsSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnSnapshot(SettingsSnapshot snapshot) => Push(snapshot);
}

internal sealed class NetworkInterfacesListenerBridge
    : CoalescingListenerBridge<NetworkInterfacesSnapshot>, NetworkInterfacesListener
{
    public NetworkInterfacesListenerBridge(
        IUiDispatcher dispatcher,
        Action<NetworkInterfacesSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnSnapshot(NetworkInterfacesSnapshot snapshot) => Push(snapshot);
}

internal sealed class NetworkProfileListenerBridge
    : CoalescingListenerBridge<NetworkProfileSnapshot>, NetworkProfileListener
{
    public NetworkProfileListenerBridge(
        IUiDispatcher dispatcher,
        Action<NetworkProfileSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnSnapshot(NetworkProfileSnapshot snapshot) => Push(snapshot);
}

internal sealed class LocaleListenerBridge : CoalescingListenerBridge<LocaleSnapshot>, LocaleListener
{
    public LocaleListenerBridge(IUiDispatcher dispatcher, Action<LocaleSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnLocaleChanged(LocaleSnapshot snapshot) => Push(snapshot);
}

internal sealed class ShortcutsListenerBridge : CoalescingListenerBridge<ShortcutsSnapshot>, ShortcutsListener
{
    public ShortcutsListenerBridge(IUiDispatcher dispatcher, Action<ShortcutsSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnSnapshot(ShortcutsSnapshot snapshot) => Push(snapshot);
}

internal sealed class NotificationCenterListenerBridge
    : CoalescingListenerBridge<NotificationCenterSnapshot>, NotificationCenterListener
{
    public NotificationCenterListenerBridge(
        IUiDispatcher dispatcher,
        Action<NotificationCenterSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnSnapshot(NotificationCenterSnapshot snapshot) => Push(snapshot);
}

internal sealed class PluginsListenerBridge : CoalescingListenerBridge<PluginListSnapshot>, PluginsListener
{
    public PluginsListenerBridge(IUiDispatcher dispatcher, Action<PluginListSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnPluginsChanged(PluginListSnapshot snapshot) => Push(snapshot);
}

internal sealed class CrossMousePromoListenerBridge
    : CoalescingListenerBridge<CrossMousePromoSnapshot>, CrossMousePromoListener
{
    public CrossMousePromoListenerBridge(
        IUiDispatcher dispatcher,
        Action<CrossMousePromoSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnCrossmousePromoChanged(CrossMousePromoSnapshot snapshot) => Push(snapshot);
}

internal sealed class OfficialPluginsListenerBridge
    : CoalescingListenerBridge<OfficialPluginsSnapshot>, OfficialPluginsListener
{
    public OfficialPluginsListenerBridge(
        IUiDispatcher dispatcher,
        Action<OfficialPluginsSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnOfficialPluginsChanged(OfficialPluginsSnapshot snapshot) => Push(snapshot);
}

internal sealed class AccountListenerBridge : CoalescingListenerBridge<AccountSnapshot>, AccountListener
{
    public AccountListenerBridge(IUiDispatcher dispatcher, Action<AccountSnapshot> onDeliver)
        : base(dispatcher, onDeliver)
    {
    }

    public void OnAccountChanged(AccountSnapshot snapshot) => Push(snapshot);
}

internal sealed class TransferProgressListenerBridge : CoalescingListenerBridge<double>, TransferProgressListener
{
    public TransferProgressListenerBridge(IUiDispatcher dispatcher, Action<double> onUpdate)
        : base(dispatcher, onUpdate)
    {
    }

    public void OnProgress(float progress)
    {
        var clamped = float.IsFinite(progress)
            ? Math.Clamp((double)progress, 0.0, 1.0)
            : 0.0;
        Push(clamped);
    }
}

/// <summary>
/// Ordered FIFO event bridge for discrete <see cref="NotificationListener"/> events.
/// </summary>
internal sealed class NotificationListenerBridge : NotificationListener, IInvalidatableBridge
{
    private readonly UiEventQueue<UiNotification> _queue;

    public NotificationListenerBridge(IUiDispatcher dispatcher, Action<UiNotification> onDeliver)
    {
        _queue = new UiEventQueue<UiNotification>(dispatcher, onDeliver);
    }

    public void Invalidate() => _queue.Invalidate();

    public void OnNotification(UiNotification notification) => _queue.Push(notification);
}
