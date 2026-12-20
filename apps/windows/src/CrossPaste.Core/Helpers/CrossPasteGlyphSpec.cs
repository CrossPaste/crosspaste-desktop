using CrossPaste.FFI;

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

    internal static GlyphPoint FromFfi(UiGlyphPoint p) => new(p.X, p.Y);
}

/// <summary>
/// A single segment (either a line or a cubic Bezier curve) inside a glyph stroke or closed contour.
/// </summary>
public sealed class GlyphSegment
{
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
        double length)
    {
        IsCubic = isCubic;
        Start = start;
        Control1 = control1;
        Control2 = control2;
        End = end;
        Length = length;
    }

    public static GlyphSegment Line(GlyphPoint start, GlyphPoint end) =>
        new(
            isCubic: false,
            start: start,
            control1: start,
            control2: end,
            end: end,
            length: start.DistanceTo(end));

    internal static GlyphSegment FromFfi(UiGlyphSegment seg) => seg switch
    {
        UiGlyphSegment.Line line => new GlyphSegment(
            isCubic: false,
            start: GlyphPoint.FromFfi(line.Start),
            control1: GlyphPoint.FromFfi(line.Start),
            control2: GlyphPoint.FromFfi(line.End),
            end: GlyphPoint.FromFfi(line.End),
            length: line.Length),
        UiGlyphSegment.Cubic cubic => new GlyphSegment(
            isCubic: true,
            start: GlyphPoint.FromFfi(cubic.Start),
            control1: GlyphPoint.FromFfi(cubic.Control1),
            control2: GlyphPoint.FromFfi(cubic.Control2),
            end: GlyphPoint.FromFfi(cubic.End),
            length: cubic.Length),
        _ => throw new ArgumentOutOfRangeException(nameof(seg), seg, "Unknown UiGlyphSegment variant"),
    };
}

/// <summary>
/// A single continuous open stroke of the CrossPaste clipboard glyph backed by
/// <c>crosspaste-ui-core::glyph</c>.
/// </summary>
public sealed class GlyphStrokeSpec
{
    private readonly uint _strokeIndex;

    public GlyphPoint Start { get; }
    public IReadOnlyList<GlyphSegment> Segments { get; }
    public double StrokeWidth { get; }
    public bool FlatCapWhenComplete { get; }
    public double Length { get; }

    internal GlyphStrokeSpec(uint strokeIndex, UiGlyphStrokeSpec ffi)
    {
        _strokeIndex = strokeIndex;
        Start = GlyphPoint.FromFfi(ffi.Start);
        Segments = Array.ConvertAll(ffi.Segments, GlyphSegment.FromFfi);
        StrokeWidth = ffi.StrokeWidth;
        FlatCapWhenComplete = ffi.FlatCapWhenComplete;
        Length = ffi.Length;
    }

    /// <summary>
    /// Returns the exact sequence of segments drawn when <paramref name="drawnLength"/> units of this
    /// stroke have been traced.
    /// </summary>
    public List<GlyphSegment> TrimToLength(double drawnLength)
    {
        var trimmed = CrosspasteFfiMethods.GlyphTrimStroke(_strokeIndex, drawnLength, inViewport: true);
        var result = new List<GlyphSegment>(trimmed.Length);
        foreach (var seg in trimmed)
        {
            result.Add(GlyphSegment.FromFfi(seg));
        }
        return result;
    }
}

/// <summary>
/// 1:1 port of Kotlin <c>CrossPasteGlyph.kt</c> / macOS <c>CrossPasteGlyphMetrics</c>, delegating
/// vector geometry, arc-length subdivision, easing, and shoulder opacity to
/// <c>crosspaste-ui-core::glyph</c>.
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
        var geom = CrosspasteFfiMethods.CrosspasteGlyphGeometry(inViewport: true);
        var strokes = new GlyphStrokeSpec[geom.Strokes.Length];
        for (var i = 0; i < geom.Strokes.Length; i++)
        {
            strokes[i] = new GlyphStrokeSpec((uint)i, geom.Strokes[i]);
        }

        Strokes = strokes;
        ShoulderStart = GlyphPoint.FromFfi(geom.ShoulderStart);
        ShoulderSegments = Array.ConvertAll(geom.ShoulderSegments, GlyphSegment.FromFfi);
        ShoulderAt = geom.ShoulderAt;
        TotalLength = geom.TotalLength;
    }

    /// <summary>
    /// Evaluates the Material standard FastOutSlowIn timing curve <c>cubic-bezier(0.4, 0.0, 0.2, 1.0)</c>
    /// at normalized elapsed time <paramref name="fraction"/> in <c>[0, 1]</c>.
    /// </summary>
    public static double EvaluateEasing(double fraction) =>
        CrosspasteFfiMethods.GlyphEvaluateEasing(fraction);

    /// <summary>
    /// Computes the shoulder fill opacity in <c>[0, 1]</c> for the given traced <paramref name="progress"/> in <c>[0, 1]</c>.
    /// </summary>
    public static double ComputeShoulderAlpha(double progress) =>
        CrosspasteFfiMethods.GlyphComputeShoulderAlpha(progress);
}
