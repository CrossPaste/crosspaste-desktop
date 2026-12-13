using System.Collections.Concurrent;
using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct DraftNewTag(string Name, long Color, long SortOrder);

/// <summary>
/// Owns bounded history/search state for the bottom-docked Search Window: monotonic query
/// generation tracking, watch-coalesced live subscriptions, type &amp; tag filters,
/// <c>(created_at_ms, id)</c> cursor pagination, relative time labels, tag CRUD, pending cut undo,
/// connected devices, and 5-zone keyboard navigation state.
/// </summary>
public sealed class HistoryStore : IDisposable
{
    public const uint DefaultPageLimit = 50;
    public const long CutUndoDelayMs = 60_000;

    private sealed record TailRefreshRequest(
        List<PasteCardViewModel> FirstPageItems,
        HistoryCursor InitialCursor,
        int TargetExtraCount,
        ulong Generation,
        ulong Revision,
        string SearchText,
        PasteKind? SelectedKind,
        long? SelectedTagId,
        ulong SubscriptionEpoch);

    private readonly IUiDispatcher _dispatcher;
    private readonly uint _pageLimit;
    private readonly SerialClipboardWriteQueue _clipboardWriteQueue;
    private readonly SemaphoreSlim _tagReorderGate = new(1, 1);
    private long _tagReorderVersion;
    private long _inFlightTagReorders;
    private long _tagRefreshSequence;

    private ICrossPasteHost? _host;
    private ISubscriptionHandle? _subscription;
    private HistoryListenerBridge? _listenerBridge;
    private ISettingsSubscriptionHandle? _settingsSubscription;
    private SettingsListenerBridge? _settingsBridge;
    private ISyncProgressSubscriptionHandle? _syncProgressSubscription;
    private SyncProgressListenerBridge? _syncProgressBridge;
    private ulong _latestSyncProgressRevision;
    private Dictionary<long, PasteSyncProgressItem> _syncProgressByPasteId = new();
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
    private List<PasteCardViewModel> _extraPagesItems = new();
    private List<PasteTagViewModel> _tags = new();
    private List<ConnectedDeviceViewModel> _connectedDevices = new();
    private Dictionary<long, string> _relativeTimeLabels = new();
    private Dictionary<long, HashSet<long>> _pasteTagsByPasteId = new();
    private readonly ConcurrentDictionary<long, SemaphoreSlim> _pasteTagToggleGates = new();

    private HistoryCursor? _nextCursor;
    private HistoryCursor? _failedLoadMoreCursor;
    private bool _hasMore;
    private bool _isLoadingMore;
    private bool _isRefreshingTail;
    private bool _pendingLoadMore;
    private TailRefreshRequest? _tailRefreshRetryRequest;
    private List<long> _selectedPasteIds = new();
    private long? _lastInteractedPasteId;
    private int _selectionScrollToken;
    private long? _pendingCutPasteId;
    private string? _lastError;

    private double _searchWindowHeight = SearchWindowMetrics.DefaultHeight;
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
    public bool IsAutoLoadMorePaused =>
        _tailRefreshRetryRequest is not null
        || (_failedLoadMoreCursor is not null && Equals(_failedLoadMoreCursor, _nextCursor));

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
    public long? PrimaryScrollTargetPasteId
    {
        get
        {
            if (!HasCurrentGenerationResults || _items.Count == 0)
            {
                return null;
            }
            if (_lastInteractedPasteId is long last && _items.Any(item => item.Id == last))
            {
                return last;
            }
            return SelectedPasteId;
        }
    }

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
    public bool IsAttached => _subscription is not null;

    public double SearchWindowHeight => _searchWindowHeight;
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
        _currentGeneration++;
        _latestRevision = 0;
        _failedLoadMoreCursor = null;
        _lastError = null;

        try
        {
            _searchWindowHeight = SearchWindowMetrics.ClampHeight(host.SearchWindowHeight());
            var settings = host.CurrentSettings();
            ApplySettingsSnapshot(settings, notify: false);

            var settingsBridge = new SettingsListenerBridge(_dispatcher, s => ApplySettingsSnapshot(s, notify: true));
            _settingsBridge = settingsBridge;
            _settingsSubscription = host.SubscribeSettings(settingsBridge);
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
            _syncProgressBridge = syncProgressBridge;
            _syncProgressSubscription = host.SubscribeSyncProgress(syncProgressBridge);
        }
        catch
        {
            // Non-fatal: LOADING cards fall back to shimmer skeleton when sync progress stream is unavailable.
        }

        var initialQuery = BuildQuery(_currentGeneration, _searchText, _selectedKind, _selectedTagId, after: null);
        var bridge = new HistoryListenerBridge(_dispatcher, snapshot => ApplyLiveSnapshot(epoch, snapshot));

