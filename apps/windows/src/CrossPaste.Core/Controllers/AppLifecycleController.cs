using CrossPaste.FFI;

namespace CrossPaste.Core;

public abstract record HostLifecycleState
{
    public sealed record Idle : HostLifecycleState;
    public sealed record Starting : HostLifecycleState;
    public sealed record Running(SyncStatus SyncStatus, string AppInstanceId) : HostLifecycleState;
    public sealed record AlreadyRunning(string? RunningPid) : HostLifecycleState;
    public sealed record Failed(string Message) : HostLifecycleState;
    public sealed record Stopped : HostLifecycleState;
}

/// <summary>
/// Manages <see cref="ICrossPasteHost"/> startup and shutdown off the UI thread so WinUI never
/// blocks during bootstrap, while ensuring <see cref="ShutdownSynchronously"/> drains cleanly on
/// exit so <c>app.lock</c> is always released.
/// </summary>
public sealed class AppLifecycleController : IDisposable
{
    private readonly Func<ICrossPasteHost> _hostFactory;
    private readonly IUiDispatcher _dispatcher;
    private readonly object _gate = new();

    private ICrossPasteHost? _host;
    private bool _didShutdown;
    private bool _isStarting;

    public AppLifecycleController(
        IUiDispatcher dispatcher,
        Func<ICrossPasteHost>? hostFactory = null)
    {
        _dispatcher = dispatcher;
        _hostFactory = hostFactory ?? FfiCrossPasteHost.Start;
    }

    public ICrossPasteHost? ActiveHost
    {
        get
        {
            lock (_gate)
            {
                return _host;
            }
        }
    }

    public void Start(Action<HostLifecycleState> onStateChanged)
    {
        lock (_gate)
        {
            if (_didShutdown || _isStarting || _host is not null)
            {
                return;
            }
            _isStarting = true;
        }

        _dispatcher.TryEnqueue(() => onStateChanged(new HostLifecycleState.Starting()));

        _ = Task.Run(() =>
        {
            try
            {
                var started = _hostFactory();
                var syncStatus = started.SyncStatus();
                var instanceId = started.AppInstanceId();

                bool shouldDiscard;
                lock (_gate)
                {
                    _isStarting = false;
                    if (_didShutdown)
                    {
                        shouldDiscard = true;
                    }
                    else
                    {
                        _host = started;
                        shouldDiscard = false;
                    }
                }

                if (shouldDiscard)
                {
                    try
                    {
                        started.Shutdown();
                    }
                    catch (Exception ex)
                    {
                        ShellLogger.Warn("AppLifecycleController", $"Discarded host shutdown failed: {ex.Message}");
                    }
                    finally
                    {
                        try
                        {
                            started.Dispose();
                        }
                        catch (Exception ex)
                        {
                            ShellLogger.Warn("AppLifecycleController", $"Discarded host dispose failed: {ex.Message}");
                        }
                    }
                    _dispatcher.TryEnqueue(() => onStateChanged(new HostLifecycleState.Stopped()));
                    return;
                }

                _dispatcher.TryEnqueue(() =>
                    onStateChanged(new HostLifecycleState.Running(syncStatus, instanceId)));
            }
            catch (CrossPasteException.AlreadyRunning alreadyRunning)
            {
                lock (_gate)
                {
                    _isStarting = false;
                }
                _dispatcher.TryEnqueue(() =>
                    onStateChanged(new HostLifecycleState.AlreadyRunning(alreadyRunning.runningPid)));
            }
            catch (CrossPasteException error)
            {
                lock (_gate)
                {
                    _isStarting = false;
                }
                var message = FfiErrorFormatter.Describe(error);
                ShellLogger.Error("AppLifecycleController", $"AppHost start failed: {message}");
                _dispatcher.TryEnqueue(() => onStateChanged(new HostLifecycleState.Failed(message)));
            }
            catch (Exception ex)
            {
                lock (_gate)
                {
                    _isStarting = false;
                }
                ShellLogger.Error("AppLifecycleController", $"Unexpected AppHost start error: {ex}");
                _dispatcher.TryEnqueue(() => onStateChanged(new HostLifecycleState.Failed(ex.Message)));
            }
        });
    }

    /// <summary>
    /// Resets a previously stopped host (for example, after a post-shutdown storage migration
    /// failure released <c>app.lock</c>) and boots a fresh <see cref="ICrossPasteHost"/> instance.
    /// </summary>
    public void Restart(Action<HostLifecycleState> onStateChanged)
    {
        ICrossPasteHost? staleHost;
        lock (_gate)
        {
            if (_isStarting)
            {
                return;
            }
            staleHost = _host;
            _host = null;
            _didShutdown = false;
        }

        if (staleHost is not null)
        {
            try
            {
                if (staleHost.IsRunning())
                {
                    staleHost.Shutdown();
                }
            }
            catch
            {
                // Best-effort cleanup of stale host before restart.
            }
            finally
            {
                try
                {
                    staleHost.Dispose();
                }
                catch (Exception ex)
                {
                    ShellLogger.Warn("AppLifecycleController", $"Stale host dispose failed during restart: {ex.Message}");
                }
            }
        }

        Start(onStateChanged);
    }

    /// <summary>
    /// Synchronously shuts down the active host so <c>app.lock</c> is released before process exit.
    /// Safe to call multiple times.
    /// </summary>
    public void ShutdownSynchronously(TimeSpan? timeout = null)
    {
        ICrossPasteHost? hostToStop;
        lock (_gate)
        {
            _didShutdown = true;
            hostToStop = _host;
            _host = null;
        }

        if (hostToStop is null)
        {
            return;
        }

        var shutdownTask = Task.Run(() =>
        {
            try
            {
                hostToStop.Shutdown();
            }
            catch (Exception ex)
            {
                ShellLogger.Warn("AppLifecycleController", $"Host shutdown failed: {ex.Message}");
            }
            finally
            {
                try
                {
                    hostToStop.Dispose();
                }
                catch (Exception ex)
                {
                    ShellLogger.Warn("AppLifecycleController", $"Host dispose failed: {ex.Message}");
                }
            }
        });

        try
        {
            if (!shutdownTask.Wait(timeout ?? TimeSpan.FromSeconds(10)))
            {
                ShellLogger.Warn("AppLifecycleController", "Host shutdown timed out.");
            }
        }
        catch (Exception ex)
        {
            ShellLogger.Warn("AppLifecycleController", $"Waiting for host shutdown failed: {ex.Message}");
        }
    }

    public void Dispose()
    {
        ShutdownSynchronously();
    }
}
