using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Action produced by <see cref="HorizontalWheelScrollTranslator"/> for a pointer wheel event.
/// </summary>
public enum HorizontalWheelScrollActionKind
{
    /// <summary>Let WinUI's native horizontal <c>ScrollViewer</c> / DirectManipulation handle the event.</summary>
    PassThrough,
    /// <summary>Apply <c>DeltaX</c> immediately with <c>disableAnimation: true</c> (1:1 touchpad tracking).</summary>
    ApplyImmediate,
    /// <summary>Accumulate <c>DeltaX</c> into the display-synced smooth wheel animator.</summary>
    SmoothDelta,
}

public readonly record struct HorizontalWheelScrollAction(
    HorizontalWheelScrollActionKind Kind,
    double DeltaX);

/// <summary>
/// Stateful per-gesture translator mapping vertical mouse wheel ticks and Windows Precision Touchpad
/// scroll streams onto horizontal card-strip scroll offsets.
/// </summary>
/// <remarks>
/// Mirrors macOS <c>HorizontalWheelScrollTranslator</c> and Linux <c>HorizontalWheelScrollTranslator</c>:
/// <list type="bullet">
/// <item>Discrete mouse-wheel detents (<c>|delta| &gt;= 120</c>) route into target-accumulated
/// display-synced smoothing instead of restarting <c>ChangeView</c> from mid-animation offset.</item>
/// <item>Continuous Precision Touchpad vertical deltas (<c>|delta| &lt; 120</c>) lock axis per gesture
/// and apply immediately (<c>disableAnimation: true</c>) without fighting native horizontal swipes.</item>
/// </list>
/// </remarks>
public sealed class HorizontalWheelScrollTranslator
{
    public const int StandardWheelDetent = 120;
    public const double DefaultDeltaScale = 0.75;
    public const double SmoothTauSeconds = 0.055;
    public const double SnapEpsilonPx = 0.5;
    public const double ExternalYieldEpsilonPx = 1.5;
    private const long GestureAxisLockTimeoutMs = 120;

    private enum LockedAxis
    {
        None,
        Horizontal,
        Vertical,
    }

    private readonly double _deltaScale;
    private LockedAxis _lockedAxis = LockedAxis.None;
    private long _lastEventMs;

    public HorizontalWheelScrollTranslator(double deltaScale = DefaultDeltaScale)
    {
        _deltaScale = deltaScale;
    }

    public void Reset()
    {
        _lockedAxis = LockedAxis.None;
        _lastEventMs = 0;
    }

    public HorizontalWheelScrollAction Translate(
        bool isHorizontalWheel,
        int mouseWheelDelta,
        long nowMs)
    {
        if (mouseWheelDelta == 0)
        {
            return new HorizontalWheelScrollAction(HorizontalWheelScrollActionKind.PassThrough, 0.0);
        }

        if (_lastEventMs > 0 && nowMs - _lastEventMs > GestureAxisLockTimeoutMs)
        {
            _lockedAxis = LockedAxis.None;
        }
        _lastEventMs = nowMs;

        var absDelta = Math.Abs(mouseWheelDelta);
        var isDiscreteDetent = !isHorizontalWheel
            && absDelta >= StandardWheelDetent
            && (absDelta % StandardWheelDetent) == 0;

        if (isDiscreteDetent)
        {
            _lockedAxis = LockedAxis.None;
            // Positive MouseWheelDelta (scroll up) scrolls left (negative offset); scroll down scrolls right.
            return new HorizontalWheelScrollAction(
                HorizontalWheelScrollActionKind.SmoothDelta,
                -mouseWheelDelta * _deltaScale);
        }

        // Continuous Precision Touchpad / high-res smooth wheel stream.
        if (_lockedAxis == LockedAxis.None)
        {
            _lockedAxis = isHorizontalWheel ? LockedAxis.Horizontal : LockedAxis.Vertical;
        }

        if (_lockedAxis == LockedAxis.Horizontal)
        {
            return new HorizontalWheelScrollAction(HorizontalWheelScrollActionKind.PassThrough, 0.0);
        }

        if (isHorizontalWheel)
        {
            // Ignore incidental horizontal jitter while locked to a vertical two-finger swipe.
            return new HorizontalWheelScrollAction(HorizontalWheelScrollActionKind.ApplyImmediate, 0.0);
        }

        return new HorizontalWheelScrollAction(
            HorizontalWheelScrollActionKind.ApplyImmediate,
            -mouseWheelDelta * _deltaScale);
    }

