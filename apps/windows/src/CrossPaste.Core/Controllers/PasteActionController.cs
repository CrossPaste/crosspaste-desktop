using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Shared serial queue for UI-initiated clipboard writes (<c>PasteSelected</c>, <c>CopyPaste</c>,
/// <c>CutPaste</c>, and global shortcut paste) so a newly triggered copy/cut/paste always executes
/// strictly after any already-running FFI write from a cancelled sequential paste batch.
/// Mirrors macOS <c>ClipboardWriteQueue</c>.
/// </summary>
public sealed class SerialClipboardWriteQueue
{
    public static SerialClipboardWriteQueue Shared { get; } = new();

    private readonly SemaphoreSlim _gate = new(1, 1);

    public async Task<T> RunAsync<T>(Func<T> work, CancellationToken cancellationToken = default)
    {
        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            cancellationToken.ThrowIfCancellationRequested();
            return await Task.Run(work, CancellationToken.None).ConfigureAwait(false);
        }
        finally
        {
            _gate.Release();
        }
    }
}

public interface IPasteKeystrokeDispatcher
{
    /// <summary>
    /// Attempts to inject the full Ctrl+V keystroke sequence into the active foreground window.
    /// Returns <c>true</c> only if the OS accepted all keystroke events.
    /// </summary>
    bool SendCtrlV();

    /// <summary>
    /// Attempts to inject the configured system paste shortcut chord into the active foreground window.
    /// </summary>
    bool SendPasteShortcut(WindowsPasteKeySpec spec) => SendCtrlV();
}

public abstract record PasteDispatchResult
{
    public sealed record PastedAutomatically(long PasteId) : PasteDispatchResult;
    public sealed record CopiedManualPasteRequired(long PasteId) : PasteDispatchResult;
    public sealed record Failed(string Message) : PasteDispatchResult;
}

public abstract record ShortcutPasteDispatchResult
{
    public sealed record NoItemAvailable : ShortcutPasteDispatchResult;
    public sealed record PastedAutomatically : ShortcutPasteDispatchResult;
    public sealed record CopiedManualPasteRequired : ShortcutPasteDispatchResult;
    public sealed record Failed(string Message) : ShortcutPasteDispatchResult;
}

/// <summary>
/// Coordinates writing one or more selected pastes via <see cref="ICrossPasteHost.PasteSelected"/>,
/// hiding the floating panel, restoring focus to the previously foreground window, verifying that
/// the target window is active before posting the paste shortcut, pasting remaining multi-selected
/// items sequentially at <c>1000 ms</c> intervals (matching Kotlin <c>hideSearchWindowAndPaste</c>
/// and macOS <c>PasteActionController</c>), and degrading cleanly when automatic paste or clipboard
/// writeback is unavailable.
/// </summary>
public sealed class PasteActionController
{
    private readonly IUiDispatcher _dispatcher;
    private readonly IPasteKeystrokeDispatcher _keystrokeDispatcher;
    private readonly SerialClipboardWriteQueue _writeQueue;
    private readonly TimeSpan _focusRestoreDelay;
    private readonly TimeSpan _focusPollInterval;
    private readonly TimeSpan _focusRestoreTimeout;
    private readonly TimeSpan _sequentialPasteInterval;

    private readonly object _stateGate = new();
    private long _activeToken;
    private bool _isInFlight;
    private CancellationTokenSource? _activeCts;

    public PasteActionController(
        IUiDispatcher dispatcher,
        IPasteKeystrokeDispatcher keystrokeDispatcher,
        TimeSpan? focusRestoreDelay = null,
        TimeSpan? focusPollInterval = null,
        TimeSpan? focusRestoreTimeout = null,
        TimeSpan? sequentialPasteInterval = null,
        SerialClipboardWriteQueue? writeQueue = null)
    {
        _dispatcher = dispatcher;
        _keystrokeDispatcher = keystrokeDispatcher;
        _writeQueue = writeQueue ?? SerialClipboardWriteQueue.Shared;
        _focusRestoreDelay = focusRestoreDelay ?? TimeSpan.FromMilliseconds(40);
        _focusPollInterval = focusPollInterval ?? TimeSpan.FromMilliseconds(15);
        _focusRestoreTimeout = focusRestoreTimeout ?? TimeSpan.FromMilliseconds(250);
        _sequentialPasteInterval = sequentialPasteInterval ?? TimeSpan.FromMilliseconds(1000);
    }

    public bool IsPasteInFlight
    {
        get
        {
            lock (_stateGate)
            {
                return _isInFlight;
            }
        }
    }

