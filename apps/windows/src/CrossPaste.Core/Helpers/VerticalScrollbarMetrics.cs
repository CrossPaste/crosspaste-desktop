namespace CrossPaste.Core;

/// <summary>
/// Pure geometry math for the trailing overlay vertical scrollbar used in floating panels,
/// matching macOS <c>VerticalOverlayScrollbar.swift</c> and Kotlin <c>PastePanelContent.kt</c>
/// (<c>thickness = 6</c>, <c>minThumbHeight = 24</c>).
/// </summary>
public readonly record struct VerticalScrollbarMetrics(
    bool IsScrollable,
    double MaxScrollOffset,
    double ThumbHeight,
    double ThumbOffsetY)
{
    public const double Thickness = 6.0;
    public const double CornerRadius = 3.0;
    public const double MinThumbHeight = 24.0;
    public const double HitAreaWidth = 12.0;
    public const double TrailingInset = 3.0;
    public const double VerticalInset = 6.0;
    public const int StandardWheelDetent = 120;
    public const double DefaultWheelScrollStepDip = 48.0;
    public const double ViewportWheelStepFraction = 0.15;

    /// <summary>
    /// Computes the per-detent vertical scroll step matching WinUI <c>ScrollViewer</c>'s
    /// viewport-scaled default (<c>max(48, viewportHeight * 0.15)</c>).
    /// </summary>
    public static double WheelScrollStepDip(double viewportHeight) =>
        Math.Max(DefaultWheelScrollStepDip, Math.Max(0.0, viewportHeight) * ViewportWheelStepFraction);

    public static VerticalScrollbarMetrics Calculate(
        double contentOffsetY,
        double viewportHeight,
        double contentHeight,
        double trackHeight,
        double minThumbHeight = MinThumbHeight)
    {
        var maxOffset = Math.Max(0.0, contentHeight - viewportHeight);
        if (maxOffset <= 1.0 || contentHeight <= 0.0 || viewportHeight <= 0.0 || trackHeight <= 0.0)
        {
            return new VerticalScrollbarMetrics(
                IsScrollable: false,
                MaxScrollOffset: maxOffset,
                ThumbHeight: 0.0,
                ThumbOffsetY: 0.0);
        }

        var proportionalHeight = trackHeight * (viewportHeight / contentHeight);
        var clampedThumbHeight = Math.Min(trackHeight, Math.Max(minThumbHeight, proportionalHeight));
        var progress = Math.Clamp(contentOffsetY / maxOffset, 0.0, 1.0);
        var thumbOffsetY = (trackHeight - clampedThumbHeight) * progress;

        return new VerticalScrollbarMetrics(
            IsScrollable: true,
            MaxScrollOffset: maxOffset,
            ThumbHeight: clampedThumbHeight,
            ThumbOffsetY: thumbOffsetY);
    }

    /// <summary>
    /// Maps a thumb top position on the track back to a vertical scroll offset.
    /// </summary>
    public static double ContentOffsetYForThumbOffset(
        double thumbOffsetY,
        double thumbHeight,
        double trackHeight,
        double maxScrollOffset)
    {
        var maxThumbOffset = Math.Max(0.0, trackHeight - thumbHeight);
        if (maxThumbOffset <= 0.0 || maxScrollOffset <= 0.0)
        {
            return 0.0;
        }

        var progress = Math.Clamp(thumbOffsetY / maxThumbOffset, 0.0, 1.0);
        return progress * maxScrollOffset;
    }

    /// <summary>
    /// Computes the next clamped vertical scroll offset for a vertical <c>MouseWheelDelta</c>.
    /// Positive <paramref name="mouseWheelDelta"/> scrolls upward (toward offset 0); negative
    /// scrolls downward (toward <paramref name="maxScrollOffset"/>).
    /// </summary>
    public static double NextOffsetForWheelDelta(
        double currentOffsetY,
        int mouseWheelDelta,
        double maxScrollOffset,
        double stepPerDetent = DefaultWheelScrollStepDip)
    {
        var clampedMax = Math.Max(0.0, maxScrollOffset);
        if (clampedMax <= 0.0 || mouseWheelDelta == 0)
        {
            return Math.Clamp(currentOffsetY, 0.0, clampedMax);
        }

        var deltaY = -(mouseWheelDelta / (double)StandardWheelDetent) * stepPerDetent;
        return Math.Clamp(currentOffsetY + deltaY, 0.0, clampedMax);
    }

    /// <summary>
    /// Determines whether the scrollbar thumb should be visible, honoring Windows'
    /// <c>UISettings.AutoHideScrollBars</c> accessibility preference.
    /// </summary>
    public static bool ShouldShowThumb(
        bool isScrollable,
        bool autoHideScrollBars,
        bool isTemporarilyVisible,
        bool isHovered,
        bool isDragging) =>
        isScrollable && (!autoHideScrollBars || isTemporarilyVisible || isHovered || isDragging);
}
