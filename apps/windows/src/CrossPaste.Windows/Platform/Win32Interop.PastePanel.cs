using System.Collections.Concurrent;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using CrossPaste.Core;

namespace CrossPaste.Windows;

internal static unsafe partial class Win32Interop
{
    public const nint WsExTopMost = 0x00000008;
    public const nint WsExLayered = 0x00080000;
    public const nint WsExNoActivate = 0x08000000;
    public const int WsPopup = unchecked((int)0x80000000);

    public const uint WmDestroy = 0x0002;
    public const uint WmSetCursor = 0x0020;
    public const uint WmMouseActivate = 0x0021;
    public const uint WmDisplayChange = 0x007E;
    public const uint WmMouseMove = 0x0200;
    public const uint WmLButtonDown = 0x0201;
    public const uint WmRButtonDown = 0x0204;
    public const uint WmCaptureChanged = 0x0215;
    public const uint WmMouseLeave = 0x02A3;
    public const uint WmDpiChanged = 0x02E0;

    public const nint MaNoActivate = 3;
    public const nint HwndTopMost = -1;

    public const uint SwpNoSize = 0x0001;
    public const uint SwpNoMove = 0x0002;
    public const uint SwpNoZOrder = 0x0004;
    public const uint SwpNoActivate = 0x0010;
    public const uint SwpFrameChanged = 0x0020;
    public const uint SwpShowWindow = 0x0040;
    public const uint SwpHideWindow = 0x0080;

    private const int DwmwaCloaked = 14;
    private const uint GwOwner = 4;
    private const int SmSwapButton = 23;
    private const int VkLButton = 0x01;
    private const int VkRButton = 0x02;
    private const uint TmeLeave = 0x00000002;
    private const uint UlwAlpha = 0x00000002;
    private const byte AcSrcOver = 0x00;
    private const byte AcSrcAlpha = 0x01;
    private const uint DibRgbColors = 0;
    private const nint IdcHand = 32649;
    private const uint TpmLeftAlign = 0x0000;
    private const uint TpmTopAlign = 0x0000;
    private const uint TpmNoNotify = 0x0080;

    private const nuint NoActivateSubclassId = 0x4350_0002;
    private static readonly ConcurrentDictionary<nint, byte> NoActivateWindows = new();

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool SetWindowPos(
        nint hWnd,
        nint hWndInsertAfter,
        int x,
        int y,
        int cx,
        int cy,
        uint uFlags);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool EnumDisplayMonitors(
        nint hdc,
        nint lprcClip,
        delegate* unmanaged[Stdcall]<nint, nint, Rect*, nint, int> lpfnEnum,
        nint dwData);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool EnumChildWindows(
        nint hWndParent,
        delegate* unmanaged[Stdcall]<nint, nint, int> lpEnumFunc,
        nint lParam);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool IsIconic(nint hWnd);

    [LibraryImport("user32.dll")]
    private static partial nint GetWindow(nint hWnd, uint uCmd);

    [LibraryImport("dwmapi.dll")]
    private static partial int DwmGetWindowAttribute(
        nint hWnd,
        int dwAttribute,
        void* pvAttribute,
        int cbAttribute);

    [LibraryImport("gdi32.dll")]
    private static partial nint CreateRoundRectRgn(int x1, int y1, int x2, int y2, int cx, int cy);

    [LibraryImport("user32.dll")]
    private static partial int SetWindowRgn(nint hWnd, nint hRgn, [MarshalAs(UnmanagedType.Bool)] bool bRedraw);

