using System.Globalization;

namespace CrossPaste.Core;

/// <summary>
/// Parsed configuration for opt-in runtime performance benchmarking
/// (<c>CROSSPASTE_PERF_SCENARIO</c>), matching macOS and Linux shells 1:1.
/// </summary>
public sealed record PerfScenarioConfig(
    int IdleMs = 0,
    int ScrollCards = 0,
    double StepPx = 240.0,
    int MaxScrollMs = 20_000,
    string Query = "",
    int SettleMs = 3_000,
    bool SkipOpen = false)
{
    public const string EnvKey = "CROSSPASTE_PERF_SCENARIO";

    public static PerfScenarioConfig? FromEnvironment()
    {
        var raw = Environment.GetEnvironmentVariable(EnvKey)?.Trim();
        return string.IsNullOrEmpty(raw) ? null : Parse(raw);
    }

    public static PerfScenarioConfig Parse(string raw)
    {
        var idleMs = 0;
        var scrollCards = 0;
        var stepPx = 240.0;
        var maxScrollMs = 20_000;
        var query = string.Empty;
        var settleMs = 3_000;
        var skipOpen = false;

        foreach (var part in raw.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            var idx = part.IndexOf('=');
            if (idx <= 0 || idx == part.Length - 1)
            {
                continue;
            }
            var key = part[..idx].Trim().ToLowerInvariant();
            var value = part[(idx + 1)..].Trim();
            switch (key)
            {
                case "idle_ms":
                    if (int.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out var i) && i >= 0)
                        idleMs = i;
                    break;
                case "scroll_cards":
                    if (int.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out var sc) && sc >= 0)
                        scrollCards = sc;
                    break;
                case "step_px":
                    if (double.TryParse(value, NumberStyles.Float, CultureInfo.InvariantCulture, out var sp) && sp > 0)
                        stepPx = sp;
                    break;
                case "max_scroll_ms":
                    if (int.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out var ms) && ms >= 100)
                        maxScrollMs = ms;
                    break;
                case "query":
                    query = value;
                    break;
                case "settle_ms":
                    if (int.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out var sm) && sm >= 0)
                        settleMs = sm;
                    break;
                case "skip_open":
                    skipOpen = value == "1" || value.Equals("true", StringComparison.OrdinalIgnoreCase);
                    break;
            }
        }

        return new PerfScenarioConfig(idleMs, scrollCards, stepPx, maxScrollMs, query, settleMs, skipOpen);
    }
}

/// <summary>
/// Summary statistics over display-synced frame intervals collected during a scroll sweep.
/// </summary>
public readonly record struct PerfFrameStats(
    int Frames,
    double DurationMs,
    double AvgFps,
    double P50FrameMs,
    double P95FrameMs,
    double P99FrameMs,
    double MaxFrameMs,
    int DroppedFrames60Hz,
    int SevereJankFrames,
    double RefreshHz)
{
    public static PerfFrameStats Compute(IReadOnlyList<double> frameTimesMs, double durationMs, double refreshHz)
    {
        var count = frameTimesMs.Count;
        if (count == 0)
        {
            return new PerfFrameStats(0, Math.Max(0.0, durationMs), 0.0, 0.0, 0.0, 0.0, 0.0, 0, 0, refreshHz);
        }

        var sorted = new double[count];
        for (var i = 0; i < count; i++)
        {
            sorted[i] = frameTimesMs[i];
        }
        Array.Sort(sorted);

        var dropped60 = 0;
        var severe = 0;
        for (var i = 0; i < count; i++)
        {
            if (sorted[i] > 20.0) dropped60++;
            if (sorted[i] > 33.34) severe++;
        }

        var avgFps = durationMs > 0 ? (count * 1000.0) / durationMs : 0.0;
        return new PerfFrameStats(
            Frames: count,
            DurationMs: durationMs,
            AvgFps: avgFps,
            P50FrameMs: Percentile(sorted, 0.50),
            P95FrameMs: Percentile(sorted, 0.95),
            P99FrameMs: Percentile(sorted, 0.99),
            MaxFrameMs: sorted[^1],
            DroppedFrames60Hz: dropped60,
            SevereJankFrames: severe,
            RefreshHz: refreshHz);
    }

    private static double Percentile(double[] sorted, double p)
    {
        if (sorted.Length == 0) return 0.0;
        var clamped = Math.Clamp(p, 0.0, 1.0);
        var idx = (int)Math.Round((sorted.Length - 1) * clamped);
        return sorted[Math.Clamp(idx, 0, sorted.Length - 1)];
    }
}
