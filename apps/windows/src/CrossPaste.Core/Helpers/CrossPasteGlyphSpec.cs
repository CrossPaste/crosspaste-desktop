namespace CrossPaste.Core;

/// <summary>
/// Pure 2D point in the CrossPaste glyph's 801x801 viewport coordinate space.
/// </summary>
public readonly record struct GlyphPoint(double X, double Y)
{
    public static GlyphPoint Lerp(GlyphPoint a, GlyphPoint b, double t) =>
        new(a.X + (b.X - a.X) * t, a.Y + (b.Y - a.Y) * t);

    public double DistanceTo(GlyphPoint other)
    {
        var dx = other.X - X;
        var dy = other.Y - Y;
        return Math.Sqrt(dx * dx + dy * dy);
    }
}

/// <summary>
/// A single segment (either a line or a cubic Bezier curve) inside a glyph stroke or closed contour.
/// </summary>
public sealed class GlyphSegment
{
    private const int ArcLengthSamples = 64;

    private readonly double[]? _cumulativeLengths;

    public bool IsCubic { get; }
    public GlyphPoint Start { get; }
    public GlyphPoint Control1 { get; }
    public GlyphPoint Control2 { get; }
    public GlyphPoint End { get; }
    public double Length { get; }

    private GlyphSegment(
        bool isCubic,
        GlyphPoint start,
        GlyphPoint control1,
        GlyphPoint control2,
        GlyphPoint end,
        double length,
        double[]? cumulativeLengths)
    {
        IsCubic = isCubic;
        Start = start;
        Control1 = control1;
        Control2 = control2;
        End = end;
        Length = length;
        _cumulativeLengths = cumulativeLengths;
    }

    public static GlyphSegment Line(GlyphPoint start, GlyphPoint end) =>
        new(
            isCubic: false,
            start: start,
            control1: start,
            control2: end,
            end: end,
            length: start.DistanceTo(end),
            cumulativeLengths: null);

    public static GlyphSegment Cubic(
        GlyphPoint start,
        GlyphPoint control1,
        GlyphPoint control2,
        GlyphPoint end)
    {
        var table = new double[ArcLengthSamples + 1];
        table[0] = 0.0;
        var prev = start;
        var total = 0.0;
        for (var i = 1; i <= ArcLengthSamples; i++)
        {
            var t = (double)i / ArcLengthSamples;
            var pt = EvaluateCubic(start, control1, control2, end, t);
            total += prev.DistanceTo(pt);
            table[i] = total;
            prev = pt;
        }

        return new GlyphSegment(
            isCubic: true,
            start: start,
            control1: control1,
            control2: control2,
            end: end,
            length: total,
            cumulativeLengths: table);
    }

    /// <summary>
    /// Returns an exact sub-segment covering the first <paramref name="targetLength"/> units of arc length.
    /// </summary>
    public GlyphSegment TrimToLength(double targetLength)
    {
        if (targetLength <= 0.0 || Length <= 0.0)
        {
            return Line(Start, Start);
        }

        if (targetLength >= Length)
        {
            return this;
        }

        if (!IsCubic)
        {
            var t = targetLength / Length;
            return Line(Start, GlyphPoint.Lerp(Start, End, t));
        }

        var tParam = ParameterForArcLength(targetLength);
        // Exact De Casteljau subdivision of cubic Bezier [0, tParam]
        var q0 = GlyphPoint.Lerp(Start, Control1, tParam);
        var q1 = GlyphPoint.Lerp(Control1, Control2, tParam);
        var q2 = GlyphPoint.Lerp(Control2, End, tParam);
        var r0 = GlyphPoint.Lerp(q0, q1, tParam);
        var r1 = GlyphPoint.Lerp(q1, q2, tParam);
        var s0 = GlyphPoint.Lerp(r0, r1, tParam);

        return new GlyphSegment(
            isCubic: true,
            start: Start,
            control1: q0,
            control2: r0,
            end: s0,
            length: targetLength,
            cumulativeLengths: null);
    }

