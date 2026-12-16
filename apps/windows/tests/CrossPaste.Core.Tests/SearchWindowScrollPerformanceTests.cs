using CrossPaste.Core;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class SearchWindowScrollPerformanceTests
{
    [Fact]
    public void WheelTranslator_RoutesDiscreteDetentsToSmoothAndTouchpadToImmediateWithAxisLock()
    {
        var translator = new HorizontalWheelScrollTranslator();

        // Discrete mouse wheel tick down (-120) -> scroll right (+90 epx) via display-synced smoothing.
        var tickDown = translator.Translate(isHorizontalWheel: false, mouseWheelDelta: -120, nowMs: 1_000);
        Assert.Equal(HorizontalWheelScrollActionKind.SmoothDelta, tickDown.Kind);
        Assert.Equal(90.0, tickDown.DeltaX, 3);

        // Discrete mouse wheel tick up (+120) -> scroll left (-90 epx).
        var tickUp = translator.Translate(isHorizontalWheel: false, mouseWheelDelta: 120, nowMs: 1_020);
        Assert.Equal(HorizontalWheelScrollActionKind.SmoothDelta, tickUp.Kind);
        Assert.Equal(-90.0, tickUp.DeltaX, 3);

        // Precision Touchpad continuous vertical swipe (|delta| < 120) -> immediate 1:1 tracking.
        var tpVert = translator.Translate(isHorizontalWheel: false, mouseWheelDelta: -16, nowMs: 1_200);
        Assert.Equal(HorizontalWheelScrollActionKind.ApplyImmediate, tpVert.Kind);
        Assert.Equal(12.0, tpVert.DeltaX, 3);

        // Incidental horizontal jitter during the same vertical gesture stays locked vertical (no fight).
        var tpJitter = translator.Translate(isHorizontalWheel: true, mouseWheelDelta: 4, nowMs: 1_216);
        Assert.Equal(HorizontalWheelScrollActionKind.ApplyImmediate, tpJitter.Kind);
        Assert.Equal(0.0, tpJitter.DeltaX, 3);

        // After gesture gap (>120ms), horizontal swipe locks horizontal and passes through natively.
        var tpHoriz = translator.Translate(isHorizontalWheel: true, mouseWheelDelta: 24, nowMs: 1_400);
        Assert.Equal(HorizontalWheelScrollActionKind.PassThrough, tpHoriz.Kind);

        var tpHorizJitter = translator.Translate(isHorizontalWheel: false, mouseWheelDelta: -8, nowMs: 1_416);
        Assert.Equal(HorizontalWheelScrollActionKind.PassThrough, tpHorizJitter.Kind);
    }

    [Fact]
    public void StepSmoothScroll_ConvergesMonotonicallyAndSnaps()
    {
        var pos = 0.0;
        const double target = 270.0;
        var frames = 0;

        while (true)
        {
            var (next, reached) = HorizontalWheelScrollTranslator.StepSmoothScroll(pos, target, 1.0 / 60.0);
            Assert.True(next > pos && next <= target);
            pos = next;
            frames++;
            if (reached)
            {
                break;
            }
            Assert.True(frames < 120, "Smooth scroll should converge well under 2 seconds at 60 Hz.");
        }

        Assert.Equal(target, pos);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void VirtualWindow_BoundsMaterializedCardsForLargePaginatedHistory()
    {
        const double cardSize = 252.0;
        const double spacing = 16.0;
        const double viewportWidth = 1280.0;

        Assert.Equal(2, CardStripVirtualWindow.DefaultBufferCards);

        // At scroll offset 0 with 500 loaded items: 5 visible + 2 overscan = 7 cards materialized.
        var startWin = CardStripVirtualWindow.Calculate(
            itemCount: 500,
            horizontalOffset: 0.0,
            viewportWidth: viewportWidth,
            cardSize: cardSize,
            spacing: spacing);
        Assert.Equal(0, startWin.StartIndex);
        Assert.Equal(7, startWin.EndIndexExclusive);

        // Mid-strip at card #200: 5 visible (200..205) + 2 overscan each side = 198..207 (9 cards).
        var midOffset = CardStripVirtualWindow.ComputeCardLeft(200, cardSize, spacing);
        var midWin = CardStripVirtualWindow.Calculate(
            itemCount: 500,
            horizontalOffset: midOffset,
            viewportWidth: viewportWidth,
            cardSize: cardSize,
            spacing: spacing);
        Assert.True(midWin.Contains(200));
        Assert.Equal(198, midWin.StartIndex);
        Assert.Equal(207, midWin.EndIndexExclusive);
        Assert.Equal(9, midWin.Count);

        // Unmeasured viewport falls back to 10 visible + 2 overscan = 12 cards.
        var unmeasuredWin = CardStripVirtualWindow.Calculate(
            itemCount: 500,
            horizontalOffset: 0.0,
            viewportWidth: 0.0,
            cardSize: cardSize,
            spacing: spacing);
        Assert.Equal(0, unmeasuredWin.StartIndex);
        Assert.Equal(12, unmeasuredWin.EndIndexExclusive);

        // Total extent matches leading padding + slots * (cardSize + spacing).
        var contentNoMore = CardStripVirtualWindow.ComputeContentWidth(500, showHasMoreSlot: false, cardSize, spacing);
        var contentWithMore = CardStripVirtualWindow.ComputeContentWidth(500, showHasMoreSlot: true, cardSize, spacing);
        Assert.Equal(spacing + 500 * (cardSize + spacing), contentNoMore);
        Assert.Equal(spacing + 501 * (cardSize + spacing), contentWithMore);

        // Unified 1-viewport auto-pagination policy.
        var maxScroll = contentWithMore - viewportWidth;
        Assert.False(CardStripVirtualWindow.ShouldTriggerPagination(0.0, viewportWidth, contentWithMore, hasMore: true));
        Assert.False(CardStripVirtualWindow.ShouldTriggerPagination(maxScroll - viewportWidth - 1.0, viewportWidth, contentWithMore, hasMore: true));
        Assert.True(CardStripVirtualWindow.ShouldTriggerPagination(maxScroll - viewportWidth, viewportWidth, contentWithMore, hasMore: true));
        Assert.False(CardStripVirtualWindow.ShouldTriggerPagination(maxScroll, viewportWidth, contentWithMore, hasMore: false));
        Assert.True(CardStripVirtualWindow.ShouldTriggerPagination(0.0, viewportWidth, 800.0, hasMore: true));

        // Empty list produces empty window and zero width.
        var emptyWin = CardStripVirtualWindow.Calculate(0, 0, viewportWidth, cardSize, spacing);
        Assert.Equal(0, emptyWin.Count);
        Assert.Equal(0.0, CardStripVirtualWindow.ComputeContentWidth(0, showHasMoreSlot: false, cardSize, spacing));
        Assert.Equal(0.0, CardStripVirtualWindow.ComputeContentWidth(0, showHasMoreSlot: true, cardSize, spacing));

        // NaN initial Canvas Width/Height must always trigger dimension updates so ScrollableWidth initializes.
        Assert.True(CardStripVirtualWindow.ShouldUpdateDimension(double.NaN, 0.0));
        Assert.True(CardStripVirtualWindow.ShouldUpdateDimension(double.NaN, 1356.0));
        Assert.False(CardStripVirtualWindow.ShouldUpdateDimension(1356.0, 1356.2));
        Assert.True(CardStripVirtualWindow.ShouldUpdateDimension(1356.0, 1624.0));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void UrlMiddleEllipsis_SingleLineFastPathSkipsFullLayoutMeasure()
    {
        var formatter = new UrlMiddleEllipsisFormatter();
        var fullMeasureCalls = 0;
        var fastPathCalls = 0;

        // Monospace approximation: 7 epx per char.
        bool FitsSingleLine(string text, double width)
        {
            fastPathCalls++;
            return text.Length * 7.0 <= width + 0.5;
        }

        TextLayoutMetrics FullMeasure(string text, int maxLines, double width)
        {
            fullMeasureCalls++;
            var overflow = text.Length * 7.0 > width + 0.5;
            return new TextLayoutMetrics(1, overflow, overflow ? [Math.Max(1, (int)(width / 7.0))] : [text.Length]);
        }

        const string longUrl = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/238/files/very-long-segment-name";
        var fastResult = formatter.Format(
            longUrl,
            maxLines: 1,
            availableWidth: 180.0,
            measure: FullMeasure,
            fontCacheKey: "fast-test",
            ellipsisPosition: 0.6,
            fitsSingleLine: FitsSingleLine);

        Assert.Equal(0, fullMeasureCalls);
        Assert.True(fastPathCalls > 0 && fastPathCalls <= 12, $"Expected O(log N) probes, got {fastPathCalls}");
        Assert.Contains("\u2026", fastResult);
        Assert.True(fastResult.Length * 7.0 <= 180.5);

        // Matches the legacy measure-only path identically.
        var legacyFormatter = new UrlMiddleEllipsisFormatter();
        var legacyResult = legacyFormatter.Format(
            longUrl,
            maxLines: 1,
            availableWidth: 180.0,
            measure: FullMeasure,
            fontCacheKey: "legacy-test",
            ellipsisPosition: 0.6);
        Assert.Equal(legacyResult, fastResult);
    }
}
