using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Owns bounded history/search state for the bottom-docked Search Window: monotonic query
/// generation tracking, watch-coalesced live subscriptions, type &amp; tag filters,
/// <c>(created_at_ms, id)</c> cursor pagination, relative time labels, tag CRUD, pending cut undo,
/// connected devices, and 5-zone keyboard navigation state.
///
/// Split across cohesive domain partial files under <c>Stores/History/</c> matching macOS
/// <c>Stores/History/</c>:
/// <list type="bullet">
///   <item><c>HistoryStore.cs</c>: state, subscription lifecycle, filters, selection, relative times</item>
///   <item><c>HistoryStore.Pagination.cs</c>: live snapshot merge, cursor pagination, tail refresh</item>
///   <item><c>HistoryStore.Tags.cs</c>: tag bar CRUD, optimistic reorder, per-paste tag toggles</item>
///   <item><c>HistoryStore.Actions.cs</c>: clipboard copy/cut/delete, connected devices, OCR, detail</item>
/// </list>
/// </summary>
public sealed partial class HistoryStore : IDisposable
{
    public const uint DefaultPageLimit = 50;
    public const long CutUndoDelayMs = 60_000;

    private readonly IUiDispatcher _dispatcher;
    private readonly uint _pageLimit;
    private readonly HistoryWindowReducer _windowReducer;
    private readonly SerialClipboardWriteQueue _clipboardWriteQueue;
    private readonly SemaphoreSlim _tagReorderGate = new(1, 1);
    private long _tagReorderVersion;
    private long _inFlightTagReorders;
    private long _tagRefreshSequence;

    private ICrossPasteHost? _host;
    private readonly ManagedSubscription<ISubscriptionHandle> _historySubscription =
        new(static handle => handle.Cancel());
    private readonly ManagedSubscription<ISettingsSubscriptionHandle> _settingsSubscription =
        new(static handle => handle.Cancel());
    private readonly ManagedSubscription<ISyncProgressSubscriptionHandle> _syncProgressSubscription =
        new(static handle => handle.Cancel());
    private ulong _latestSyncProgressRevision;
    private Dictionary<long, PasteSyncProgressItem> _syncProgressByPasteId = new();
    private readonly HashSet<long> _downloadingOriginalPasteIds = new();
    private CancellationTokenSource? _loadMoreCts;
    private CancellationTokenSource? _tailRefreshCts;
    private CancellationTokenSource? _pendingCutCts;

    private ulong _subscriptionEpoch;
    private ulong _currentGeneration;
    private ulong _displayedGeneration;
    private ulong _latestRevision;

    private string _searchText = string.Empty;
    private PasteKind? _selectedKind;
    private long? _selectedTagId;
    private List<PasteCardViewModel> _items = new();
    private List<PasteTagViewModel> _tags = new();
    private List<ConnectedDeviceViewModel> _connectedDevices = new();

    private Dictionary<long, string> _relativeTimeLabels = new();
    private long _relativeTimesSeq;
    private Dictionary<long, HashSet<long>> _pasteTagsByPasteId = new();
    private readonly object _pasteTagGatesLock = new();
    private readonly Dictionary<long, RefCountedGate> _pasteTagToggleGates = new();

    private HistoryCursor? _nextCursor;
    private bool _hasMore;
    private bool _isLoadingMore;
    private bool _isRefreshingTail;
    private bool _isAutoLoadMorePaused;
    private TailRefreshRequest? _tailRefreshRetryContext;
    private List<long> _selectedPasteIds = new();
    private long? _primaryScrollTargetPasteId;
    private int _selectionScrollToken;
    private long? _pendingCutPasteId;
    private string? _lastError;

    private double _searchWindowHeight = SearchWindowMetrics.DefaultHeight;
    private bool _enableSearchWindowAnimation = true;
    private bool _searchWindowCoverTaskbar;
    private ThemeMode _themeMode = ThemeMode.System;

    private SearchFocusZone _focusedZone = SearchFocusZone.PasteList;
    private bool _isTypeMenuOpen;
    private int _highlightedTypeIndex;
    private int _highlightedTagIndex;
    private bool _isSearchCaretAtEnd = true;
    private bool _showTop9Badges;
    private long? _editingCardTitlePasteId;
    private long? _editingTagId;
    private DraftNewTag? _draftNewTag;