    private double ParameterForArcLength(double targetLength)
    {
        var table = _cumulativeLengths!;
        var lo = 0;
        var hi = ArcLengthSamples;
        while (lo + 1 < hi)
        {
            var mid = (lo + hi) >> 1;
            if (table[mid] < targetLength)
            {
                lo = mid;
            }
            else
            {
                hi = mid;
            }
        }

        var segStart = table[lo];
        var segEnd = table[hi];
        var span = segEnd - segStart;
        var frac = span > 1e-9 ? (targetLength - segStart) / span : 0.0;
        return (lo + frac) / ArcLengthSamples;
    }

    private static GlyphPoint EvaluateCubic(
        GlyphPoint p0,
        GlyphPoint p1,
        GlyphPoint p2,
        GlyphPoint p3,
        double t)
    {
        var mt = 1.0 - t;
        var mt2 = mt * mt;
        var t2 = t * t;
        var x = mt2 * mt * p0.X + 3.0 * mt2 * t * p1.X + 3.0 * mt * t2 * p2.X + t2 * t * p3.X;
        var y = mt2 * mt * p0.Y + 3.0 * mt2 * t * p1.Y + 3.0 * mt * t2 * p2.Y + t2 * t * p3.Y;
        return new GlyphPoint(x, y);
    }
}

/// <summary>
/// A single continuous open stroke of the CrossPaste clipboard glyph.
/// </summary>
public sealed class GlyphStrokeSpec
{
    public GlyphPoint Start { get; }
    public IReadOnlyList<GlyphSegment> Segments { get; }
    public double StrokeWidth { get; }
    public bool FlatCapWhenComplete { get; }
    public double Length { get; }

    public GlyphStrokeSpec(
        GlyphPoint start,
        IReadOnlyList<GlyphSegment> segments,
        double strokeWidth,
        bool flatCapWhenComplete)
    {
        Start = start;
        Segments = segments;
        StrokeWidth = strokeWidth;
        FlatCapWhenComplete = flatCapWhenComplete;
        var total = 0.0;
        foreach (var seg in segments)
        {
            total += seg.Length;
        }

        Length = total;
    }

    /// <summary>
    /// Returns the exact sequence of segments drawn when <paramref name="drawnLength"/> units of this
    /// stroke have been traced.
    /// </summary>
    public List<GlyphSegment> TrimToLength(double drawnLength)
    {
        if (drawnLength <= 0.0)
        {
            return new List<GlyphSegment>();
        }

        if (drawnLength >= Length)
        {
            return new List<GlyphSegment>(Segments);
        }

        var result = new List<GlyphSegment>(Segments.Count);
        var remaining = drawnLength;
        foreach (var segment in Segments)
        {
            if (remaining >= segment.Length)
            {
                result.Add(segment);
                remaining -= segment.Length;
                if (remaining <= 1e-6)
                {
                    break;
                }
            }
            else
            {
                result.Add(segment.TrimToLength(remaining));
                break;
            }
        }

        return result;
    }
}

/// <summary>
/// 1:1 port of Kotlin <c>CrossPasteGlyph.kt</c> / macOS <c>CrossPasteGlyphMetrics</c>:
/// defines the self-tracing clipboard glyph strokes, closed shoulder contour, cumulative arc length,
/// and Material standard <c>cubic-bezier(0.4, 0.0, 0.2, 1.0)</c> trace timing curve.
/// </summary>
public static class CrossPasteGlyphSpec
{
    public const double Viewport = 801.0;
    public const double GlyphOffsetX = 143.0;
    public const double GlyphOffsetY = 81.0;
    public const double OutlineWidth = 44.0;
    public const double TextLineWidth = 52.0;
    public const double ShoulderFadeLength = 40.0;
    public const double TraceDurationSeconds = 1.6;

