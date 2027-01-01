using System.Collections.Concurrent;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using CrossPaste.Core;

namespace CrossPaste.Windows;

internal static unsafe partial class Win32Interop
{
    private const uint WmNcLButtonDown = 0x00A1;
    private const int HtCaption = 2;

    private const uint MonitorDefaultToPrimary = 1;
    private const uint MonitorDefaultToNearest = 2;
    private const int MdtEffectiveDpi = 0;
    private const uint ProcessQueryLimitedInformation = 0x1000;

    private const int DwmwaUseImmersiveDarkMode = 20;
    private const int DwmwaWindowCornerPreference = 33;
    private const int DwmwcpRound = 2;
    private const int DwmwaBorderColor = 34;
    private const uint DwmwaColorNone = 0xFFFF_FFFEu;
    private const int DwmwaSystemBackdropType = 38;
    private const int DwmsbtTransientWindow = 3;

    private const uint EventSystemForeground = 0x0003;
    private const uint WineventOutOfContext = 0x0000;
    private const uint WineventSkipOwnProcess = 0x0002;
    private const uint GaRoot = 2;
    private const uint GaRootOwner = 3;

    private static readonly ConcurrentDictionary<nint, Func<uint, nuint, nint, bool>> SubclassHandlers = new();
    private const nuint SubclassId = 0x4350_0001;

    private static readonly object ForegroundHookLock = new();
    private static nint _foregroundEventHook;
    private static Action<nint>? _foregroundChangedCallback;

    public static bool SupportsWindows11Blur =>
        OperatingSystem.IsWindowsVersionAtLeast(10, 0, 22621);

    public static (PixelRect MonitorBounds, double DpiScale) GetActiveDisplayMetrics(nint fallbackHwnd)
    {
        var (monitorBounds, _, dpiScale) = GetActiveMonitorMetrics(fallbackHwnd);
        return (monitorBounds, dpiScale);
    }

    public static (PixelRect MonitorBounds, PixelRect WorkArea, double DpiScale) GetActiveMonitorMetrics(nint fallbackHwnd)
    {
        if (!GetCursorPos(out var pt))
        {
            pt = default;
        }

        var monitor = MonitorFromPoint(pt, MonitorDefaultToNearest);
        return ResolveMonitorMetrics(monitor, fallbackHwnd);
    }

    public static (PixelRect MonitorBounds, PixelRect WorkArea, double DpiScale) GetMonitorMetricsForWindow(nint hWnd)
    {
        var monitor = hWnd != 0
            ? MonitorFromWindow(hWnd, MonitorDefaultToNearest)
            : MonitorFromPoint(default, MonitorDefaultToPrimary);
        return ResolveMonitorMetrics(monitor, hWnd);
    }

    private static (PixelRect MonitorBounds, PixelRect WorkArea, double DpiScale) ResolveMonitorMetrics(
        nint monitor,
        nint fallbackHwnd)
    {
        if (monitor != 0)
        {
            var info = new MonitorInfo { cbSize = (uint)sizeof(MonitorInfo) };
            if (GetMonitorInfo(monitor, ref info))
            {
                var bounds = new PixelRect(
                    X: info.rcMonitor.Left,
                    Y: info.rcMonitor.Top,
                    Width: info.rcMonitor.Right - info.rcMonitor.Left,
                    Height: info.rcMonitor.Bottom - info.rcMonitor.Top);

                var work = new PixelRect(
                    X: info.rcWork.Left,
                    Y: info.rcWork.Top,
                    Width: info.rcWork.Right - info.rcWork.Left,
                    Height: info.rcWork.Bottom - info.rcWork.Top);

                double scale = 1.0;
                if (GetDpiForMonitor(monitor, MdtEffectiveDpi, out var dpiX, out _) == 0 && dpiX > 0)
                {
                    scale = dpiX / 96.0;
                }
                else if (fallbackHwnd != 0)
                {
                    var winDpi = GetDpiForWindow(fallbackHwnd);
                    if (winDpi > 0)
                    {
                        scale = winDpi / 96.0;
                    }
                }

                return (bounds, work, scale);
            }
        }

        var fallbackDpi = fallbackHwnd != 0 ? GetDpiForWindow(fallbackHwnd) : 96u;
        var fallbackScale = fallbackDpi > 0 ? fallbackDpi / 96.0 : 1.0;
        var fallbackMonitor = new PixelRect(0, 0, 1920, 1080);
        return (fallbackMonitor, new PixelRect(0, 0, 1920, 1040), fallbackScale);
    }