        try
        {
            var handle = host.SubscribeHistory(initialQuery, bridge);
            _listenerBridge = bridge;
            _subscription = handle;
            NotifyChanged();
            _ = RefreshTagsAsync();
            _ = RefreshConnectedDevicesAsync();
        }
        catch (CrossPasteException error)
        {
            bridge.Invalidate();
            _host = null;
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
        catch (Exception ex)
        {
            bridge.Invalidate();
            _host = null;
            _lastError = ex.Message;
            NotifyChanged();
        }
    }

    public void Detach()
    {
        DetachInternal(notify: true);
    }

    private void DetachInternal(bool notify)
    {
        _subscriptionEpoch++;
        CancelLoadMore();
        CancelTailRefresh();
        _extraPagesItems.Clear();
        _pendingLoadMore = false;
        _tailRefreshRetryRequest = null;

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

        _settingsBridge?.Invalidate();
        _settingsBridge = null;

        if (_settingsSubscription is not null)
        {
            try
            {
                _settingsSubscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_settingsSubscription is IDisposable settingsDisposable)
            {
                settingsDisposable.Dispose();
            }
            _settingsSubscription = null;
        }

        _syncProgressBridge?.Invalidate();
        _syncProgressBridge = null;

        if (_syncProgressSubscription is not null)
        {
            try
            {
                _syncProgressSubscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_syncProgressSubscription is IDisposable syncDisposable)
            {
                syncDisposable.Dispose();
            }
            _syncProgressSubscription = null;
        }

        var hadSyncProgress = _syncProgressByPasteId.Count > 0;
        _syncProgressByPasteId.Clear();
        _latestSyncProgressRevision = 0;

        _host = null;
        _isLoadingMore = false;
        _failedLoadMoreCursor = null;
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
        _failedLoadMoreCursor = null;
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

        if (_items.Count > 0)
        {
            _selectedPasteIds = [_items[0].Id];
            _lastInteractedPasteId = _items[0].Id;
        }
        else
        {
            _selectedPasteIds.Clear();
            _lastInteractedPasteId = null;
        }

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
        _failedLoadMoreCursor = null;
        _lastError = null;
        _highlightedTypeIndex = 0;
        _isTypeMenuOpen = false;
        SubmitCurrentQuery();
    }

