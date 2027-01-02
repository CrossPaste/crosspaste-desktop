using CrossPaste.Core;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class PerfScenarioTests
{
    [Fact]
    public void ParseScenarioConfig_ParsesValidTokensAndIgnoresMalformedEntries()
    {
        var cfg = PerfScenarioConfig.Parse(
            "idle_ms=30000, scroll_cards=1200, step_px=180.5, max_scroll_ms=15000, query=perf_alpha, settle_ms=4000, skip_open=1, bogus, step_px=-3");

        Assert.Equal(30_000, cfg.IdleMs);
        Assert.Equal(1_200, cfg.ScrollCards);
        Assert.Equal(180.5, cfg.StepPx, precision: 6);
        Assert.Equal(15_000, cfg.MaxScrollMs);
        Assert.Equal("perf_alpha", cfg.Query);
        Assert.Equal(4_000, cfg.SettleMs);
        Assert.True(cfg.SkipOpen);
    }

    [Fact]
    public void ComputeFrameStats_ComputesPercentilesAndDroppedFrames()
    {
        var stats = PerfFrameStats.Compute(
            new[] { 16.5, 16.6, 16.7, 22.0, 40.0 },
            durationMs: 111.8,
            refreshHz: 60.0);

        Assert.Equal(5, stats.Frames);
        Assert.Equal(2, stats.DroppedFrames60Hz);
        Assert.Equal(1, stats.SevereJankFrames);
        Assert.Equal(16.7, stats.P50FrameMs, precision: 6);
        Assert.Equal(40.0, stats.MaxFrameMs, precision: 6);
        Assert.True(stats.AvgFps > 40.0);
    }
}
