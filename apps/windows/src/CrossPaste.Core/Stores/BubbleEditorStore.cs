using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Platform-independent state coordinator for the Bubble Editor (<c>CrossPaste Editor</c>).
///
/// Serializes all <see cref="ICrossPasteHost.LoadPasteForEdit"/> and save calls in strict
/// submission (FIFO) order so reopening the same paste immediately after initiating a save always
/// reads the committed content hash, and guards all UI callbacks with a monotonic generation
/// counter so stale completions can never close or overwrite a newer session.
/// </summary>
public sealed class BubbleEditorStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly object _ioQueueLock = new();
    private Task _ioTail = Task.CompletedTask;

    private ICrossPasteHost? _activeHost;
    private long _generation;
    private bool _disposed;

    public BubbleEditorStore(IUiDispatcher dispatcher)
    {
        _dispatcher = dispatcher;
    }

    public bool IsAttached => _activeHost is not null;
    public bool IsOpen { get; private set; }
    public long PasteId { get; private set; }
    public bool IsLoading { get; private set; }
    public bool IsSaving { get; private set; }
    public PasteEditSession? Session { get; private set; }
    public string? LoadError { get; private set; }
    public double TailCenterFraction { get; set; } = 0.5;

    public event Action? StateChanged;
    public event Action<bool>? EditOutcomeReported;

    public void Attach(ICrossPasteHost host)
    {
        if (_disposed)
        {
            return;
        }

        _activeHost = host;
    }

    public void Detach()
    {
        _activeHost = null;
        Close();
    }

    public void Open(long pasteId)
    {
        if (_disposed || _activeHost is not ICrossPasteHost host)
        {
            return;
        }

        Open(pasteId, host);
    }

    public void Open(long pasteId, ICrossPasteHost host)
    {
        if (_disposed)
        {
            return;
        }

        _activeHost = host;
        var generation = Interlocked.Increment(ref _generation);

        IsOpen = true;
        PasteId = pasteId;
        IsLoading = true;
        IsSaving = false;
        Session = null;
        LoadError = null;
        StateChanged?.Invoke();

        EnqueueIo(() =>
        {
            PasteEditSession? loaded = null;
            string? error = null;

            try
            {
                loaded = host.LoadPasteForEdit(pasteId);
            }
            catch (CrossPasteException ex)
            {
                error = FfiErrorFormatter.Describe(ex);
            }
            catch (Exception ex)
            {
                error = ex.Message;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (_disposed || Volatile.Read(ref _generation) != generation || !IsOpen)
                {
                    return;
                }

                IsLoading = false;
                Session = loaded;
                LoadError = error;
                StateChanged?.Invoke();
            });
        });
    }

    public void Close()
    {
        Interlocked.Increment(ref _generation);
        var hadState = IsOpen || IsLoading || IsSaving || Session is not null || LoadError is not null;

        IsOpen = false;
        PasteId = 0;
        IsLoading = false;
        IsSaving = false;
        Session = null;
        LoadError = null;

        if (hadState)
        {
            StateChanged?.Invoke();
        }
    }

    public void SaveText(
        long pasteId,
        string text,
        string originalContentHash,
        Action<bool> onComplete)
    {
        SaveCore(
            pasteId,
            onComplete,
            host => host.UpdatePasteTextContent(pasteId, text, originalContentHash));
    }

    public void SaveRichText(
        long pasteId,
        RichTextDocument document,
        string originalContentHash,
        Action<bool> onComplete)
    {
        SaveCore(
            pasteId,
            onComplete,
            host => host.UpdatePasteRichTextContent(pasteId, document, originalContentHash));
    }

    private void SaveCore(
        long pasteId,
        Action<bool> onComplete,
        Func<ICrossPasteHost, PasteEditOutcome> saveAction)
    {
        if (_disposed)
        {
            return;
        }

        var host = _activeHost;
        if (host is null)
        {
            EditOutcomeReported?.Invoke(false);
            onComplete(false);
            return;
        }

        var generation = Volatile.Read(ref _generation);
        IsSaving = true;
        StateChanged?.Invoke();

        EnqueueIo(() =>
        {
            var saved = false;
            try
            {
                var outcome = saveAction(host);
                saved = outcome is PasteEditOutcome.Updated;
            }
            catch
            {
                saved = false;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (_disposed
                    || Volatile.Read(ref _generation) != generation
                    || !IsOpen
                    || PasteId != pasteId)
                {
                    return;
                }

                IsSaving = false;
                StateChanged?.Invoke();
                EditOutcomeReported?.Invoke(saved);
                onComplete(saved);
            });
        });
    }

    private void EnqueueIo(Action work)
    {
        lock (_ioQueueLock)
        {
            if (_disposed)
            {
                return;
            }

            _ioTail = _ioTail.ContinueWith(
                static (_, state) => ((Action)state!)(),
                work,
                CancellationToken.None,
                TaskContinuationOptions.None,
                TaskScheduler.Default);
        }
    }

    public void Dispose()
    {
        lock (_ioQueueLock)
        {
            if (_disposed)
            {
                return;
            }

            _disposed = true;
        }

        Interlocked.Increment(ref _generation);
        _activeHost = null;
    }
}
