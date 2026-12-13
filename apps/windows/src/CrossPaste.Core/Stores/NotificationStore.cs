using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Shared observable notification store backed by Rust's <c>NotificationService</c> and
/// persistent <c>NotificationCenterService</c>, mirroring Kotlin <c>NotificationHost.kt</c>,
/// <c>NotificationCenterContentView.kt</c>, and macOS <c>NotificationStore.swift</c>.
/// </summary>
public sealed class NotificationStore : IDisposable
{
    public const int MaxActiveToasts = 5;

    private readonly IUiDispatcher _dispatcher;
    private readonly Func<TimeSpan, CancellationToken, Task> _delayAsync;
    private readonly List<UiNotification> _activeToasts = new();
    private readonly Dictionary<ulong, CancellationTokenSource> _expiryTokens = new();

    private ICrossPasteHost? _host;
    private INotificationSubscriptionHandle? _subscription;
    private NotificationListenerBridge? _listenerBridge;
    private INotificationCenterSubscriptionHandle? _centerSubscription;
    private NotificationCenterListenerBridge? _centerListenerBridge;
    private ulong _localIdSeed = 1_000_000;
    private ulong _appliedCenterRevision;
    private int _attachGeneration;

    private SavedNotificationViewModel[] _savedNotifications = Array.Empty<SavedNotificationViewModel>();
    private bool _isNotificationCenterLoaded;
    private bool _isLoadingSavedNotifications;
    private bool _notificationCenterLoadFailed;
    private bool _isClearingSavedNotifications;
    private bool _notificationCenterClearFailed;
    private bool _hasSavedNotifications;

    public NotificationStore(
        IUiDispatcher dispatcher,
        Func<TimeSpan, CancellationToken, Task>? delayAsync = null)
    {
        _dispatcher = dispatcher;
        _delayAsync = delayAsync ?? ((delay, ct) => Task.Delay(delay, ct));
    }

    public event Action? StateChanged;

    /// <summary>
    /// Whether sound effects are currently enabled (wired to <c>SettingsStore.Snapshot.EnableSoundEffect</c>).
    /// </summary>
    public Func<bool> IsSoundEnabled { get; set; } = () => false;

    /// <summary>
    /// Sound playback hook (overridable in unit tests).
    /// </summary>
    public Action<NotificationMessageType> SoundPlayer { get; set; } = _ => { };

    /// <summary>
    /// Returns true when at least one in-app notification overlay host (Main Window, Search Window,
    /// or Floating Paste Panel) is currently visible on screen.
    /// </summary>
    public Func<bool> IsInAppOverlayVisible { get; set; } = () => true;

    /// <summary>
    /// Posts an OS-level tray/shell notification for Error/Warning alerts when no in-app overlay
    /// is visible; returns true if delivered so the store skips queueing an unseen in-app toast.
    /// </summary>
    public Func<UiNotification, bool> SystemNotifier { get; set; } = _ => false;

    public IReadOnlyList<UiNotification> ActiveToasts => _activeToasts;
    public IReadOnlyList<SavedNotificationViewModel> SavedNotifications => _savedNotifications;
    public bool IsNotificationCenterLoaded => _isNotificationCenterLoaded;
    public bool IsLoadingSavedNotifications => _isLoadingSavedNotifications;
    public bool NotificationCenterLoadFailed => _notificationCenterLoadFailed;
    public bool IsClearingSavedNotifications => _isClearingSavedNotifications;
    public bool NotificationCenterClearFailed => _notificationCenterClearFailed;

    public bool HasSavedNotifications
    {
        get => _hasSavedNotifications;
        set
        {
            if (_hasSavedNotifications != value)
            {
                _hasSavedNotifications = value;
                StateChanged?.Invoke();
            }
        }
    }

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;
        _appliedCenterRevision = 0;
        var generation = Interlocked.Increment(ref _attachGeneration);

        var bridge = new NotificationListenerBridge(_dispatcher, Enqueue);
        _listenerBridge = bridge;
        try
        {
            _subscription = host.SubscribeNotifications(bridge);
        }
        catch
        {
            // Keep store operational for local fallback notices even if host subscription fails.
        }