    [LibraryImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool DeleteObject(nint ho);

    [LibraryImport("gdi32.dll")]
    public static partial nint CreateCompatibleDC(nint hdc);

    [LibraryImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool DeleteDC(nint hdc);

    [LibraryImport("gdi32.dll")]
    public static partial nint SelectObject(nint hdc, nint h);

    [LibraryImport("gdi32.dll")]
    private static partial nint CreateDIBSection(
        nint hdc,
        BitmapInfoHeader* pbmi,
        uint usage,
        out void* ppvBits,
        nint hSection,
        uint offset);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool UpdateLayeredWindow(
        nint hWnd,
        nint hdcDst,
        Point* pptDst,
        Size* psize,
        nint hdcSrc,
        Point* pptSrc,
        uint crKey,
        BlendFunction* pblend,
        uint dwFlags);

    [LibraryImport("user32.dll")]
    public static partial nint SetCapture(nint hWnd);

    [LibraryImport("user32.dll", EntryPoint = "TrackMouseEvent")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool TrackMouseEventNative(TrackMouseEventStruct* lpEventTrack);

    [LibraryImport("user32.dll", EntryPoint = "LoadCursorW")]
    private static partial nint LoadCursor(nint hInstance, nint lpCursorName);

    [LibraryImport("user32.dll")]
    private static partial nint SetCursor(nint hCursor);

    [LibraryImport("kernel32.dll", EntryPoint = "GetModuleHandleW")]
    public static partial nint GetModuleHandle(nint lpModuleName);

    [LibraryImport("user32.dll", EntryPoint = "RegisterClassExW")]
    private static partial ushort RegisterClassEx(WndClassExW* lpWndClass);

    [LibraryImport("user32.dll", EntryPoint = "CreateWindowExW", StringMarshalling = StringMarshalling.Utf16)]
    public static partial nint CreateWindowEx(
        uint dwExStyle,
        string lpClassName,
        string lpWindowName,
        uint dwStyle,
        int x,
        int y,
        int nWidth,
        int nHeight,
        nint hWndParent,
        nint hMenu,
        nint hInstance,
        nint lpParam);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool DestroyWindow(nint hWnd);

    [LibraryImport("user32.dll", EntryPoint = "DefWindowProcW")]
    public static partial nint DefWindowProc(nint hWnd, uint msg, nuint wParam, nint lParam);

    public static bool TryGetCursorPosition(out int x, out int y)
    {
        if (GetCursorPos(out var pt))
        {
            x = pt.X;
            y = pt.Y;
            return true;
        }
        x = 0;
        y = 0;
        return false;
    }

    /// <summary>
    /// Returns <c>true</c> while the user's primary mouse button (respecting Windows left/right
    /// button swap) is physically pressed. Used for dragging non-activating background windows
    /// where Win32 <c>SetCapture</c> cannot track the pointer outside the window's visible rect.
    /// </summary>
    public static bool IsPrimaryMouseButtonDown()
    {
        var primaryVk = GetSystemMetrics(SmSwapButton) != 0 ? VkRButton : VkLButton;
        return IsVirtualKeyDown(primaryVk);
    }

    public static void ReleaseMouseCapture()
    {
        _ = ReleaseCapture();
    }

    public static void SetHandCursor()
    {
        var cursor = LoadCursor(0, IdcHand);
        if (cursor != 0)
        {
            _ = SetCursor(cursor);
        }
    }

    public static void TrackWindowMouseLeave(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        var tme = new TrackMouseEventStruct
        {
            cbSize = (uint)sizeof(TrackMouseEventStruct),
            dwFlags = TmeLeave,
            hwndTrack = hWnd,
            dwHoverTime = 0,
        };
        _ = TrackMouseEventNative(&tme);
    }

    public static ushort RegisterNativeWindowClass(
        string className,
        delegate* unmanaged[Stdcall]<nint, uint, nuint, nint, nint> wndProc)
    {
        var hInst = GetModuleHandle(0);
        fixed (char* pClassName = className)
        {
            var wc = new WndClassExW
            {
                cbSize = (uint)sizeof(WndClassExW),
                style = 0,
                lpfnWndProc = (nint)wndProc,
                cbClsExtra = 0,
                cbWndExtra = 0,
                hInstance = hInst,
                hIcon = 0,
                hCursor = LoadCursor(0, IdcHand),
                hbrBackground = 0,
                lpszMenuName = null,
                lpszClassName = pClassName,
                hIconSm = 0,
            };
            return RegisterClassEx(&wc);
        }
    }

    public static nint CreatePremultipliedDibBitmap(int width, int height, ReadOnlySpan<byte> bgra32)
    {
        if (width <= 0 || height <= 0 || bgra32.Length < width * height * 4)
        {
            return 0;
        }

        var header = new BitmapInfoHeader
        {
            biSize = (uint)sizeof(BitmapInfoHeader),
            biWidth = width,
            biHeight = -height, // Top-down DIB matching PastePanelButtonBitmapRenderer
            biPlanes = 1,
            biBitCount = 32,
            biCompression = 0,
            biSizeImage = (uint)(width * height * 4),
        };

        var screenDc = GetDC(0);
        if (screenDc == 0)
        {
            return 0;
        }

        try
        {
            var hBitmap = CreateDIBSection(screenDc, &header, DibRgbColors, out var bits, 0, 0);
            if (hBitmap == 0 || bits == null)
            {
                if (hBitmap != 0)
                {
                    _ = DeleteObject(hBitmap);
                }
                return 0;
            }

            fixed (byte* src = bgra32)
            {
                Buffer.MemoryCopy(src, bits, (long)width * height * 4, (long)width * height * 4);
            }
            return hBitmap;
        }
        finally
        {
            _ = ReleaseDC(0, screenDc);
        }
    }

    public static bool PresentLayeredBitmap(
        nint hWnd,
        nint hBitmap,
        int x,
        int y,
        int width,
        int height,
        byte opacity)
    {
        if (hWnd == 0 || hBitmap == 0 || width <= 0 || height <= 0)
        {
            return false;
        }

        var screenDc = GetDC(0);
        if (screenDc == 0)
        {
            return false;
        }

        var memDc = CreateCompatibleDC(screenDc);
        if (memDc == 0)
        {
            _ = ReleaseDC(0, screenDc);
            return false;
        }

        var oldObj = SelectObject(memDc, hBitmap);
        try
        {
            var dst = new Point { X = x, Y = y };
            var size = new Size { Width = width, Height = height };
            var src = new Point { X = 0, Y = 0 };
            var blend = new BlendFunction
            {
                BlendOp = AcSrcOver,
                BlendFlags = 0,
                SourceConstantAlpha = opacity,
                AlphaFormat = AcSrcAlpha,
            };
            return UpdateLayeredWindow(hWnd, screenDc, &dst, &size, memDc, &src, 0, &blend, UlwAlpha);
        }
        finally
        {
            _ = SelectObject(memDc, oldObj);
            _ = DeleteDC(memDc);
            _ = ReleaseDC(0, screenDc);
        }
    }

    /// <summary>
    /// Configures a floating WinUI 3 tool window as strictly non-activating, always-on-top, and
    /// truly borderless by stripping residual Win32 non-client frame styles (<c>WS_CAPTION</c>,
    /// <c>WS_THICKFRAME</c>, <c>WS_BORDER</c>, <c>WS_DLGFRAME</c>, <c>WS_SYSMENU</c>,
    /// <c>WS_EX_WINDOWEDGE</c>, etc.) that WinUI's <c>SetBorderAndTitleBar(false, false)</c>
    /// otherwise leaves behind (which paint a visible white frame around all four edges).
    /// </summary>
    public static void ApplyNonActivatingToolWindowStyle(nint hWnd)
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
            | WsExToolWindow
            | WsExNoActivate
            | WsExTopMost;
        if (cleanExStyle != exStyle)
        {
            _ = SetWindowLongPtr(hWnd, GwlExStyle, cleanExStyle);
        }

        _ = SetWindowPos(
            hWnd,
            HwndTopMost,
            0,
            0,
            0,
            0,
            SwpNoMove | SwpNoSize | SwpNoActivate | SwpFrameChanged);
    }

    /// <summary>
    /// Applies Windows 11 DWM rounded corners (with native drop shadow) and suppresses DWM's
    /// default system window border (<c>DWMWA_COLOR_NONE</c>) so the floating Quick Paste Panel
    /// renders edge-to-edge with zero white outer border.
    /// </summary>
    public static void ApplyPastePanelDwmChrome(nint hWnd, bool isDark)
    {
        if (hWnd == 0)
        {
            return;
        }

        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(hWnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));

        var cornerPreference = DwmwcpRound;
        _ = DwmSetWindowAttribute(hWnd, DwmwaWindowCornerPreference, &cornerPreference, sizeof(int));

        var borderColor = DwmwaColorNone;
        _ = DwmSetWindowAttribute(hWnd, DwmwaBorderColor, &borderColor, sizeof(uint));
    }

    public static void ShowWindowNoActivateTopMost(nint hWnd, PixelRect rect)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = SetWindowPos(
            hWnd,
            HwndTopMost,
            rect.X,
            rect.Y,
            Math.Max(1, rect.Width),
            Math.Max(1, rect.Height),
            SwpNoActivate | SwpShowWindow);
        _ = ShowWindow(hWnd, SwShowNoActivate);
    }

