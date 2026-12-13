namespace CrossPaste.Core;

public enum TrayGuideTailEdge
{
    Bottom,
    Top,
    Left,
    Right,
}

public enum TrayAnchorSource
{
    OverflowChevron,
    TrayIcon,
    TrayNotifyArea,
    WorkAreaFallback,
}

/// <summary>
/// Physical-pixel geometry snapshot of the primary Windows taskbar and notification area used to
/// anchor the first-launch tray guide bubble.
/// </summary>
public readonly record struct TrayAnchorProbe(
    PixelRect MonitorBounds,
    PixelRect WorkArea,
    double DpiScale,
    bool IsTaskbarRightToLeft = false,
    PixelRect? TaskbarRect = null,
    PixelRect? TrayNotifyRect = null,
    PixelRect? OverflowChevronRect = null,
    PixelRect? TrayIconRect = null,
    bool ChevronProbeCompleted = true);

public readonly record struct TrayGuideAnchor(
    double AnchorX,
    double AnchorY,
    TrayGuideTailEdge TailEdge,
    TrayAnchorSource Source);

public readonly record struct TrayGuideBubblePlacement(
    PixelRect WindowRect,
    double TailCenterFraction,
    TrayGuideTailEdge TailEdge,
    TrayAnchorSource AnchorSource);

public readonly record struct TrayGuideAnimationSample(
    double OffsetXDip,
    double OffsetYDip,
    double ContentOpacity,
    double ArrowOffsetXDip,
    double ArrowOffsetYDip,
    double AccentBorderOpacity,
    bool IsAnimating);

/// <summary>
/// Pure geometry, 4-edge taskbar/chevron anchor resolution (bottom, top, left, right), and
/// animation-curve math for the Windows first-launch animated tray guide speech bubble.
/// </summary>
public static class TrayGuideBubbleMetrics
{
    public const string WindowTitle = "CrossPaste Tray Guide";

    public const double BodyWidth = 316.0;
    public const double DefaultBodyHeight = 148.0;
    public const double MinBodyHeight = 128.0;
    public const double MaxBodyHeight = 224.0;
    public const double CornerRadius = 14.0;
    public const double TailWidth = 22.0;
    public const double TailHeight = 11.0;

    /// <summary>Clearance between the bubble tail tip and the taskbar edge.</summary>
    public const double GapFromTaskbar = 6.0;

    /// <summary>Minimum horizontal/vertical inset from the work-area edge.</summary>
    public const double ScreenEdgeMargin = 12.0;

    /// <summary>Delay after first-launch startup before presenting the guide bubble.</summary>
    public const int ShowDelayMs = 450;

    /// <summary>Duration of the initial slide-in and fade-in entrance phase.</summary>
    public const double EntranceDurationMs = 340.0;

    /// <summary>Duration of the content fade-in within the entrance phase.</summary>
    public const double EntranceFadeDurationMs = 220.0;

    /// <summary>Initial travel offset (DIP) before gliding toward the tray chevron.</summary>
    public const double EntranceDropDip = 14.0;

    /// <summary>Duration of a single smooth pointing bob cycle.</summary>
    public const double BobCycleDurationMs = 1200.0;

    /// <summary>Travel amplitude (DIP) along the pointing axis for each bob cycle.</summary>
    public const double BobAmplitudeDip = 7.0;

    /// <summary>Number of pointing bob cycles before the bubble settles to rest.</summary>
    public const int BobCycleCount = 5;

    /// <summary>Maximum nudge (DIP) along the pointing axis for the inner pointing arrow cue.</summary>
    public const double InnerArrowAmplitudeDip = 3.5;

    /// <summary>Auto-dismiss timeout (ms) when the user neither hovers nor interacts.</summary>
    public const int AutoDismissMs = 18_000;

    /// <summary>Minimum remaining auto-dismiss window (ms) after the pointer leaves the bubble.</summary>
    public const int MinResumeDismissMs = 4_000;

    /// <summary>Fallback distance from the trailing horizontal work-area edge to the approximate chevron slot.</summary>
    public const double FallbackTrailingInsetDip = 180.0;

    /// <summary>Fallback distance from the bottom work-area edge to the approximate chevron slot on vertical taskbars.</summary>
    public const double FallbackVerticalBottomInsetDip = 140.0;

    /// <summary>Distance from the leading edge of <c>TrayNotifyWnd</c> to the hidden-icons chevron center.</summary>
    public const double TrayNotifyChevronInsetDip = 16.0;