    /// <summary>
    /// Re-asserts <c>HWND_TOPMOST</c> z-order without activating or moving the window so a
    /// bottom-docked Search Window stays above the Windows taskbar when covering it is enabled.
    /// </summary>
    public static void PromoteTopMost(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = SetWindowPos(
            hWnd,
            HwndTopMost,
            0,
            0,
            0,
            0,
            SwpNoMove | SwpNoSize | SwpNoActivate);
    }

    public static string? GetWindowClassName(nint hWnd)
    {
        if (hWnd == 0)
        {
            return null;
        }

        var classBuf = stackalloc char[128];
        var classLen = GetClassName(hWnd, classBuf, 128);
        return classLen > 0 ? new string(classBuf, 0, classLen).Trim() : null;
    }

    public static bool IsTaskbarOrTrayWindow(nint hWnd)
    {
        if (hWnd == 0)
        {
            return false;
        }

        if (PreviousAppFocusTracker.IsIgnoredTaskbarOrTrayClassName(GetWindowClassName(hWnd)))
        {
            return true;
        }

        var root = GetAncestor(hWnd, GaRoot);
        return root != 0
            && root != hWnd
            && PreviousAppFocusTracker.IsIgnoredTaskbarOrTrayClassName(GetWindowClassName(root));
    }

    public static ForegroundWindowInfo InspectForegroundWindow(nint hWnd)
    {
        if (hWnd == 0 || !IsWindow(hWnd))
        {
            return new ForegroundWindowInfo(
                Hwnd: hWnd,
                IsWindow: false,
                IsVisible: false,
                IsIconic: false,
                IsOwnedByCurrentProcess: false,
                ClassName: null,
                RootClassName: null);
        }

        var isVisible = IsWindowVisible(hWnd);
        var isIconic = IsIconic(hWnd);
        var isOwned = IsWindowOwnedByCurrentProcess(hWnd);
        var className = GetWindowClassName(hWnd);
        var root = GetAncestor(hWnd, GaRoot);
        var rootClassName = root != 0 && root != hWnd ? GetWindowClassName(root) : null;

        return new ForegroundWindowInfo(
            Hwnd: hWnd,
            IsWindow: true,
            IsVisible: isVisible,
            IsIconic: isIconic,
            IsOwnedByCurrentProcess: isOwned,
            ClassName: className,
            RootClassName: rootClassName);
    }

    public static bool IsTargetWindowForeground(nint targetHwnd)
    {
        if (targetHwnd == 0)
        {
            return false;
        }

        var foreground = GetForegroundWindow();
        if (foreground == 0)
        {
            return false;
        }

        if (foreground == targetHwnd)
        {
            return true;
        }

        _ = GetWindowThreadProcessId(targetHwnd, out var targetPid);
        _ = GetWindowThreadProcessId(foreground, out var foregroundPid);
        var targetRootOwner = GetAncestor(targetHwnd, GaRootOwner);
        var foregroundRootOwner = GetAncestor(foreground, GaRootOwner);
        var fgClassName = GetWindowClassName(foreground);
        var fgRoot = GetAncestor(foreground, GaRoot);
        var fgRootClassName = fgRoot != 0 && fgRoot != foreground ? GetWindowClassName(fgRoot) : null;

        return PreviousAppFocusTracker.IsTargetForeground(
            targetHwnd: targetHwnd,
            targetRootOwnerHwnd: targetRootOwner,
            targetProcessId: targetPid,
            foregroundHwnd: foreground,
            foregroundRootOwnerHwnd: foregroundRootOwner,
            foregroundProcessId: foregroundPid,
            currentProcessId: (uint)Environment.ProcessId,
            foregroundClassName: fgClassName,
            foregroundRootClassName: fgRootClassName);
    }

