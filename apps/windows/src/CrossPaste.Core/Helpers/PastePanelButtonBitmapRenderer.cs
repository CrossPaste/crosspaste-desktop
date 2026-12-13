namespace CrossPaste.Core;

/// <summary>
/// Pure-managed 4×4 supersampled premultiplied BGRA32 renderer for the floating Paste Panel
/// circular button (<c>CrossPaste Paste Panel Button</c>), matching Kotlin
/// <c>PastePanelButtonContent.kt</c>, <c>CrossPasteBrand.kt</c>, and
/// <c>assets/icons/custom/crosspaste_svg.svg</c> 1:1.
/// Renders crisp antialiased edges at any Windows DPI without external native imaging libraries.
/// </summary>
public static class PastePanelButtonBitmapRenderer
{
    private const int SamplesPerAxis = 4;
    private const double InvSampleCount = 1.0 / (SamplesPerAxis * SamplesPerAxis);

    // SVG viewBox is 801x801 with inner group translated by (143, 81).
    private const double SvgSize = 801.0;
    private const double SvgOffsetX = 143.0;
    private const double SvgOffsetY = 81.0;

    /// <summary>
    /// Renders a <paramref name="pixelSize"/> × <paramref name="pixelSize"/> top-down premultiplied
    /// BGRA32 bitmap containing the vertical brand-gradient circle and centered white CrossPaste
    /// clipboard glyph at <see cref="PastePanelMetrics.ButtonGlyphFraction"/> scale.
    /// </summary>
    public static byte[] RenderPremultipliedBgra32(int pixelSize)
    {
        var size = Math.Max(1, pixelSize);
        var buffer = new byte[size * size * 4];
        var radius = size * 0.5;
        var center = radius;

        // Glyph bounding box centered inside the circle at ButtonGlyphFraction (0.55) scale.
        var glyphPixels = size * PastePanelMetrics.ButtonGlyphFraction;
        var glyphOrigin = (size - glyphPixels) * 0.5;
        var invGlyphPixels = glyphPixels > 0 ? 1.0 / glyphPixels : 1.0;

        for (var py = 0; py < size; py++)
        {
            for (var px = 0; px < size; px++)
            {
                double accumA = 0.0;
                double accumR = 0.0;
                double accumG = 0.0;
                double accumB = 0.0;

                for (var sy = 0; sy < SamplesPerAxis; sy++)
                {
                    var y = py + (sy + 0.5) / SamplesPerAxis;
                    var dy = y - center;

                    for (var sx = 0; sx < SamplesPerAxis; sx++)
                    {
                        var x = px + (sx + 0.5) / SamplesPerAxis;
                        var dx = x - center;

                        if (dx * dx + dy * dy > radius * radius)
                        {
                            continue;
                        }

                        var t = Math.Clamp(y / size, 0.0, 1.0);
                        SampleBrandGradient(t, out var br, out var bg, out var bb);

                        // Map sample into SVG local coordinates (after translate(143, 81)).
                        var svgX = ((x - glyphOrigin) * invGlyphPixels) * SvgSize - SvgOffsetX;
                        var svgY = ((y - glyphOrigin) * invGlyphPixels) * SvgSize - SvgOffsetY;

                        if (IsInsideCrossPasteGlyph(svgX, svgY))
                        {
                            accumR += 1.0;
                            accumG += 1.0;
                            accumB += 1.0;
                        }
                        else
                        {
                            accumR += br;
                            accumG += bg;
                            accumB += bb;
                        }

                        accumA += 1.0;
                    }
                }

                var alpha = accumA * InvSampleCount;
                if (alpha <= 0.0)
                {
                    continue;
                }

                // Premultiplied BGRA32 (accumR/G/B already weight only covered samples).
                var premulR = Math.Clamp(accumR * InvSampleCount, 0.0, 1.0);
                var premulG = Math.Clamp(accumG * InvSampleCount, 0.0, 1.0);
                var premulB = Math.Clamp(accumB * InvSampleCount, 0.0, 1.0);

                var offset = (py * size + px) * 4;
                buffer[offset + 0] = (byte)Math.Round(premulB * 255.0);
                buffer[offset + 1] = (byte)Math.Round(premulG * 255.0);
                buffer[offset + 2] = (byte)Math.Round(premulR * 255.0);
                buffer[offset + 3] = (byte)Math.Round(Math.Clamp(alpha, 0.0, 1.0) * 255.0);
            }
        }

        return buffer;
    }

    private static void SampleBrandGradient(double t, out double r, out double g, out double b)
    {
        uint c0;
        uint c1;
        double localT;
        if (t <= 0.5)
        {
            c0 = PastePanelMetrics.BrandGradientTopArgb;
            c1 = PastePanelMetrics.BrandGradientMidArgb;
            localT = t * 2.0;
        }
        else
        {
            c0 = PastePanelMetrics.BrandGradientMidArgb;
            c1 = PastePanelMetrics.BrandGradientBottomArgb;
            localT = (t - 0.5) * 2.0;
        }

        var r0 = ((c0 >> 16) & 0xFF) / 255.0;
        var g0 = ((c0 >> 8) & 0xFF) / 255.0;
        var b0 = (c0 & 0xFF) / 255.0;

        var r1 = ((c1 >> 16) & 0xFF) / 255.0;
        var g1 = ((c1 >> 8) & 0xFF) / 255.0;
        var b1 = (c1 & 0xFF) / 255.0;

        r = r0 + (r1 - r0) * localT;
        g = g0 + (g1 - g0) * localT;
        b = b0 + (b1 - b0) * localT;
    }