    public void SelectById(long? pasteId)
    {
        if (pasteId is long id)
        {
            if (_selectedPasteIds.Count == 1 && _selectedPasteIds[0] == id && _lastInteractedPasteId == id)
            {
                return;
            }
            _selectedPasteIds = [id];
            _lastInteractedPasteId = id;
            _selectionScrollToken++;
        }
        else
        {
            if (_selectedPasteIds.Count == 0 && _lastInteractedPasteId is null)
            {
                return;
            }
            _selectedPasteIds.Clear();
            _lastInteractedPasteId = null;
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

        var shouldScrollIntoView = true;
        if (isShiftPressed)
        {
            var effective = ResolveEffectiveSelectedIds();
            var existingIdx = effective.IndexOf(pasteId);
            if (existingIdx >= 0)
            {
                shouldScrollIntoView = false;
                if (effective.Count > 1)
                {
                    effective.RemoveAt(existingIdx);
                }
            }
            else
            {
                effective.Add(pasteId);
            }
            _selectedPasteIds = effective;
        }
        else
        {
            _selectedPasteIds = [pasteId];
        }

        _lastInteractedPasteId = pasteId;
        if (shouldScrollIntoView)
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
        var nextId = _items.Count > 0 ? _items[0].Id : (long?)null;
        _selectedPasteIds = nextId is long id ? [id] : new List<long>();
        _lastInteractedPasteId = nextId;
        NotifyChanged();
    }

    public void MoveSelection(int delta)
    {
        if (_items.Count == 0)
        {
            _selectedPasteIds.Clear();
            _lastInteractedPasteId = null;
            NotifyChanged();
            return;
        }

        var effective = ResolveEffectiveSelectedIds();
        var minIndex = int.MaxValue;
        var maxIndex = -1;
        foreach (var id in effective)
        {
            var idx = _items.FindIndex(item => item.Id == id);
            if (idx >= 0)
            {
                if (idx < minIndex) minIndex = idx;
                if (idx > maxIndex) maxIndex = idx;
            }
        }

        int nextIndex;
        if (maxIndex < 0)
        {
            nextIndex = delta >= 0 ? 0 : _items.Count - 1;
        }
        else if (delta < 0)
        {
            nextIndex = Math.Clamp(minIndex + delta, 0, _items.Count - 1);
        }
        else
        {
            nextIndex = Math.Clamp(maxIndex + delta, 0, _items.Count - 1);
        }

        var targetId = _items[nextIndex].Id;
        _selectedPasteIds = [targetId];
        _lastInteractedPasteId = targetId;
        _selectionScrollToken++;
        NotifyChanged();
    }

    private List<long> ResolveEffectiveSelectedIds()
    {
        if (_items.Count == 0)
        {
            return new List<long>();
        }
        var validIds = new HashSet<long>(_items.Select(i => i.Id));
        var resolved = new List<long>(_selectedPasteIds.Count);
        var seen = new HashSet<long>();
        foreach (var id in _selectedPasteIds)
        {
            if (validIds.Contains(id) && seen.Add(id))
            {
                resolved.Add(id);
            }
        }
        if (resolved.Count == 0)
        {
            resolved.Add(_items[0].Id);
        }
        return resolved;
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
                    if (epoch != _subscriptionEpoch)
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

    public Task RefreshTagsAsync()
    {
        var host = _host;
        if (host is null || Volatile.Read(ref _inFlightTagReorders) > 0)
        {
            return Task.CompletedTask;
        }

        var epoch = _subscriptionEpoch;
        var startReorderVersion = Volatile.Read(ref _tagReorderVersion);
        var refreshSeq = Interlocked.Increment(ref _tagRefreshSequence);
        return Task.Run(() =>
        {
            try
            {
                var tags = host.ListTags();
                _dispatcher.TryEnqueue(() =>
                {
                    if (epoch != _subscriptionEpoch
                        || Volatile.Read(ref _tagReorderVersion) != startReorderVersion
                        || Volatile.Read(ref _inFlightTagReorders) > 0
                        || Volatile.Read(ref _tagRefreshSequence) != refreshSeq)
                    {
                        return;
                    }
                    var changed = _tags.Count != tags.Length
                        || !_tags.SequenceEqual(tags);
                    _tags = tags.ToList();
                    if (_selectedTagId is long selectedId && _tags.All(t => t.Id != selectedId))
                    {
                        _selectedTagId = null;
                        SubmitCurrentQuery();
                        return;
                    }
                    if (changed)
                    {
                        NotifyChanged();
                    }
                });
            }
            catch
            {
                // Ignore transient errors.
            }
        });
    }

    public void BeginDraftNewTag(string defaultName)
    {
        var maxSort = _tags.Count == 0 ? 0L : _tags.Max(t => t.SortOrder);
        var color = SearchWindowMetrics.DefaultTagColorForNextSortOrder(maxSort);
        _editingTagId = null;
        _draftNewTag = new DraftNewTag(defaultName, color, maxSort + 1);
        NotifyChanged();
    }

    public void CancelDraftNewTag()
    {
        if (_draftNewTag.HasValue)
        {
            _draftNewTag = null;
            NotifyChanged();
        }
    }

    public async Task<bool> CommitDraftNewTagAsync(string name)
    {
        var host = _host;
        var draft = _draftNewTag;
        var trimmed = (name ?? string.Empty).Trim();
        DraftNewTag = null;

        if (host is null || draft is null || string.IsNullOrEmpty(trimmed))
        {
            return false;
        }

        try
        {
            await Task.Run(() => host.CreateTag(trimmed, draft.Value.Color));
            await RefreshTagsAsync();
            return true;
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return false;
        }
    }

    public async Task<bool> RenameTagAsync(long tagId, string newName)
    {
        var host = _host;
        var trimmed = (newName ?? string.Empty).Trim();
        EditingTagId = null;

        if (host is null || string.IsNullOrEmpty(trimmed))
        {
            return false;
        }

        try
        {
            await Task.Run(() => host.RenameTag(tagId, trimmed));
            await RefreshTagsAsync();
            return true;
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return false;
        }
    }

    public async Task UpdateTagColorAsync(long tagId, long colorArgb)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.UpdateTagColor(tagId, colorArgb));
            await RefreshTagsAsync();
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task DeleteTagAsync(long tagId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.DeleteTag(tagId));
            if (_selectedTagId == tagId)
            {
                _selectedTagId = null;
                SubmitCurrentQuery();
            }
            await RefreshTagsAsync();
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task ReorderTagsAsync(long[] orderedIds)
    {
        var host = _host;
        if (host is null || orderedIds.Length == 0)
        {
            return;
        }

        var epoch = _subscriptionEpoch;
        var orderCopy = orderedIds.ToArray();
        var mutationVersion = Interlocked.Increment(ref _tagReorderVersion);
        Interlocked.Increment(ref _tagRefreshSequence);
        Interlocked.Increment(ref _inFlightTagReorders);

        // Optimistically apply the new order immediately so the tag bar never snaps back
        // while the serialized background database write completes (matching macOS HistoryStore.reorderTags).
        var byId = new Dictionary<long, PasteTagViewModel>(_tags.Count);
        foreach (var tag in _tags)
        {
            byId[tag.Id] = tag;
        }
        var optimistic = new List<PasteTagViewModel>(orderCopy.Length);
        foreach (var id in orderCopy)
        {
            if (byId.TryGetValue(id, out var tag))
            {
                optimistic.Add(tag);
            }
        }
        if (optimistic.Count == _tags.Count)
        {
            _tags = optimistic;
            NotifyChanged();
        }

        await _tagReorderGate.WaitAsync().ConfigureAwait(false);
        string? errorMessage = null;
        try
        {
            await Task.Run(() => host.ReorderTags(orderCopy)).ConfigureAwait(false);
        }
        catch (CrossPasteException error)
        {
            errorMessage = FfiErrorFormatter.Describe(error);
        }
        finally
        {
            Interlocked.Decrement(ref _inFlightTagReorders);
            _tagReorderGate.Release();
        }

        var isLatest = Volatile.Read(ref _tagReorderVersion) == mutationVersion
            && Volatile.Read(ref _inFlightTagReorders) == 0;

        if (errorMessage is not null)
        {
            _dispatcher.TryEnqueue(() =>
            {
                if (epoch != _subscriptionEpoch)
                {
                    return;
                }
                _lastError = errorMessage;
                NotifyChanged();
            });
        }

        if (isLatest)
        {
            await RefreshTagsAsync().ConfigureAwait(false);
        }
    }

    public async Task<IReadOnlySet<long>> LoadPasteTagsAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return new HashSet<long>();
        }