    public HistoryStore(
        IUiDispatcher dispatcher,
        uint pageLimit = DefaultPageLimit,
        SerialClipboardWriteQueue? clipboardWriteQueue = null)
    {
        _dispatcher = dispatcher;
        _pageLimit = pageLimit == 0 ? DefaultPageLimit : pageLimit;
        _windowReducer = new HistoryWindowReducer(_pageLimit);
        _clipboardWriteQueue = clipboardWriteQueue ?? SerialClipboardWriteQueue.Shared;
    }

    public event Action? StateChanged;
    public event Action? RelativeTimesChanged;
    public event Action? SettingsChanged;
    public event Action? SyncProgressChanged;

    public IReadOnlyList<PasteCardViewModel> Items => _items;
    public IReadOnlyList<PasteTagViewModel> Tags => _tags;
    public IReadOnlyList<ConnectedDeviceViewModel> ConnectedDevices => _connectedDevices;
    public IReadOnlyDictionary<long, string> RelativeTimeLabels => _relativeTimeLabels;
    public IReadOnlyDictionary<long, PasteSyncProgressItem> SyncProgressByPasteId => _syncProgressByPasteId;
    public IReadOnlySet<long> DownloadingOriginalPasteIds => _downloadingOriginalPasteIds;

    public bool IsDownloadingOriginal(long pasteId) => _downloadingOriginalPasteIds.Contains(pasteId);

    public PasteSyncProgressItem? GetSyncProgress(long pasteId) =>
        _syncProgressByPasteId.TryGetValue(pasteId, out var item) ? item : null;

    public string SearchText => _searchText;
    public PasteKind? SelectedKind => _selectedKind;
    public long? SelectedTagId => _selectedTagId;
    public bool HasActiveFilters =>
        !string.IsNullOrWhiteSpace(_searchText) || _selectedKind is not null || _selectedTagId is not null;
    public ulong CurrentGeneration => _currentGeneration;
    public ulong DisplayedGeneration => _displayedGeneration;
    public bool HasCurrentGenerationResults => _currentGeneration > 0 && _displayedGeneration == _currentGeneration;
    public ulong LatestRevision => _latestRevision;
    public HistoryCursor? NextCursor => _nextCursor;
    public bool HasMore => HasCurrentGenerationResults && _hasMore;
    public bool IsLoadingMore => _isLoadingMore;
    public bool IsRefreshingTail => _isRefreshingTail;
    public bool IsAutoLoadMorePaused => _isAutoLoadMorePaused;

    /// <summary>
    /// Ordered IDs of currently selected cards (matching Kotlin <c>PasteSelectionViewModel</c>
    /// and macOS <c>HistoryStore.selectedPasteIds</c>). Falls back to the first item when non-empty.
    /// </summary>
    public IReadOnlyList<long> SelectedPasteIds
    {
        get
        {
            if (!HasCurrentGenerationResults || _items.Count == 0)
            {
                return Array.Empty<long>();
            }
            if (_selectedPasteIds.Count > 0)
            {
                return _selectedPasteIds;
            }
            return [_items[0].Id];
        }
    }

    public long? SelectedPasteId
    {
        get
        {
            var ids = SelectedPasteIds;
            return ids.Count > 0 ? ids[0] : null;
        }
    }

    /// <summary>
    /// Most recently interacted card ID, used by the horizontal card strip to scroll the newly
    /// Shift-clicked or arrow-navigated card into view.
    /// </summary>
    public long? PrimaryScrollTargetPasteId => _primaryScrollTargetPasteId;

    /// <summary>
    /// Monotonic token incremented only on explicit user selection changes (arrow navigation or
    /// card clicks), never on passive snapshot reconciliation, so deleting a card does not force
    /// the horizontal strip to jump back to the beginning.
    /// </summary>
    public int SelectionScrollToken => _selectionScrollToken;

    public bool IsCardSelected(long pasteId)
    {
        var ids = SelectedPasteIds;
        for (var i = 0; i < ids.Count; i++)
        {
            if (ids[i] == pasteId)
            {
                return true;
            }
        }
        return false;
    }

    public IReadOnlyList<PasteCardViewModel> SelectedItems
    {
        get
        {
            var ids = SelectedPasteIds;
            if (ids.Count == 0)
            {
                return Array.Empty<PasteCardViewModel>();
            }
            var byId = new Dictionary<long, PasteCardViewModel>(_items.Count);
            foreach (var item in _items)
            {
                byId[item.Id] = item;
            }
            var result = new List<PasteCardViewModel>(ids.Count);
            foreach (var id in ids)
            {
                if (byId.TryGetValue(id, out var card))
                {
                    result.Add(card);
                }
            }
            return result;
        }
    }

