using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Pure geometry math for the trailing overlay vertical scrollbar used in floating panels,
/// matching macOS <c>VerticalOverlayScrollbar.swift</c> and Kotlin <c>PastePanelContent.kt</c>
/// (<c>thickness = 6</c>, <c>minThumbHeight = 24</c>), backed by <c>crosspaste-ui-core</c>.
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
        CrosspasteFfiMethods.VerticalScrollbarWheelStepDip(viewportHeight);

    public static VerticalScrollbarMetrics Calculate(
        double contentOffsetY,
        double viewportHeight,
        double contentHeight,
        double trackHeight,
        double minThumbHeight = MinThumbHeight)
    {
        var m = CrosspasteFfiMethods.ComputeScrollbarMetrics(
            contentOffset: contentOffsetY,
            viewportLength: viewportHeight,
            contentLength: contentHeight,
            trackLength: trackHeight,
            minThumbLength: minThumbHeight);
        return new VerticalScrollbarMetrics(
            IsScrollable: m.IsScrollable,
            MaxScrollOffset: m.MaxScrollOffset,
            ThumbHeight: m.ThumbLength,
            ThumbOffsetY: m.ThumbOffset);
    }

    /// <summary>
    /// Maps a thumb top position on the track back to a vertical scroll offset.
    /// </summary>
    public static double ContentOffsetYForThumbOffset(
        double thumbOffsetY,
        double thumbHeight,
        double trackHeight,
        double maxScrollOffset) =>
        CrosspasteFfiMethods.ScrollbarContentOffsetForThumb(
            thumbOffset: thumbOffsetY,
            thumbLength: thumbHeight,
            trackLength: trackHeight,
            maxScrollOffset: maxScrollOffset);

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
    /// Determines whether the vertical scrollbar thumb should be visible, honoring Windows'
    /// <c>UISettings.AutoHideScrollBars</c> accessibility preference.
    /// </summary>
    public static bool ShouldShowThumb(
        bool isScrollable,
        bool autoHideScrollBars,
        bool isTemporarilyVisible,
        bool isHovered,
        bool isDragging) =>
        CrosspasteFfiMethods.ScrollbarShouldShowThumb(
            isScrollable: isScrollable,
            autoHide: autoHideScrollBars,
            isTemporarilyVisible: isTemporarilyVisible,
            isHovered: isHovered,
            isDragging: isDragging);
}