    public static bool InstallForegroundFocusHook(Action<nint> onForegroundChanged)
    {
        RemoveForegroundFocusHook();
        if (onForegroundChanged is null)
        {
            return false;
        }

        lock (ForegroundHookLock)
        {
            _foregroundChangedCallback = onForegroundChanged;
            var hook = SetWinEventHook(
                EventSystemForeground,
                EventSystemForeground,
                0,
                &ForegroundEventHookProc,
                0,
                0,
                WineventOutOfContext | WineventSkipOwnProcess);
            if (hook == 0)
            {
                _foregroundChangedCallback = null;
                return false;
            }

            _foregroundEventHook = hook;
            return true;
        }
    }

    public static void RemoveForegroundFocusHook()
    {
        nint hookToRemove;
        lock (ForegroundHookLock)
        {
            hookToRemove = _foregroundEventHook;
            _foregroundEventHook = 0;
            _foregroundChangedCallback = null;
        }

        if (hookToRemove != 0)
        {
            _ = UnhookWinEvent(hookToRemove);
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static void ForegroundEventHookProc(
        nint hWinEventHook,
        uint eventType,
        nint hWnd,
        int idObject,
        int idChild,
        uint dwEventThread,
        uint dwmsEventTime)
    {
        if (eventType != EventSystemForeground || hWnd == 0)
        {
            return;
        }

        Action<nint>? callback;
        lock (ForegroundHookLock)
        {
            callback = _foregroundChangedCallback;
        }

        if (callback is null)
        {
            return;
        }

        try
        {
            callback(hWnd);
        }
        catch
        {
            // Never throw out of a Win32 WinEvent hook callback.
        }
    }

    public static void ApplyWindowsBlurBackdrop(nint hWnd, bool isDark)
    {
        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(hWnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));
        ApplySearchWindowDwmBorderless(hWnd);
    }

    /// <summary>
    /// Strips any residual Win32 non-client frame styles (<c>WS_DLGFRAME</c>, <c>WS_BORDER</c>,
    /// <c>WS_THICKFRAME</c>, <c>WS_CAPTION</c>, <c>WS_EX_WINDOWEDGE</c>, etc.) that WinUI 3's
    /// <c>OverlappedPresenter.SetBorderAndTitleBar(false, false)</c> leaves behind, and disables
    /// Windows 11 automatic corner rounding and system border painting so the bottom-docked Search
    /// Window sits edge-to-edge with zero white border inset.
    /// </summary>
    public static void ApplyBorderlessSearchWindowStyle(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        var style = GetWindowLongPtr(hWnd, GwlStyle);
        var cleanStyle = style & ~(WsCaption | WsThickFrame | WsBorder | WsDlgFrame | WsSysMenu);
        if (cleanStyle != style)
        {
            _ = SetWindowLongPtr(hWnd, GwlStyle, cleanStyle);
        }

        var exStyle = GetWindowLongPtr(hWnd, GwlExStyle);
        var cleanExStyle = (exStyle & ~(WsExWindowEdge | WsExDlgModalFrame | WsExClientEdge | WsExStaticEdge))
            | WsExToolWindow;
        if (cleanExStyle != exStyle)
        {
            _ = SetWindowLongPtr(hWnd, GwlExStyle, cleanExStyle);
        }

        ApplySearchWindowDwmBorderless(hWnd);

        _ = SetWindowPos(
            hWnd,
            0,
            0,
            0,
            0,
            0,
            SwpNoMove | SwpNoSize | SwpNoZOrder | SwpNoActivate | SwpFrameChanged);
    }

    private static void ApplySearchWindowDwmBorderless(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        var cornerPreference = DwmwcpDoNotRound;
        _ = DwmSetWindowAttribute(hWnd, DwmwaWindowCornerPreference, &cornerPreference, sizeof(int));

        var borderColor = DwmwaColorNone;
        _ = DwmSetWindowAttribute(hWnd, DwmwaBorderColor, &borderColor, sizeof(uint));
    }

    public static void ApplyWindowsRoundedCorners(nint hWnd, bool isDark)
    {
        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(hWnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));

        var cornerPreference = DwmwcpRound;
        _ = DwmSetWindowAttribute(hWnd, DwmwaWindowCornerPreference, &cornerPreference, sizeof(int));
    }

