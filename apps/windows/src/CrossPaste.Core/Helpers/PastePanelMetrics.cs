using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Physical pixel bounds and effective DPI scale of a Windows display monitor.
/// </summary>
public readonly record struct DisplayMonitorInfo(
    PixelRect MonitorBounds,
    PixelRect WorkArea,
    double DpiScale);

/// <summary>
/// A top-level window seen while walking the Windows Z-order front-to-back on the floating
/// button's monitor (1:1 port of Kotlin <c>FullscreenStack.kt</c>).
/// </summary>
public readonly record struct StackedWindowInfo(bool IsFullscreen, bool IsOrdinary);

/// <summary>
/// Ordered entries in the floating paste panel button's right-click context menu, matching
/// Kotlin <c>PastePanelButtonWindow.kt</c>.
/// </summary>
public enum PastePanelButtonMenuEntry
{
    ShowMain,
    Settings,
    ShortcutKeys,
    Separator,
    HidePastePanelButton,
    Quit,
}

/// <summary>
/// Exact 1:1 geometry, timing, brand color, fullscreen-stack, and menu specifications for the
/// Floating Paste Panel (<c>CrossPaste Paste Panel</c>) and its edge-docked button
/// (<c>CrossPaste Paste Panel Button</c>), ported from Kotlin <c>DesktopAppSize.kt</c>,
/// <c>PastePanelButtonContent.kt</c>, <c>PastePanelContent.kt</c>, <c>CrossPasteBrand.kt</c>,
/// <c>FullscreenStack.kt</c>, and <c>WindowsFullscreenProbe.kt</c>.
/// </summary>
public static class PastePanelMetrics
{
    public const string ButtonWindowTitle = "CrossPaste Paste Panel Button";
    public const string PanelWindowTitle = "CrossPaste Paste Panel";

    public const double PanelWidth = 300.0;
    public const double PanelHeight = 420.0;
    public const double RowHeight = 44.0;
    public const double PanelCornerRadius = 12.0;
    public const double PanelGap = 16.0;
    public const double EdgeInset = 16.0;

    public const double NormalButtonSize = 48.0;
    public const double SmallButtonSize = 36.0;
    public const double ButtonIdleAlpha = 0.6;
    public const double ButtonGlyphFraction = 0.55;
    public const double ButtonDragThresholdDip = 4.0;
    public const double AcrylicTintAlpha = 0.6;

    public const double RowIconSize = 24.0;
    public const double RowHorizontalPadding = 16.0;
    public const double RowIconTextSpacing = 12.0;

    public const uint PageSize = 50;
    public const int LoadMoreThreshold = 5;
    public const int RepeatPressGuardMs = 500;
    public const int FullscreenPollIntervalMs = 500;
    public const int ScrollbarLingerMs = 1000;

    // Exact Kotlin CrossPasteBrand.gradient stops (top-to-bottom).
    public const uint BrandGradientTopArgb = 0xFF35_88FCu;
    public const uint BrandGradientMidArgb = 0xFF17_58FEu;
    public const uint BrandGradientBottomArgb = 0xFF08_42FCu;

    public static readonly PastePanelButtonMenuEntry[] OrderedButtonMenuEntries =
    [
        PastePanelButtonMenuEntry.ShowMain,
        PastePanelButtonMenuEntry.Settings,
        PastePanelButtonMenuEntry.ShortcutKeys,
        PastePanelButtonMenuEntry.Separator,
        PastePanelButtonMenuEntry.HidePastePanelButton,
        PastePanelButtonMenuEntry.Separator,
        PastePanelButtonMenuEntry.Quit,
    ];

    public static string? MenuLocalizationKey(PastePanelButtonMenuEntry entry) => entry switch
    {
        PastePanelButtonMenuEntry.ShowMain => "show_main",
        PastePanelButtonMenuEntry.Settings => "settings",
        PastePanelButtonMenuEntry.ShortcutKeys => "shortcut_keys",
        PastePanelButtonMenuEntry.HidePastePanelButton => "hide_paste_panel_button",
        PastePanelButtonMenuEntry.Quit => "quit",
        _ => null,
    };