    public long? PendingCutPasteId => _pendingCutPasteId;
    public string? LastError => _lastError;
    public bool IsAttached => _historySubscription.IsAttached;

    public double SearchWindowHeight => _searchWindowHeight;
    public bool EnableSearchWindowAnimation => _enableSearchWindowAnimation;
    public bool SearchWindowCoverTaskbar => _searchWindowCoverTaskbar;
    public ThemeMode ThemeMode => _themeMode;

    public SearchFocusZone FocusedZone
    {
        get => _focusedZone;
        set
        {
            if (_focusedZone != value)
            {
                _focusedZone = value;
                NotifyChanged();
            }
        }
    }

    public bool IsTypeMenuOpen
    {
        get => _isTypeMenuOpen;
        set
        {
            if (_isTypeMenuOpen != value)
            {
                _isTypeMenuOpen = value;
                NotifyChanged();
            }
        }
    }

    public int HighlightedTypeIndex
    {
        get => _highlightedTypeIndex;
        set
        {
            var clamped = Math.Clamp(value, 0, SearchWindowMetrics.FilterTypeChoices.Length - 1);
            if (_highlightedTypeIndex != clamped)
            {
                _highlightedTypeIndex = clamped;
                NotifyChanged();
            }
        }
    }

    public int HighlightedTagIndex
    {
        get => _highlightedTagIndex;
        set
        {
            var maxIndex = _tags.Count; // last index is the '+' add-tag button
            var clamped = Math.Clamp(value, 0, maxIndex);
            if (_highlightedTagIndex != clamped)
            {
                _highlightedTagIndex = clamped;
                NotifyChanged();
            }
        }
    }

    public bool IsSearchCaretAtEnd
    {
        get => _isSearchCaretAtEnd;
        set => _isSearchCaretAtEnd = value;
    }

    public bool ShowTop9Badges
    {
        get => _showTop9Badges;
        set
        {
            if (_showTop9Badges != value)
            {
                _showTop9Badges = value;
                NotifyChanged();
            }
        }
    }

    public long? EditingCardTitlePasteId
    {
        get => _editingCardTitlePasteId;
        set
        {
            if (_editingCardTitlePasteId != value)
            {
                _editingCardTitlePasteId = value;
                NotifyChanged();
            }
        }
    }

    public long? EditingTagId
    {
        get => _editingTagId;
        set
        {
            if (_editingTagId != value)
            {
                _editingTagId = value;
                NotifyChanged();
            }
        }
    }

    public DraftNewTag? DraftNewTag
    {
        get => _draftNewTag;
        set
        {
            if (_draftNewTag != value)
            {
                _draftNewTag = value;
                NotifyChanged();
            }
        }
    }

    public bool IsEditingTag => _draftNewTag.HasValue || _editingTagId.HasValue;

    public PasteCardViewModel? SelectedItem =>
        SelectedPasteId is long id ? _items.FirstOrDefault(item => item.Id == id) : null;

    public IReadOnlySet<long>? GetCachedPasteTags(long pasteId) =>
        _pasteTagsByPasteId.TryGetValue(pasteId, out var set) ? set : null;

    public string GetRelativeTimeLabel(long pasteId) =>
        _relativeTimeLabels.TryGetValue(pasteId, out var label) ? label : string.Empty;

