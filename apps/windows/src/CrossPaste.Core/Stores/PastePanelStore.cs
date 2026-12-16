using CrossPaste.FFI;

namespace CrossPaste.Core;

public abstract record PastePanelPasteOutcome
{
    public sealed record IgnoredBusy : PastePanelPasteOutcome;
    public sealed record PastedAutomatically(long PasteId) : PastePanelPasteOutcome;
    public sealed record CopiedManualPasteRequired(long PasteId) : PastePanelPasteOutcome;
    public sealed record Failed(string Message) : PastePanelPasteOutcome;
}

/// <summary>
/// View model for the Floating Paste Panel (<c>CrossPaste Paste Panel</c>), porting Kotlin
/// <c>PastePanelViewModel.kt</c> and macOS <c>PastePanelStore.swift</c> 1:1:
/// <list type="bullet">
///   <item>Unfiltered newest-first clipboard history with live updates and cursor pagination (<c>PAGE_SIZE = 50</c>).</item>
///   <item>Tracks the last pasted row by stable <c>pasteId</c> so newly captured copies do not shift the highlight.</item>
///   <item>Resets highlight and loaded window back to page 1 on every <see cref="OnShown"/>.</item>
///   <item>Drops duplicate double-click presses with a <c>500 ms</c> repeat-press guard.</item>
///   <item>Writes via <see cref="ICrossPasteHost.PasteSelected"/> (<c>localOnly = true</c>,
///         <c>updateCreateTime = false</c>) and injects the configured paste shortcut directly into
///         the focused target app without activating CrossPaste.</item>
/// </list>
/// </summary>
public sealed class PastePanelStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly LocaleStore _localeStore;
    private readonly NotificationStore? _notificationStore;
    private readonly IPasteKeystrokeDispatcher _keystrokeDispatcher;
    private readonly uint _pageSize;
    private readonly TimeSpan _repeatPressGuard;

    private ICrossPasteHost? _host;
    private ISubscriptionHandle? _subscriptionHandle;
    private HistoryListenerBridge? _listenerBridge;

    private long _subscriptionEpoch;
    private bool _isSubscribed;
    private ulong _lastAppliedRevision;

    private List<PasteCardViewModel> _firstPageItems = new();
    private List<PasteCardViewModel> _extraPageItems = new();
    private List<PasteCardViewModel> _items = new();
    private int _loadedExtraLimit;
    private HistoryCursor? _nextCursor;
    private bool _hasMore;
    private bool _isLoadingMore;
    private bool _isRefreshingTail;
    private bool _pendingLoadMore;
    private long? _highlightedPasteId;
    private bool _isPasteInFlight;
    private int _disposedFlag;

    public PastePanelStore(
        IUiDispatcher dispatcher,
        LocaleStore localeStore,
        NotificationStore? notificationStore,
        IPasteKeystrokeDispatcher keystrokeDispatcher,
        uint pageSize = PastePanelMetrics.PageSize,
        TimeSpan? repeatPressGuard = null)
    {
        _dispatcher = dispatcher;
        _localeStore = localeStore;
        _notificationStore = notificationStore;
        _keystrokeDispatcher = keystrokeDispatcher;
        _pageSize = Math.Max(1u, pageSize);
        _repeatPressGuard = repeatPressGuard ?? TimeSpan.FromMilliseconds(PastePanelMetrics.RepeatPressGuardMs);
    }

    public event Action? StateChanged;

    public IReadOnlyList<PasteCardViewModel> Items => _items;
    public long? HighlightedPasteId => _highlightedPasteId;
    public bool HasMore => _hasMore;
    public bool IsLoadingMore => _isLoadingMore;
    public bool IsSubscribed => _isSubscribed;
    private bool IsDisposed => Volatile.Read(ref _disposedFlag) != 0;

    public int HighlightedIndex
    {
        get
        {
            if (!_highlightedPasteId.HasValue)
            {
                return -1;
            }
            var targetId = _highlightedPasteId.Value;
            for (var i = 0; i < _items.Count; i++)
            {
                if (_items[i].Id == targetId)
                {
                    return i;
                }
            }
            return -1;
        }
    }

    /// <summary>
    /// Mirrors Kotlin <c>PastePanelViewModel.onShown()</c>: clears highlight, resets to page 1,
    /// and starts a live unfiltered history subscription.
    /// </summary>
    public void OnShown(ICrossPasteHost host)
    {
        if (IsDisposed)
        {
            return;
        }

        OnHidden();

        _host = host;
        _highlightedPasteId = null;
        _isSubscribed = true;
        _lastAppliedRevision = 0;
        _firstPageItems = new List<PasteCardViewModel>();
        _extraPageItems = new List<PasteCardViewModel>();
        _items = new List<PasteCardViewModel>();
        _loadedExtraLimit = 0;
        _nextCursor = null;
        _hasMore = false;
        _isLoadingMore = false;
        _isRefreshingTail = false;
        _pendingLoadMore = false;

        var epoch = Interlocked.Read(ref _subscriptionEpoch);
        var query = MakeQuery(after: null, limit: _pageSize);
        var bridge = new HistoryListenerBridge(_dispatcher, ApplySnapshot);
        _listenerBridge = bridge;

        RaiseStateChanged();

        _ = Task.Run(() =>
        {
            try
            {
                var handle = host.SubscribeHistory(query, bridge);
                if (!_dispatcher.TryEnqueue(() =>
                {
                    if (IsDisposed
                        || !_isSubscribed
                        || Interlocked.Read(ref _subscriptionEpoch) != epoch
                        || !ReferenceEquals(_listenerBridge, bridge))
                    {
                        SafeCancel(handle);
                        return;
                    }
                    _subscriptionHandle = handle;
                }))
                {
                    SafeCancel(handle);
                }
            }
            catch
            {
                // Keep store idle if host is shutting down.
            }
        });
    }

    public void OnHidden()
    {
        Interlocked.Increment(ref _subscriptionEpoch);
        _isSubscribed = false;
        _isLoadingMore = false;
        _isRefreshingTail = false;
        _pendingLoadMore = false;
        _loadedExtraLimit = 0;
        _highlightedPasteId = null;
        _firstPageItems = new List<PasteCardViewModel>();
        _extraPageItems = new List<PasteCardViewModel>();
        _items = new List<PasteCardViewModel>();
        _nextCursor = null;
        _hasMore = false;

        _listenerBridge?.Invalidate();
        _listenerBridge = null;

        var oldHandle = _subscriptionHandle;
        _subscriptionHandle = null;
        _host = null;

        if (oldHandle is not null)
        {
            _ = Task.Run(() => SafeCancel(oldHandle));
        }
    }

    /// <summary>
    /// Loads the next cursor page once the user scrolls near the bottom of the list.
    /// </summary>
    public void LoadMore()
    {
        if (IsDisposed || !_isSubscribed || _isLoadingMore || _host is null)
        {
            return;
        }

        if (_isRefreshingTail)
        {
            _pendingLoadMore = true;
            return;
        }

        if (!_hasMore || _nextCursor is null)
        {
            return;
        }

        _isLoadingMore = true;
        var host = _host;
        var epoch = Interlocked.Read(ref _subscriptionEpoch);
        var expectedRevision = _lastAppliedRevision;
        var expectedCursor = _nextCursor;
        var query = MakeQuery(after: expectedCursor, limit: _pageSize);

        RaiseStateChanged();

        _ = Task.Run(() =>
        {
            HistorySnapshot? page = null;
            try
            {
                page = host.QueryHistoryPage(query);
            }
            catch
            {
                page = null;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (IsDisposed || !_isSubscribed || Interlocked.Read(ref _subscriptionEpoch) != epoch)
                {
                    return;
                }
                ApplyNextPage(page, expectedRevision, expectedCursor);
            });
        });
    }

    /// <summary>
    /// Writes <paramref name="item"/> to the clipboard without disturbing history order and
    /// injects the configured paste shortcut directly into the focused target window.
    /// Duplicate clicks arriving while a paste or its <c>500 ms</c> repeat-press guard is active
    /// are dropped. If <paramref name="isTargetForeground"/> returns <c>false</c> or the panel
    /// closes before keystroke injection, the clipboard content is kept and the paste degrades to
    /// <see cref="PastePanelPasteOutcome.CopiedManualPasteRequired"/>.
    /// </summary>
    public void Paste(
        PasteCardViewModel item,
        WindowsPasteKeySpec? pasteSpec = null,
        string? pasteShortcutDisplay = null,
        Action? onBeforeSendKeystroke = null,
        Func<bool>? isTargetForeground = null,
        Action<PastePanelPasteOutcome>? onComplete = null)
    {
        if (IsDisposed)
        {
            onComplete?.Invoke(new PastePanelPasteOutcome.Failed("Service unavailable."));
            return;
        }

        if (_isPasteInFlight)
        {
            onComplete?.Invoke(new PastePanelPasteOutcome.IgnoredBusy());
            return;
        }

        var host = _host;
        if (host is null)
        {
            onComplete?.Invoke(new PastePanelPasteOutcome.Failed("Service unavailable."));
            return;
        }

        _isPasteInFlight = true;
        var pasteId = item.Id;
        var pasteEpoch = Interlocked.Read(ref _subscriptionEpoch);
        var effectiveSpec = pasteSpec ?? WindowsPasteKeySpec.DefaultCtrlV;
        var shortcutDisplay = string.IsNullOrWhiteSpace(pasteShortcutDisplay) ? "Ctrl+V" : pasteShortcutDisplay;
        var guardDuration = _repeatPressGuard;

        _ = Task.Run(async () =>
        {
            try
            {
                var outcome = host.PasteSelected(pasteId, PasteWriteMode.Default);
                if (!outcome.WrittenToClipboard)
                {
                    _dispatcher.TryEnqueue(() =>
                    {
                        _isPasteInFlight = false;
                        onComplete?.Invoke(new PastePanelPasteOutcome.Failed("Failed to write item to clipboard."));
                    });
                    return;
                }

                var stillActive = !IsDisposed && Interlocked.Read(ref _subscriptionEpoch) == pasteEpoch;
                var canAutoPaste = outcome.ReadyToPaste
                    && stillActive
                    && (isTargetForeground is null || isTargetForeground());

                var autoPasted = false;
                if (canAutoPaste)
                {
                    onBeforeSendKeystroke?.Invoke();
                    autoPasted = _keystrokeDispatcher.SendPasteShortcut(effectiveSpec);
                }

                PastePanelPasteOutcome result = autoPasted
                    ? new PastePanelPasteOutcome.PastedAutomatically(pasteId)
                    : new PastePanelPasteOutcome.CopiedManualPasteRequired(pasteId);

                _dispatcher.TryEnqueue(() =>
                {
                    var panelStillOpen = !IsDisposed && Interlocked.Read(ref _subscriptionEpoch) == pasteEpoch;
                    if (panelStillOpen)
                    {
                        _highlightedPasteId = pasteId;
                        RaiseStateChanged();
                        if (!autoPasted)
                        {
                            NotifyManualPasteRequired(shortcutDisplay);
                        }
                    }

                    onComplete?.Invoke(result);
                });

                if (guardDuration > TimeSpan.Zero)
                {
                    await Task.Delay(guardDuration).ConfigureAwait(false);
                }

                _dispatcher.TryEnqueue(() =>
                {
                    _isPasteInFlight = false;
                });
            }
            catch (CrossPasteException error)
            {
                var msg = FfiErrorFormatter.Describe(error);
                _dispatcher.TryEnqueue(() =>
                {
                    _isPasteInFlight = false;
                    onComplete?.Invoke(new PastePanelPasteOutcome.Failed(msg));
                });
            }
            catch (Exception ex)
            {
                var msg = ex.Message;
                _dispatcher.TryEnqueue(() =>
                {
                    _isPasteInFlight = false;
                    onComplete?.Invoke(new PastePanelPasteOutcome.Failed(msg));
                });
            }
        });
    }

    public void Dispose()
    {
        if (Interlocked.Exchange(ref _disposedFlag, 1) != 0)
        {
            return;
        }
        OnHidden();
    }

    /// <summary>
    /// Deterministic testing helper to feed a snapshot directly on the test thread.
    /// </summary>
    public void ApplySnapshotForTesting(HistorySnapshot snapshot)
    {
        _isSubscribed = true;
        ApplySnapshot(snapshot);
    }

    /// <summary>
    /// Deterministic testing helper to attach a host without starting a live subscription.
    /// </summary>
    public void AttachHostForTesting(ICrossPasteHost host)
    {
        _host = host;
        _isSubscribed = true;
    }

    private static HistoryQuery MakeQuery(HistoryCursor? after, uint limit) => new(
        Generation: 1,
        SearchText: string.Empty,
        KindFilter: Array.Empty<PasteKind>(),
        LocalOnly: null,
        TagId: null,
        Limit: limit,
        After: after);

    private void ApplyNextPage(
        HistorySnapshot? page,
        ulong expectedRevision,
        HistoryCursor expectedCursor)
    {
        if (_lastAppliedRevision != expectedRevision
            || !Equals(_nextCursor, expectedCursor)
            || _isRefreshingTail)
        {
            if (_isRefreshingTail)
            {
                _pendingLoadMore = true;
            }
            return;
        }

        _isLoadingMore = false;
        if (page is not null)
        {
            if (page.Items.Length > 0)
            {
                _loadedExtraLimit += (int)_pageSize;
                _extraPageItems.AddRange(page.Items);
            }
            _nextCursor = page.NextCursor;
            _hasMore = page.HasMore && page.NextCursor is not null;
            RebuildVisibleItems();
        }

        RaiseStateChanged();
    }

    private void ApplySnapshot(HistorySnapshot snapshot)
    {
        if (IsDisposed || !_isSubscribed)
        {
            return;
        }

        if (snapshot.Revision < _lastAppliedRevision)
        {
            return;
        }

        _lastAppliedRevision = snapshot.Revision;
        _firstPageItems = new List<PasteCardViewModel>(snapshot.Items);

        if (_isLoadingMore)
        {
            _pendingLoadMore = true;
            _isLoadingMore = false;
        }

        if (_loadedExtraLimit == 0
            || _extraPageItems.Count == 0
            || !snapshot.HasMore
            || snapshot.Items.Length == 0)
        {
            _isRefreshingTail = false;
            _extraPageItems.Clear();
            _loadedExtraLimit = 0;
            _nextCursor = snapshot.NextCursor;
            _hasMore = snapshot.HasMore && snapshot.NextCursor is not null;
            RebuildVisibleItems();
            RaiseStateChanged();

            if (_pendingLoadMore)
            {
                _pendingLoadMore = false;
                if (_hasMore)
                {
                    LoadMore();
                }
            }
            return;
        }

        var boundary = snapshot.Items[^1];
        var seenIds = new HashSet<long>(snapshot.Items.Length);
        foreach (var item in snapshot.Items)
        {
            seenIds.Add(item.Id);
        }

        var contiguousTail = new List<PasteCardViewModel>();
        foreach (var candidate in _items)
        {
            if (contiguousTail.Count >= _loadedExtraLimit)
            {
                break;
            }
            if (IsStrictlyOlder(candidate, boundary) && seenIds.Add(candidate.Id))
            {
                contiguousTail.Add(candidate);
            }
        }

        if (contiguousTail.Count == 0)
        {
            _isRefreshingTail = false;
            _extraPageItems.Clear();
            _loadedExtraLimit = 0;
            _nextCursor = snapshot.NextCursor;
            _hasMore = snapshot.HasMore && snapshot.NextCursor is not null;
            RebuildVisibleItems();
            RaiseStateChanged();

            if (_pendingLoadMore)
            {
                _pendingLoadMore = false;
                if (_hasMore)
                {
                    LoadMore();
                }
            }
            return;
        }

        if (snapshot.NextCursor is null || _host is null)
        {
            _isRefreshingTail = false;
            _extraPageItems = contiguousTail;
            _nextCursor = snapshot.NextCursor;
            _hasMore = false;
            _pendingLoadMore = false;
            RebuildVisibleItems();
            RaiseStateChanged();
            return;
        }

        _isRefreshingTail = true;
        _extraPageItems = contiguousTail;
        RebuildVisibleItems();
        RaiseStateChanged();

        var host = _host;
        var targetExtraCount = _loadedExtraLimit;
        var epoch = Interlocked.Read(ref _subscriptionEpoch);
        var expectedRevision = snapshot.Revision;
        var pageLimit = _pageSize;
        var startCursor = snapshot.NextCursor;
        var fallbackCursor = snapshot.NextCursor;
        var fallbackHasMore = snapshot.HasMore && snapshot.NextCursor is not null;

        _ = Task.Run(() =>
        {
            var collected = new List<PasteCardViewModel>();
            HistoryCursor? currentCursor = startCursor;
            var more = true;
            var succeeded = true;

            while (collected.Count < targetExtraCount && currentCursor is not null)
            {
                var remaining = targetExtraCount - collected.Count;
                var limit = Math.Min(pageLimit, (uint)Math.Max(1, remaining));
                var query = MakeQuery(after: currentCursor, limit: limit);
                HistorySnapshot? page;
                try
                {
                    page = host.QueryHistoryPage(query);
                }
                catch
                {
                    page = null;
                }

                if (page is null)
                {
                    succeeded = false;
                    break;
                }

                collected.AddRange(page.Items);
                currentCursor = page.NextCursor;
                more = page.HasMore && page.NextCursor is not null;
                if (page.Items.Length == 0 || !more)
                {
                    break;
                }
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (IsDisposed
                    || !_isSubscribed
                    || Interlocked.Read(ref _subscriptionEpoch) != epoch
                    || _lastAppliedRevision != expectedRevision)
                {
                    return;
                }

                _isRefreshingTail = false;
                if (succeeded)
                {
                    var keepCount = Math.Min(collected.Count, _loadedExtraLimit);
                    _extraPageItems = collected.GetRange(0, keepCount);
                    _nextCursor = currentCursor;
                    _hasMore = more && currentCursor is not null;
                }
                else
                {
                    _extraPageItems.Clear();
                    _loadedExtraLimit = 0;
                    _nextCursor = fallbackCursor;
                    _hasMore = fallbackHasMore;
                }

                RebuildVisibleItems();
                RaiseStateChanged();

                if (_pendingLoadMore)
                {
                    _pendingLoadMore = false;
                    if (_hasMore)
                    {
                        LoadMore();
                    }
                }
            });
        });
    }

    private static bool IsStrictlyOlder(PasteCardViewModel candidate, PasteCardViewModel boundary)
    {
        if (candidate.CreatedAtMs != boundary.CreatedAtMs)
        {
            return candidate.CreatedAtMs < boundary.CreatedAtMs;
        }
        return candidate.Id < boundary.Id;
    }

    private void RebuildVisibleItems()
    {
        var seen = new HashSet<long>(_firstPageItems.Count + _extraPageItems.Count);
        var merged = new List<PasteCardViewModel>(_firstPageItems.Count + _extraPageItems.Count);

        foreach (var item in _firstPageItems)
        {
            if (seen.Add(item.Id))
            {
                merged.Add(item);
            }
        }

        foreach (var item in _extraPageItems)
        {
            if (seen.Add(item.Id))
            {
                merged.Add(item);
            }
        }

        _items = merged;
    }

    private void NotifyManualPasteRequired(string shortcutDisplay)
    {
        _notificationStore?.PushLocal(
            title: _localeStore.T("copy_successful"),
            message: _localeStore.T("paste_manually_required", ("shortcut", shortcutDisplay)),
            messageType: NotificationMessageType.Info,
            durationMs: 3_000);
    }

    private void RaiseStateChanged() => StateChanged?.Invoke();

    private static void SafeCancel(ISubscriptionHandle handle)
    {
        try
        {
            handle.Cancel();
        }
        catch
        {
            // Ignore shutdown races.
        }
    }
}