    private static UiLayoutRect ToUiRect(PixelRect rect) =>
        new(rect.X, rect.Y, rect.Width, rect.Height);

    private static PixelRect FromUiRect(UiLayoutRect rect) =>
        new(
            X: (int)Math.Round(rect.X),
            Y: (int)Math.Round(rect.Y),
            Width: (int)Math.Round(rect.Width),
            Height: (int)Math.Round(rect.Height));

    public static double ButtonSizeDip(PastePanelButtonSize size) =>
        CrosspasteFfiMethods.PastePanelButtonSize(size);

    public static int ButtonSizePixels(PastePanelButtonSize size, double dpiScale)
    {
        var safeScale = dpiScale > 0 ? dpiScale : 1.0;
        return Math.Max(1, (int)Math.Round(ButtonSizeDip(size) * safeScale));
    }

    public static int ScaleDipToPixels(double dip, double dpiScale)
    {
        var safeScale = dpiScale > 0 ? dpiScale : 1.0;
        return Math.Max(1, (int)Math.Round(dip * safeScale));
    }

    /// <summary>
    /// Initial floating button rect docked to the right edge of <paramref name="workArea"/>
    /// with a <c>16 dip</c> inset, vertically centered (matches Kotlin
    /// <c>DesktopAppSize.getPastePanelButtonWindowState</c>).
    /// </summary>
    public static PixelRect DefaultButtonPixelRect(
        PixelRect workArea,
        double dpiScale,
        PastePanelButtonSize size)
    {
        var safeScale = dpiScale > 0 ? dpiScale : 1.0;
        var buttonPx = ButtonSizePixels(size, safeScale);
        var insetPx = (int)Math.Round(EdgeInset * safeScale);
        return FromUiRect(CrosspasteFfiMethods.PastePanelDefaultButtonRect(
            ToUiRect(workArea),
            buttonPx,
            insetPx,
            clampToUsable: true));
    }

    /// <summary>
    /// Applies a new button size while anchoring its top-left corner, matching Kotlin
    /// <c>DesktopAppWindowManager.resizePastePanelButton</c>.
    /// </summary>
    public static PixelRect ResizedButtonPixelRect(
        PixelRect currentRect,
        double dpiScale,
        PastePanelButtonSize newSize)
    {
        var buttonPx = ButtonSizePixels(newSize, dpiScale);
        return FromUiRect(CrosspasteFfiMethods.PastePanelResizedButtonRect(
            ToUiRect(currentRect),
            buttonPx,
            yAxisUp: false));
    }

    /// <summary>
    /// Places the <c>300 × 420</c> panel to the left of <paramref name="buttonRect"/> with a
    /// <c>16 dip</c> gap when that fits inside <paramref name="workArea"/>, otherwise to its
    /// right; top-aligned with the button and clamped so the full panel stays on screen
    /// (1:1 port of Kotlin <c>pastePanelPositionBeside</c>).
    /// </summary>
    public static PixelRect PanelPixelRectBeside(
        PixelRect buttonRect,
        PixelRect workArea,
        double dpiScale)
    {
        var safeScale = dpiScale > 0 ? dpiScale : 1.0;
        var panelW = ScaleDipToPixels(PanelWidth, safeScale);
        var panelH = ScaleDipToPixels(PanelHeight, safeScale);
        var gapPx = (int)Math.Round(PanelGap * safeScale);
        return FromUiRect(CrosspasteFfiMethods.PastePanelRectBeside(
            ToUiRect(buttonRect),
            ToUiRect(workArea),
            panelW,
            panelH,
            gapPx,
            yAxisUp: false));
    }

    /// <summary>
    /// Returns <c>true</c> when <paramref name="rect"/>'s center lies inside any monitor's
    /// bounds (matches Kotlin <c>DesktopAppSize.isOnAnyDisplay</c>).
    /// </summary>
    public static bool IsRectOnAnyDisplay(
        PixelRect rect,
        IReadOnlyList<DisplayMonitorInfo> displays) =>
        FindDisplayContaining(rect, displays) is not null;

