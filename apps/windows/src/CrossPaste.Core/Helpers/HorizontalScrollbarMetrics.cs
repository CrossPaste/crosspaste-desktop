using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Pure geometry math for the bottom-docked horizontal card-strip scrollbar, matching macOS
/// <c>HorizontalStripScrollbar.swift</c> and Kotlin <c>SidePasteboardContentView.kt</c>
/// (<c>thickness = 6</c>, <c>minThumbWidth = 16</c>), backed by <c>crosspaste-ui-core</c>.
/// </summary>
public readonly record struct HorizontalScrollbarMetrics(
    bool IsScrollable,
    double MaxScrollOffset,
    double ThumbWidth,
    double ThumbOffsetX)
{
    public const double Thickness = 6.0;
    public const double CornerRadius = 3.0;
    public const double MinThumbWidth = 16.0;
    public const double HitAreaHeight = 10.0;
    public const double BottomInset = 2.0;
    public const double HorizontalInset = 4.0;

    public static HorizontalScrollbarMetrics Calculate(
        double contentOffsetX,
        double viewportWidth,
        double contentWidth,
        double trackWidth,
        double minThumbWidth = MinThumbWidth)
    {
        var m = CrosspasteFfiMethods.ComputeScrollbarMetrics(
            contentOffset: contentOffsetX,
            viewportLength: viewportWidth,
            contentLength: contentWidth,
            trackLength: trackWidth,
            minThumbLength: minThumbWidth);
        return new HorizontalScrollbarMetrics(
            IsScrollable: m.IsScrollable,
            MaxScrollOffset: m.MaxScrollOffset,
            ThumbWidth: m.ThumbLength,
            ThumbOffsetX: m.ThumbOffset);
    }

    /// <summary>
    /// Maps a thumb leading position on the track back to a horizontal scroll offset.
    /// </summary>
    public static double ContentOffsetXForThumbOffset(
        double thumbOffsetX,
        double thumbWidth,
        double trackWidth,
        double maxScrollOffset) =>
        CrosspasteFfiMethods.ScrollbarContentOffsetForThumb(
            thumbOffset: thumbOffsetX,
            thumbLength: thumbWidth,
            trackLength: trackWidth,
            maxScrollOffset: maxScrollOffset);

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
        CrosspasteFfiMethods.ScrollbarShouldShowThumb(
            isScrollable: isScrollable,
            autoHide: autoHideScrollBars,
            isTemporarilyVisible: isTemporarilyVisible,
            isHovered: isHovered,
            isDragging: isDragging);
}
