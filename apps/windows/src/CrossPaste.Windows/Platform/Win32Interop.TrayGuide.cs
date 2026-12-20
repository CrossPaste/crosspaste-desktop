using System.Runtime.InteropServices;
using CrossPaste.Core;

namespace CrossPaste.Windows;

internal static unsafe partial class Win32Interop
{
    private const nint WsExLayoutRtl = 0x00400000;
    private const uint ClsctxInprocServer = 0x1;
    private const uint CoinitMultithreaded = 0x0;

    private const int TreeScopeDescendants = 0x4;
    private const int UiaControlTypePropertyId = 30003;
    private const int UiaAutomationIdPropertyId = 30011;
    private const int UiaClassNamePropertyId = 30012;
    private const int UiaButtonControlTypeId = 50000;

    private const ushort VtI4 = 3;
    private const ushort VtBstr = 8;

    private static readonly Guid ClsidCuiAutomation = new("ff48dba4-60ef-4201-aa87-54103eef594e");
    private static readonly Guid IidIuiAutomation = new("30cbe57d-d9d0-452a-ab13-7ac5ac4825ee");

    [LibraryImport("user32.dll", EntryPoint = "FindWindowW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint FindWindow(string? lpClassName, string? lpWindowName);

    [LibraryImport("user32.dll", EntryPoint = "FindWindowExW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint FindWindowEx(
        nint hWndParent,
        nint hWndChildAfter,
        string? lpszClass,
        string? lpszWindow);

    [LibraryImport("shell32.dll")]
    private static partial int Shell_NotifyIconGetRect(
        NotifyIconIdentifier* identifier,
        out Rect iconLocation);

    [LibraryImport("oleaut32.dll", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint SysAllocString(string? psz);

    [LibraryImport("oleaut32.dll")]
    private static partial void SysFreeString(nint bstrString);

    /// <summary>
    /// Probes the primary Windows taskbar, notification area, overflow chevron (<c>^</c>), and
    /// CrossPaste tray icon bounds in physical pixels. Safe to call on a background thread.
    /// </summary>
    public static TrayAnchorProbe ProbeTrayGuideAnchor(
        nint trayOwnerHwnd,
        uint trayIconId,
        bool allowUiAutomation = true)
    {
        var shellTrayHwnd = FindWindow("Shell_TrayWnd", null);
        var (monitorBounds, workArea, dpiScale) = shellTrayHwnd != 0
            ? GetMonitorMetricsForWindow(shellTrayHwnd)
            : ResolveMonitorMetrics(MonitorFromPoint(default, MonitorDefaultToPrimary), trayOwnerHwnd);

        var isTaskbarRtl = shellTrayHwnd != 0
            && (GetWindowLongPtr(shellTrayHwnd, GwlExStyle) & WsExLayoutRtl) != 0;

        PixelRect? taskbarRect = null;
        if (shellTrayHwnd != 0 && TryGetPixelWindowRect(shellTrayHwnd, out var tbRect))
        {
            taskbarRect = tbRect;
        }

        PixelRect? trayNotifyRect = null;
        PixelRect? overflowChevronRect = null;
        var chevronProbeCompleted = false;

        if (shellTrayHwnd != 0)
        {
            var trayNotifyHwnd = FindWindowEx(shellTrayHwnd, 0, "TrayNotifyWnd", null);
            if (trayNotifyHwnd != 0)
            {
                if (TryGetPixelWindowRect(trayNotifyHwnd, out var tnRect))
                {
                    trayNotifyRect = tnRect;
                }

                // Windows 10 & Windows 11 21H2 classic Win32 overflow chevron button.
                var chevronHwnd = FindWindowEx(trayNotifyHwnd, 0, "Button", null);
                if (chevronHwnd != 0
                    && IsWindowVisible(chevronHwnd)
                    && TryGetPixelWindowRect(chevronHwnd, out var classicChevron))
                {
                    overflowChevronRect = classicChevron;
                    chevronProbeCompleted = true;
                }
                else if (!SupportsWindows11Blur)
                {
                    // Classic Win10 / Win11 21H2 taskbar without a visible Button HWND confirms
                    // no overflow chevron is displayed.
                    chevronProbeCompleted = true;
                }
            }

            // Windows 11 22H2 / 23H2 / 24H2 XAML taskbar chevron button via NativeAOT-safe COM UIA.
            if (overflowChevronRect is null && allowUiAutomation)
            {
                overflowChevronRect = TryFindWin11OverflowChevronRect(shellTrayHwnd, out var uiaCompleted);
                if (uiaCompleted)
                {
                    chevronProbeCompleted = true;
                }
            }
        }

        PixelRect? trayIconRect = null;
        if (trayOwnerHwnd != 0 && TryGetNotifyIconRect(trayOwnerHwnd, trayIconId, out var iconRect))
        {
            trayIconRect = iconRect;
        }

        return new TrayAnchorProbe(
            MonitorBounds: monitorBounds,
            WorkArea: workArea,
            DpiScale: dpiScale,
            IsTaskbarRightToLeft: isTaskbarRtl,
            TaskbarRect: taskbarRect,
            TrayNotifyRect: trayNotifyRect,
            OverflowChevronRect: overflowChevronRect,
            TrayIconRect: trayIconRect,
            ChevronProbeCompleted: chevronProbeCompleted);
    }

    /// <summary>
    /// Configures the tray guide bubble HWND as a borderless, non-activating, always-on-top tool
    /// window with zero residual Win32 frame or Windows 11 automatic DWM border.
    /// </summary>
    public static void ApplyTrayGuideBubbleStyle(nint hWnd, bool isDark)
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

        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(hWnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));
        ApplySearchWindowDwmBorderless(hWnd);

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
    /// Clips the tray guide window to a speech-bubble silhouette pointing toward any of the four
    /// taskbar edges (<c>Bottom</c>, <c>Top</c>, <c>Left</c>, or <c>Right</c>).
    /// </summary>
    public static void ApplyTrayGuideBubbleRegion(
        nint hWnd,
        int widthPx,
        int heightPx,
        int cornerRadiusPx,
        int tailWidthPx,
        int tailHeightPx,
        double tailCenterFraction,
        TrayGuideTailEdge tailEdge)
    {
        if (tailEdge == TrayGuideTailEdge.Bottom)
        {
            ApplyBubbleWindowRegion(
                hWnd,
                widthPx,
                heightPx,
                cornerRadiusPx,
                tailWidthPx,
                tailHeightPx,
                tailCenterFraction);
            return;
        }

        if (hWnd == 0 || widthPx <= 0 || heightPx <= 0)
        {
            return;
        }

        var halfTail = Math.Max(1.0, tailWidthPx / 2.0);
        nint bodyRgn;
        var tailPoints = stackalloc Point[3];

        switch (tailEdge)
        {
            case TrayGuideTailEdge.Top:
            {
                var clampedTailH = Math.Clamp(tailHeightPx, 0, Math.Max(0, heightPx - 2));
                var cr = Math.Clamp(cornerRadiusPx, 0, Math.Min(widthPx / 2, Math.Max(0, (heightPx - clampedTailH) / 2)));
                var bodyTop = clampedTailH;
                var diameter = cr * 2;
                var cx = BubbleWindowMetrics.ComputeTailCenterX(widthPx, cr, Math.Max(2, tailWidthPx), tailCenterFraction);

                bodyRgn = CreateRoundRectRgn(0, bodyTop, widthPx + 1, heightPx + 1, diameter, diameter);
                var tailBaseY = Math.Min(heightPx, bodyTop + 1);
                tailPoints[0] = new Point { X = (int)Math.Round(cx - halfTail), Y = tailBaseY };
                tailPoints[1] = new Point { X = (int)Math.Round(cx), Y = 0 };
                tailPoints[2] = new Point { X = (int)Math.Round(cx + halfTail), Y = tailBaseY };
                break;
            }

            case TrayGuideTailEdge.Left:
            {
                var clampedTailW = Math.Clamp(tailHeightPx, 0, Math.Max(0, widthPx - 2));
                var cr = Math.Clamp(cornerRadiusPx, 0, Math.Min(Math.Max(0, (widthPx - clampedTailW) / 2), heightPx / 2));
                var bodyLeft = clampedTailW;
                var diameter = cr * 2;
                var cy = BubbleWindowMetrics.ComputeTailCenterX(heightPx, cr, Math.Max(2, tailWidthPx), tailCenterFraction);

                bodyRgn = CreateRoundRectRgn(bodyLeft, 0, widthPx + 1, heightPx + 1, diameter, diameter);
                var tailBaseX = Math.Min(widthPx, bodyLeft + 1);
                tailPoints[0] = new Point { X = tailBaseX, Y = (int)Math.Round(cy - halfTail) };
                tailPoints[1] = new Point { X = 0, Y = (int)Math.Round(cy) };
                tailPoints[2] = new Point { X = tailBaseX, Y = (int)Math.Round(cy + halfTail) };
                break;
            }

            case TrayGuideTailEdge.Right:
            {
                var clampedTailW = Math.Clamp(tailHeightPx, 0, Math.Max(0, widthPx - 2));
                var cr = Math.Clamp(cornerRadiusPx, 0, Math.Min(Math.Max(0, (widthPx - clampedTailW) / 2), heightPx / 2));
                var bodyRight = Math.Max(cr * 2, widthPx - clampedTailW);
                var diameter = cr * 2;
                var cy = BubbleWindowMetrics.ComputeTailCenterX(heightPx, cr, Math.Max(2, tailWidthPx), tailCenterFraction);

                bodyRgn = CreateRoundRectRgn(0, 0, bodyRight + 1, heightPx + 1, diameter, diameter);
                var tailBaseX = Math.Max(0, bodyRight - 1);
                tailPoints[0] = new Point { X = tailBaseX, Y = (int)Math.Round(cy - halfTail) };
                tailPoints[1] = new Point { X = widthPx, Y = (int)Math.Round(cy) };
                tailPoints[2] = new Point { X = tailBaseX, Y = (int)Math.Round(cy + halfTail) };
                break;
            }

            default:
                return;
        }

        if (bodyRgn == 0)
        {
            return;
        }

        var tailRgn = CreatePolygonRgn(tailPoints, 3, PolygonWinding);
        if (tailRgn == 0)
        {
            if (SetWindowRgn(hWnd, bodyRgn, true) == 0)
            {
                _ = DeleteObject(bodyRgn);
            }
            return;
        }

        var combined = CreateRectRgn(0, 0, 0, 0);
        if (combined == 0)
        {
            _ = DeleteObject(tailRgn);
            if (SetWindowRgn(hWnd, bodyRgn, true) == 0)
            {
                _ = DeleteObject(bodyRgn);
            }
            return;
        }

        var result = CombineRgn(combined, bodyRgn, tailRgn, RgnOr);
        _ = DeleteObject(bodyRgn);
        _ = DeleteObject(tailRgn);

        if (result == 0)
        {
            _ = DeleteObject(combined);
            return;
        }

        if (SetWindowRgn(hWnd, combined, true) == 0)
        {
            _ = DeleteObject(combined);
        }
    }

    public static void MoveTrayGuideWindowNoActivate(nint hWnd, int x, int y)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = SetWindowPos(
            hWnd,
            HwndTopMost,
            x,
            y,
            0,
            0,
            SwpNoSize | SwpNoActivate);
    }

    private static bool TryGetPixelWindowRect(nint hWnd, out PixelRect rect)
    {
        if (hWnd != 0 && GetWindowRect(hWnd, out var raw))
        {
            var width = raw.Right - raw.Left;
            var height = raw.Bottom - raw.Top;
            if (width > 0 && height > 0)
            {
                rect = new PixelRect(raw.Left, raw.Top, width, height);
                return true;
            }
        }

        rect = default;
        return false;
    }

    private static bool TryGetNotifyIconRect(nint hWnd, uint uId, out PixelRect rect)
    {
        var id = new NotifyIconIdentifier
        {
            cbSize = (uint)sizeof(NotifyIconIdentifier),
            hWnd = hWnd,
            uID = uId,
            guidItem = Guid.Empty,
        };

        if (Shell_NotifyIconGetRect(&id, out var raw) == 0)
        {
            var width = raw.Right - raw.Left;
            var height = raw.Bottom - raw.Top;
            if (width > 0 && height > 0)
            {
                rect = new PixelRect(raw.Left, raw.Top, width, height);
                return true;
            }
        }

        rect = default;
        return false;
    }

    /// <summary>
    /// Locates the Windows 11 22H2+ XAML taskbar "Show hidden icons" chevron (<c>^</c>) bounding
    /// rectangle using raw COM vtable calls into <c>IUIAutomation</c> (100% NativeAOT-compatible).
    /// Sets <paramref name="probeCompleted"/> to <c>true</c> only when UIA attached to
    /// <paramref name="shellTrayHwnd"/> and completed its queries without COM failure.
    /// </summary>
    private static PixelRect? TryFindWin11OverflowChevronRect(nint shellTrayHwnd, out bool probeCompleted)
    {
        probeCompleted = false;
        var hrInit = CoInitializeEx(0, CoinitMultithreaded);
        var shouldUninit = hrInit is 0 or 1; // S_OK or S_FALSE

        nint automation = 0;
        nint taskbarElem = 0;
        try
        {
            var clsid = ClsidCuiAutomation;
            var iid = IidIuiAutomation;
            if (CoCreateInstance(ref clsid, 0, ClsctxInprocServer, ref iid, out automation) != 0 || automation == 0)
            {
                return null;
            }

            if (UiaElementFromHandle(automation, shellTrayHwnd, out taskbarElem) != 0 || taskbarElem == 0)
            {
                return null;
            }

            // Prefer the dedicated Windows 11 chevron XAML class name first.
            var (classQueryOk, chevronRect) = TryFindDescendantBoundingRectByStringProperty(
                automation,
                taskbarElem,
                UiaClassNamePropertyId,
                "SystemTray.ChevronIconView");
            if (chevronRect is PixelRect foundChevron)
            {
                probeCompleted = true;
                return foundChevron;
            }

            // Fallback: Button with AutomationId == "SystemTrayIcon" inside Shell_TrayWnd.
            var (buttonQueryOk, buttonRect) = TryFindDescendantButtonByAutomationId(
                automation,
                taskbarElem,
                "SystemTrayIcon");
            if (buttonRect is PixelRect foundButton)
            {
                probeCompleted = true;
                return foundButton;
            }

            probeCompleted = classQueryOk && buttonQueryOk;
            return null;
        }
        catch
        {
            probeCompleted = false;
            return null;
        }
        finally
        {
            ReleaseComObject(taskbarElem);
            ReleaseComObject(automation);
            if (shouldUninit)
            {
                CoUninitialize();
            }
        }
    }

    private static (bool QuerySucceeded, PixelRect? Rect) TryFindDescendantBoundingRectByStringProperty(
        nint automation,
        nint rootElement,
        int propertyId,
        string expectedValue)
    {
        nint condition = 0;
        nint found = 0;
        var bstr = SysAllocString(expectedValue);
        if (bstr == 0)
        {
            return (false, null);
        }

        try
        {
            var variant = new ComVariant { vt = VtBstr, bstrVal = bstr };
            if (UiaCreatePropertyCondition(automation, propertyId, variant, out condition) != 0 || condition == 0)
            {
                return (false, null);
            }

            if (UiaFindFirst(rootElement, TreeScopeDescendants, condition, out found) != 0)
            {
                return (false, null);
            }

            if (found == 0)
            {
                return (true, null);
            }

            return TryReadUiaBoundingRect(found);
        }
        finally
        {
            ReleaseComObject(found);
            ReleaseComObject(condition);
            SysFreeString(bstr);
        }
    }

    private static (bool QuerySucceeded, PixelRect? Rect) TryFindDescendantButtonByAutomationId(
        nint automation,
        nint rootElement,
        string automationId)
    {
        nint typeCond = 0;
        nint idCond = 0;
        nint andCond = 0;
        nint found = 0;
        var bstr = SysAllocString(automationId);
        if (bstr == 0)
        {
            return (false, null);
        }

        try
        {
            var typeVariant = new ComVariant { vt = VtI4, lVal = UiaButtonControlTypeId };
            if (UiaCreatePropertyCondition(automation, UiaControlTypePropertyId, typeVariant, out typeCond) != 0
                || typeCond == 0)
            {
                return (false, null);
            }

            var idVariant = new ComVariant { vt = VtBstr, bstrVal = bstr };
            if (UiaCreatePropertyCondition(automation, UiaAutomationIdPropertyId, idVariant, out idCond) != 0
                || idCond == 0)
            {
                return (false, null);
            }

            if (UiaCreateAndCondition(automation, typeCond, idCond, out andCond) != 0 || andCond == 0)
            {
                return (false, null);
            }

            if (UiaFindFirst(rootElement, TreeScopeDescendants, andCond, out found) != 0)
            {
                return (false, null);
            }

            if (found == 0)
            {
                return (true, null);
            }

            return TryReadUiaBoundingRect(found);
        }
        finally
        {
            ReleaseComObject(found);
            ReleaseComObject(andCond);
            ReleaseComObject(idCond);
            ReleaseComObject(typeCond);
            SysFreeString(bstr);
        }
    }

    private static (bool QuerySucceeded, PixelRect? Rect) TryReadUiaBoundingRect(nint element)
    {
        if (UiaGetCurrentBoundingRectangle(element, out var raw) != 0)
        {
            return (false, null);
        }

        var width = raw.Right - raw.Left;
        var height = raw.Bottom - raw.Top;
        if (width > 0 && height > 0)
        {
            return (true, new PixelRect(raw.Left, raw.Top, width, height));
        }

        return (true, null);
    }

    private static void ReleaseComObject(nint ptr)
    {
        if (ptr == 0)
        {
            return;
        }

        var vtbl = *(nint**)ptr;
        var release = (delegate* unmanaged[Stdcall]<nint, uint>)vtbl[2];
        _ = release(ptr);
    }

    private static int UiaElementFromHandle(nint automation, nint hWnd, out nint element)
    {
        var vtbl = *(nint**)automation;
        var fn = (delegate* unmanaged[Stdcall]<nint, nint, nint*, int>)vtbl[6];
        nint result = 0;
        var hr = fn(automation, hWnd, &result);
        element = result;
        return hr;
    }

    private static int UiaCreatePropertyCondition(
        nint automation,
        int propertyId,
        ComVariant value,
        out nint condition)
    {
        var vtbl = *(nint**)automation;
        var fn = (delegate* unmanaged[Stdcall]<nint, int, ComVariant, nint*, int>)vtbl[23];
        nint result = 0;
        var hr = fn(automation, propertyId, value, &result);
        condition = result;
        return hr;
    }

    private static int UiaCreateAndCondition(
        nint automation,
        nint condition1,
        nint condition2,
        out nint combined)
    {
        var vtbl = *(nint**)automation;
        var fn = (delegate* unmanaged[Stdcall]<nint, nint, nint, nint*, int>)vtbl[25];
        nint result = 0;
        var hr = fn(automation, condition1, condition2, &result);
        combined = result;
        return hr;
    }

    private static int UiaFindFirst(nint element, int scope, nint condition, out nint found)
    {
        var vtbl = *(nint**)element;
        var fn = (delegate* unmanaged[Stdcall]<nint, int, nint, nint*, int>)vtbl[5];
        nint result = 0;
        var hr = fn(element, scope, condition, &result);
        found = result;
        return hr;
    }

    private static int UiaGetCurrentBoundingRectangle(nint element, out Rect rect)
    {
        var vtbl = *(nint**)element;
        var fn = (delegate* unmanaged[Stdcall]<nint, Rect*, int>)vtbl[43];
        Rect result = default;
        var hr = fn(element, &result);
        rect = result;
        return hr;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct NotifyIconIdentifier
    {
        public uint cbSize;
        public nint hWnd;
        public uint uID;
        public Guid guidItem;
    }

    [StructLayout(LayoutKind.Explicit, Size = 24)]
    private struct ComVariant
    {
        [FieldOffset(0)] public ushort vt;
        [FieldOffset(8)] public int lVal;
        [FieldOffset(8)] public nint bstrVal;
    }
}
