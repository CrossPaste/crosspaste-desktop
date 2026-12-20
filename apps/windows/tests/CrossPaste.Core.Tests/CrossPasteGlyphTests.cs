using CrossPaste.Core;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class CrossPasteGlyphTests
{
    [Fact]
    public void GeometryHasExpectedStrokeCountAndPositiveLengths()
    {
        Assert.Equal(6, CrossPasteGlyphSpec.Strokes.Count);
        Assert.All(CrossPasteGlyphSpec.Strokes, stroke => Assert.True(stroke.Length > 0));
        Assert.True(CrossPasteGlyphSpec.TotalLength > 2000.0);
        Assert.False(CrossPasteGlyphSpec.Strokes[0].FlatCapWhenComplete);
        Assert.True(CrossPasteGlyphSpec.Strokes[1].FlatCapWhenComplete);
        Assert.False(CrossPasteGlyphSpec.Strokes[2].FlatCapWhenComplete);
    }

    [Fact]
    public void TextLineLengthsMatchExactHorizontalSpans()
    {
        Assert.Equal(312.0, CrossPasteGlyphSpec.Strokes[3].Length, precision: 6);
        Assert.Equal(312.0, CrossPasteGlyphSpec.Strokes[4].Length, precision: 6);
        Assert.Equal(171.0, CrossPasteGlyphSpec.Strokes[5].Length, precision: 6);
    }

    [Fact]
    public void TrimToLengthReturnsEmptyZeroPartialMidAndFullAtEnd()
    {
        foreach (var stroke in CrossPasteGlyphSpec.Strokes)
        {
            Assert.Empty(stroke.TrimToLength(0.0));

            var partial = stroke.TrimToLength(stroke.Length * 0.5);
            Assert.NotEmpty(partial);
            Assert.True(partial.Count <= stroke.Segments.Count);

            var full = stroke.TrimToLength(stroke.Length);
            Assert.Equal(stroke.Segments.Count, full.Count);
            Assert.Equal(stroke.Segments[^1].End, full[^1].End);

            var overFull = stroke.TrimToLength(stroke.Length + 10.0);
            Assert.Equal(stroke.Segments.Count, overFull.Count);
            Assert.Equal(stroke.Segments[^1].End, overFull[^1].End);
        }
    }

    [Fact]
    public void CubicBezierEasingIsMonotoneAndHitsEndpoints()
    {
        Assert.Equal(0.0, CrossPasteGlyphSpec.EvaluateEasing(0.0), precision: 6);
        Assert.Equal(1.0, CrossPasteGlyphSpec.EvaluateEasing(1.0), precision: 6);
        Assert.Equal(0.0, CrossPasteGlyphSpec.EvaluateEasing(-0.2), precision: 6);
        Assert.Equal(1.0, CrossPasteGlyphSpec.EvaluateEasing(1.5), precision: 6);

        // FastOutSlowIn(0.4, 0, 0.2, 1) rises faster than linear past midpoint
        var mid = CrossPasteGlyphSpec.EvaluateEasing(0.5);
        Assert.True(mid > 0.75 && mid < 0.85, $"Expected ~0.80 at t=0.5, got {mid}");

        var prev = 0.0;
        for (var i = 1; i <= 20; i++)
        {
            var val = CrossPasteGlyphSpec.EvaluateEasing(i / 20.0);
            Assert.True(val >= prev);
            prev = val;
        }
    }

    [Fact]
    public void ShoulderAlphaFadesInAroundRightSideCompletion()
    {
        Assert.Equal(0.0, CrossPasteGlyphSpec.ComputeShoulderAlpha(0.0), precision: 6);
        Assert.Equal(1.0, CrossPasteGlyphSpec.ComputeShoulderAlpha(1.0), precision: 6);

        var startFraction = CrossPasteGlyphSpec.ShoulderAt / CrossPasteGlyphSpec.TotalLength;
        var midFraction = (CrossPasteGlyphSpec.ShoulderAt + CrossPasteGlyphSpec.ShoulderFadeLength * 0.5)
            / CrossPasteGlyphSpec.TotalLength;
        var endFraction = (CrossPasteGlyphSpec.ShoulderAt + CrossPasteGlyphSpec.ShoulderFadeLength)
            / CrossPasteGlyphSpec.TotalLength;

        Assert.Equal(0.0, CrossPasteGlyphSpec.ComputeShoulderAlpha(startFraction), precision: 5);
        Assert.Equal(0.5, CrossPasteGlyphSpec.ComputeShoulderAlpha(midFraction), precision: 5);
        Assert.Equal(1.0, CrossPasteGlyphSpec.ComputeShoulderAlpha(endFraction), precision: 5);
    }
}