    /// <summary>
    /// Cancels any in-flight sequential paste batch (for example when the user reopens the Search
    /// Window to start a new selection/paste) so remaining queued items stop immediately.
    /// </summary>
    public void CancelPendingSequence()
    {
        CancellationTokenSource? toCancel;
        lock (_stateGate)
        {
            _activeToken++;
            _isInFlight = false;
            toCancel = _activeCts;
            _activeCts = null;
        }

        if (toCancel is not null)
        {
            try
            {
                toCancel.Cancel();
            }
            catch
            {
                // Ignore cancellation exceptions.
            }
            finally
            {
                toCancel.Dispose();
            }
        }
    }

    public bool PerformPaste(
        long pasteId,
        PasteWriteMode mode,
        ICrossPasteHost host,
        Action onBeforeFocusRestore,
        Func<bool> restoreFocus,
        Func<bool> isTargetForeground,
        Action<PasteDispatchResult> onComplete,
        WindowsPasteKeySpec? pasteSpec = null,
        Action? onBeforeSendKeystroke = null,
        bool updateCreateTime = true,
        Func<bool>? areShortcutModifiersDown = null,
        TimeSpan? modifierReleaseTimeout = null,
        TimeSpan? modifierPollInterval = null,
        TimeSpan? releaseSettleDelay = null)
    {
        return PerformSequentialPaste(
            [pasteId],
            mode,
            host,
            onBeforeFocusRestore,
            restoreFocus,
            isTargetForeground,
            onComplete,
            pasteSpec,
            onBeforeSendKeystroke,
            updateCreateTime,
            areShortcutModifiersDown,
            modifierReleaseTimeout,
            modifierPollInterval,
            releaseSettleDelay);
    }

    /// <summary>
    /// Pastes one or more selected items in order into the previously active application:
    /// writes item 0 (with <c>updateCreateTime = true</c> by default for Search Window parity),
    /// hides the search window and activates the previous app, waits for any held shortcut
    /// modifiers (such as <c>Ctrl</c> during <c>Ctrl+1..9</c>) to release, pastes item 0,
    /// and then pastes each remaining item after <c>sequentialPasteInterval</c> (1000 ms).
    /// </summary>
    public bool PerformSequentialPaste(
        IReadOnlyList<long> pasteIds,
        PasteWriteMode mode,
        ICrossPasteHost host,
        Action onBeforeFocusRestore,
        Func<bool> restoreFocus,
        Func<bool> isTargetForeground,
        Action<PasteDispatchResult> onComplete,
        WindowsPasteKeySpec? pasteSpec = null,
        Action? onBeforeSendKeystroke = null,
        bool updateCreateTime = true,
        Func<bool>? areShortcutModifiersDown = null,
        TimeSpan? modifierReleaseTimeout = null,
        TimeSpan? modifierPollInterval = null,
        TimeSpan? releaseSettleDelay = null)
    {
        if (pasteIds is null || pasteIds.Count == 0)
        {
            return false;
        }

        long token;
        CancellationTokenSource cts;
        lock (_stateGate)
        {
            if (_isInFlight)
            {
                return false;
            }
            _isInFlight = true;
            token = ++_activeToken;
            cts = new CancellationTokenSource();
            _activeCts = cts;
        }

        var orderedIds = pasteIds.ToArray();
        var firstId = orderedIds[0];
        var effectiveSpec = pasteSpec ?? WindowsPasteKeySpec.DefaultCtrlV;
        var modTimeout = modifierReleaseTimeout ?? TimeSpan.FromMilliseconds(500);
        var modPoll = modifierPollInterval ?? TimeSpan.FromMilliseconds(15);
        var modSettle = releaseSettleDelay ?? TimeSpan.FromMilliseconds(40);
        var ct = cts.Token;

        _ = Task.Run(async () =>
        {
            try
            {
                var firstOutcome = await _writeQueue
                    .RunAsync(() => host.CopyPaste(firstId, mode, updateCreateTime), ct)
                    .ConfigureAwait(false);
                if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                {
                    return;
                }

                if (!firstOutcome.WrittenToClipboard)
                {
                    Complete(token, cts, onComplete, new PasteDispatchResult.Failed("Failed to write item to clipboard."));
                    return;
                }

                var restoreTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                if (!_dispatcher.TryEnqueue(() =>
                {
                    if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                    {
                        restoreTcs.TrySetResult(false);
                        return;
                    }
                    try
                    {
                        onBeforeFocusRestore();
                        var restored = restoreFocus();
                        restoreTcs.TrySetResult(restored);
                    }
                    catch
                    {
                        restoreTcs.TrySetResult(false);
                    }
                }))
                {
                    Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(firstId));
                    return;
                }

                var activationRequested = await restoreTcs.Task.ConfigureAwait(false);
                if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                {
                    return;
                }

                if (!firstOutcome.ReadyToPaste || !activationRequested)
                {
                    Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(firstId));
                    return;
                }

                var focused = await WaitForTargetFocusAsync(isTargetForeground, ct).ConfigureAwait(false);
                if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                {
                    return;
                }
                if (!focused)
                {
                    Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(firstId));
                    return;
                }

                if (_focusRestoreDelay > TimeSpan.Zero)
                {
                    await Task.Delay(_focusRestoreDelay, ct).ConfigureAwait(false);
                }
                if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                {
                    return;
                }

                if (areShortcutModifiersDown is not null && areShortcutModifiersDown())
                {
                    var released = await WaitUntilModifiersReleasedAsync(
                        areShortcutModifiersDown,
                        modTimeout,
                        modPoll,
                        modSettle,
                        ct).ConfigureAwait(false);
                    if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                    {
                        return;
                    }
                    if (!released)
                    {
                        Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(firstId));
                        return;
                    }
                }