        try
        {
            var tagIds = await Task.Run(() => host.GetPasteTags(pasteId));
            var set = new HashSet<long>(tagIds);
            _pasteTagsByPasteId[pasteId] = set;
            return set;
        }
        catch
        {
            return _pasteTagsByPasteId.TryGetValue(pasteId, out var existing)
                ? existing
                : new HashSet<long>();
        }
    }

    public async Task<IReadOnlySet<long>?> TogglePasteTagAsync(long pasteId, long tagId)
    {
        var gate = _pasteTagToggleGates.GetOrAdd(pasteId, static _ => new SemaphoreSlim(1, 1));
        await gate.WaitAsync();
        try
        {
            var host = _host;
            if (host is null)
            {
                return null;
            }

            var updated = await Task.Run(() => host.TogglePasteTag(pasteId, tagId));
            var set = new HashSet<long>(updated);
            _pasteTagsByPasteId[pasteId] = set;
            NotifyChanged();
            return set;
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return null;
        }
        finally
        {
            gate.Release();
        }
    }

    public async Task<IReadOnlyList<ConnectedDeviceViewModel>> LoadConnectedDevicesAsync()
    {
        var host = _host;
        if (host is null)
        {
            return Array.Empty<ConnectedDeviceViewModel>();
        }

        var epoch = _subscriptionEpoch;
        try
        {
            var devices = await Task.Run(() => host.ListConnectedDevices());
            var nextList = devices.ToList();
            if (epoch == _subscriptionEpoch)
            {
                _connectedDevices = nextList;
            }
            return nextList;
        }
        catch
        {
            return _connectedDevices;
        }
    }

    public Task RefreshConnectedDevicesAsync()
    {
        var host = _host;
        if (host is null)
        {
            return Task.CompletedTask;
        }

        var epoch = _subscriptionEpoch;
        return Task.Run(() =>
        {
            try
            {
                var devices = host.ListConnectedDevices();
                _dispatcher.TryEnqueue(() =>
                {
                    if (epoch != _subscriptionEpoch)
                    {
                        return;
                    }
                    var changed = _connectedDevices.Count != devices.Length
                        || !_connectedDevices.SequenceEqual(devices);
                    _connectedDevices = devices.ToList();
                    if (changed)
                    {
                        NotifyChanged();
                    }
                });
            }
            catch
            {
                // Non-fatal.
            }
        });
    }

    public async Task<string?> SyncPasteToDeviceAsync(long pasteId, string targetAppInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return "CrossPaste host is not running.";
        }

        try
        {
            await Task.Run(() => host.SyncPasteToDevice(pasteId, targetAppInstanceId));
            return null;
        }
        catch (CrossPasteException error)
        {
            return FfiErrorFormatter.Describe(error);
        }
    }

    public async Task<bool> UpdatePasteTitleAsync(long pasteId, string title)
    {
        var host = _host;
        if (host is null)
        {
            return false;
        }

        try
        {
            await Task.Run(() => host.UpdatePasteTitle(pasteId, title));
            return true;
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return false;
        }
    }

    public async Task<string?> CopyPasteAsync(long pasteId, PasteWriteMode mode = PasteWriteMode.Default)
    {
        var host = _host;
        if (host is null)
        {
            return "CrossPaste host is not running.";
        }

        try
        {
            await _clipboardWriteQueue.RunAsync(() => host.CopyPaste(pasteId, mode, updateCreateTime: false));
            return null;
        }
        catch (CrossPasteException error)
        {
            return FfiErrorFormatter.Describe(error);
        }
    }

    public async Task<string?> CutPasteAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return "CrossPaste host is not running.";
        }

        try
        {
            await _clipboardWriteQueue.RunAsync(() => host.CutPaste(pasteId, CutUndoDelayMs));
            SetPendingCut(pasteId);
            return null;
        }
        catch (CrossPasteException error)
        {
            return FfiErrorFormatter.Describe(error);
        }
    }

    public async Task<PasteEditOutcome> UpdatePasteColorAsync(
        long pasteId,
        int newColorArgb,
        int originalColorArgb)
    {
        var host = _host;
        if (host is null)
        {
            return new PasteEditOutcome.Conflict();
        }

        try
        {
            return await Task.Run(() => host.UpdatePasteColor(pasteId, newColorArgb, originalColorArgb));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return new PasteEditOutcome.Conflict();
        }
    }

    public async Task<string?> PrepareRtfTempFileAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return null;
        }

        try
        {
            return await Task.Run(() => host.PrepareRtfTempFile(pasteId));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return null;
        }
    }

    /// <summary>
    /// Records OCR-extracted text as a CrossPaste-sourced local paste and writes it to the
    /// clipboard (<c>local_only = true</c>), serialized through <see cref="_clipboardWriteQueue"/>.
    /// Accepts an optional <paramref name="hostOverride"/> so background OCR triggered from the
    /// Search Window still succeeds even if the Search Window was hidden while OCR was running.
    /// </summary>
    public async Task<PasteWriteOutcome?> RecordExtractedTextAsync(
        string text,
        ICrossPasteHost? hostOverride = null)
    {
        if (string.IsNullOrWhiteSpace(text))
        {
            return null;
        }

        var host = hostOverride ?? _host;
        if (host is null)
        {
            return null;
        }

        try
        {
            return await _clipboardWriteQueue.RunAsync(() => host.RecordExtractedText(text));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return null;
        }
    }

    public async Task CancelCutAsync()
    {
        var host = _host;
        var pasteId = _pendingCutPasteId;
        ClearPendingCut();
        if (host is null || pasteId is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.CancelCut(pasteId.Value));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task DeletePasteAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        try
        {
            await Task.Run(() => host.DeletePaste(pasteId));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
        }
    }

    public async Task<PasteDetailViewModel?> GetPasteDetailAsync(long pasteId)
    {
        var host = _host;
        if (host is null)
        {
            return null;
        }

        try
        {
            return await Task.Run(() => host.GetPasteDetail(pasteId));
        }
        catch (CrossPasteException error)
        {
            _lastError = FfiErrorFormatter.Describe(error);
            NotifyChanged();
            return null;
        }
    }

    public Task LoadMoreAsync(bool allowRetryFailedCursor = true)
    {
        if (!HasCurrentGenerationResults || _isLoadingMore || _host is null)
        {
            return Task.CompletedTask;
        }

        if (_isRefreshingTail)
        {
            // Defer until the in-flight tail refresh reconciles _nextCursor and _hasMore.
            _pendingLoadMore = true;
            return Task.CompletedTask;
        }

        if (_tailRefreshRetryRequest is TailRefreshRequest retryRequest)
        {
            if (!allowRetryFailedCursor)
            {
                return Task.CompletedTask;
            }
            // Reconcile the previously failed tail refresh first; only chain an extra load-more
            // page afterward if additional unloaded pages remain.
            _tailRefreshRetryRequest = null;
            _lastError = null;
            _pendingLoadMore = _hasMore && _nextCursor is not null;
            StartTailRefresh(retryRequest, _host);
            NotifyChanged();
            return Task.CompletedTask;
        }

        if (!_hasMore || _nextCursor is null)
        {
            return Task.CompletedTask;
        }

        if (!allowRetryFailedCursor && IsAutoLoadMorePaused)
        {
            return Task.CompletedTask;
        }

        var host = _host;
        var epoch = _subscriptionEpoch;
        var generation = _currentGeneration;
        var cursor = _nextCursor;
        var search = _searchText;
        var kind = _selectedKind;
        var tagId = _selectedTagId;

        CancelLoadMore();
        var cts = new CancellationTokenSource();
        _loadMoreCts = cts;
        _isLoadingMore = true;
        _failedLoadMoreCursor = null;
        _lastError = null;
        NotifyChanged();

        var query = BuildQuery(generation, search, kind, tagId, after: cursor);

        return Task.Run(() =>
        {
            if (cts.IsCancellationRequested)
            {
                return;
            }

            try
            {
                var page = host.QueryHistoryPage(query);
                if (cts.IsCancellationRequested)
                {
                    return;
                }

                _dispatcher.TryEnqueue(() => ApplyLoadedPage(epoch, generation, cts, page));
            }
            catch (CrossPasteException error)
            {
                var message = FfiErrorFormatter.Describe(error);
                _dispatcher.TryEnqueue(() => ApplyLoadMoreError(epoch, generation, cts, cursor, message));
            }
            catch (Exception ex)
            {
                _dispatcher.TryEnqueue(() => ApplyLoadMoreError(epoch, generation, cts, cursor, ex.Message));
            }
        });
    }

    private void SubmitCurrentQuery()
    {
        _currentGeneration++;
        _latestRevision = 0;
        _nextCursor = null;
        _failedLoadMoreCursor = null;
        _hasMore = false;
        _lastError = null;
        _selectedPasteIds.Clear();
        _lastInteractedPasteId = null;
        CancelLoadMore();
        CancelTailRefresh();
        _extraPagesItems.Clear();
        _pendingLoadMore = false;
        _tailRefreshRetryRequest = null;

        if (_subscription is not null)
        {
            var query = BuildQuery(_currentGeneration, _searchText, _selectedKind, _selectedTagId, after: null);
            try
            {
                _subscription.SetQuery(query);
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
            || _searchWindowCoverTaskbar != settings.SearchWindowCoverTaskbar
            || _themeMode != settings.ThemeMode;

        _searchWindowHeight = nextHeight;
        _searchWindowCoverTaskbar = settings.SearchWindowCoverTaskbar;
        _themeMode = settings.ThemeMode;

        if (notify && changed)
        {
            SettingsChanged?.Invoke();
            NotifyChanged();
        }
    }

    private void SetPendingCut(long pasteId)
    {
        ClearPendingCut(notify: false);
        _pendingCutPasteId = pasteId;
        var cts = new CancellationTokenSource();
        _pendingCutCts = cts;
        NotifyChanged();

        _ = Task.Delay((int)CutUndoDelayMs, cts.Token).ContinueWith(
            t =>
            {
                if (!t.IsCanceled)
                {
                    _dispatcher.TryEnqueue(() =>
                    {
                        if (_pendingCutPasteId == pasteId)
                        {
                            ClearPendingCut();
                        }
                    });
                }
            },
            TaskScheduler.Default);
    }

    private void ClearPendingCut(bool notify = true)
    {
        if (_pendingCutCts is not null)
        {
            _pendingCutCts.Cancel();
            _pendingCutCts.Dispose();
            _pendingCutCts = null;
        }
        var hadPending = _pendingCutPasteId.HasValue;
        _pendingCutPasteId = null;
        if (notify && hadPending)
        {
            NotifyChanged();
        }
    }

    private void ApplyLiveSnapshot(ulong epoch, HistorySnapshot snapshot)
    {
        if (epoch != _subscriptionEpoch)
        {
            return;
        }

        if (snapshot.QueryGeneration < _currentGeneration)
        {
            return;
        }

        if (snapshot.QueryGeneration == _currentGeneration && snapshot.Revision < _latestRevision)
        {
            return;
        }

        var generationChanged = snapshot.QueryGeneration != _displayedGeneration;
        int? previousPrimaryIndex = null;
        if (!generationChanged && _selectedPasteIds.Count > 0)
        {
            var primaryId = _selectedPasteIds[0];
            var idx = _items.FindIndex(item => item.Id == primaryId);
            if (idx >= 0)
            {
                previousPrimaryIndex = idx;
            }
        }

        _displayedGeneration = snapshot.QueryGeneration;
        _latestRevision = snapshot.Revision;
        _failedLoadMoreCursor = null;
        _lastError = null;
        _tailRefreshRetryRequest = null;

        if (_isLoadingMore)
        {
            if (!generationChanged)
            {
                _pendingLoadMore = true;
            }
            CancelLoadMore();
        }

        if (generationChanged || _extraPagesItems.Count == 0 || !snapshot.HasMore || snapshot.Items.Length == 0)
        {
            CancelTailRefresh();
            _extraPagesItems.Clear();
            _items = snapshot.Items.ToList();
            _nextCursor = snapshot.NextCursor;
            _hasMore = snapshot.HasMore;
            ReconcileSelection(resetToFirst: generationChanged, previousPrimaryIndex: previousPrimaryIndex);
            NotifyChanged();
            RefreshRelativeTimes();
            if (_pendingLoadMore)
            {
                _pendingLoadMore = false;
                if (_hasMore)
                {
                    _ = LoadMoreAsync(allowRetryFailedCursor: false);
                }
            }
            return;
        }

        // Preserve previously loaded extra pages strictly older than the refreshed first page's
        // boundary in (CreatedAtMs DESC, Id DESC) keyset order so deleting or prepending items
        // never truncates the card strip back to page 1 or forces the viewport back to the front.
        var firstPage = snapshot.Items.ToList();
        var boundary = firstPage[^1];
        var seenIds = new HashSet<long>(firstPage.Count);
        foreach (var item in firstPage)
        {
            seenIds.Add(item.Id);
        }

        var contiguousTail = new List<PasteCardViewModel>();
        foreach (var candidate in _items)
        {
            if (IsStrictlyOlder(candidate, boundary) && seenIds.Add(candidate.Id))
            {
                contiguousTail.Add(candidate);
            }
        }

        _extraPagesItems = contiguousTail;
        _items = new List<PasteCardViewModel>(firstPage.Count + contiguousTail.Count);
        _items.AddRange(firstPage);
        _items.AddRange(contiguousTail);

        if (contiguousTail.Count == 0)
        {
            CancelTailRefresh();
            _nextCursor = snapshot.NextCursor;
            _hasMore = snapshot.HasMore;
            ReconcileSelection(resetToFirst: false, previousPrimaryIndex: previousPrimaryIndex);
            NotifyChanged();
            RefreshRelativeTimes();
            if (_pendingLoadMore)
            {
                _pendingLoadMore = false;
                if (_hasMore)
                {
                    _ = LoadMoreAsync(allowRetryFailedCursor: false);
                }
            }
            return;
        }

        ReconcileSelection(resetToFirst: false, previousPrimaryIndex: previousPrimaryIndex);

        if (snapshot.NextCursor is HistoryCursor firstPageCursor && _host is ICrossPasteHost activeHost)
        {
            var refreshRequest = new TailRefreshRequest(
                FirstPageItems: firstPage,
                InitialCursor: firstPageCursor,
                TargetExtraCount: contiguousTail.Count,
                Generation: _currentGeneration,
                Revision: snapshot.Revision,
                SearchText: _searchText,
                SelectedKind: _selectedKind,
                SelectedTagId: _selectedTagId,
                SubscriptionEpoch: _subscriptionEpoch);
            StartTailRefresh(refreshRequest, activeHost);
        }
        else
        {
            CancelTailRefresh();
        }

        NotifyChanged();
        RefreshRelativeTimes();
    }

    private void StartTailRefresh(TailRefreshRequest request, ICrossPasteHost host)
    {
        CancelTailRefresh();
        var cts = new CancellationTokenSource();
        var token = cts.Token;
        _tailRefreshCts = cts;
        _isRefreshingTail = true;
        _tailRefreshRetryRequest = null;

        _ = Task.Run(() =>
        {
            var collected = new List<PasteCardViewModel>(request.TargetExtraCount);
            HistoryCursor? cursor = request.InitialCursor;
            var more = true;
            var succeeded = true;
            string? errorMessage = null;

            while (collected.Count < request.TargetExtraCount && cursor is not null)
            {
                if (token.IsCancellationRequested)
                {
                    return;
                }

                var remaining = request.TargetExtraCount - collected.Count;
                var limit = Math.Max(1u, Math.Min(_pageLimit, (uint)remaining));
                var query = BuildQuery(
                    request.Generation,
                    request.SearchText,
                    request.SelectedKind,
                    request.SelectedTagId,
                    after: cursor,
                    limitOverride: limit);

                try
                {
                    var page = host.QueryHistoryPage(query);
                    if (token.IsCancellationRequested)
                    {
                        return;
                    }

                    collected.AddRange(page.Items);
                    cursor = page.NextCursor;
                    more = page.HasMore && page.NextCursor is not null;
                    if (page.Items.Length == 0 || !more)
                    {
                        break;
                    }
                }
                catch (CrossPasteException error)
                {
                    succeeded = false;
                    errorMessage = FfiErrorFormatter.Describe(error);
                    break;
                }
                catch (Exception ex)
                {
                    succeeded = false;
                    errorMessage = ex.Message;
                    break;
                }
            }

            if (token.IsCancellationRequested)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
                ApplyTailRefreshResult(request, cts, token, succeeded, errorMessage, collected, cursor, more));
        });
    }

    private void ApplyTailRefreshResult(
        TailRefreshRequest request,
        CancellationTokenSource cts,
        CancellationToken token,
        bool succeeded,
        string? errorMessage,
        List<PasteCardViewModel> collected,
        HistoryCursor? cursor,
        bool more)
    {
        if (token.IsCancellationRequested
            || !ReferenceEquals(_tailRefreshCts, cts)
            || _subscriptionEpoch != request.SubscriptionEpoch
            || _currentGeneration != request.Generation
            || _latestRevision != request.Revision)
        {
            return;
        }

        _isRefreshingTail = false;
        _tailRefreshCts = null;
        cts.Dispose();

        if (!succeeded)
        {
            _tailRefreshRetryRequest = request;
            _pendingLoadMore = false;
            _lastError = string.IsNullOrWhiteSpace(errorMessage)
                ? "Failed to refresh clipboard history."
                : errorMessage;
            NotifyChanged();
            return;
        }

        _tailRefreshRetryRequest = null;
        _lastError = null;
        int? previousPrimaryIndex = null;
        if (_selectedPasteIds.Count > 0)
        {
            var primaryId = _selectedPasteIds[0];
            var idx = _items.FindIndex(item => item.Id == primaryId);
            if (idx >= 0)
            {
                previousPrimaryIndex = idx;
            }
        }

        var seenIds = new HashSet<long>(request.FirstPageItems.Count + collected.Count);
        foreach (var item in request.FirstPageItems)
        {
            seenIds.Add(item.Id);
        }

        var dedupedTail = new List<PasteCardViewModel>(collected.Count);
        foreach (var item in collected)
        {
            if (seenIds.Add(item.Id))
            {
                dedupedTail.Add(item);
            }
        }

        _extraPagesItems = dedupedTail;
        _items = new List<PasteCardViewModel>(request.FirstPageItems.Count + dedupedTail.Count);
        _items.AddRange(request.FirstPageItems);
        _items.AddRange(dedupedTail);
        _nextCursor = cursor;
        _hasMore = more;
        ReconcileSelection(resetToFirst: false, previousPrimaryIndex: previousPrimaryIndex);
        NotifyChanged();
        RefreshRelativeTimes();

        if (_pendingLoadMore)
        {
            _pendingLoadMore = false;
            if (_hasMore)
            {
                _ = LoadMoreAsync(allowRetryFailedCursor: false);
            }
        }
    }

    private static bool IsStrictlyOlder(PasteCardViewModel lhs, PasteCardViewModel rhs) =>
        lhs.CreatedAtMs != rhs.CreatedAtMs
            ? lhs.CreatedAtMs < rhs.CreatedAtMs
            : lhs.Id < rhs.Id;

    private void ApplyLoadedPage(
        ulong epoch,
        ulong generation,
        CancellationTokenSource cts,
        HistorySnapshot page)
    {
        if (epoch != _subscriptionEpoch
            || generation != _currentGeneration
            || !ReferenceEquals(_loadMoreCts, cts)
            || _isRefreshingTail
            || _tailRefreshRetryRequest is not null)
        {
            if (epoch == _subscriptionEpoch && generation == _currentGeneration && _isRefreshingTail)
            {
                _pendingLoadMore = true;
            }
            return;
        }

        _isLoadingMore = false;
        _loadMoreCts = null;
        _failedLoadMoreCursor = null;

        var seenIds = new HashSet<long>(_items.Select(item => item.Id));
        foreach (var item in page.Items)
        {
            if (seenIds.Add(item.Id))
            {
                _extraPagesItems.Add(item);
                _items.Add(item);
            }
        }

        _nextCursor = page.NextCursor;
        _hasMore = page.HasMore && page.NextCursor is not null;
        ReconcileSelection();
        NotifyChanged();
        RefreshRelativeTimes();
    }

    private void ApplyLoadMoreError(
        ulong epoch,
        ulong generation,
        CancellationTokenSource cts,
        HistoryCursor cursor,
        string message)
    {
        if (epoch != _subscriptionEpoch || generation != _currentGeneration || !ReferenceEquals(_loadMoreCts, cts))
        {
            return;
        }

        _isLoadingMore = false;
        _loadMoreCts = null;
        _failedLoadMoreCursor = cursor;
        _lastError = message;
        NotifyChanged();
    }

    private void ReconcileSelection(bool resetToFirst = false, int? previousPrimaryIndex = null)
    {
        if (_items.Count == 0)
        {
            _selectedPasteIds.Clear();
            _lastInteractedPasteId = null;
            return;
        }

        if (resetToFirst)
        {
            var firstId = _items[0].Id;
            _selectedPasteIds = [firstId];
            _lastInteractedPasteId = firstId;
            return;
        }

        var validIds = new HashSet<long>(_items.Select(item => item.Id));
        var preserved = new List<long>(_selectedPasteIds.Count);
        var seen = new HashSet<long>();
        foreach (var id in _selectedPasteIds)
        {
            if (validIds.Contains(id) && seen.Add(id))
            {
                preserved.Add(id);
            }
        }

        if (preserved.Count == 0)
        {
            var fallbackIndex = previousPrimaryIndex is int prevIdx
                ? Math.Clamp(prevIdx, 0, _items.Count - 1)
                : 0;
            preserved.Add(_items[fallbackIndex].Id);
        }

        _selectedPasteIds = preserved;
        if (_lastInteractedPasteId is not long last || !seen.Contains(last))
        {
            _lastInteractedPasteId = preserved[0];
        }
    }

    private void CancelLoadMore()
    {
        if (_loadMoreCts is not null)
        {
            _loadMoreCts.Cancel();
            _loadMoreCts.Dispose();
            _loadMoreCts = null;
        }
        _isLoadingMore = false;
    }

    private void CancelTailRefresh()
    {
        if (_tailRefreshCts is not null)
        {
            _tailRefreshCts.Cancel();
            _tailRefreshCts.Dispose();
            _tailRefreshCts = null;
        }
        _isRefreshingTail = false;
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
    }
}