    /// <summary>
    /// Finds the monitor whose bounds contain <paramref name="rect"/>'s center, or <c>null</c>
    /// if the display has been unplugged.
    /// </summary>
    public static DisplayMonitorInfo? FindDisplayContaining(
        PixelRect rect,
        IReadOnlyList<DisplayMonitorInfo> displays)
    {
        var centerX = rect.X + rect.Width / 2;
        var centerY = rect.Y + rect.Height / 2;
        for (var i = 0; i < displays.Count; i++)
        {
            var m = displays[i].MonitorBounds;
            if (centerX >= m.X
                && centerX < m.X + m.Width
                && centerY >= m.Y
                && centerY < m.Y + m.Height)
            {
                return displays[i];
            }
        }
        return null;
    }

    /// <summary>
    /// Returns <c>true</c> once pointer movement exceeds the scaled touch slop threshold.
    /// </summary>
    public static bool ExceedsDragThreshold(int dxPixels, int dyPixels, double dpiScale)
    {
        var safeScale = dpiScale > 0 ? dpiScale : 1.0;
        var threshold = ButtonDragThresholdDip * safeScale;
        return Math.Sqrt((double)dxPixels * dxPixels + (double)dyPixels * dyPixels) > threshold;
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>WindowsFullscreenProbe.fillsMonitor</c>.
    /// Chromium browsers occasionally leave a full-screen window 1 px short of the monitor,
    /// whereas a maximized window overhangs the monitor by its invisible resize border and
    /// does not stay contained inside <paramref name="monitorBounds"/>.
    /// </summary>
    public static bool WindowFillsMonitor(PixelRect windowBounds, PixelRect monitorBounds)
    {
        if (windowBounds.Width <= 0 || windowBounds.Height <= 0
            || monitorBounds.Width <= 0 || monitorBounds.Height <= 0)
        {
            return false;
        }

        var windowRight = windowBounds.X + windowBounds.Width;
        var windowBottom = windowBounds.Y + windowBounds.Height;
        var monitorRight = monitorBounds.X + monitorBounds.Width;
        var monitorBottom = monitorBounds.Y + monitorBounds.Height;

        var contained = windowBounds.X >= monitorBounds.X
            && windowBounds.Y >= monitorBounds.Y
            && windowRight <= monitorRight
            && windowBottom <= monitorBottom;

        return contained
            && windowBounds.Width >= monitorBounds.Width - 1
            && windowBounds.Height >= monitorBounds.Height - 1;
    }

    public static bool RectsIntersect(PixelRect a, PixelRect b)
    {
        if (a.Width <= 0 || a.Height <= 0 || b.Width <= 0 || b.Height <= 0)
        {
            return false;
        }

        return a.X < b.X + b.Width
            && a.X + a.Width > b.X
            && a.Y < b.Y + b.Height
            && a.Y + a.Height > b.Y;
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>FullscreenStack.isFullscreenOnTop</c>: walks windows front-to-back,
    /// looking past overlays and owned popups (<c>IsOrdinary == false</c>), returning <c>true</c>
    /// if a full-screen window is reached before any ordinary window in front of it.
    /// </summary>
    public static bool IsFullscreenOnTop(IEnumerable<StackedWindowInfo> windowsFrontToBack) =>
        CrosspasteFfiMethods.IsFullscreenWindowOnTop(
            windowsFrontToBack
                .Select(static w => new StackedWindowEntry(w.IsFullscreen, w.IsOrdinary))
                .ToArray());
}

/// <summary>
/// Single-line row title formatter for the Floating Paste Panel, matching Kotlin
/// <c>PastePanelContent.kt</c>.
/// </summary>
public static class PastePanelRowFormatter
{
    public static string FormatRowTitle(PasteCardViewModel card, string localizedTypeName) =>
        CrosspasteFfiMethods.FormatPastePanelRowTitle(
            card.Title,
            card.Preview,
            card.IsLoading,
            localizedTypeName);

    public static string CollapseWhitespace(string? text) =>
        CrosspasteFfiMethods.CollapseWhitespace(text ?? string.Empty);
}
