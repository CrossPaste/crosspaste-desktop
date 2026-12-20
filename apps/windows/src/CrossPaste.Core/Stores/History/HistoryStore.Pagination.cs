using CrossPaste.FFI;

namespace CrossPaste.Core;

public sealed partial class HistoryStore
{
    private sealed record TailRefreshRequest(
        List<PasteCardViewModel> FirstPageItems,
        HistoryTailRefreshSpec Spec,
        string SearchText,
        PasteKind? SelectedKind,
        long? SelectedTagId,
        ulong SubscriptionEpoch);

    public Task LoadMoreAsync(bool allowRetryFailedCursor = true)
    {
        var host = _host;
        if (host is null)
        {
            return Task.CompletedTask;
        }

        var result = _windowReducer.BeginLoadMore(
            isSubscribed: true,
            allowRetryFailedCursor: allowRetryFailedCursor);
        SyncReducerState(result.State);

        switch (result.Decision)
        {
            case HistoryLoadMoreDecision.Noop:
            case HistoryLoadMoreDecision.DeferredUntilTailRefresh:
                return Task.CompletedTask;

            case HistoryLoadMoreDecision.RetryTailRefresh retry:
                if (_tailRefreshRetryContext is TailRefreshRequest retryContext
                    && Equals(retryContext.Spec, retry.Spec))
                {
                    _tailRefreshRetryContext = null;
                    _lastError = null;
                    StartTailRefresh(retryContext, host);
                    NotifyChanged();
                }
                return Task.CompletedTask;

            case HistoryLoadMoreDecision.FetchPage fetch:
            {
                var epoch = _subscriptionEpoch;
                var generation = fetch.Generation;
                var cursor = fetch.Cursor;
                var search = _searchText;
                var kind = _selectedKind;
                var tagId = _selectedTagId;

                CancelLoadMoreCts();
                var cts = new CancellationTokenSource();
                _loadMoreCts = cts;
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

            default:
                return Task.CompletedTask;
        }
    }

    private void ApplyLiveSnapshot(ulong epoch, HistorySnapshot snapshot)
    {
        if (epoch != _subscriptionEpoch)
        {
            return;
        }

        var effect = _windowReducer.ApplySnapshot(
            queryGeneration: snapshot.QueryGeneration,
            revision: snapshot.Revision,
            headItems: ToItemKeys(snapshot.Items),
            nextCursor: snapshot.NextCursor,
            hasMore: snapshot.HasMore,
            hasHost: _host is not null,
            resetSelectionOnGenerationChange: true);

        if (!effect.Applied)
        {
            return;
        }

        _lastError = null;
        _tailRefreshRetryContext = null;

        if (effect.CancelLoadMore)
        {
            CancelLoadMoreCts();
        }
        if (effect.CancelTailRefresh)
        {
            CancelTailRefreshCts();
        }

        var firstPage = snapshot.Items.ToList();
        if (effect.SurvivingExistingTailIndices.Length == 0)
        {
            _items = firstPage;
        }
        else
        {
            var combined = new List<PasteCardViewModel>(firstPage.Count + effect.SurvivingExistingTailIndices.Length);
            combined.AddRange(firstPage);
            foreach (var index in effect.SurvivingExistingTailIndices)
            {
                combined.Add(_items[(int)index]);
            }
            _items = combined;
        }

        SyncReducerState(effect.State);

        if (effect.StartTailRefresh is HistoryTailRefreshSpec spec && _host is ICrossPasteHost activeHost)
        {
            var refreshRequest = new TailRefreshRequest(
                FirstPageItems: firstPage,
                Spec: spec,
                SearchText: _searchText,
                SelectedKind: _selectedKind,
                SelectedTagId: _selectedTagId,
                SubscriptionEpoch: _subscriptionEpoch);
            StartTailRefresh(refreshRequest, activeHost);
        }

        NotifyChanged();
        RefreshRelativeTimes();

        if (effect.ShouldTriggerLoadMore)
        {
            _ = LoadMoreAsync(allowRetryFailedCursor: false);
        }
    }

    private void StartTailRefresh(TailRefreshRequest request, ICrossPasteHost host)
    {
        CancelTailRefreshCts();
        var cts = new CancellationTokenSource();
        var token = cts.Token;
        _tailRefreshCts = cts;
        _tailRefreshRetryContext = null;

        _ = Task.Run(() =>
        {
            var targetExtraCount = (int)request.Spec.TargetExtraCount;
            var collected = new List<PasteCardViewModel>(targetExtraCount);
            HistoryCursor? cursor = request.Spec.InitialCursor;
            var more = true;
            var succeeded = true;
            string? errorMessage = null;

            while (collected.Count < targetExtraCount && cursor is not null)
            {
                if (token.IsCancellationRequested)
                {
                    return;
                }

                var remaining = targetExtraCount - collected.Count;
                var limit = Math.Max(1u, Math.Min(_pageLimit, (uint)remaining));
                var query = BuildQuery(
                    request.Spec.Generation,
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
            || _subscriptionEpoch != request.SubscriptionEpoch)
        {
            return;
        }

        var effect = _windowReducer.ApplyTailRefreshResult(
            request: request.Spec,
            succeeded: succeeded,
            firstPageItems: ToItemKeys(request.FirstPageItems),
            collectedItems: ToItemKeys(collected),
            nextCursor: cursor,
            hasMore: more);

        if (!effect.Applied)
        {
            return;
        }

        _tailRefreshCts = null;
        cts.Dispose();
        SyncReducerState(effect.State);

        if (!effect.Succeeded)
        {
            _tailRefreshRetryContext = request;
            _lastError = string.IsNullOrWhiteSpace(errorMessage)
                ? "Failed to refresh clipboard history."
                : errorMessage;
            NotifyChanged();
            return;
        }

        _tailRefreshRetryContext = null;
        _lastError = null;

        var combined = new List<PasteCardViewModel>(
            request.FirstPageItems.Count + effect.DedupedCollectedIndices.Length);
        combined.AddRange(request.FirstPageItems);
        foreach (var index in effect.DedupedCollectedIndices)
        {
            combined.Add(collected[(int)index]);
        }
        _items = combined;

        NotifyChanged();
        RefreshRelativeTimes();

        if (effect.ShouldTriggerLoadMore)
        {
            _ = LoadMoreAsync(allowRetryFailedCursor: false);
        }
    }

    private void ApplyLoadedPage(
        ulong epoch,
        ulong generation,
        CancellationTokenSource cts,
        HistorySnapshot page)
    {
        if (epoch != _subscriptionEpoch || !ReferenceEquals(_loadMoreCts, cts))
        {
            return;
        }

        var effect = _windowReducer.ApplyNextPage(
            pageGeneration: page.QueryGeneration,
            expectedGeneration: generation,
            expectedRevision: null,
            expectedCursor: null,
            pageItems: ToItemKeys(page.Items),
            nextCursor: page.NextCursor,
            hasMore: page.HasMore);
        SyncReducerState(effect.State);

        if (!effect.Applied)
        {
            return;
        }

        _loadMoreCts = null;
        foreach (var index in effect.AppendedPageIndices)
        {
            _items.Add(page.Items[(int)index]);
        }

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
        if (epoch != _subscriptionEpoch || !ReferenceEquals(_loadMoreCts, cts))
        {
            return;
        }

        var beforeGeneration = _currentGeneration;
        var state = _windowReducer.ApplyLoadMoreError(
            expectedGeneration: generation,
            expectedRevision: null,
            failedCursor: cursor);
        SyncReducerState(state);

        if (generation != beforeGeneration)
        {
            return;
        }

        _loadMoreCts = null;
        _lastError = message;
        NotifyChanged();
    }

    private static HistoryItemKey[] ToItemKeys(IReadOnlyList<PasteCardViewModel> items)
    {
        var keys = new HistoryItemKey[items.Count];
        for (var i = 0; i < items.Count; i++)
        {
            keys[i] = new HistoryItemKey(items[i].Id, items[i].CreatedAtMs);
        }
        return keys;
    }

    private void CancelLoadMoreCts()
    {
        if (_loadMoreCts is not null)
        {
            _loadMoreCts.Cancel();
            _loadMoreCts.Dispose();
            _loadMoreCts = null;
        }
    }

    private void CancelTailRefreshCts()
    {
        if (_tailRefreshCts is not null)
        {
            _tailRefreshCts.Cancel();
            _tailRefreshCts.Dispose();
            _tailRefreshCts = null;
        }
    }
}