    /// <summary>
    /// Computes one frame of display-synced exponential easing toward <paramref name="target"/>.
    /// </summary>
    public static (double NextValue, bool ReachedTarget) StepSmoothScroll(
        double current,
        double target,
        double dtSeconds)
    {
        var diff = target - current;
        if (Math.Abs(diff) <= SnapEpsilonPx)
        {
            return (target, true);
        }

        var clampedDt = Math.Clamp(dtSeconds, 0.001, 0.050);
        var alpha = 1.0 - Math.Exp(-clampedDt / SmoothTauSeconds);
        var next = current + diff * alpha;
        if (Math.Abs(target - next) <= SnapEpsilonPx)
        {
            return (target, true);
        }

        return (next, false);
    }
}

/// <summary>
/// Pure fixed-stride viewport virtualization math for the uniform square horizontal card strip,
/// backed by <c>crosspaste-ui-core</c> via <c>crosspaste-ffi</c>.
/// </summary>
public readonly record struct CardStripVirtualWindow(int StartIndex, int EndIndexExclusive)
{
    public static int DefaultBufferCards =>
        (int)CrosspasteFfiMethods.VirtualStripDefaultOverscanCards();

    public int Count => Math.Max(0, EndIndexExclusive - StartIndex);

    public bool Contains(int index) => index >= StartIndex && index < EndIndexExclusive;

    public static bool ShouldUpdateDimension(double current, double target, double epsilon = 0.5) =>
        double.IsNaN(current) || double.IsInfinity(current) || Math.Abs(current - target) > epsilon;

    private static UiVirtualStripMetrics MakeMetrics(
        int itemCount,
        bool showHasMoreSlot,
        double cardSize,
        double spacing,
        bool isRightToLeft = false)
    {
        var sanitizedCardSize = double.IsFinite(cardSize) ? Math.Max(1.0, cardSize) : 1.0;
        var sanitizedSpacing = double.IsFinite(spacing) ? Math.Max(0.0, spacing) : 0.0;
        var stride = Math.Max(1.0, sanitizedCardSize + sanitizedSpacing);
        return new UiVirtualStripMetrics(
            ItemCount: (uint)Math.Max(0, itemCount),
            CardSize: sanitizedCardSize,
            Spacing: sanitizedSpacing,
            LeadingPadding: sanitizedSpacing,
            TrailingPadding: sanitizedSpacing,
            ExtraTrailingWidth: showHasMoreSlot ? stride : 0.0,
            IsRtl: isRightToLeft);
    }

    public static double ComputeCardLeft(int index, double cardSize, double spacing)
    {
        var safeIndex = Math.Max(0, index);
        var metrics = MakeMetrics(
            itemCount: safeIndex + 1,
            showHasMoreSlot: false,
            cardSize: cardSize,
            spacing: spacing);
        return CrosspasteFfiMethods.ComputeVirtualCardOriginX(
            metrics,
            (uint)safeIndex,
            viewportWidth: 0.0);
    }

    public static double ComputeContentWidth(
        int itemCount,
        bool showHasMoreSlot,
        double cardSize,
        double spacing) =>
        CrosspasteFfiMethods.ComputeVirtualStripContentWidth(
            MakeMetrics(itemCount, showHasMoreSlot, cardSize, spacing));

    public static CardStripVirtualWindow Calculate(
        int itemCount,
        double horizontalOffset,
        double viewportWidth,
        double cardSize,
        double spacing,
        int? bufferCards = null)
    {
        if (itemCount <= 0)
        {
            return new CardStripVirtualWindow(0, 0);
        }

        var overscan = (uint)Math.Max(0, bufferCards ?? DefaultBufferCards);
        var window = CrosspasteFfiMethods.ComputeVirtualStripWindow(
            MakeMetrics(itemCount, showHasMoreSlot: false, cardSize, spacing),
            scrollOffsetX: horizontalOffset,
            viewportWidth: viewportWidth,
            overscanCards: overscan,
            useUnmeasuredFallback: true);
        return new CardStripVirtualWindow((int)window.MountedStart, (int)window.MountedEnd);
    }

    public static bool ShouldTriggerPagination(
        double horizontalOffset,
        double viewportWidth,
        double contentWidth,
        bool hasMore,
        bool isRightToLeft = false) =>
        CrosspasteFfiMethods.ShouldTriggerVirtualPagination(
            scrollOffsetX: horizontalOffset,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth,
            hasMore: hasMore,
            isRtl: isRightToLeft);
}