    public static void BeginWindowDrag(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = ReleaseCapture();
        _ = SendMessage(hWnd, WmNcLButtonDown, (nuint)HtCaption, 0);
    }

    public static PixelRect? GetWindowPixelRect(nint hWnd)
    {
        if (hWnd == 0 || !GetWindowRect(hWnd, out var r))
        {
            return null;
        }

        return new PixelRect(r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top);
    }

    public static (PixelRect WorkArea, double DpiScale) GetPrimaryWorkAreaMetrics(nint fallbackHwnd)
    {
        var monitor = MonitorFromPoint(default, MonitorDefaultToPrimary);
        return ResolveMonitorWorkArea(monitor, fallbackHwnd);
    }

    public static (PixelRect WorkArea, double DpiScale) GetWorkAreaMetricsForWindow(nint hWnd)
    {
        var monitor = hWnd != 0
            ? MonitorFromWindow(hWnd, MonitorDefaultToNearest)
            : MonitorFromPoint(default, MonitorDefaultToPrimary);
        return ResolveMonitorWorkArea(monitor, hWnd);
    }

    private static (PixelRect WorkArea, double DpiScale) ResolveMonitorWorkArea(nint monitor, nint fallbackHwnd)
    {
        if (monitor != 0)
        {
            var info = new MonitorInfo { cbSize = (uint)sizeof(MonitorInfo) };
            if (GetMonitorInfo(monitor, ref info))
            {
                var work = new PixelRect(
                    X: info.rcWork.Left,
                    Y: info.rcWork.Top,
                    Width: info.rcWork.Right - info.rcWork.Left,
                    Height: info.rcWork.Bottom - info.rcWork.Top);

                double scale = 1.0;
                if (GetDpiForMonitor(monitor, MdtEffectiveDpi, out var dpiX, out _) == 0 && dpiX > 0)
                {
                    scale = dpiX / 96.0;
                }
                else if (fallbackHwnd != 0)
                {
                    var winDpi = GetDpiForWindow(fallbackHwnd);
                    if (winDpi > 0)
                    {
                        scale = winDpi / 96.0;
                    }
                }

                return (work, scale);
            }
        }

        var fallbackDpi = fallbackHwnd != 0 ? GetDpiForWindow(fallbackHwnd) : 96u;
        var fallbackScale = fallbackDpi > 0 ? fallbackDpi / 96.0 : 1.0;
        return (new PixelRect(0, 0, 1920, 1040), fallbackScale);
    }