    public static IReadOnlyList<GlyphStrokeSpec> Strokes { get; }
    public static GlyphPoint ShoulderStart { get; }
    public static IReadOnlyList<GlyphSegment> ShoulderSegments { get; }
    public static double ShoulderAt { get; }
    public static double TotalLength { get; }

    static CrossPasteGlyphSpec()
    {
        var leftSide = BuildLeftSide();
        var rightSide = BuildRightSide();
        var clip = BuildClip();
        var line1 = BuildTextLine(102.0, 414.0, 290.0);
        var line2 = BuildTextLine(102.0, 414.0, 405.0);
        var line3 = BuildTextLine(101.0, 272.0, 520.0);

        Strokes = [leftSide, rightSide, clip, line1, line2, line3];
        var total = 0.0;
        foreach (var stroke in Strokes)
        {
            total += stroke.Length;
        }

        TotalLength = total;
        ShoulderAt = leftSide.Length + rightSide.Length - ShoulderFadeLength;

        (ShoulderStart, ShoulderSegments) = BuildShoulder();
    }

    /// <summary>
    /// Evaluates the Material standard FastOutSlowIn timing curve <c>cubic-bezier(0.4, 0.0, 0.2, 1.0)</c>
    /// at normalized elapsed time <paramref name="fraction"/> in <c>[0, 1]</c>.
    /// </summary>
    public static double EvaluateEasing(double fraction)
    {
        if (fraction <= 0.0)
        {
            return 0.0;
        }

        if (fraction >= 1.0)
        {
            return 1.0;
        }

        // Control points: P0=(0,0), P1=(0.4, 0.0), P2=(0.2, 1.0), P3=(1,1)
        const double x1 = 0.4;
        const double y1 = 0.0;
        const double x2 = 0.2;
        const double y2 = 1.0;

        // Solve B_x(t) = fraction via Newton-Raphson with safe bisection bracket.
        var lo = 0.0;
        var hi = 1.0;
        var t = fraction;
        for (var i = 0; i < 8; i++)
        {
            var x = SampleBezier1D(x1, x2, t);
            var err = x - fraction;
            if (Math.Abs(err) < 1e-9)
            {
                break;
            }

            if (err < 0.0)
            {
                lo = t;
            }
            else
            {
                hi = t;
            }

            var dx = SampleBezierDerivative1D(x1, x2, t);
            if (Math.Abs(dx) > 1e-6)
            {
                var next = t - err / dx;
                t = (next > lo && next < hi) ? next : 0.5 * (lo + hi);
            }
            else
            {
                t = 0.5 * (lo + hi);
            }
        }

        return Math.Clamp(SampleBezier1D(y1, y2, t), 0.0, 1.0);
    }

    /// <summary>
    /// Computes the shoulder fill opacity in <c>[0, 1]</c> for the given traced <paramref name="progress"/> in <c>[0, 1]</c>.
    /// </summary>
    public static double ComputeShoulderAlpha(double progress)
    {
        var penAt = Math.Clamp(progress, 0.0, 1.0) * TotalLength;
        return Math.Clamp((penAt - ShoulderAt) / ShoulderFadeLength, 0.0, 1.0);
    }

    private static double SampleBezier1D(double p1, double p2, double t)
    {
        var mt = 1.0 - t;
        return 3.0 * mt * mt * t * p1 + 3.0 * mt * t * t * p2 + t * t * t;
    }