    /// <summary>Maximum plausible width (DIP) of a single taskbar chevron or tray icon button.</summary>
    public const double MaxIconTargetWidthDip = 96.0;

    public const double MinTailFraction = 0.08;
    public const double MaxTailFraction = 0.92;

    public static double TotalAnimationDurationMs =>
        EntranceDurationMs + (BobCycleCount * BobCycleDurationMs);

    public static bool IsVerticalTaskbar(PixelRect? taskbarRect) =>
        taskbarRect is PixelRect tb && tb.Width > 0 && tb.Height > 0 && tb.Height > tb.Width;

    /// <summary>
    /// Returns <c>true</c> when the hidden-tray bubble guide should be displayed for
    /// <paramref name="probe"/>: skips only when the overflow-chevron probe completed without
    /// finding a chevron while CrossPaste's tray icon is already directly visible on the taskbar.
    /// When the chevron probe timed out or could not run (<c>ChevronProbeCompleted == false</c>),
    /// <c>TrayIconRect</c> may still be the Windows 11 overflow chevron rect for a hidden icon and
    /// is preserved so first-launch guidance is never silently dropped.
    /// </summary>
    public static bool ShouldShowBubble(TrayAnchorProbe probe)
    {
        if (probe.ChevronProbeCompleted && ResolveAnchor(probe).Source == TrayAnchorSource.TrayIcon)
        {
            return false;
        }

        return true;
    }

    public static TrayGuideAnchor ResolveAnchor(TrayAnchorProbe probe)
    {
        var scale = probe.DpiScale > 0 ? probe.DpiScale : 1.0;
        var monitor = probe.MonitorBounds;
        var work = probe.WorkArea.Width > 0 && probe.WorkArea.Height > 0
            ? probe.WorkArea
            : monitor;

        var tailEdge = DetectTailEdge(monitor, probe.TaskbarRect);
        var maxIconSizePx = Math.Max(16.0, MaxIconTargetWidthDip * scale);

        if (probe.OverflowChevronRect is PixelRect chevron
            && IsValidIconCandidate(chevron, monitor, probe.TaskbarRect, maxIconSizePx))
        {
            var (anchorX, anchorY) = ResolveTargetAnchorPoint(chevron, probe.TaskbarRect, work, tailEdge);
            return new TrayGuideAnchor(anchorX, anchorY, tailEdge, TrayAnchorSource.OverflowChevron);
        }

        if (probe.TrayIconRect is PixelRect icon
            && IsValidIconCandidate(icon, monitor, probe.TaskbarRect, maxIconSizePx))
        {
            var (anchorX, anchorY) = ResolveTargetAnchorPoint(icon, probe.TaskbarRect, work, tailEdge);
            return new TrayGuideAnchor(anchorX, anchorY, tailEdge, TrayAnchorSource.TrayIcon);
        }

        if (probe.TrayNotifyRect is PixelRect trayNotify
            && IsValidAreaCandidate(trayNotify, monitor))
        {
            if (tailEdge is TrayGuideTailEdge.Left or TrayGuideTailEdge.Right)
            {
                var chevronInsetPx = Math.Min(trayNotify.Height / 2.0, TrayNotifyChevronInsetDip * scale);
                var anchorX = ResolveVerticalAnchorEdgeX(trayNotify, probe.TaskbarRect, work, tailEdge);
                var anchorY = trayNotify.Y + chevronInsetPx;
                return new TrayGuideAnchor(anchorX, anchorY, tailEdge, TrayAnchorSource.TrayNotifyArea);
            }
            else
            {
                var chevronInsetPx = Math.Min(trayNotify.Width / 2.0, TrayNotifyChevronInsetDip * scale);
                var anchorX = probe.IsTaskbarRightToLeft
                    ? (trayNotify.X + trayNotify.Width) - chevronInsetPx
                    : trayNotify.X + chevronInsetPx;
                var anchorY = ResolveHorizontalAnchorEdgeY(trayNotify, probe.TaskbarRect, work, tailEdge);
                return new TrayGuideAnchor(anchorX, anchorY, tailEdge, TrayAnchorSource.TrayNotifyArea);
            }
        }

        if (tailEdge is TrayGuideTailEdge.Left or TrayGuideTailEdge.Right)
        {
            var fallbackX = tailEdge == TrayGuideTailEdge.Left ? work.X : work.X + work.Width;
            var verticalInsetPx = Math.Min(work.Height / 3.0, FallbackVerticalBottomInsetDip * scale);
            var fallbackY = (work.Y + work.Height) - verticalInsetPx;
            return new TrayGuideAnchor(fallbackX, fallbackY, tailEdge, TrayAnchorSource.WorkAreaFallback);
        }

        var fallbackInsetPx = Math.Min(work.Width / 3.0, FallbackTrailingInsetDip * scale);
        var horizFallbackX = probe.IsTaskbarRightToLeft
            ? work.X + fallbackInsetPx
            : (work.X + work.Width) - fallbackInsetPx;
        var horizFallbackY = tailEdge == TrayGuideTailEdge.Top
            ? work.Y
            : work.Y + work.Height;

        return new TrayGuideAnchor(horizFallbackX, horizFallbackY, tailEdge, TrayAnchorSource.WorkAreaFallback);
    }

