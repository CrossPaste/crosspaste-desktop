using System.Runtime.InteropServices;
using CrossPaste.Core;

namespace CrossPaste.Windows;

internal static unsafe partial class Win32Interop
{
    public const uint WmActivate = 0x0006;
    public const ushort WaInactive = 0;

    private const int GwlpHwndParent = -8;
    private const int DwmwcpDoNotRound = 1;
    private const int PolygonWinding = 2;
    private const int RgnOr = 2;
    private const uint MessageBeepOk = 0x00000000;

    [LibraryImport("gdi32.dll")]
    private static partial nint CreatePolygonRgn(Point* pptl, int cPoint, int iMode);

    [LibraryImport("gdi32.dll")]
    private static partial nint CreateRectRgn(int x1, int y1, int x2, int y2);

    [LibraryImport("gdi32.dll")]
    private static partial int CombineRgn(nint hrgnDst, nint hrgnSrc1, nint hrgnSrc2, int iMode);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool MessageBeep(uint uType);

    /// <summary>
    /// Configures the Bubble Editor HWND as a truly borderless tool window owned by the Search
    /// Window so it stays strictly above the Search Window in Z-order, never appears in the
    /// taskbar, and carries zero residual Win32 non-client frame or Windows 11 DWM border around
    /// the custom speech-bubble region.
    /// </summary>
    public static void ApplyBubbleWindowStyle(nint bubbleHwnd, nint ownerSearchHwnd)
    {
        if (bubbleHwnd == 0)
        {
            return;
        }

        var style = GetWindowLongPtr(bubbleHwnd, GwlStyle);
        var cleanStyle = style & ~(WsCaption | WsThickFrame | WsBorder | WsDlgFrame | WsSysMenu);
        if (cleanStyle != style)
        {
            _ = SetWindowLongPtr(bubbleHwnd, GwlStyle, cleanStyle);
        }

        var exStyle = GetWindowLongPtr(bubbleHwnd, GwlExStyle);
        var cleanExStyle = (exStyle & ~(WsExWindowEdge | WsExDlgModalFrame | WsExClientEdge | WsExStaticEdge))
            | WsExToolWindow;
        if (cleanExStyle != exStyle)
        {
            _ = SetWindowLongPtr(bubbleHwnd, GwlExStyle, cleanExStyle);
        }

        if (ownerSearchHwnd != 0 && ownerSearchHwnd != bubbleHwnd)
        {
            _ = SetWindowLongPtr(bubbleHwnd, GwlpHwndParent, ownerSearchHwnd);
        }

        ApplySearchWindowDwmBorderless(bubbleHwnd);

        _ = SetWindowPos(
            bubbleHwnd,
            0,
            0,
            0,
            0,
            0,
            SwpNoMove | SwpNoSize | SwpNoZOrder | SwpNoActivate | SwpFrameChanged);
    }

    public static void ApplyBubbleImmersiveDarkMode(nint bubbleHwnd, bool isDark)
    {
        if (bubbleHwnd == 0)
        {
            return;
        }

        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(bubbleHwnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));
        ApplySearchWindowDwmBorderless(bubbleHwnd);
    }

    /// <summary>
    /// Clips the top-level Bubble Editor window to a speech-bubble silhouette: rounded-rectangle
    /// body plus a downward-pointing triangular tail centered at <paramref name="tailCenterFraction"/>.
    /// Areas outside the silhouette are fully transparent and click-through.
    /// </summary>
    public static void ApplyBubbleWindowRegion(
        nint hWnd,
        int widthPx,
        int heightPx,
        int cornerRadiusPx,
        int tailWidthPx,
        int tailHeightPx,
        double tailCenterFraction)
    {
        if (hWnd == 0 || widthPx <= 0 || heightPx <= 0)
        {
            return;
        }

        var cr = Math.Clamp(cornerRadiusPx, 0, Math.Min(widthPx / 2, Math.Max(0, (heightPx - tailHeightPx) / 2)));
        var bodyBottom = Math.Max(cr * 2, heightPx - Math.Max(0, tailHeightPx));
        var diameter = cr * 2;
        var halfTail = Math.Max(1.0, tailWidthPx / 2.0);
        var cx = BubbleWindowMetrics.ComputeTailCenterX(widthPx, cr, Math.Max(2, tailWidthPx), tailCenterFraction);

        var bodyRgn = CreateRoundRectRgn(0, 0, widthPx + 1, bodyBottom + 1, diameter, diameter);
        if (bodyRgn == 0)
        {
            return;
        }

        var tailPoints = stackalloc Point[3];
        // Extend 1 px into the body bottom edge so there is never a hairline seam at fractional DPIs.
        var tailBaseY = Math.Max(0, bodyBottom - 1);
        tailPoints[0] = new Point { X = (int)Math.Round(cx - halfTail), Y = tailBaseY };
        tailPoints[1] = new Point { X = (int)Math.Round(cx), Y = heightPx };
        tailPoints[2] = new Point { X = (int)Math.Round(cx + halfTail), Y = tailBaseY };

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

        // SetWindowRgn takes ownership of `combined` on success.
        if (SetWindowRgn(hWnd, combined, true) == 0)
        {
            _ = DeleteObject(combined);
        }
    }

    public static void PositionBubbleWindow(nint hWnd, PixelRect rect, bool show, bool activate)
    {
        if (hWnd == 0)
        {
            return;
        }

        var flags = SwpFrameChanged;
        if (show)
        {
            flags |= SwpShowWindow;
        }
        if (!activate)
        {
            flags |= SwpNoActivate;
        }

        _ = SetWindowPos(hWnd, HwndTopMost, rect.X, rect.Y, rect.Width, rect.Height, flags);
        if (activate)
        {
            _ = SetForegroundWindow(hWnd);
        }
    }

    public static void RaiseAndFocusBubbleWindow(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = SetWindowPos(hWnd, HwndTopMost, 0, 0, 0, 0, SwpNoMove | SwpNoSize | SwpShowWindow);
        _ = SetForegroundWindow(hWnd);
    }

    public static void PlayAttentionBeep()
    {
        _ = MessageBeep(MessageBeepOk);
    }

    public static bool IsWindowOwnedByCurrentProcess(nint hWnd)
    {
        if (hWnd == 0)
        {
            return false;
        }

        _ = GetWindowThreadProcessId(hWnd, out var pid);
        return pid != 0 && pid == (uint)Environment.ProcessId;
    }
}