    /// <summary>
    /// Exact geometric hit test for <c>assets/icons/custom/crosspaste_svg.svg</c> in its inner
    /// translated coordinate space (<c>translate(143, 81)</c> inside <c>801×801</c>).
    /// </summary>
    private static bool IsInsideCrossPasteGlyph(double x, double y)
    {
        // Fast bounding-box reject (includes stroke half-width 22 around [0..515] × [0..639]).
        if (x < -24.0 || x > 539.0 || y < -24.0 || y > 663.0)
        {
            return false;
        }

        const double halfStroke = 22.0;

        // 1. Three interior pill bars (filled rounded rects rx=26, height=52 -> capsule).
        if (DistanceToSegment(x, y, 102.0, 290.0, 414.0, 290.0) <= 26.0) return true;
        if (DistanceToSegment(x, y, 102.0, 405.0, 414.0, 405.0) <= 26.0) return true;
        if (DistanceToSegment(x, y, 101.0, 520.0, 272.0, 520.0) <= 26.0) return true;

        // 2. Top-right clip tab filler: x in [320, 379], y in [75, 118] with bottom-left fillet.
        if (x >= 320.0 && x <= 379.0 && y >= 75.0 && y <= 118.0)
        {
            if (x >= 348.5 || y <= 89.5)
            {
                return true;
            }
            var fx = x - 348.5;
            var fy = y - 89.5;
            if (fx * fx + fy * fy <= 28.5 * 28.5)
            {
                return true;
            }
        }

        // 3. Top clipboard clip arch + bottom bar (stroke-width 44, round caps):
        //    Arc centered at (257.734, 83.414) radius 83.728 across top half (y <= 83.414)
        var archDx = x - 257.734;
        var archDy = y - 83.414;
        if (archDy <= 0.0)
        {
            var archDist = Math.Abs(Math.Sqrt(archDx * archDx + archDy * archDy) - 83.57);
            if (archDist <= halfStroke) return true;
        }
        // Round cap at right end of arch (341.462, 83.414)
        if (DistanceToPoint(x, y, 341.462, 83.414) <= halfStroke) return true;
        // Left vertical leg of clip from (174.006, 83.414) to (174.006, 150.845)
        if (DistanceToSegment(x, y, 174.006, 83.414, 174.006, 150.845) <= halfStroke) return true;
        // Bottom-left rounded corner of clip: center (201.08, 150.845), r = 27.0
        if (x <= 201.08 && y >= 150.845)
        {
            var cd = Math.Abs(DistanceToPoint(x, y, 201.08, 150.845) - 27.0);
            if (cd <= halfStroke) return true;
        }
        // Horizontal bottom bar of clip from (201.08, 177.817) to (355.62, 177.817)
        if (DistanceToSegment(x, y, 201.08, 177.817, 355.62, 177.817) <= halfStroke) return true;

        // 4. Outer clipboard frame: rounded rect [0..515] × [97..639], corner radius 70.13,
        //    with top opening between x = 70.16 and x = 356.0.
        // Left vertical edge: (0, 167.12) -> (0, 568.87)
        if (DistanceToSegment(x, y, 0.0, 167.12, 0.0, 568.87) <= halfStroke) return true;
        // Bottom horizontal edge: (70.158, 639) -> (444.948, 639)
        if (DistanceToSegment(x, y, 70.158, 639.0, 444.948, 639.0) <= halfStroke) return true;
        // Right vertical edge: (515, 167.13) -> (515, 568.87)
        if (DistanceToSegment(x, y, 515.0, 167.13, 515.0, 568.87) <= halfStroke) return true;
        // Top-right horizontal segment: (356, 97) -> (444.948, 97)
        if (DistanceToSegment(x, y, 356.0, 97.0, 444.948, 97.0) <= halfStroke) return true;

        // Four outer corner arcs (radius 70.13)
        // Top-left: center (70.158, 167.12), quadrant x <= cx && y <= cy
        if (x <= 70.158 && y <= 167.12
            && Math.Abs(DistanceToPoint(x, y, 70.158, 167.12) - 70.13) <= halfStroke)
        {
            return true;
        }
        // Bottom-left: center (70.158, 568.87), quadrant x <= cx && y >= cy
        if (x <= 70.158 && y >= 568.87
            && Math.Abs(DistanceToPoint(x, y, 70.158, 568.87) - 70.13) <= halfStroke)
        {
            return true;
        }
        // Bottom-right: center (444.948, 568.87), quadrant x >= cx && y >= cy
        if (x >= 444.948 && y >= 568.87
            && Math.Abs(DistanceToPoint(x, y, 444.948, 568.87) - 70.13) <= halfStroke)
        {
            return true;
        }
        // Top-right: center (444.948, 167.13), quadrant x >= cx && y <= cy
        if (x >= 444.948 && y <= 167.13
            && Math.Abs(DistanceToPoint(x, y, 444.948, 167.13) - 70.13) <= halfStroke)
        {
            return true;
        }

        return false;
    }

    private static double DistanceToPoint(double x, double y, double cx, double cy)
    {
        var dx = x - cx;
        var dy = y - cy;
        return Math.Sqrt(dx * dx + dy * dy);
    }

    private static double DistanceToSegment(
        double px,
        double py,
        double ax,
        double ay,
        double bx,
        double by)
    {
        var abx = bx - ax;
        var aby = by - ay;
        var lenSq = abx * abx + aby * aby;
        if (lenSq <= 1e-9)
        {
            return DistanceToPoint(px, py, ax, ay);
        }

        var t = Math.Clamp(((px - ax) * abx + (py - ay) * aby) / lenSq, 0.0, 1.0);
        return DistanceToPoint(px, py, ax + t * abx, ay + t * aby);
    }
}