    public static TrayGuideBubblePlacement ComputePlacement(
        TrayAnchorProbe probe,
        double? measuredBodyHeightDip = null)
    {
        var scale = probe.DpiScale > 0 ? probe.DpiScale : 1.0;
        var work = probe.WorkArea.Width > 0 && probe.WorkArea.Height > 0
            ? probe.WorkArea
            : probe.MonitorBounds;

        var anchor = ResolveAnchor(probe);

        var bodyHeightDip = measuredBodyHeightDip is double measured && !double.IsNaN(measured) && !double.IsInfinity(measured)
            ? Math.Clamp(measured, MinBodyHeight, MaxBodyHeight)
            : DefaultBodyHeight;

        var isSideTail = anchor.TailEdge is TrayGuideTailEdge.Left or TrayGuideTailEdge.Right;
        var windowWidthDip = isSideTail ? BodyWidth + TailHeight : BodyWidth;
        var windowHeightDip = isSideTail ? bodyHeightDip : bodyHeightDip + TailHeight;

        var widthPx = Math.Max(1, (int)Math.Round(windowWidthDip * scale));
        var heightPx = Math.Max(1, (int)Math.Round(windowHeightDip * scale));
        var marginPx = (int)Math.Round(ScreenEdgeMargin * scale);
        var gapPx = (int)Math.Round(GapFromTaskbar * scale);
        var bobReservePx = (int)Math.Ceiling(Math.Max(BobAmplitudeDip, EntranceDropDip) * scale);

        int x;
        int y;
        double tailFraction;

        if (isSideTail)
        {
            var minY = work.Y + marginPx;
            var maxY = Math.Max(minY, work.Y + work.Height - marginPx - heightPx);
            var idealY = anchor.AnchorY - (heightPx / 2.0);
            y = (int)Math.Round(Math.Clamp(idealY, minY, maxY));

            if (anchor.TailEdge == TrayGuideTailEdge.Left)
            {
                var idealX = (int)Math.Round(anchor.AnchorX) + gapPx;
                var minX = work.X + gapPx;
                var maxX = Math.Max(minX, work.X + work.Width - marginPx - bobReservePx - widthPx);
                x = Math.Clamp(idealX, minX, maxX);
            }
            else
            {
                var idealX = (int)Math.Round(anchor.AnchorX) - gapPx - widthPx;
                var minX = work.X + marginPx + bobReservePx;
                var maxX = Math.Max(minX, work.X + work.Width - gapPx - widthPx);
                x = Math.Clamp(idealX, minX, maxX);
            }

            var rawFraction = heightPx > 0 ? (anchor.AnchorY - y) / heightPx : 0.5;
            tailFraction = Math.Clamp(rawFraction, MinTailFraction, MaxTailFraction);
        }
        else
        {
            var minX = work.X + marginPx;
            var maxX = Math.Max(minX, work.X + work.Width - marginPx - widthPx);
            var idealX = anchor.AnchorX - (widthPx / 2.0);
            x = (int)Math.Round(Math.Clamp(idealX, minX, maxX));

            if (anchor.TailEdge == TrayGuideTailEdge.Top)
            {
                var idealY = (int)Math.Round(anchor.AnchorY) + gapPx;
                var minY = work.Y + gapPx;
                var maxY = Math.Max(minY, work.Y + work.Height - marginPx - bobReservePx - heightPx);
                y = Math.Clamp(idealY, minY, maxY);
            }
            else
            {
                var idealY = (int)Math.Round(anchor.AnchorY) - gapPx - heightPx;
                var minY = work.Y + marginPx + bobReservePx;
                var maxY = Math.Max(minY, work.Y + work.Height - gapPx - heightPx);
                y = Math.Clamp(idealY, minY, maxY);
            }

            var rawFraction = widthPx > 0 ? (anchor.AnchorX - x) / widthPx : 0.5;
            tailFraction = Math.Clamp(rawFraction, MinTailFraction, MaxTailFraction);
        }

        return new TrayGuideBubblePlacement(
            WindowRect: new PixelRect(x, y, widthPx, heightPx),
            TailCenterFraction: tailFraction,
            TailEdge: anchor.TailEdge,
            AnchorSource: anchor.Source);
    }