    public static void MoveResizeNoActivateTopMost(nint hWnd, PixelRect rect)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = SetWindowPos(
            hWnd,
            HwndTopMost,
            rect.X,
            rect.Y,
            Math.Max(1, rect.Width),
            Math.Max(1, rect.Height),
            SwpNoActivate);
    }

    public static void ApplyRoundRectRegion(nint hWnd, int width, int height, int radiusPx)
    {
        if (hWnd == 0 || width <= 0 || height <= 0)
        {
            return;
        }

        var r = Math.Max(0, radiusPx) * 2;
        var hrgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, r, r);
        if (hrgn == 0)
        {
            return;
        }

        // If SetWindowRgn succeeds, Windows takes ownership of hrgn; otherwise we must free it.
        if (SetWindowRgn(hWnd, hrgn, true) == 0)
        {
            _ = DeleteObject(hrgn);
        }
    }

    /// <summary>
    /// Clips the window surface (including its DWM system backdrop) to a bottom-anchored
    /// physical-pixel rectangle <c>[0, topPx, widthPx, heightPx)</c>, revealing the backdrop
    /// synchronously with the Search Window slide-in transform.
    /// </summary>
    public static bool ApplyBottomRevealRegion(nint hWnd, int widthPx, int heightPx, int topPx)
    {
        if (hWnd == 0 || widthPx <= 0 || heightPx <= 0)
        {
            return false;
        }

        var clampedTop = Math.Clamp(topPx, 0, heightPx);
        var hrgn = CreateRectRgn(0, clampedTop, widthPx, heightPx);
        if (hrgn == 0)
        {
            return false;
        }

        // If SetWindowRgn succeeds, Windows takes ownership of hrgn; otherwise we must free it.
        if (SetWindowRgn(hWnd, hrgn, true) == 0)
        {
            _ = DeleteObject(hrgn);
            return false;
        }

        return true;
    }

    /// <summary>
    /// Clears any custom clip region on <paramref name="hWnd"/> so the full window bounds render.
    /// </summary>
    public static void ClearWindowRegion(nint hWnd)
    {
        if (hWnd != 0)
        {
            _ = SetWindowRgn(hWnd, 0, true);
        }
    }

    public static bool InstallNoActivateSubclass(nint hWnd)
    {
        if (hWnd == 0)
        {
            return false;
        }

        if (!NoActivateWindows.TryAdd(hWnd, 1))
        {
            return true;
        }

        var ok = SetWindowSubclass(hWnd, &NoActivateSubclassProc, NoActivateSubclassId, 0);
        if (!ok)
        {
            NoActivateWindows.TryRemove(hWnd, out _);
        }
        return ok;
    }

    public static void InstallNoActivateSubclassTree(nint rootHwnd)
    {
        if (rootHwnd == 0)
        {
            return;
        }

        _ = InstallNoActivateSubclass(rootHwnd);
        _ = EnumChildWindows(rootHwnd, &InstallChildNoActivateCallback, 0);
    }

    public static void RemoveNoActivateSubclassTree(nint rootHwnd)
    {
        if (rootHwnd == 0)
        {
            return;
        }

        _ = EnumChildWindows(rootHwnd, &RemoveChildNoActivateCallback, 0);
        RemoveNoActivateSubclass(rootHwnd);
    }

    public static void RemoveNoActivateSubclass(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        if (NoActivateWindows.TryRemove(hWnd, out _))
        {
            _ = RemoveWindowSubclass(hWnd, &NoActivateSubclassProc, NoActivateSubclassId);
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static int InstallChildNoActivateCallback(nint hWnd, nint lParam)
    {
        try
        {
            _ = InstallNoActivateSubclass(hWnd);
        }
        catch
        {
            // Ignore child window subclassing errors.
        }
        return 1;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static int RemoveChildNoActivateCallback(nint hWnd, nint lParam)
    {
        try
        {
            RemoveNoActivateSubclass(hWnd);
        }
        catch
        {
            // Ignore child window unsubclassing errors.
        }
        return 1;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint NoActivateSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam,
        nuint uIdSubclass,
        nuint dwRefData)
    {
        if (uMsg == WmMouseActivate)
        {
            return MaNoActivate;
        }

        return DefSubclassProc(hWnd, uMsg, wParam, lParam);
    }

    public static List<DisplayMonitorInfo> EnumerateDisplayMonitors()
    {
        var list = new List<DisplayMonitorInfo>();
        var handle = GCHandle.Alloc(list);
        try
        {
            _ = EnumDisplayMonitors(0, 0, &EnumMonitorsCallback, GCHandle.ToIntPtr(handle));
        }
        finally
        {
            handle.Free();
        }
        return list;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static int EnumMonitorsCallback(nint hMonitor, nint hdcMonitor, Rect* lprcMonitor, nint dwData)
    {
        try
        {
            if (GCHandle.FromIntPtr(dwData).Target is List<DisplayMonitorInfo> list)
            {
                var info = new MonitorInfo { cbSize = (uint)sizeof(MonitorInfo) };
                if (GetMonitorInfo(hMonitor, ref info))
                {
                    var monitorBounds = new PixelRect(
                        info.rcMonitor.Left,
                        info.rcMonitor.Top,
                        info.rcMonitor.Right - info.rcMonitor.Left,
                        info.rcMonitor.Bottom - info.rcMonitor.Top);
                    var workArea = new PixelRect(
                        info.rcWork.Left,
                        info.rcWork.Top,
                        info.rcWork.Right - info.rcWork.Left,
                        info.rcWork.Bottom - info.rcWork.Top);

                    double scale = 1.0;
                    if (GetDpiForMonitor(hMonitor, MdtEffectiveDpi, out var dpiX, out _) == 0 && dpiX > 0)
                    {
                        scale = dpiX / 96.0;
                    }

                    list.Add(new DisplayMonitorInfo(monitorBounds, workArea, scale));
                }
            }
        }
        catch
        {
            // Ignore individual monitor inspection errors.
        }

        return 1;
    }

    public static (PixelRect WorkArea, double DpiScale) GetActiveWorkAreaMetrics(nint fallbackHwnd)
    {
        if (!GetCursorPos(out var pt))
        {
            pt = default;
        }

        var monitor = MonitorFromPoint(pt, MonitorDefaultToNearest);
        return ResolveMonitorWorkArea(monitor, fallbackHwnd);
    }

    public static double GetMonitorDpiScaleForPoint(int x, int y, nint fallbackHwnd)
    {
        var monitor = MonitorFromPoint(new Point { X = x, Y = y }, MonitorDefaultToNearest);
        if (monitor != 0 && GetDpiForMonitor(monitor, MdtEffectiveDpi, out var dpiX, out _) == 0 && dpiX > 0)
        {
            return dpiX / 96.0;
        }

        if (fallbackHwnd != 0)
        {
            var winDpi = GetDpiForWindow(fallbackHwnd);
            if (winDpi > 0)
            {
                return winDpi / 96.0;
            }
        }

        return 1.0;
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>WindowsFullscreenProbe.isFullscreenOver(HWND)</c>: checks whether
    /// another process's non-desktop, non-cloaked window fills the monitor hosting
    /// <paramref name="referenceHwnd"/> without an ordinary window stacked above it.
    /// </summary>
    public static bool IsFullscreenAppOverMonitor(nint referenceHwnd)
    {
        if (referenceHwnd == 0 || !IsWindow(referenceHwnd))
        {
            return false;
        }

        var monitor = MonitorFromWindow(referenceHwnd, MonitorDefaultToNearest);
        if (monitor == 0)
        {
            return false;
        }

        var info = new MonitorInfo { cbSize = (uint)sizeof(MonitorInfo) };
        if (!GetMonitorInfo(monitor, ref info))
        {
            return false;
        }

        var monitorBounds = new PixelRect(
            info.rcMonitor.Left,
            info.rcMonitor.Top,
            info.rcMonitor.Right - info.rcMonitor.Left,
            info.rcMonitor.Bottom - info.rcMonitor.Top);

        var probeState = new FullscreenProbeState(monitorBounds, (uint)Environment.ProcessId);
        var handle = GCHandle.Alloc(probeState);
        try
        {
            _ = EnumWindows(&EnumFullscreenProbeCallback, GCHandle.ToIntPtr(handle));
        }
        finally
        {
            handle.Free();
        }

        return PastePanelMetrics.IsFullscreenOnTop(probeState.Windows);
    }

    private sealed class FullscreenProbeState
    {
        public PixelRect MonitorBounds { get; }
        public uint OwnProcessId { get; }
        public List<StackedWindowInfo> Windows { get; } = new();

        public FullscreenProbeState(PixelRect monitorBounds, uint ownProcessId)
        {
            MonitorBounds = monitorBounds;
            OwnProcessId = ownProcessId;
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static int EnumFullscreenProbeCallback(nint hWnd, nint lParam)
    {
        try
        {
            if (GCHandle.FromIntPtr(lParam).Target is not FullscreenProbeState state)
            {
                return 0;
            }

            if (!IsWindowVisible(hWnd) || IsIconic(hWnd))
            {
                return 1;
            }

            _ = GetWindowThreadProcessId(hWnd, out var pid);
            if (pid == state.OwnProcessId)
            {
                return 1;
            }

            var exStyle = GetWindowLongPtr(hWnd, GwlExStyle);
            if ((exStyle & WsExToolWindow) != 0)
            {
                return 1;
            }

            var cloaked = 0;
            if (DwmGetWindowAttribute(hWnd, DwmwaCloaked, &cloaked, sizeof(int)) == 0 && cloaked != 0)
            {
                return 1;
            }

            var classBuf = stackalloc char[64];
            var classLen = GetClassName(hWnd, classBuf, 64);
            if (classLen > 0)
            {
                var className = new string(classBuf, 0, classLen).Trim();
                if (string.Equals(className, "Progman", StringComparison.Ordinal)
                    || string.Equals(className, "WorkerW", StringComparison.Ordinal))
                {
                    return 1;
                }
            }

            if (!GetWindowRect(hWnd, out var r))
            {
                return 1;
            }

            var bounds = new PixelRect(r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top);
            if (!PastePanelMetrics.RectsIntersect(bounds, state.MonitorBounds))
            {
                return 1;
            }

            var isFullscreen = PastePanelMetrics.WindowFillsMonitor(bounds, state.MonitorBounds);
            var isTopMost = (exStyle & WsExTopMost) != 0;
            var isOwned = GetWindow(hWnd, GwOwner) != 0;
            var isOrdinary = !isTopMost && !isOwned;

            state.Windows.Add(new StackedWindowInfo(isFullscreen, isOrdinary));
            // Short-circuit once a decisive window (fullscreen or ordinary) is found.
            if (isFullscreen || isOrdinary)
            {
                return 0;
            }
        }
        catch
        {
            // Ignore individual window inspection failures.
        }

        return 1;
    }

    /// <summary>
    /// Shows a native Win32 popup menu at the cursor using <paramref name="ownerHwnd"/> and restores
    /// focus to the previously foreground window if the user dismisses the menu without selecting an
    /// item (1:1 port of Kotlin <c>WindowsPopupMenu.track</c>).
    /// </summary>
    public static uint ShowPopupMenuPreservingFocus(nint ownerHwnd, IReadOnlyList<TrayMenuEntry> entries)
    {
        var menu = CreatePopupMenu();
        if (menu == 0)
        {
            return 0;
        }

        var prevForeground = GetForegroundWindow();
        uint picked;
        try
        {
            foreach (var entry in entries)
            {
                if (entry.IsSeparator)
                {
                    _ = AppendMenu(menu, MfSeparator, 0, null);
                }
                else
                {
                    var flags = entry.IsEnabled ? MfString : (MfString | MfGrayed);
                    _ = AppendMenu(menu, flags, entry.CommandId, entry.Label ?? string.Empty);
                }
            }

            _ = GetCursorPos(out var pt);
            _ = SetForegroundWindow(ownerHwnd);
            picked = TrackPopupMenu(
                menu,
                TpmLeftAlign | TpmTopAlign | TpmRightButton | TpmReturnCmd | TpmNoNotify,
                pt.X,
                pt.Y,
                0,
                ownerHwnd,
                0);
            _ = PostMessage(ownerHwnd, WmNull, 0, 0);
        }
        finally
        {
            _ = DestroyMenu(menu);
        }

        if (picked == 0
            && prevForeground != 0
            && prevForeground != ownerHwnd
            && IsWindow(prevForeground)
            && GetForegroundWindow() == ownerHwnd)
        {
            _ = SetForegroundWindow(prevForeground);
        }

        return picked;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Size
    {
        public int Width;
        public int Height;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BlendFunction
    {
        public byte BlendOp;
        public byte BlendFlags;
        public byte SourceConstantAlpha;
        public byte AlphaFormat;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BitmapInfoHeader
    {
        public uint biSize;
        public int biWidth;
        public int biHeight;
        public ushort biPlanes;
        public ushort biBitCount;
        public uint biCompression;
        public uint biSizeImage;
        public int biXPelsPerMeter;
        public int biYPelsPerMeter;
        public uint biClrUsed;
        public uint biClrImportant;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct TrackMouseEventStruct
    {
        public uint cbSize;
        public uint dwFlags;
        public nint hwndTrack;
        public uint dwHoverTime;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct WndClassExW
    {
        public uint cbSize;
        public uint style;
        public nint lpfnWndProc;
        public int cbClsExtra;
        public int cbWndExtra;
        public nint hInstance;
        public nint hIcon;
        public nint hCursor;
        public nint hbrBackground;
        public char* lpszMenuName;
        public char* lpszClassName;
        public nint hIconSm;
    }
}
