namespace CrossPaste.Core;

/// <summary>
/// Platform-agnostic coordinator for Windows event-driven network state changes and
/// <c>WM_POWERBROADCAST</c> sleep/wake recovery, mirroring macOS <c>MacOSNetworkStateMonitor</c>.
/// Serializes callback execution off the caller/UI thread and coalesces the paired
/// <c>PBT_APMRESUMEAUTOMATIC</c> + <c>PBT_APMRESUMESUSPEND</c> wake messages Windows emits on resume.
/// </summary>
public sealed class NetworkStateMonitorCoordinator : IDisposable
{
    public const uint PbtApmResumeSuspend = 0x0007;
    public const uint PbtApmResumeAutomatic = 0x0012;
    public const long DefaultWakeDedupeWindowMs = 1_500;

    private readonly object _gate = new();
    private readonly Func<long> _nowMs;
    private readonly Action<Action> _dispatchBackground;
    private readonly long _wakeDedupeWindowMs;

    private Action? _onNetworkChanged;
    private Action? _onSystemWake;
    private bool _isRunning;
    private bool _disposed;
    private long _lastWakeDispatchedAtMs = long.MinValue;
    private int _generation;

    public NetworkStateMonitorCoordinator(
        Func<long>? nowMs = null,
        Action<Action>? dispatchBackground = null,
        long wakeDedupeWindowMs = DefaultWakeDedupeWindowMs)
    {
        _nowMs = nowMs ?? (() => Environment.TickCount64);
        _dispatchBackground = dispatchBackground ?? (work => _ = Task.Run(work));
        _wakeDedupeWindowMs = Math.Max(0, wakeDedupeWindowMs);
    }

    public bool IsRunning
    {
        get
        {
            lock (_gate)
            {
                return _isRunning;
            }
        }
    }

    /// <summary>
    /// Returns true if <paramref name="wParam"/> represents a Windows resume-from-sleep event
    /// (<c>PBT_APMRESUMEAUTOMATIC</c> or <c>PBT_APMRESUMESUSPEND</c>).
    /// </summary>
    public static bool IsSystemWakePowerEvent(nuint wParam)
    {
        var eventCode = (uint)(wParam.ToUInt64() & 0xFFFF);
        return eventCode is PbtApmResumeAutomatic or PbtApmResumeSuspend;
    }

    public void Start(Action onNetworkChanged, Action onSystemWake)
    {
        lock (_gate)
        {
            if (_disposed)
            {
                return;
            }

            _generation++;
            _onNetworkChanged = onNetworkChanged;
            _onSystemWake = onSystemWake;
            _lastWakeDispatchedAtMs = long.MinValue;
            _isRunning = true;
        }
    }

    public void Stop()
    {
        lock (_gate)
        {
            _generation++;
            _isRunning = false;
            _onNetworkChanged = null;
            _onSystemWake = null;
            _lastWakeDispatchedAtMs = long.MinValue;
        }
    }

    public bool HandleNetworkChanged()
    {
        Action? callback;
        int generation;
        lock (_gate)
        {
            if (!_isRunning || _onNetworkChanged is null)
            {
                return false;
            }

            callback = _onNetworkChanged;
            generation = _generation;
        }

        _dispatchBackground(() => InvokeIfActive(generation, callback));
        return true;
    }

    public bool HandlePowerBroadcast(nuint wParam)
    {
        if (!IsSystemWakePowerEvent(wParam))
        {
            return false;
        }

        Action? callback;
        int generation;
        lock (_gate)
        {
            if (!_isRunning || _onSystemWake is null)
            {
                return false;
            }

            var now = _nowMs();
            if (_lastWakeDispatchedAtMs != long.MinValue
                && now >= _lastWakeDispatchedAtMs
                && now - _lastWakeDispatchedAtMs < _wakeDedupeWindowMs)
            {
                return false;
            }

            _lastWakeDispatchedAtMs = now;
            callback = _onSystemWake;
            generation = _generation;
        }

        _dispatchBackground(() => InvokeIfActive(generation, callback));
        return true;
    }

    private void InvokeIfActive(int generation, Action callback)
    {
        lock (_gate)
        {
            if (!_isRunning || _generation != generation)
            {
                return;
            }
        }

        try
        {
            callback();
        }
        catch
        {
            // Keep monitor resilient if host is transitioning or shutting down.
        }
    }

    public void Dispose()
    {
        lock (_gate)
        {
            _disposed = true;
            _generation++;
            _isRunning = false;
            _onNetworkChanged = null;
            _onSystemWake = null;
        }
    }
}