    public static TrayGuideAnimationSample EvaluateAnimationFrame(
        double elapsedMs,
        bool animationsEnabled,
        TrayGuideTailEdge tailEdge = TrayGuideTailEdge.Bottom)
    {
        if (!animationsEnabled)
        {
            return new TrayGuideAnimationSample(
                OffsetXDip: 0.0,
                OffsetYDip: 0.0,
                ContentOpacity: 1.0,
                ArrowOffsetXDip: 0.0,
                ArrowOffsetYDip: 0.0,
                AccentBorderOpacity: 0.45,
                IsAnimating: false);
        }

        // Unit vector pointing FROM the bubble TOWARD the taskbar chevron.
        var (dirX, dirY) = tailEdge switch
        {
            TrayGuideTailEdge.Top => (0.0, -1.0),
            TrayGuideTailEdge.Left => (-1.0, 0.0),
            TrayGuideTailEdge.Right => (1.0, 0.0),
            _ => (0.0, 1.0),
        };

        var clampedElapsed = Math.Max(0.0, elapsedMs);

        if (clampedElapsed < EntranceDurationMs)
        {
            var t = clampedElapsed / EntranceDurationMs;
            var eased = 1.0 - Math.Pow(1.0 - t, 3.0);
            var pullback = EntranceDropDip * (1.0 - eased);
            var opacity = Math.Clamp(clampedElapsed / EntranceFadeDurationMs, 0.0, 1.0);
            var accentOpacity = 0.25 + (0.55 * eased);
            return new TrayGuideAnimationSample(
                OffsetXDip: -pullback * dirX,
                OffsetYDip: -pullback * dirY,
                ContentOpacity: opacity,
                ArrowOffsetXDip: 0.0,
                ArrowOffsetYDip: 0.0,
                AccentBorderOpacity: accentOpacity,
                IsAnimating: true);
        }

        var bobTotalMs = BobCycleCount * BobCycleDurationMs;
        var bobElapsed = clampedElapsed - EntranceDurationMs;
        if (bobElapsed < bobTotalMs)
        {
            var phase = (bobElapsed % BobCycleDurationMs) / BobCycleDurationMs;
            // Smooth raised cosine wave: 0 -> 1 -> 0 with zero derivative at both endpoints.
            var lift = 0.5 * (1.0 - Math.Cos(2.0 * Math.PI * phase));
            var pullback = BobAmplitudeDip * lift;
            var arrowPush = InnerArrowAmplitudeDip * (1.0 - lift);
            var accentOpacity = 0.35 + (0.50 * (1.0 - lift));
            return new TrayGuideAnimationSample(
                OffsetXDip: -pullback * dirX,
                OffsetYDip: -pullback * dirY,
                ContentOpacity: 1.0,
                ArrowOffsetXDip: arrowPush * dirX,
                ArrowOffsetYDip: arrowPush * dirY,
                AccentBorderOpacity: accentOpacity,
                IsAnimating: true);
        }

        return new TrayGuideAnimationSample(
            OffsetXDip: 0.0,
            OffsetYDip: 0.0,
            ContentOpacity: 1.0,
            ArrowOffsetXDip: 0.0,
            ArrowOffsetYDip: 0.0,
            AccentBorderOpacity: 0.40,
            IsAnimating: false);
    }

    private static TrayGuideTailEdge DetectTailEdge(PixelRect monitor, PixelRect? taskbarRect)
    {
        if (taskbarRect is not PixelRect tb || tb.Width <= 0 || tb.Height <= 0)
        {
            return TrayGuideTailEdge.Bottom;
        }

        if (tb.Height > tb.Width)
        {
            if (monitor.Width > 0)
            {
                var tbCenterX = tb.X + (tb.Width / 2.0);
                var monitorCenterX = monitor.X + (monitor.Width / 2.0);
                return tbCenterX <= monitorCenterX ? TrayGuideTailEdge.Left : TrayGuideTailEdge.Right;
            }
            return tb.X <= 0 ? TrayGuideTailEdge.Left : TrayGuideTailEdge.Right;
        }

        if (monitor.Height > 0)
        {
            var tbCenterY = tb.Y + (tb.Height / 2.0);
            var monitorCenterY = monitor.Y + (monitor.Height / 2.0);
            if (tbCenterY < monitorCenterY)
            {
                return TrayGuideTailEdge.Top;
            }
        }

        return TrayGuideTailEdge.Bottom;
    }