        var centerBridge = new NotificationCenterListenerBridge(_dispatcher, snapshot =>
        {
            if (Volatile.Read(ref _attachGeneration) == generation)
            {
                ApplyCenterSnapshot(snapshot);
            }
        });
        _centerListenerBridge = centerBridge;
        try
        {
            _centerSubscription = host.SubscribeSavedNotifications(centerBridge);
        }
        catch
        {
            // Keep operational if subscription fails.
        }

        LoadSavedNotifications();
    }

    public void Detach()
    {
        Interlocked.Increment(ref _attachGeneration);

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
                // Best-effort cancellation during teardown.
            }

            if (_subscription is IDisposable disposable)
            {
                disposable.Dispose();
            }
            _subscription = null;
        }

        _centerListenerBridge?.Invalidate();
        _centerListenerBridge = null;

        if (_centerSubscription is not null)
        {
            try
            {
                _centerSubscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_centerSubscription is IDisposable centerDisposable)
            {
                centerDisposable.Dispose();
            }
            _centerSubscription = null;
        }

        CancelAllExpiryTimers();
        _host = null;
        _appliedCenterRevision = 0;
        _isLoadingSavedNotifications = false;
        _isClearingSavedNotifications = false;
    }

    public void LoadSavedNotifications() => _ = LoadSavedNotificationsAsync();

    public Task LoadSavedNotificationsAsync()
    {
        var host = _host;
        if (host is null)
        {
            _isNotificationCenterLoaded = true;
            _isLoadingSavedNotifications = false;
            _notificationCenterLoadFailed = false;
            StateChanged?.Invoke();
            return Task.CompletedTask;
        }

        var generation = Volatile.Read(ref _attachGeneration);
        _isLoadingSavedNotifications = true;
        _notificationCenterLoadFailed = false;
        StateChanged?.Invoke();

        return Task.Run(() =>
        {
            NotificationCenterSnapshot? snapshot = null;
            var failed = false;
            try
            {
                snapshot = host.LoadSavedNotifications();
            }
            catch
            {
                failed = true;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (Volatile.Read(ref _attachGeneration) != generation)
                {
                    return;
                }

                _isLoadingSavedNotifications = false;
                if (failed || snapshot is null)
                {
                    _notificationCenterLoadFailed = true;
                    StateChanged?.Invoke();
                }
                else
                {
                    _notificationCenterLoadFailed = false;
                    ApplyCenterSnapshot(snapshot);
                }
            });
        });
    }

    public void ClearSavedNotifications() => _ = ClearSavedNotificationsAsync();

    public Task ClearSavedNotificationsAsync()
    {
        var host = _host;
        if (host is null)
        {
            _savedNotifications = Array.Empty<SavedNotificationViewModel>();
            _hasSavedNotifications = false;
            _notificationCenterClearFailed = false;
            StateChanged?.Invoke();
            return Task.CompletedTask;
        }

        if (_isClearingSavedNotifications)
        {
            return Task.CompletedTask;
        }

        var generation = Volatile.Read(ref _attachGeneration);
        _isClearingSavedNotifications = true;
        _notificationCenterClearFailed = false;
        StateChanged?.Invoke();

        return Task.Run(() =>
        {
            NotificationCenterSnapshot? snapshot = null;
            var failed = false;
            try
            {
                snapshot = host.ClearSavedNotifications();
            }
            catch
            {
                failed = true;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (Volatile.Read(ref _attachGeneration) != generation)
                {
                    return;
                }

                _isClearingSavedNotifications = false;
                if (failed || snapshot is null)
                {
                    _notificationCenterClearFailed = true;
                    StateChanged?.Invoke();
                }
                else
                {
                    _notificationCenterClearFailed = false;
                    ApplyCenterSnapshot(snapshot);
                }
            });
        });
    }

    public void RefreshSavedNotificationsLocalizationAndTimes()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            var snapshot = host.CurrentSavedNotifications();
            if (snapshot.Loaded)
            {
                _savedNotifications = snapshot.Entries;
                _hasSavedNotifications = snapshot.HasSavedNotifications;
                _isNotificationCenterLoaded = true;
                StateChanged?.Invoke();
            }
        }
        catch
        {
            // Keep last displayed notifications if host is unavailable.
        }
    }

    public void SaveNotification(
        string titleKey,
        string? messageKey = null,
        NotificationMessageType messageType = NotificationMessageType.Info,
        string? onceKey = null,
        string[]? messageArgs = null)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        var args = messageArgs ?? Array.Empty<string>();
        _ = Task.Run(() =>
        {
            try
            {
                _ = host.SaveNotification(titleKey, messageKey, messageType, onceKey, args);
            }
            catch
            {
                // Best-effort persistence.
            }
        });
    }

    /// <summary>
    /// Test/preview helper to inject saved notifications without a live host.
    /// </summary>
    public void SetSavedNotificationsForTesting(SavedNotificationViewModel[] entries)
    {
        _savedNotifications = entries;
        _hasSavedNotifications = entries.Length > 0;
        _isNotificationCenterLoaded = true;
        _notificationCenterLoadFailed = false;
        _notificationCenterClearFailed = false;
        StateChanged?.Invoke();
    }

    private void ApplyCenterSnapshot(NotificationCenterSnapshot snapshot)
    {
        if (!snapshot.Loaded)
        {
            return;
        }

        if (snapshot.Revision < _appliedCenterRevision)
        {
            return;
        }

        _appliedCenterRevision = snapshot.Revision;
        _savedNotifications = snapshot.Entries;
        _hasSavedNotifications = snapshot.HasSavedNotifications;
        _isNotificationCenterLoaded = true;
        _notificationCenterLoadFailed = false;
        StateChanged?.Invoke();
    }

    public void Enqueue(UiNotification notification)
    {
        if (IsSoundEnabled())
        {
            SoundPlayer(notification.MessageType);
        }

        var needsSystemAlert = notification.MessageType is NotificationMessageType.Error or NotificationMessageType.Warning;
        if (needsSystemAlert && !IsInAppOverlayVisible() && SystemNotifier(notification))
        {
            return;
        }

        _activeToasts.RemoveAll(existing => existing.Id == notification.Id);
        _activeToasts.Insert(0, notification);
        while (_activeToasts.Count > MaxActiveToasts)
        {
            var evicted = _activeToasts[^1];
            _activeToasts.RemoveAt(_activeToasts.Count - 1);
            CancelExpiryTimer(evicted.Id);
        }

        if (notification.DurationMs is ulong durationMs && durationMs > 0)
        {
            ScheduleExpiry(notification.Id, durationMs);
        }
        else
        {
            CancelExpiryTimer(notification.Id);
        }

        StateChanged?.Invoke();
    }

    public void PushLocal(
        string title,
        string? message = null,
        NotificationMessageType messageType = NotificationMessageType.Info,
        ulong? durationMs = 3_000)
    {
        _localIdSeed++;
        Enqueue(new UiNotification(
            Id: _localIdSeed,
            Title: title,
            Message: message,
            MessageType: messageType,
            DurationMs: durationMs));
    }

    public void Dismiss(ulong id)
    {
        CancelExpiryTimer(id);
        var removed = _activeToasts.RemoveAll(t => t.Id == id);
        if (removed > 0)
        {
            StateChanged?.Invoke();
        }
    }

    private void ScheduleExpiry(ulong id, ulong durationMs)
    {
        CancelExpiryTimer(id);
        var cts = new CancellationTokenSource();
        _expiryTokens[id] = cts;

        var clampedMs = Math.Min(durationMs, (ulong)int.MaxValue);
        _ = ExpireAfterDelayAsync(id, TimeSpan.FromMilliseconds(clampedMs), cts);
    }

    private async Task ExpireAfterDelayAsync(ulong id, TimeSpan delay, CancellationTokenSource cts)
    {
        try
        {
            await _delayAsync(delay, cts.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return;
        }

        if (cts.IsCancellationRequested)
        {
            return;
        }

        _dispatcher.TryEnqueue(() =>
        {
            if (_expiryTokens.TryGetValue(id, out var current) && ReferenceEquals(current, cts))
            {
                Dismiss(id);
            }
        });
    }

    private void CancelExpiryTimer(ulong id)
    {
        if (_expiryTokens.Remove(id, out var cts))
        {
            cts.Cancel();
            cts.Dispose();
        }
    }

    private void CancelAllExpiryTimers()
    {
        foreach (var cts in _expiryTokens.Values)
        {
            cts.Cancel();
            cts.Dispose();
        }
        _expiryTokens.Clear();
    }

    public void Dispose()
    {
        Detach();
    }
}