    public static List<string> EnumerateRunningAppNames()
    {
        var names = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var handle = GCHandle.Alloc(names);
        try
        {
            _ = EnumWindows(&EnumRunningWindowsCallback, GCHandle.ToIntPtr(handle));
        }
        finally
        {
            handle.Free();
        }

        var list = names.ToList();
        list.Sort(StringComparer.CurrentCultureIgnoreCase);
        return list;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static int EnumRunningWindowsCallback(nint hWnd, nint lParam)
    {
        try
        {
            if (!IsWindowVisible(hWnd) || GetWindowTextLength(hWnd) <= 0)
            {
                return 1;
            }

            var classBuf = stackalloc char[128];
            var classLen = GetClassName(hWnd, classBuf, 128);
            if (classLen > 0)
            {
                var className = new string(classBuf, 0, classLen).Trim();
                if (string.Equals(className, "Shell_TrayWnd", StringComparison.Ordinal)
                    || string.Equals(className, "Shell_SecondaryTrayWnd", StringComparison.Ordinal))
                {
                    return 1;
                }
            }

            if (GetWindowAppName(hWnd) is { Length: > 0 } appName
                && GCHandle.FromIntPtr(lParam).Target is HashSet<string> set)
            {
                set.Add(appName);
            }
        }
        catch
        {
            // Ignore individual window inspection failures.
        }

        return 1;
    }

    public static string? GetWindowAppName(nint hWnd)
    {
        if (hWnd == 0 || !IsWindow(hWnd))
        {
            return null;
        }

        _ = GetWindowThreadProcessId(hWnd, out var pid);
        if (pid != 0)
        {
            var process = OpenProcess(ProcessQueryLimitedInformation, false, pid);
            if (process != 0)
            {
                try
                {
                    var buffer = stackalloc char[512];
                    uint size = 512;
                    if (QueryFullProcessImageName(process, 0, buffer, ref size) && size > 0)
                    {
                        var path = new string(buffer, 0, (int)size);
                        var name = Path.GetFileNameWithoutExtension(path);
                        if (!string.IsNullOrWhiteSpace(name))
                        {
                            return name;
                        }
                    }
                }
                finally
                {
                    CloseHandle(process);
                }
            }
        }

        var titleBuf = stackalloc char[256];
        var len = GetWindowText(hWnd, titleBuf, 256);
        if (len > 0)
        {
            var title = new string(titleBuf, 0, len).Trim();
            if (!string.IsNullOrWhiteSpace(title))
            {
                return title;
            }
        }

        return null;
    }

    public static void ApplyToolWindowStyle(nint hWnd)
    {
        var exStyle = GetWindowLongPtr(hWnd, GwlExStyle);
        SetWindowLongPtr(hWnd, GwlExStyle, exStyle | WsExToolWindow);
    }

    public static bool InstallWindowMessageHook(nint hWnd, Func<uint, nuint, nint, bool> handler)
    {
        SubclassHandlers[hWnd] = handler;
        if (!SetWindowSubclass(hWnd, &WindowSubclassProc, SubclassId, 0))
        {
            SubclassHandlers.TryRemove(hWnd, out _);
            return false;
        }
        return true;
    }

    public static void RemoveWindowMessageHook(nint hWnd)
    {
        SubclassHandlers.TryRemove(hWnd, out _);
        RemoveWindowSubclass(hWnd, &WindowSubclassProc, SubclassId);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint WindowSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam,
        nuint uIdSubclass,
        nuint dwRefData)
    {
        if (uMsg == WmNcDestroy)
        {
            SubclassHandlers.TryRemove(hWnd, out _);
            RemoveWindowSubclass(hWnd, &WindowSubclassProc, uIdSubclass);
            return DefSubclassProc(hWnd, uMsg, wParam, lParam);
        }

        try
        {
            if (SubclassHandlers.TryGetValue(hWnd, out var handler) && handler(uMsg, wParam, lParam))
            {
                return 0;
            }
        }
        catch (Exception ex)
        {
            try
            {
                ShellLogger.Warn(
                    "Win32Interop",
                    $"WindowSubclassProc handler failed for msg 0x{uMsg:X}: {ex.Message}");
            }
            catch
            {
                // Never throw out of an UnmanagedCallersOnly Win32 subclass callback.
            }
        }

        return DefSubclassProc(hWnd, uMsg, wParam, lParam);
    }
}
