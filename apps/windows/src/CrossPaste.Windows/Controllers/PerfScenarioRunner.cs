using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using CrossPaste.Core;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

/// <summary>
/// Strictly opt-in in-process runtime performance scenario driver for WinUI 3.
/// Inactive (zero overhead) unless <c>CROSSPASTE_PERF_SCENARIO</c> is set.
/// </summary>
internal sealed class PerfScenarioRunner
{
    private const string JsonPrefix = "CROSSPASTE_PERF_JSON:";

    private readonly PerfScenarioConfig _config;
    private readonly long _processStartTicks;
    private bool _started;

    private MainWindow? _searchWindow;
    private HistoryStore? _historyStore;

    private TaskCompletionSource? _scrollTcs;
    private long _scrollStartTicks;
    private long _lastFrameTicks;
    private long _lastGrowthTicks;
    private int _lastLoadedCount;
    private double _totalDistancePx;
    private double _maxOffsetObservedPx;
    private readonly List<double> _frameTimesMs = new(1200);

    private PerfScenarioRunner(PerfScenarioConfig config)
    {
        _config = config;
        _processStartTicks = Stopwatch.GetTimestamp();
    }

    public static PerfScenarioRunner? FromEnvironment()
    {
        var cfg = PerfScenarioConfig.FromEnvironment();
        return cfg is null ? null : new PerfScenarioRunner(cfg);
    }

    public void OnHostReady(bool firstLaunch, MainWindow searchWindow, HistoryStore historyStore)
    {
        if (_started)
        {
            return;
        }
        _started = true;
        _searchWindow = searchWindow;
        _historyStore = historyStore;

        EmitJson(new Dictionary<string, object?>
        {
            ["event"] = "host_ready",
            ["process_ms"] = Round2(ElapsedMs(_processStartTicks)),
            ["first_launch"] = firstLaunch,
        });

        _ = RunScenarioAsync();
    }

    private async Task RunScenarioAsync()
    {
        try
        {
            if (_config.IdleMs > 0)
            {
                await Task.Delay(_config.IdleMs);
            }
            EmitJson(new Dictionary<string, object?>
            {
                ["event"] = "idle_complete",
                ["idle_ms"] = _config.IdleMs,
            });

            if (_config.SkipOpen || _searchWindow is null || _historyStore is null)
            {
                EmitJson(new Dictionary<string, object?> { ["event"] = "scenario_complete" });
                return;
            }

            // 1) First Search Window open + initial render
            var openStart = Stopwatch.GetTimestamp();
            _searchWindow.ShowPanel();
            var syncOpenMs = ElapsedMs(openStart);

            var deadline = openStart + Stopwatch.Frequency * 5;
            while (Stopwatch.GetTimestamp() < deadline)
            {
                if (_historyStore.HasCurrentGenerationResults)
                {
                    break;
                }
                await Task.Delay(5);
            }
            await WaitNextRenderFrameAsync();
            var firstFrameMs = ElapsedMs(openStart);
            var (activeCells, recycledPool) = _searchWindow.GetVirtualCardCountsForPerf();
            EmitJson(new Dictionary<string, object?>
            {
                ["event"] = "search_opened",
                ["open_ms"] = Round2(syncOpenMs),
                ["first_frame_ms"] = Round2(firstFrameMs),
                ["loaded_items"] = _historyStore.Items.Count,
                ["active_cells"] = activeCells,
                ["recycled_pool"] = recycledPool,
            });

            // 2) Long-list horizontal scrolling benchmark
            if (_config.ScrollCards > 0)
            {
                await RunScrollBenchmarkAsync(_searchWindow, _historyStore);
            }

            // 3) Search filter benchmark
            if (!string.IsNullOrEmpty(_config.Query))
            {
                var filterStart = Stopwatch.GetTimestamp();
                var prevGen = _historyStore.DisplayedGeneration;
                _historyStore.UpdateSearchText(_config.Query);
                var filterDeadline = filterStart + Stopwatch.Frequency * 5;
                while (Stopwatch.GetTimestamp() < filterDeadline)
                {
                    if (_historyStore.HasCurrentGenerationResults && _historyStore.DisplayedGeneration != prevGen)
                    {
                        break;
                    }
                    await Task.Delay(4);
                }
                await WaitNextRenderFrameAsync();
                var filterMs = ElapsedMs(filterStart);
                EmitJson(new Dictionary<string, object?>
                {
                    ["event"] = "search_filter_complete",
                    ["query"] = _config.Query,
                    ["filter_ms"] = Round2(filterMs),
                    ["matched_items"] = _historyStore.Items.Count,
                });

                _historyStore.UpdateSearchText(string.Empty);
                await Task.Delay(120);
            }

            // 4) Close Search Window and wait for memory settlement
            var closeStart = Stopwatch.GetTimestamp();
            _searchWindow.HidePanel(restorePreviousFocus: false);
            var closeMs = ElapsedMs(closeStart);
            EmitJson(new Dictionary<string, object?>
            {
                ["event"] = "search_closed",
                ["close_ms"] = Round2(closeMs),
            });

            if (_config.SettleMs > 0)
            {
                await Task.Delay(_config.SettleMs);
            }
            EmitJson(new Dictionary<string, object?> { ["event"] = "scenario_complete" });
        }
        catch (Exception ex)
        {
            EmitJson(new Dictionary<string, object?>
            {
                ["event"] = "scenario_error",
                ["message"] = ex.Message,
            });
            EmitJson(new Dictionary<string, object?> { ["event"] = "scenario_complete" });
        }
    }