                if (!isTargetForeground())
                {
                    Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(firstId));
                    return;
                }

                onBeforeSendKeystroke?.Invoke();
                if (!_keystrokeDispatcher.SendPasteShortcut(effectiveSpec))
                {
                    ShellLogger.Warn("PasteActionController", $"SendPasteShortcut failed for paste {firstId}; falling back to manual paste");
                    Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(firstId));
                    return;
                }

                var lastPastedId = firstId;

                for (var i = 1; i < orderedIds.Length; i++)
                {
                    var nextId = orderedIds[i];
                    if (_sequentialPasteInterval > TimeSpan.Zero)
                    {
                        await Task.Delay(_sequentialPasteInterval, ct).ConfigureAwait(false);
                    }
                    if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                    {
                        return;
                    }

                    if (!isTargetForeground())
                    {
                        Complete(token, cts, onComplete, new PasteDispatchResult.PastedAutomatically(lastPastedId));
                        return;
                    }

                    var nextOutcome = await _writeQueue
                        .RunAsync(() => host.CopyPaste(nextId, mode, updateCreateTime), ct)
                        .ConfigureAwait(false);
                    if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                    {
                        return;
                    }

                    if (!nextOutcome.WrittenToClipboard)
                    {
                        Complete(token, cts, onComplete, new PasteDispatchResult.Failed("Failed to write item to clipboard."));
                        return;
                    }

                    if (!nextOutcome.ReadyToPaste)
                    {
                        Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(nextId));
                        return;
                    }

                    if (!isTargetForeground())
                    {
                        Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(nextId));
                        return;
                    }

                    onBeforeSendKeystroke?.Invoke();
                    if (!_keystrokeDispatcher.SendPasteShortcut(effectiveSpec))
                    {
                        Complete(token, cts, onComplete, new PasteDispatchResult.CopiedManualPasteRequired(nextId));
                        return;
                    }

                    lastPastedId = nextId;
                }

                Complete(token, cts, onComplete, new PasteDispatchResult.PastedAutomatically(lastPastedId));
            }
            catch (OperationCanceledException)
            {
                // Cancelled explicitly (e.g., panel reopened); do not emit a stale completion.
            }
            catch (CrossPasteException error)
            {
                var detail = FfiErrorFormatter.Describe(error);
                ShellLogger.Warn("PasteActionController", $"Sequential paste failed: {detail}");
                Complete(token, cts, onComplete, new PasteDispatchResult.Failed(detail));
            }
            catch (Exception ex)
            {
                ShellLogger.Warn("PasteActionController", $"Sequential paste threw exception: {ex.Message}");
                Complete(token, cts, onComplete, new PasteDispatchResult.Failed(ex.Message));
            }
        });

        return true;
    }

    /// <summary>
    /// Executes one of the 4 global shortcut paste actions (<see cref="ShortcutPasteKind"/>),
    /// matching Kotlin <c>DesktopShortKeysAction.kt</c>: writes the resolved item to the clipboard,
    /// waits for held shortcut modifiers to release so they do not merge into the synthetic paste
    /// chord, verifies the original foreground window is still active, temporarily suppresses hotkey
    /// re-entry, and injects the configured paste shortcut.
    /// Falls back to <see cref="ShortcutPasteDispatchResult.CopiedManualPasteRequired"/> when
    /// modifiers remain held after timeout, focus changed, or <c>SendInput</c> fails.
    /// </summary>
    public bool PerformGlobalShortcutPaste(
        ShortcutPasteKind kind,
        ICrossPasteHost host,
        WindowsPasteKeySpec pasteSpec,
        Func<bool> areShortcutModifiersDown,
        Action? onBeforeSendKeystroke,
        Action<ShortcutPasteDispatchResult> onComplete,
        Func<bool>? isTargetForeground = null,
        TimeSpan? modifierReleaseTimeout = null,
        TimeSpan? modifierPollInterval = null,
        TimeSpan? releaseSettleDelay = null)
    {
        long token;
        CancellationTokenSource cts;
        lock (_stateGate)
        {
            if (_isInFlight)
            {
                return false;
            }
            _isInFlight = true;
            token = ++_activeToken;
            cts = new CancellationTokenSource();
            _activeCts = cts;
        }

        var timeout = modifierReleaseTimeout ?? TimeSpan.FromMilliseconds(800);
        var poll = modifierPollInterval ?? TimeSpan.FromMilliseconds(15);
        var settle = releaseSettleDelay ?? TimeSpan.FromMilliseconds(40);
        var ct = cts.Token;

        _ = Task.Run(async () =>
        {
            try
            {
                var outcome = await _writeQueue
                    .RunAsync(() => host.PrepareShortcutPaste(kind), ct)
                    .ConfigureAwait(false);
                if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                {
                    return;
                }

                if (outcome is null)
                {
                    CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.NoItemAvailable());
                    return;
                }

                if (!outcome.WrittenToClipboard)
                {
                    CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.Failed("Failed to write item to clipboard."));
                    return;
                }

                if (!outcome.ReadyToPaste)
                {
                    CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                var modifiersReleased = await WaitUntilModifiersReleasedAsync(
                    areShortcutModifiersDown,
                    timeout,
                    poll,
                    settle,
                    ct).ConfigureAwait(false);
                if (!IsCurrentToken(token) || ct.IsCancellationRequested)
                {
                    return;
                }
                if (!modifiersReleased)
                {
                    CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                if (isTargetForeground is not null && !isTargetForeground())
                {
                    CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                onBeforeSendKeystroke?.Invoke();
                if (!_keystrokeDispatcher.SendPasteShortcut(pasteSpec))
                {
                    CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.CopiedManualPasteRequired());
                    return;
                }

                CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.PastedAutomatically());
            }
            catch (OperationCanceledException)
            {
                // Cancelled explicitly.
            }
            catch (CrossPasteException error)
            {
                CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.Failed(FfiErrorFormatter.Describe(error)));
            }
            catch (Exception ex)
            {
                CompleteShortcut(token, cts, onComplete, new ShortcutPasteDispatchResult.Failed(ex.Message));
            }
        });

        return true;
    }

    private bool IsCurrentToken(long token)
    {
        lock (_stateGate)
        {
            return _activeToken == token;
        }
    }

    private static async Task<bool> WaitUntilModifiersReleasedAsync(
        Func<bool> areShortcutModifiersDown,
        TimeSpan timeout,
        TimeSpan pollInterval,
        TimeSpan releaseSettleDelay,
        CancellationToken ct)
    {
        if (areShortcutModifiersDown())
        {
            var elapsed = System.Diagnostics.Stopwatch.StartNew();
            while (elapsed.Elapsed < timeout && areShortcutModifiersDown())
            {
                await Task.Delay(pollInterval, ct).ConfigureAwait(false);
            }

            if (areShortcutModifiersDown())
            {
                return false;
            }
        }

        if (releaseSettleDelay > TimeSpan.Zero)
        {
            await Task.Delay(releaseSettleDelay, ct).ConfigureAwait(false);
        }

        return !areShortcutModifiersDown();
    }

    private async Task<bool> WaitForTargetFocusAsync(Func<bool> isTargetForeground, CancellationToken ct)
    {
        if (isTargetForeground())
        {
            return true;
        }

        var elapsed = System.Diagnostics.Stopwatch.StartNew();
        while (elapsed.Elapsed < _focusRestoreTimeout)
        {
            await Task.Delay(_focusPollInterval, ct).ConfigureAwait(false);
            if (isTargetForeground())
            {
                return true;
            }
        }

        return isTargetForeground();
    }

    private void Complete(
        long token,
        CancellationTokenSource cts,
        Action<PasteDispatchResult> onComplete,
        PasteDispatchResult result)
    {
        bool shouldEmit;
        lock (_stateGate)
        {
            shouldEmit = _activeToken == token;
            if (shouldEmit)
            {
                _isInFlight = false;
                if (ReferenceEquals(_activeCts, cts))
                {
                    _activeCts = null;
                }
            }
        }

        if (shouldEmit)
        {
            cts.Dispose();
            _dispatcher.TryEnqueue(() => onComplete(result));
        }
    }

    private void CompleteShortcut(
        long token,
        CancellationTokenSource cts,
        Action<ShortcutPasteDispatchResult> onComplete,
        ShortcutPasteDispatchResult result)
    {
        bool shouldEmit;
        lock (_stateGate)
        {
            shouldEmit = _activeToken == token;
            if (shouldEmit)
            {
                _isInFlight = false;
                if (ReferenceEquals(_activeCts, cts))
                {
                    _activeCts = null;
                }
            }
        }

        if (shouldEmit)
        {
            cts.Dispose();
            _dispatcher.TryEnqueue(() => onComplete(result));
        }
    }
}
