using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.FFI;

namespace CrossPaste.Windows;

/// <summary>
/// Manages system-wide Windows hotkeys via Win32 <c>RegisterHotKey</c> / <c>UnregisterHotKey</c>,
/// dynamically tracking the persisted <see cref="ShortcutsSnapshot"/>.
/// Automatically unregisters all hotkeys while <c>SetShortcutKeysDialog</c> is capturing input
/// and suppresses re-entrant triggers during simulated paste keystroke injection (issue #4500).
/// Mirrors macOS <c>GlobalHotKeyManager.swift</c>.
/// </summary>
internal sealed class WindowsGlobalHotKeyManager : IDisposable
{
    private const int HotKeyIdBase = 0x4350;
    private const int ProbeHotKeyId = 0xBFFE;

    private readonly nint _hwnd;
    private readonly Action<ShortcutAction, nint> _onAction;

    private readonly Dictionary<int, ShortcutAction> _actionById = new();
    private readonly HashSet<ShortcutAction> _registeredActions = new();
    private readonly HashSet<ShortcutAction> _failedActions = new();

    private ShortcutsSnapshot? _currentSnapshot;
    private bool _isSuspended;
    private long _suppressUntilTimestamp;
    private int _nextId = HotKeyIdBase;

    public WindowsGlobalHotKeyManager(nint hwnd, Action<ShortcutAction, nint> onAction)
    {
        _hwnd = hwnd;
        _onAction = onAction;
    }

    public event Action<IReadOnlySet<ShortcutAction>>? RegistrationStateChanged;

    public IReadOnlySet<ShortcutAction> RegisteredActions => _registeredActions;
    public IReadOnlySet<ShortcutAction> FailedActions => _failedActions;
    public bool IsSuspended => _isSuspended;

    public void Apply(ShortcutsSnapshot snapshot)
    {
        _currentSnapshot = snapshot;
        SyncRegistrations();
    }

    public void SetSuspended(bool suspended)
    {
        if (_isSuspended == suspended)
        {
            return;
        }

        _isSuspended = suspended;
        SyncRegistrations();
    }

    /// <summary>
    /// Probes whether Windows allows registering <paramref name="spec"/> right now (e.g., while
    /// CrossPaste's own hotkeys are suspended during shortcut editing) without leaving it registered.
    /// </summary>
    public bool ProbeAvailability(WindowsHotKeySpec spec)
    {
        if (_hwnd == 0)
        {
            return true;
        }

        var ok = Win32Interop.RegisterHotKey(
            _hwnd,
            ProbeHotKeyId,
            spec.Modifiers | Win32Interop.ModNoRepeat,
            spec.VirtualKey);

        if (ok)
        {
            _ = Win32Interop.UnregisterHotKey(_hwnd, ProbeHotKeyId);
        }

        return ok;
    }

    public void SuppressTemporarily(TimeSpan? duration = null)
    {
        var effective = duration ?? TimeSpan.FromMilliseconds(250);
        var ticks = (long)(effective.TotalSeconds * Stopwatch.Frequency);
        var deadline = Stopwatch.GetTimestamp() + ticks;
        while (true)
        {
            var current = Interlocked.Read(ref _suppressUntilTimestamp);
            if (deadline <= current)
            {
                return;
            }
            if (Interlocked.CompareExchange(ref _suppressUntilTimestamp, deadline, current) == current)
            {
                return;
            }
        }
    }

    public bool HandleHotKeyMessage(int hotKeyId)
    {
        if (_isSuspended || !_actionById.TryGetValue(hotKeyId, out var action))
        {
            return false;
        }

        if (Stopwatch.GetTimestamp() < Interlocked.Read(ref _suppressUntilTimestamp))
        {
            return true;
        }

        var foregroundHwnd = Win32Interop.GetForegroundWindow();
        _onAction(action, foregroundHwnd);
        return true;
    }

    public void UnregisterAll()
    {
        if (_hwnd != 0)
        {
            foreach (var id in _actionById.Keys)
            {
                _ = Win32Interop.UnregisterHotKey(_hwnd, id);
            }
        }

        _actionById.Clear();
        _registeredActions.Clear();
        _failedActions.Clear();
    }

    private void SyncRegistrations()
    {
        UnregisterAll();
        if (_isSuspended || _hwnd == 0 || _currentSnapshot is null)
        {
            return;
        }

        foreach (var binding in _currentSnapshot.Bindings)
        {
            var spec = WindowsShortcutKeyMapper.Win32HotKeySpec(binding);
            if (spec is null)
            {
                continue;
            }

            var id = _nextId++;
            if (_nextId >= ProbeHotKeyId)
            {
                _nextId = HotKeyIdBase;
            }

            var ok = Win32Interop.RegisterHotKey(
                _hwnd,
                id,
                spec.Value.Modifiers | Win32Interop.ModNoRepeat,
                spec.Value.VirtualKey);

            if (ok)
            {
                _actionById[id] = binding.Action;
                _registeredActions.Add(binding.Action);
            }
            else
            {
                _failedActions.Add(binding.Action);
                ShellLogger.Warn(
                    "WindowsGlobalHotKeyManager",
                    $"Failed to register global hotkey for {binding.Action} (vk=0x{spec.Value.VirtualKey:X}, mod=0x{spec.Value.Modifiers:X})");
            }
        }

        ShellLogger.Debug(
            "WindowsGlobalHotKeyManager",
            $"Synced Win32 hotkeys (registered={_registeredActions.Count}, failed={_failedActions.Count})");
        RegistrationStateChanged?.Invoke(_failedActions);
    }

    public void Dispose()
    {
        UnregisterAll();
    }
}