    private static Task WaitNextRenderFrameAsync()
    {
        var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        EventHandler<object>? handler = null;
        handler = (_, _) =>
        {
            CompositionTarget.Rendering -= handler;
            tcs.TrySetResult();
        };
        CompositionTarget.Rendering += handler;
        return tcs.Task;
    }

    private async Task RunScrollBenchmarkAsync(MainWindow window, HistoryStore store)
    {
        _frameTimesMs.Clear();
        _totalDistancePx = 0;
        _maxOffsetObservedPx = 0;
        _lastLoadedCount = store.Items.Count;
        var now = Stopwatch.GetTimestamp();
        _scrollStartTicks = now;
        _lastFrameTicks = now;
        _lastGrowthTicks = now;
        _scrollTcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);

        var watchdogCts = new CancellationTokenSource();
        _ = RunScrollWatchdogAsync(_config.MaxScrollMs + 2_000, watchdogCts.Token);
        CompositionTarget.Rendering += OnScrollRendering;
        try
        {
            await _scrollTcs.Task;
        }
        finally
        {
            watchdogCts.Cancel();
            watchdogCts.Dispose();
        }

        var durationMs = ElapsedMs(_scrollStartTicks);
        var stats = PerfFrameStats.Compute(_frameTimesMs, durationMs, refreshHz: 60.0);
        var (_, _, cardStride) = window.GetScrollMetricsForPerf();
        var cardsTraversed = cardStride > 0 ? (int)Math.Round(_maxOffsetObservedPx / cardStride) : 0;
        var (activeCells, recycledPool) = window.GetVirtualCardCountsForPerf();
        EmitJson(new Dictionary<string, object?>
        {
            ["event"] = "scroll_complete",
            ["frames"] = stats.Frames,
            ["duration_ms"] = Round2(stats.DurationMs),
            ["avg_fps"] = Round2(stats.AvgFps),
            ["p50_frame_ms"] = Round2(stats.P50FrameMs),
            ["p95_frame_ms"] = Round2(stats.P95FrameMs),
            ["p99_frame_ms"] = Round2(stats.P99FrameMs),
            ["max_frame_ms"] = Round2(stats.MaxFrameMs),
            ["dropped_frames_60hz"] = stats.DroppedFrames60Hz,
            ["severe_jank_frames"] = stats.SevereJankFrames,
            ["refresh_hz"] = Round2(stats.RefreshHz),
            ["distance_px"] = Round2(_totalDistancePx),
            ["max_offset_px"] = Round2(_maxOffsetObservedPx),
            ["cards_loaded"] = store.Items.Count,
            ["cards_traversed"] = cardsTraversed,
            ["active_cells"] = activeCells,
            ["recycled_pool"] = recycledPool,
        });
    }

    private void OnScrollRendering(object? sender, object e)
    {
        var now = Stopwatch.GetTimestamp();
        var dtMs = (now - _lastFrameTicks) * 1000.0 / Stopwatch.Frequency;
        _lastFrameTicks = now;
        if (dtMs > 0)
        {
            _frameTimesMs.Add(dtMs);
        }

        if (_searchWindow is null || _historyStore is null)
        {
            FinishScroll();
            return;
        }

        var (currentX, maxX, cardStride) = _searchWindow.GetScrollMetricsForPerf();
        var targetMaxOffset = cardStride * _config.ScrollCards;

        if (_historyStore.Items.Count != _lastLoadedCount)
        {
            _lastLoadedCount = _historyStore.Items.Count;
            _lastGrowthTicks = now;
        }

        if (maxX > currentX)
        {
            var nextX = Math.Min(currentX + _config.StepPx, maxX);
            var moved = nextX - currentX;
            if (moved > 0)
            {
                _totalDistancePx += moved;
                _maxOffsetObservedPx = Math.Max(_maxOffsetObservedPx, nextX);
                _lastGrowthTicks = now;
                _searchWindow.ScrollToOffsetForPerf(nextX);
            }
        }

        if (_historyStore.HasMore && !_historyStore.IsLoadingMore && (maxX - currentX) < cardStride * 12.0)
        {
            _ = _historyStore.LoadMoreAsync(allowRetryFailedCursor: false);
        }

        var elapsedMs = ElapsedMs(_scrollStartTicks);
        var stalledMs = ElapsedMs(_lastGrowthTicks);
        var reachedTarget = targetMaxOffset > 0 && _maxOffsetObservedPx >= targetMaxOffset;
        var reachedEnd = !_historyStore.HasMore && !_historyStore.IsLoadingMore && (maxX - currentX) <= 1.0 && stalledMs >= 250;
        var timedOut = elapsedMs >= _config.MaxScrollMs;
        var stalledOut = stalledMs >= 2_500;

        if (reachedTarget || reachedEnd || timedOut || stalledOut)
        {
            FinishScroll();
        }
    }

    private async Task RunScrollWatchdogAsync(int delayMs, CancellationToken ct)
    {
        try
        {
            await Task.Delay(delayMs, ct);
            FinishScroll();
        }
        catch (OperationCanceledException)
        {
            // Scroll finished cleanly before watchdog elapsed.
        }
    }

    private void FinishScroll()
    {
        CompositionTarget.Rendering -= OnScrollRendering;
        _scrollTcs?.TrySetResult();
    }

    private static double ElapsedMs(long startTicks) =>
        (Stopwatch.GetTimestamp() - startTicks) * 1000.0 / Stopwatch.Frequency;

    private static double Round2(double value) => Math.Round(value, 2);

    private static void EmitJson(Dictionary<string, object?> payload)
    {
        // Manual JSON serialization keeps NativeAOT trim-safe without reflection metadata.
        var parts = new List<string>(payload.Count);
        foreach (var kv in payload)
        {
            var key = JsonEncodedText.Encode(kv.Key).ToString();
            string val = kv.Value switch
            {
                null => "null",
                bool b => b ? "true" : "false",
                int i => i.ToString(CultureInfo.InvariantCulture),
                long l => l.ToString(CultureInfo.InvariantCulture),
                double d => d.ToString("0.##", CultureInfo.InvariantCulture),
                string s => $"\"{JsonEncodedText.Encode(s)}\"",
                _ => $"\"{JsonEncodedText.Encode(kv.Value.ToString() ?? string.Empty)}\"",
            };
            parts.Add($"\"{key}\":{val}");
        }
        Console.Error.WriteLine($"{JsonPrefix}{{{string.Join(',', parts)}}}");
        Console.Error.Flush();
    }
}
