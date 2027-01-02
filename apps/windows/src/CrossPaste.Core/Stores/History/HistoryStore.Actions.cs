using CrossPaste.FFI;

namespace CrossPaste.Core;

public sealed partial class HistoryStore
{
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

    public async Task<bool> DownloadCloudOriginalImageAsync(long pasteId)
    {
        var host = _host;
        if (host is null || !_downloadingOriginalPasteIds.Add(pasteId))
        {
            return false;
        }

        var epoch = _subscriptionEpoch;
        SyncProgressChanged?.Invoke();

        bool loaded;
        try
        {
            loaded = await Task.Run(() => host.EnsureCloudOriginalImageLoaded(pasteId));
        }
        catch
        {
            loaded = false;
        }

        var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!_dispatcher.TryEnqueue(() =>
        {
            if (epoch == _subscriptionEpoch && _downloadingOriginalPasteIds.Remove(pasteId))
            {
                SyncProgressChanged?.Invoke();
            }
            completion.TrySetResult(loaded);
        }))
        {
            completion.TrySetResult(loaded);
        }

        return await completion.Task;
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
        catch (Exception)
        {
            // Host shutdown/disposal or transient runtime failure: fall back cleanly to null,
            // matching LoadConnectedDevicesAsync and LoadPasteTagsAsync.
            return null;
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
}