    private static (double AnchorX, double AnchorY) ResolveTargetAnchorPoint(
        PixelRect target,
        PixelRect? taskbarRect,
        PixelRect workArea,
        TrayGuideTailEdge tailEdge)
    {
        if (tailEdge is TrayGuideTailEdge.Left or TrayGuideTailEdge.Right)
        {
            var anchorX = ResolveVerticalAnchorEdgeX(target, taskbarRect, workArea, tailEdge);
            var anchorY = target.Y + (target.Height / 2.0);
            return (anchorX, anchorY);
        }

        var horizX = target.X + (target.Width / 2.0);
        var horizY = ResolveHorizontalAnchorEdgeY(target, taskbarRect, workArea, tailEdge);
        return (horizX, horizY);
    }

    private static bool IsValidIconCandidate(
        PixelRect candidate,
        PixelRect monitor,
        PixelRect? taskbarRect,
        double maxIconSizePx)
    {
        if (candidate.Width <= 2
            || candidate.Height <= 2
            || candidate.Width > maxIconSizePx
            || candidate.Height > maxIconSizePx)
        {
            return false;
        }

        if (!IsWithinMonitor(candidate, monitor))
        {
            return false;
        }

        // Ignore collapsed/auto-hidden off-edge rects when a taskbar rect is present and visible.
        if (taskbarRect is PixelRect tb && tb.Width > 4 && tb.Height > 4)
        {
            var intersectsTaskbar = candidate.X < tb.X + tb.Width
                && candidate.X + candidate.Width > tb.X
                && candidate.Y < tb.Y + tb.Height
                && candidate.Y + candidate.Height > tb.Y;
            if (!intersectsTaskbar)
            {
                return false;
            }
        }

        return true;
    }

    private static bool IsValidAreaCandidate(PixelRect candidate, PixelRect monitor) =>
        candidate.Width > 4 && candidate.Height > 4 && IsWithinMonitor(candidate, monitor);

    private static bool IsWithinMonitor(PixelRect candidate, PixelRect monitor)
    {
        if (monitor.Width <= 0 || monitor.Height <= 0)
        {
            return true;
        }

        var centerX = candidate.X + (candidate.Width / 2.0);
        var centerY = candidate.Y + (candidate.Height / 2.0);
        return centerX >= monitor.X
            && centerX <= monitor.X + monitor.Width
            && centerY >= monitor.Y
            && centerY <= monitor.Y + monitor.Height;
    }

    private static double ResolveHorizontalAnchorEdgeY(
        PixelRect target,
        PixelRect? taskbarRect,
        PixelRect workArea,
        TrayGuideTailEdge tailEdge)
    {
        var isHorizontalTaskbar = taskbarRect is PixelRect htb
            && htb.Width > htb.Height
            && htb.Height > 4;

        if (tailEdge == TrayGuideTailEdge.Top)
        {
            var bottom = target.Y + target.Height;
            if (isHorizontalTaskbar && taskbarRect is PixelRect tb)
            {
                bottom = Math.Max(bottom, tb.Y + tb.Height);
            }
            return Math.Max(bottom, workArea.Y);
        }

        var top = target.Y;
        if (isHorizontalTaskbar && taskbarRect is PixelRect bottomTb)
        {
            top = Math.Min(top, bottomTb.Y);
        }
        return Math.Min(top, workArea.Y + workArea.Height);
    }

    private static double ResolveVerticalAnchorEdgeX(
        PixelRect target,
        PixelRect? taskbarRect,
        PixelRect workArea,
        TrayGuideTailEdge tailEdge)
    {
        var isVerticalTaskbar = taskbarRect is PixelRect vtb
            && vtb.Height > vtb.Width
            && vtb.Width > 4;

        if (tailEdge == TrayGuideTailEdge.Left)
        {
            var right = target.X + target.Width;
            if (isVerticalTaskbar && taskbarRect is PixelRect leftTb)
            {
                right = Math.Max(right, leftTb.X + leftTb.Width);
            }
            return Math.Max(right, workArea.X);
        }

        var left = target.X;
        if (isVerticalTaskbar && taskbarRect is PixelRect rightTb)
        {
            left = Math.Min(left, rightTb.X);
        }
        return Math.Min(left, workArea.X + workArea.Width);
    }
}