    private static double SampleBezierDerivative1D(double p1, double p2, double t)
    {
        var mt = 1.0 - t;
        return 3.0 * mt * mt * p1 + 6.0 * mt * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2);
    }

    private static GlyphPoint Pt(double x, double y) => new(x + GlyphOffsetX, y + GlyphOffsetY);

    private static GlyphStrokeSpec BuildLeftSide()
    {
        var p0 = Pt(70.158, 96.99);
        var p1 = Pt(0.0, 167.12);
        var p2 = Pt(0.0, 568.87);
        var p3 = Pt(70.158, 639.0);
        var p4 = Pt(445.0, 639.0);

        return new GlyphStrokeSpec(
            start: p0,
            segments:
            [
                GlyphSegment.Cubic(p0, Pt(31.41, 96.99), Pt(0.0, 128.389), p1),
                GlyphSegment.Line(p1, p2),
                GlyphSegment.Cubic(p2, Pt(0.0, 607.602), Pt(31.41, 639.0), p3),
                GlyphSegment.Line(p3, p4),
            ],
            strokeWidth: OutlineWidth,
            flatCapWhenComplete: false);
    }

    private static GlyphStrokeSpec BuildRightSide()
    {
        var p0 = Pt(444.948, 639.0);
        var p1 = Pt(515.0, 568.87);
        var p2 = Pt(515.0, 167.13);
        var p3 = Pt(444.948, 97.0);
        var p4 = Pt(356.0, 97.0);

        return new GlyphStrokeSpec(
            start: p0,
            segments:
            [
                GlyphSegment.Cubic(p0, Pt(483.636, 639.0), Pt(515.0, 607.602), p1),
                GlyphSegment.Line(p1, p2),
                GlyphSegment.Cubic(p2, Pt(515.0, 128.398), Pt(483.636, 97.0), p3),
                GlyphSegment.Line(p3, p4),
            ],
            strokeWidth: OutlineWidth,
            flatCapWhenComplete: true);
    }

    private static GlyphStrokeSpec BuildClip()
    {
        var p0 = Pt(341.462, 83.414);
        var p1 = Pt(257.734, 0.0);
        var p2 = Pt(174.006, 83.415);
        var p3 = Pt(174.006, 150.845);
        var p4 = Pt(201.08, 177.817);
        var p5 = Pt(355.62, 177.817);

        return new GlyphStrokeSpec(
            start: p0,
            segments:
            [
                GlyphSegment.Cubic(p0, Pt(341.462, 37.345), Pt(303.976, 0.0), p1),
                GlyphSegment.Cubic(p1, Pt(211.493, 0.0), Pt(174.006, 37.344), p2),
                GlyphSegment.Line(p2, p3),
                GlyphSegment.Cubic(p3, Pt(174.006, 165.741), Pt(186.128, 177.817), p4),
                GlyphSegment.Line(p4, p5),
            ],
            strokeWidth: OutlineWidth,
            flatCapWhenComplete: false);
    }

    private static GlyphStrokeSpec BuildTextLine(double x1, double x2, double y)
    {
        var start = Pt(x1, y);
        var end = Pt(x2, y);
        return new GlyphStrokeSpec(
            start: start,
            segments: [GlyphSegment.Line(start, end)],
            strokeWidth: TextLineWidth,
            flatCapWhenComplete: false);
    }

    private static (GlyphPoint Start, IReadOnlyList<GlyphSegment> Segments) BuildShoulder()
    {
        // SVG: M320 75c18.666.508 32.661.84 41.989.998 9.326.158 14.997.158 17.011 0V118h-30.463c-15.727 0-28.483-12.791-28.511-28.587L320 75Z
        var p0 = Pt(320.0, 75.0);
        var p1 = Pt(361.989, 75.998);
        var p2 = Pt(379.0, 75.998);
        var p3 = Pt(379.0, 118.0);
        var p4 = Pt(348.537, 118.0);
        var p5 = Pt(320.026, 89.413);

        return (
            p0,
            [
                GlyphSegment.Cubic(p0, Pt(338.666, 75.508), Pt(352.661, 75.84), p1),
                GlyphSegment.Cubic(p1, Pt(371.315, 76.156), Pt(376.986, 76.156), p2),
                GlyphSegment.Line(p2, p3),
                GlyphSegment.Line(p3, p4),
                GlyphSegment.Cubic(p4, Pt(332.810, 118.0), Pt(320.054, 105.209), p5),
                GlyphSegment.Line(p5, p0),
            ]);
    }
}