    public void Attach(ICrossPasteHost host)
    {
        DetachInternal(notify: false);

        _host = host;
        _subscriptionEpoch++;
        var epoch = _subscriptionEpoch;
        _tailRefreshRetryContext = null;
        SyncReducerState(_windowReducer.BeginSubscription());
        _lastError = null;

        try
        {
            _searchWindowHeight = SearchWindowMetrics.ClampHeight(host.SearchWindowHeight());
            var settings = host.CurrentSettings();
            ApplySettingsSnapshot(settings, notify: false);

            var settingsBridge = new SettingsListenerBridge(_dispatcher, s => ApplySettingsSnapshot(s, notify: true));
            _settingsSubscription.Attach(settingsBridge, () => host.SubscribeSettings(settingsBridge));
        }
        catch
        {
            // Non-fatal: keep default height/theme when settings aren't available.
        }

        try
        {
            _latestSyncProgressRevision = 0;
            _syncProgressByPasteId.Clear();
            var initialProgress = host.CurrentSyncProgress();
            ApplySyncProgressSnapshot(epoch, initialProgress, notify: false);

            var syncProgressBridge = new SyncProgressListenerBridge(_dispatcher, snapshot => ApplySyncProgressSnapshot(epoch, snapshot, notify: true));
            _syncProgressSubscription.Attach(syncProgressBridge, () => host.SubscribeSyncProgress(syncProgressBridge));
        }
        catch
        {
            // Non-fatal: LOADING cards fall back to shimmer skeleton when sync progress stream is unavailable.
        }

        var initialQuery = BuildQuery(_currentGeneration, _searchText, _selectedKind, _selectedTagId, after: null);
        var bridge = new HistoryListenerBridge(_dispatcher, snapshot => ApplyLiveSnapshot(epoch, snapshot));

        try
        {
            _historySubscription.Attach(bridge, () => host.SubscribeHistory(initialQuery, bridge));
            NotifyChanged();
            _ = RefreshTagsAsync();
            _ = RefreshConnectedDevicesAsync();
        }
        catch (CrossPasteException error)
        {
            _host = null;
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
        catch (Exception ex)
        {
            _host = null;
            _lastError = ex.Message;
            NotifyChanged();
        }
    }

    public void Detach()
    {
        DetachInternal(notify: true);
    }

    /// <summary>
    /// Detaches all live subscriptions AND releases loaded history items, relative-time labels,
    /// selection lists, and cached per-paste tag maps so a hidden Search Window retains near-zero
    /// model memory (matching macOS PR #272 immediate teardown).
    /// </summary>
    public void DetachAndClear()
    {
        DetachInternal(notify: false);
        _items = new List<PasteCardViewModel>();
        _relativeTimeLabels = new Dictionary<long, string>();
        _pasteTagsByPasteId = new Dictionary<long, HashSet<long>>();
        _selectedPasteIds = new List<long>();
        _primaryScrollTargetPasteId = null;
        _nextCursor = null;
        _hasMore = false;
        _lastError = null;
    }

    private void DetachInternal(bool notify)
    {
        _subscriptionEpoch++;
        _relativeTimesSeq++;
        CancelLoadMoreCts();
        CancelTailRefreshCts();
        _tailRefreshRetryContext = null;
        SyncReducerState(_windowReducer.Deactivate());

        _historySubscription.Detach();
        _settingsSubscription.Detach();
        _syncProgressSubscription.Detach();

        var hadSyncProgress = _syncProgressByPasteId.Count > 0 || _downloadingOriginalPasteIds.Count > 0;
        _syncProgressByPasteId.Clear();
        _downloadingOriginalPasteIds.Clear();
        _latestSyncProgressRevision = 0;

        _host = null;
        _showTop9Badges = false;
        _isTypeMenuOpen = false;
        _editingCardTitlePasteId = null;
        _editingTagId = null;
        _draftNewTag = null;

        if (notify)
        {
            if (hadSyncProgress)
            {
                SyncProgressChanged?.Invoke();
            }
            NotifyChanged();
        }
    }

    internal void ApplySyncProgressSnapshot(ulong epoch, SyncProgressSnapshot snapshot, bool notify)
    {
        if (epoch != _subscriptionEpoch)
        {
            return;
        }
        if (snapshot.Revision < _latestSyncProgressRevision)
        {
            return;
        }

        _latestSyncProgressRevision = snapshot.Revision;
        var next = new Dictionary<long, PasteSyncProgressItem>(snapshot.Items.Length);
        foreach (var item in snapshot.Items)
        {
            next[item.PasteId] = item;
        }

        var changed = next.Count != _syncProgressByPasteId.Count;
        if (!changed)
        {
            foreach (var (pasteId, item) in next)
            {
                if (!_syncProgressByPasteId.TryGetValue(pasteId, out var prev) || prev != item)
                {
                    changed = true;
                    break;
                }
            }
        }

        _syncProgressByPasteId = next;
        if (notify && changed)
        {
            SyncProgressChanged?.Invoke();
        }
    }

    /// <summary>
    /// Resets transient search text, filters, and focus state when the search window opens,
    /// matching Kotlin <c>SideSearchInputView</c> (<c>resetSearch()</c>) + <c>resetToTop()</c>.
    /// </summary>
    public void ResetForWindowOpen()
    {
        var queryChanged = !string.IsNullOrEmpty(_searchText)
            || _selectedKind is not null
            || _selectedTagId is not null;

        _searchText = string.Empty;
        _selectedKind = null;
        _selectedTagId = null;
        _lastError = null;
        _highlightedTypeIndex = 0;
        _highlightedTagIndex = 0;
        _isTypeMenuOpen = false;
        _showTop9Badges = false;
        _editingCardTitlePasteId = null;
        _editingTagId = null;
        _draftNewTag = null;
        _focusedZone = SearchFocusZone.SearchInput;
        _isSearchCaretAtEnd = true;

        _ = _windowReducer.ClearFailedLoadMoreCursor();
        SyncReducerState(_windowReducer.ResetSelectionToFirst().State);

        if (queryChanged)
        {
            SubmitCurrentQuery();
        }
        else
        {
            NotifyChanged();
        }

        RefreshRelativeTimes();
        _ = RefreshTagsAsync();
        _ = RefreshConnectedDevicesAsync();
    }

    public void UpdateSearchText(string newSearchText)
    {
        var normalized = newSearchText ?? string.Empty;
        if (string.Equals(_searchText, normalized, StringComparison.Ordinal))
        {
            return;
        }

        _searchText = normalized;
        SubmitCurrentQuery();
    }

    public void SetSelectedKind(PasteKind? kind)
    {
        if (_selectedKind == kind)
        {
            _isTypeMenuOpen = false;
            NotifyChanged();
            return;
        }

        _selectedKind = kind;
        _isTypeMenuOpen = false;
        var idx = Array.IndexOf(SearchWindowMetrics.FilterTypeChoices, kind);
        _highlightedTypeIndex = idx >= 0 ? idx : 0;
        SubmitCurrentQuery();
    }

    /// <summary>
    /// Opens the type-filter menu with keyboard highlight initialized to the currently active
    /// <see cref="SelectedKind"/> (index 0 for "All"), matching Kotlin <c>openTypeMenu()</c>.
    /// </summary>
    public void OpenTypeMenu()
    {
        var idx = Array.IndexOf(SearchWindowMetrics.FilterTypeChoices, _selectedKind);
        _highlightedTypeIndex = idx >= 0 ? idx : 0;
        _isTypeMenuOpen = true;
        NotifyChanged();
    }

    public void ToggleTagFilter(long tagId)
    {
        _selectedTagId = _selectedTagId == tagId ? null : tagId;
        SubmitCurrentQuery();
    }

    /// <summary>
    /// Clears active search text, type filter, and tag filter in a single query generation
    /// (matching macOS <c>HistoryStore.clearFilters()</c>).
    /// </summary>
    public void ClearFilters()
    {
        var changed = !string.IsNullOrEmpty(_searchText)
            || _selectedKind is not null
            || _selectedTagId is not null
            || _isTypeMenuOpen;
        if (!changed)
        {
            return;
        }

        _searchText = string.Empty;
        _selectedKind = null;
        _selectedTagId = null;
        _lastError = null;
        _highlightedTypeIndex = 0;
        _isTypeMenuOpen = false;
        SubmitCurrentQuery();
    }

    public void SelectById(long? pasteId)
    {
        var effect = _windowReducer.SelectById(pasteId);
        if (!effect.Changed)
        {
            return;
        }
        SyncReducerState(effect.State);
        if (effect.ShouldScrollIntoView)
        {
            _selectionScrollToken++;
        }
        NotifyChanged();
    }

    /// <summary>
    /// Handles a card click with optional <c>Shift</c> modifier, matching Kotlin
    /// <c>PasteSelectionViewModel.clickSelectedIndex</c> and macOS <c>HistoryStore.clickCard</c>:
    /// - Without <c>Shift</c>: collapses selection to <paramref name="pasteId"/>.
    /// - With <c>Shift</c>: toggles <paramref name="pasteId"/> in ordered multi-selection while
    ///   always keeping at least one card selected.
    /// </summary>
    public void ClickCard(long pasteId, bool isShiftPressed)
    {
        if (!_items.Any(item => item.Id == pasteId))
        {
            return;
        }

        var effect = _windowReducer.ClickSelect(pasteId, isShiftPressed);
        SyncReducerState(effect.State);
        if (effect.ShouldScrollIntoView)
        {
            _selectionScrollToken++;
        }
        _focusedZone = SearchFocusZone.PasteList;
        NotifyChanged();
    }

    /// <summary>
    /// Resets multi-selection back to the first item after pasting (matching Kotlin
    /// <c>PasteSelectionViewModel.toPaste()</c> clearing <c>_selectedIds</c>).
    /// </summary>
    public void ResetSelectionToFirst()
    {
        SyncReducerState(_windowReducer.ResetSelectionToFirst().State);
        NotifyChanged();
    }

    public void MoveSelection(int delta)
    {
        var effect = _windowReducer.MoveSelection(delta);
        SyncReducerState(effect.State);
        if (effect.ShouldScrollIntoView)
        {
            _selectionScrollToken++;
        }
        NotifyChanged();
    }

    public PasteCardViewModel? GetTop9Item(int oneBasedIndex)
    {
        if (!HasCurrentGenerationResults)
        {
            return null;
        }
        var zeroBased = oneBasedIndex - 1;
        if (zeroBased < 0 || zeroBased >= _items.Count || zeroBased >= 9)
        {
            return null;
        }
        return _items[zeroBased];
    }

    public void RefreshRelativeTimes()
    {
        var host = _host;
        if (host is null || _items.Count == 0)
        {
            return;
        }

        var ids = _items.Select(i => i.Id).ToArray();
        var timestamps = _items.Select(i => i.CreatedAtMs).ToArray();
        var epoch = _subscriptionEpoch;
        var seq = ++_relativeTimesSeq;

        _ = Task.Run(() =>
        {
            try
            {
                var formatted = host.FormatRelativeTimes(timestamps);
                var map = new Dictionary<long, string>(ids.Length);
                var count = Math.Min(ids.Length, formatted.Length);
                for (var i = 0; i < count; i++)
                {
                    map[ids[i]] = formatted[i].Label;
                }

                _dispatcher.TryEnqueue(() =>
                {
                    if (epoch != _subscriptionEpoch || seq != _relativeTimesSeq)
                    {
                        return;
                    }
                    _relativeTimeLabels = map;
                    RelativeTimesChanged?.Invoke();
                });
            }
            catch
            {
                // Ignore transient errors while shutting down.
            }
        });
    }

    private void SubmitCurrentQuery()
    {
        CancelLoadMoreCts();
        CancelTailRefreshCts();
        _tailRefreshRetryContext = null;
        _lastError = null;
        SyncReducerState(_windowReducer.BeginNewQuery());

        if (_historySubscription.Handle is ISubscriptionHandle subscription)
        {
            var query = BuildQuery(_currentGeneration, _searchText, _selectedKind, _selectedTagId, after: null);
            try
            {
                subscription.SetQuery(query);
            }
            catch (CrossPasteException error)
            {
                _lastError = FfiErrorFormatter.Describe(error);
            }
        }

        NotifyChanged();
    }

    private void ApplySettingsSnapshot(SettingsSnapshot settings, bool notify)
    {
        var nextHeight = SearchWindowMetrics.ClampHeight(settings.SearchWindowHeight);
        var changed = Math.Abs(nextHeight - _searchWindowHeight) > 0.01
            || _enableSearchWindowAnimation != settings.EnableSearchWindowAnimation
            || _searchWindowCoverTaskbar != settings.SearchWindowCoverTaskbar
            || _themeMode != settings.ThemeMode;

        _searchWindowHeight = nextHeight;
        _enableSearchWindowAnimation = settings.EnableSearchWindowAnimation;
        _searchWindowCoverTaskbar = settings.SearchWindowCoverTaskbar;
        _themeMode = settings.ThemeMode;

        if (notify && changed)
        {
            SettingsChanged?.Invoke();
            NotifyChanged();
        }
    }

    private void SyncReducerState(HistoryWindowStateSnapshot state)
    {
        _currentGeneration = state.CurrentGeneration;
        _displayedGeneration = state.DisplayedGeneration;
        _latestRevision = state.LastAppliedRevision;
        _nextCursor = state.NextCursor;
        _hasMore = state.HasMore;
        _isLoadingMore = state.IsLoadingMore;
        _isRefreshingTail = state.IsRefreshingTail;
        _isAutoLoadMorePaused = state.IsAutoLoadMorePaused;
        _selectedPasteIds = state.SelectedIds.ToList();
        _primaryScrollTargetPasteId = state.PrimaryScrollTargetId;
    }

    private HistoryQuery BuildQuery(
        ulong generation,
        string searchText,
        PasteKind? kind,
        long? tagId,
        HistoryCursor? after,
        uint? limitOverride = null) =>
        new(
            Generation: generation,
            SearchText: searchText,
            KindFilter: kind is PasteKind k ? [k] : Array.Empty<PasteKind>(),
            LocalOnly: null,
            TagId: tagId,
            Limit: limitOverride ?? _pageLimit,
            After: after);

    private void NotifyChanged() => StateChanged?.Invoke();

    public void Dispose()
    {
        ClearPendingCut(notify: false);
        DetachInternal(notify: false);
        _windowReducer.Dispose();
    }
}
