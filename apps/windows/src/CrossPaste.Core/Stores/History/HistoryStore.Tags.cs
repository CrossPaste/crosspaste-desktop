using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct DraftNewTag(string Name, long Color, long SortOrder);

public sealed partial class HistoryStore
{
    private sealed class RefCountedGate
    {
        public SemaphoreSlim Semaphore { get; } = new(1, 1);
        public int RefCount;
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

    public Task<bool> CommitDraftNewTagAsync(string name)
    {
        var draft = _draftNewTag;
        var trimmed = (name ?? string.Empty).Trim();
        DraftNewTag = null;

        if (draft is null || string.IsNullOrEmpty(trimmed))
        {
            return Task.FromResult(false);
        }

        var color = draft.Value.Color;
        return RunTagMutationAsync(host => host.CreateTag(trimmed, color));
    }

    public Task<bool> RenameTagAsync(long tagId, string newName)
    {
        var trimmed = (newName ?? string.Empty).Trim();
        EditingTagId = null;

        if (string.IsNullOrEmpty(trimmed))
        {
            return Task.FromResult(false);
        }

        return RunTagMutationAsync(host => host.RenameTag(tagId, trimmed));
    }

    public Task UpdateTagColorAsync(long tagId, long colorArgb) =>
        RunTagMutationAsync(host => host.UpdateTagColor(tagId, colorArgb));

    public Task DeleteTagAsync(long tagId) =>
        RunTagMutationAsync(
            host => host.DeleteTag(tagId),
            onSuccessBeforeRefresh: () =>
            {
                if (_selectedTagId == tagId)
                {
                    _selectedTagId = null;
                    SubmitCurrentQuery();
                }
            });

    private async Task<bool> RunTagMutationAsync(
        Action<ICrossPasteHost> mutation,
        Action? onSuccessBeforeRefresh = null)
    {
        var host = _host;
        if (host is null)
        {
            return false;
        }

        try
        {
            await Task.Run(() => mutation(host));
            onSuccessBeforeRefresh?.Invoke();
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

        var epoch = _subscriptionEpoch;
        long version;
        lock (_pasteTagGatesLock)
        {
            version = _pasteTagVersions.GetValueOrDefault(pasteId);
        }

        try
        {
            var tagIds = await Task.Run(() => host.GetPasteTags(pasteId));
            var set = new HashSet<long>(tagIds);
            long currentVersion;
            lock (_pasteTagGatesLock)
            {
                currentVersion = _pasteTagVersions.GetValueOrDefault(pasteId);
            }
            if (epoch != _subscriptionEpoch || currentVersion != version)
            {
                return _pasteTagsByPasteId.TryGetValue(pasteId, out var current)
                    ? current
                    : set;
            }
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
        RefCountedGate entry;
        lock (_pasteTagGatesLock)
        {
            if (!_pasteTagToggleGates.TryGetValue(pasteId, out entry!))
            {
                entry = new RefCountedGate();
                _pasteTagToggleGates[pasteId] = entry;
            }
            entry.RefCount++;
        }

        await entry.Semaphore.WaitAsync();
        try
        {
            var host = _host;
            if (host is null)
            {
                return null;
            }

            var epoch = _subscriptionEpoch;
            lock (_pasteTagGatesLock)
            {
                _pasteTagVersions[pasteId] = _pasteTagVersions.GetValueOrDefault(pasteId) + 1;
            }
            var updated = await Task.Run(() => host.TogglePasteTag(pasteId, tagId));
            if (epoch != _subscriptionEpoch)
            {
                return null;
            }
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
            entry.Semaphore.Release();
            var shouldDispose = false;
            lock (_pasteTagGatesLock)
            {
                entry.RefCount--;
                if (entry.RefCount == 0
                    && _pasteTagToggleGates.TryGetValue(pasteId, out var current)
                    && ReferenceEquals(current, entry))
                {
                    _pasteTagToggleGates.Remove(pasteId);
                    shouldDispose = true;
                }
            }
            if (shouldDispose)
            {
                entry.Semaphore.Dispose();
            }
        }
    }
}
