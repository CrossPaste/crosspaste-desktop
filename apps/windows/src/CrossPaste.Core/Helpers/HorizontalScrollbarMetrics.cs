namespace CrossPaste.Core;

/// <summary>
/// Pure geometry math for the bottom-docked horizontal card-strip scrollbar, matching macOS
/// <c>HorizontalStripScrollbar.swift</c> and Kotlin <c>SidePasteboardContentView.kt</c>
/// (<c>thickness = 6</c>, <c>minThumbWidth = 16</c>).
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
        var maxOffset = Math.Max(0.0, contentWidth - viewportWidth);
        if (maxOffset <= 1.0 || contentWidth <= 0.0 || viewportWidth <= 0.0 || trackWidth <= 0.0)
        {
            return new HorizontalScrollbarMetrics(
                IsScrollable: false,
                MaxScrollOffset: maxOffset,
                ThumbWidth: 0.0,
                ThumbOffsetX: 0.0);
        }

        var proportionalWidth = trackWidth * (viewportWidth / contentWidth);
        var clampedThumbWidth = Math.Min(trackWidth, Math.Max(minThumbWidth, proportionalWidth));
        var progress = Math.Clamp(contentOffsetX / maxOffset, 0.0, 1.0);
        var thumbOffsetX = (trackWidth - clampedThumbWidth) * progress;

        return new HorizontalScrollbarMetrics(
            IsScrollable: true,
            MaxScrollOffset: maxOffset,
            ThumbWidth: clampedThumbWidth,
            ThumbOffsetX: thumbOffsetX);
    }

    /// <summary>
    /// Maps a thumb leading position on the track back to a horizontal scroll offset.
    /// </summary>
    public static double ContentOffsetXForThumbOffset(
        double thumbOffsetX,
        double thumbWidth,
        double trackWidth,
        double maxScrollOffset)
    {
        var maxThumbOffset = Math.Max(0.0, trackWidth - thumbWidth);
        if (maxThumbOffset <= 0.0 || maxScrollOffset <= 0.0)
        {
            return 0.0;
        }

        var progress = Math.Clamp(thumbOffsetX / maxThumbOffset, 0.0, 1.0);
        return progress * maxScrollOffset;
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
