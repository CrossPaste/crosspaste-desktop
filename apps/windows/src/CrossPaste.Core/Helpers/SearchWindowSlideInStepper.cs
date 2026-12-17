namespace CrossPaste.Core;

public readonly record struct SearchWindowSlideInFrame(
    double TransformY,
    int RegionTopPx,
    bool IsCompleted);

/// <summary>
/// Frame stepper for the Windows Search Window bottom-up slide-in reveal.
/// </summary>
/// <remarks>
/// WinUI 3 <c>TranslateTransform.Y</c> updates commit to DirectComposition on the frame after
/// <c>CompositionTarget.Rendering</c>, whereas Win32 <c>SetWindowRgn</c> takes effect synchronously
/// in DWM. Lagging the applied <c>RegionTopPx</c> by one rendering tick keeps the acrylic backdrop
/// reveal edge phase-aligned with the visible XAML content and holds the final region clear until
/// the <c>TransformY = 0</c> frame has scanned out.
/// </remarks>
public sealed class SearchWindowSlideInStepper
{
    public const double DefaultDurationSeconds = 0.15;
    public const double DefaultFirstTickLeadSeconds = 0.016;

    private readonly double _durationSeconds;
    private readonly double _firstTickLeadSeconds;
    private bool _isActive;
    private bool _hasStartedClock;
    private bool _awaitingFinalRegionClear;
    private long _startTimestamp;
    private double _startOffsetY;
    private int _pixelHeight;
    private int _pendingRegionTopPx;

    public SearchWindowSlideInStepper(
        double durationSeconds = DefaultDurationSeconds,
        double firstTickLeadSeconds = DefaultFirstTickLeadSeconds)
    {
        _durationSeconds = double.IsFinite(durationSeconds) && durationSeconds > 0.0
            ? durationSeconds
            : DefaultDurationSeconds;
        var safeLead = double.IsFinite(firstTickLeadSeconds) ? firstTickLeadSeconds : DefaultFirstTickLeadSeconds;
        _firstTickLeadSeconds = Math.Clamp(safeLead, 0.0, _durationSeconds * 0.5);
    }

    public bool IsActive => _isActive;

    public void Start(double startOffsetY, int pixelHeight)
    {
        if (!double.IsFinite(startOffsetY) || startOffsetY <= 0.0 || pixelHeight <= 0)
        {
            Reset();
            return;
        }

        _isActive = true;
        _hasStartedClock = false;
        _awaitingFinalRegionClear = false;
        _startTimestamp = 0;
        _startOffsetY = startOffsetY;
        _pixelHeight = pixelHeight;
        _pendingRegionTopPx = pixelHeight;
    }

    public void Reset()
    {
        _isActive = false;
        _hasStartedClock = false;
        _awaitingFinalRegionClear = false;
        _startTimestamp = 0;
        _startOffsetY = 0.0;
        _pixelHeight = 0;
        _pendingRegionTopPx = 0;
    }

    public SearchWindowSlideInFrame Step(long nowTimestamp, long timestampFrequency)
    {
        if (!_isActive || timestampFrequency <= 0)
        {
            Reset();
            return new SearchWindowSlideInFrame(0.0, 0, IsCompleted: true);
        }

        var regionTopToApply = _pendingRegionTopPx;
        if (_awaitingFinalRegionClear)
        {
            Reset();
            return new SearchWindowSlideInFrame(0.0, 0, IsCompleted: true);
        }

        if (!_hasStartedClock)
        {
            _hasStartedClock = true;
            var leadTicks = (long)Math.Round(_firstTickLeadSeconds * timestampFrequency);
            _startTimestamp = nowTimestamp - leadTicks;
        }

        var elapsedSeconds = Math.Max(0.0, (double)(nowTimestamp - _startTimestamp) / timestampFrequency);
        var rawProgress = Math.Clamp(elapsedSeconds / _durationSeconds, 0.0, 1.0);
        if (rawProgress >= 1.0)
        {
            _pendingRegionTopPx = 0;
            _awaitingFinalRegionClear = true;
            return new SearchWindowSlideInFrame(0.0, regionTopToApply, IsCompleted: false);
        }

        // CubicEase EaseOut: eased = 1 - (1 - t)^3, so remaining offset fraction is (1 - t)^3.
        var inv = 1.0 - rawProgress;
        var remaining = inv * inv * inv;
        var nextTransformY = _startOffsetY * remaining;
        _pendingRegionTopPx = Math.Clamp((int)Math.Round(_pixelHeight * remaining), 0, _pixelHeight);

        return new SearchWindowSlideInFrame(nextTransformY, regionTopToApply, IsCompleted: false);
    }
}
