using System.Collections.Concurrent;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Exact 1:1 port of Kotlin <c>ColorAccessibility.kt</c>, <c>RichTextSidePreviewView.kt</c>
/// (lines 52-66), and <c>BottomGradient.kt</c>.
/// </summary>
public static class CardColorAccessibility
{
    public const uint BlackArgb = 0xFF00_0000u;
    public const uint WhiteArgb = 0xFFFF_FFFFu;
    public const uint EnhancedDarkTextArgb = 0xFF1A_1A1Au;
    public const uint EnhancedLightTextArgb = 0xFFF5_F5F5u;
    public const uint BottomGradientDefaultTextArgb = 0x8A8A_8A8Au;

    /// <summary>
    /// WCAG 2.0 relative luminance matching Jetpack Compose <c>Color.luminance()</c>.
    /// </summary>
    public static double RelativeLuminance(uint argb)
    {
        var r = ((argb >> 16) & 0xFF) / 255.0;
        var g = ((argb >> 8) & 0xFF) / 255.0;
        var b = (argb & 0xFF) / 255.0;

        static double Linearize(double channel) =>
            channel <= 0.04045 ? (channel / 12.92) : Math.Pow((channel + 0.055) / 1.055, 2.4);

        return 0.2126 * Linearize(r) + 0.7152 * Linearize(g) + 0.0722 * Linearize(b);
    }

    /// <summary>
    /// Exact port of Kotlin <c>ColorAccessibility.isDarkColor(color)</c>: <c>luminance &lt; 0.5</c>.
    /// </summary>
    public static bool IsDarkColor(uint argb) => RelativeLuminance(argb) < 0.5;

    /// <summary>
    /// WCAG 2.0 contrast ratio between two opaque ARGB colors.
    /// </summary>
    public static double ContrastRatio(uint argb1, uint argb2)
    {
        var lum1 = RelativeLuminance(argb1);
        var lum2 = RelativeLuminance(argb2);
        var brightest = Math.Max(lum1, lum2);
        var darkest = Math.Min(lum1, lum2);
        return (brightest + 0.05) / (darkest + 0.05);
    }

    /// <summary>
    /// Exact 1:1 port of Kotlin <c>ColorAccessibility.getBestTextColor()</c>.
    /// </summary>
    public static uint BestTextColorArgb(uint backgroundArgb)
    {
        var bgLuminance = RelativeLuminance(backgroundArgb);
        var baseTextColor = bgLuminance > 0.5 ? BlackArgb : WhiteArgb;

        if (bgLuminance is >= 0.4 and <= 0.6)
        {
            var contrastWithBlack = ContrastRatio(backgroundArgb, BlackArgb);
            var contrastWithWhite = ContrastRatio(backgroundArgb, WhiteArgb);
            const double minContrast = 4.5;

            if (contrastWithBlack >= minContrast && contrastWithWhite >= minContrast)
            {
                return contrastWithBlack > contrastWithWhite ? BlackArgb : WhiteArgb;
            }
            if (contrastWithBlack >= minContrast)
            {
                return BlackArgb;
            }
            if (contrastWithWhite >= minContrast)
            {
                return WhiteArgb;
            }

            return bgLuminance > 0.5 ? EnhancedDarkTextArgb : EnhancedLightTextArgb;
        }

        return baseTextColor;
    }

    /// <summary>
    /// Exact 1:1 port of Kotlin <c>RichTextSidePreviewView.kt</c> lines 52-66:
    /// composites translucent extracted background over <c>palette.Scheme.Background</c> and selects
    /// <c>OnBackground</c> when dark-polarity matches the active theme, or <c>Background</c> when inverted.
    /// </summary>
    public static (uint BackgroundArgb, uint TextArgb) ResolveRichTextColors(
        int? richBackgroundArgb,
        ThemePalette palette)
    {
        var themeBg = palette.Scheme.Background;
        uint itemBg;
        if (richBackgroundArgb is int rawBg)
        {
            var rawBits = unchecked((uint)rawBg);
            var alpha = (rawBits >> 24) & 0xFF;
            if (alpha == 0)
            {
                itemBg = themeBg;
            }
            else if (alpha == 0xFF)
            {
                itemBg = rawBits;
            }
            else
            {
                itemBg = TagChipPalette.CompositeOver(rawBits, themeBg);
            }
        }
        else
        {
            itemBg = themeBg;
        }

        var isBgDark = IsDarkColor(itemBg);
        var textArgb = isBgDark == palette.IsDark
            ? palette.Scheme.OnBackground
            : palette.Scheme.Background;
        return (itemBg, textArgb);
    }

    /// <summary>
    /// Composites translucent swatch colors over <paramref name="backdropArgb"/> before computing
    /// WCAG contrast text color for Color paste cards.
    /// </summary>
    public static uint ResolveColorCardTextArgb(int colorArgb, uint backdropArgb)
    {
        var rawBits = unchecked((uint)colorArgb);
        var composited = ((rawBits >> 24) & 0xFF) == 0xFF
            ? rawBits
            : TagChipPalette.CompositeOver(rawBits, backdropArgb);
        return BestTextColorArgb(composited);
    }

    /// <summary>
    /// Text foreground and optional opaque pill backdrop for a hex label rendered over a
    /// checkerboard swatch preview.
    /// </summary>
    public readonly record struct CheckerboardTextStyle(
        uint TextArgb,
        uint? BadgeBackgroundArgb);

    /// <summary>
    /// Evaluates WCAG contrast independently against both the composited light and dark
    /// checkerboard tiles over <paramref name="surfaceArgb"/>. When neither black nor white text
    /// achieves at least 4.5:1 contrast across both tiles (e.g. a transparent color over a dark
    /// theme checkerboard), returns an opaque pill backdrop matching <paramref name="surfaceArgb"/>
    /// with guaranteed high-contrast text.
    /// </summary>
    public static CheckerboardTextStyle ResolveCheckerboardTextStyle(int colorArgb, uint surfaceArgb)
    {
        const double minContrast = 4.5;
        var opaqueSurface = surfaceArgb | 0xFF00_0000u;
        var lightTile = TagChipPalette.CompositeOver(0xE6FF_FFFFu, opaqueSurface);
        var darkTile = TagChipPalette.CompositeOver(0x4780_8080u, opaqueSurface);

        var rawBits = unchecked((uint)colorArgb);
        var isOpaque = ((rawBits >> 24) & 0xFF) == 0xFF;
        var overLight = isOpaque ? rawBits : TagChipPalette.CompositeOver(rawBits, lightTile);
        var overDark = isOpaque ? rawBits : TagChipPalette.CompositeOver(rawBits, darkTile);

        var blackMinContrast = Math.Min(
            ContrastRatio(overLight, BlackArgb),
            ContrastRatio(overDark, BlackArgb));
        var whiteMinContrast = Math.Min(
            ContrastRatio(overLight, WhiteArgb),
            ContrastRatio(overDark, WhiteArgb));

        if (Math.Max(blackMinContrast, whiteMinContrast) >= minContrast)
        {
            var textArgb = blackMinContrast >= whiteMinContrast ? BlackArgb : WhiteArgb;
            return new CheckerboardTextStyle(textArgb, BadgeBackgroundArgb: null);
        }

        if (isOpaque)
        {
            return new CheckerboardTextStyle(BestTextColorArgb(rawBits), BadgeBackgroundArgb: null);
        }

        return new CheckerboardTextStyle(BestTextColorArgb(opaqueSurface), BadgeBackgroundArgb: opaqueSurface);
    }

    /// <summary>
    /// Preserves Kotlin's exact <c>0x8A8A8A8A</c> character-count ink on standard light/dark cards
    /// while boosting legibility on mid-gray extracted HTML backgrounds (~0.18..0.45 luminance).
    /// </summary>
    public static uint ResolveBottomGradientTextArgb(uint backgroundArgb)
    {
        var lum = RelativeLuminance(backgroundArgb);
        if (lum is >= 0.18 and <= 0.45)
        {
            return TagChipPalette.WithAlpha(BestTextColorArgb(backgroundArgb), 0.72);
        }
        return BottomGradientDefaultTextArgb;
    }
}

/// <summary>
/// Responsive bounds for the Windows on-demand <c>PasteDetailDialog</c> so its fixed header and
/// footer remain visible inside the compact Search Window (<c>250..420 epx</c>, default <c>332</c>).
/// </summary>
public readonly record struct PasteDetailLayoutMetrics(
    double Width,
    double MaxHeight,
    double ImagePreviewMaxWidth,
    double ImagePreviewMaxHeight,
    double ColorSwatchHeight)
{
    public const double DefaultWidth = 560.0;
    public const double DefaultMaxHeight = 460.0;
    public const double MinWidth = 360.0;
    public const double MinHeight = 200.0;
    public const double HorizontalMargin = 32.0;
    public const double VerticalMargin = 24.0;
    public const double DefaultImagePreviewMaxHeight = 240.0;
    public const double MinImagePreviewMaxHeight = 88.0;
    public const double DefaultColorSwatchHeight = 160.0;
    public const double MinColorSwatchHeight = 64.0;
    private const double NonBodyChromeReserveHeight = 180.0;

    public static PasteDetailLayoutMetrics Compute(double hostWidth, double hostHeight)
    {
        var width = hostWidth > 0
            ? Math.Clamp(hostWidth - HorizontalMargin, Math.Min(MinWidth, hostWidth), DefaultWidth)
            : DefaultWidth;
        var maxHeight = hostHeight > 0
            ? Math.Clamp(hostHeight - VerticalMargin, Math.Min(MinHeight, hostHeight), DefaultMaxHeight)
            : DefaultMaxHeight;
        var imageMaxWidth = Math.Max(120.0, width - 32.0);
        var availableBodyHeight = Math.Max(0.0, maxHeight - NonBodyChromeReserveHeight);
        var imageMaxHeight = Math.Clamp(availableBodyHeight, MinImagePreviewMaxHeight, DefaultImagePreviewMaxHeight);
        var swatchHeight = Math.Clamp(availableBodyHeight, MinColorSwatchHeight, DefaultColorSwatchHeight);
        return new PasteDetailLayoutMetrics(width, maxHeight, imageMaxWidth, imageMaxHeight, swatchHeight);
    }
}

// MARK: - SmartImageDisplayStrategy (1:1 with Kotlin SmartImageDisplayStrategy.kt)

public enum SmartImageContentScale
{
    FillWidth,
    Crop,
    Fit,
}

public enum SmartImageAlignment
{
    TopCenter,
    Center,
}

public readonly record struct SmartImageDisplayResult(
    SmartImageContentScale ContentScale,
    SmartImageAlignment Alignment);

/// <summary>
/// Exact 1:1 port of Kotlin <c>SmartImageDisplayStrategy.kt</c>:
/// <list type="number">
///   <item>Long screenshots (<c>height/width &gt; 3.0</c> and <c>height &gt; 2000</c>): <c>FillWidth + TopCenter</c>.</item>
///   <item>Similar aspect ratios (<c>|srcRatio - dstRatio| / max &lt; 0.3</c>): <c>Crop + Center</c>.</item>
///   <item>Disparate aspect ratios: <c>Fit + Center</c>.</item>
/// </list>
/// </summary>
public sealed class SmartImageDisplayStrategy
{
    public static readonly SmartImageDisplayStrategy Default = new();

    public double LongScreenshotRatioThreshold { get; }
    public double LongScreenshotMinHeight { get; }
    public double CropTolerance { get; }

    public SmartImageDisplayStrategy(
        double longScreenshotRatioThreshold = 3.0,
        double longScreenshotMinHeight = 2000.0,
        double cropTolerance = 0.3)
    {
        LongScreenshotRatioThreshold = longScreenshotRatioThreshold;
        LongScreenshotMinHeight = longScreenshotMinHeight;
        CropTolerance = cropTolerance;
    }

    public SmartImageDisplayResult Compute(double srcWidth, double srcHeight, double dstWidth, double dstHeight)
    {
        if (srcWidth <= 0 || srcHeight <= 0 || dstWidth <= 0 || dstHeight <= 0)
        {
            return new SmartImageDisplayResult(SmartImageContentScale.Fit, SmartImageAlignment.Center);
        }

        if (IsLongScreenshot(srcWidth, srcHeight))
        {
            return new SmartImageDisplayResult(SmartImageContentScale.FillWidth, SmartImageAlignment.TopCenter);
        }

        var srcRatio = srcWidth / srcHeight;
        var dstRatio = dstWidth / dstHeight;
        var ratioDiff = Math.Abs(srcRatio - dstRatio) / Math.Max(srcRatio, dstRatio);
        if (ratioDiff < CropTolerance)
        {
            return new SmartImageDisplayResult(SmartImageContentScale.Crop, SmartImageAlignment.Center);
        }

        return new SmartImageDisplayResult(SmartImageContentScale.Fit, SmartImageAlignment.Center);
    }

    public bool IsLongScreenshot(double srcWidth, double srcHeight) =>
        srcWidth > 0 && srcHeight > 0
        && (srcHeight / srcWidth) > LongScreenshotRatioThreshold
        && srcHeight > LongScreenshotMinHeight;

    public (double Width, double Height) ComputeRequestSize(
        double srcWidth,
        double srcHeight,
        double dstWidth,
        double dstHeight)
    {
        if (srcWidth <= 0 || srcHeight <= 0 || dstWidth <= 0 || dstHeight <= 0)
        {
            return (Math.Max(1.0, dstWidth), Math.Max(1.0, dstHeight));
        }

        var result = Compute(srcWidth, srcHeight, dstWidth, dstHeight);
        var scale = result.ContentScale switch
        {
            SmartImageContentScale.FillWidth => dstWidth / srcWidth,
            SmartImageContentScale.Crop => Math.Max(dstWidth / srcWidth, dstHeight / srcHeight),
            _ => Math.Min(dstWidth / srcWidth, dstHeight / srcHeight),
        };
        return (Math.Max(1.0, srcWidth * scale), Math.Max(1.0, srcHeight * scale));
    }

    public int ComputeDecodeMaxPixelSize(
        double? srcWidth,
        double? srcHeight,
        double targetWidthPx,
        double targetHeightPx,
        int maxCap = 4096)
    {
        var fallbackMax = Math.Max(1, (int)Math.Ceiling(Math.Max(targetWidthPx, targetHeightPx)));
        if (srcWidth is not double sw || srcHeight is not double sh || sw <= 0 || sh <= 0)
        {
            return Math.Min(fallbackMax, maxCap);
        }

        var (reqW, reqH) = ComputeRequestSize(sw, sh, targetWidthPx, targetHeightPx);
        var desiredMax = Math.Max(reqW, reqH);
        var nativeMax = Math.Max(sw, sh);
        var clamped = Math.Min(desiredMax, Math.Min(nativeMax, maxCap));
        return Math.Max(1, (int)Math.Ceiling(clamped));
    }
}

// MARK: - Image & Video Display Helpers (1:1 with Kotlin FileUtils & ImageSidePreviewView)

public readonly record struct DecodedTransformSizes(
    uint TransformScaledWidth,
    uint TransformScaledHeight,
    int OutputOrientedWidth,
    int OutputOrientedHeight,
    bool NeedsScaling);

public readonly record struct AnimatedFrameSamplingPlan(
    int[] KeptFrameIndices,
    int[] MergedFrameDelaysMs);

public static class ImageCardDisplayHelper
{
    public const double TransparentCheckerSquareSize = 5.0;
    public const uint TransparentCheckerLightArgb = 0xFFFF_FFFFu;
    public const uint TransparentCheckerGrayArgb = 0xFFE2_E2E2u;
    public const int MinAnimationFrameDelayMs = 20;
    public const int DefaultAnimationFrameDelayMs = 100;

    /// <summary>
    /// Exact Kotlin <c>FileUtils.videoExtensions</c> (excluding TypeScript <c>.ts</c>).
    /// </summary>
    private static readonly HashSet<string> KotlinVideoExtensions = new(StringComparer.OrdinalIgnoreCase)
    {
        ".mp4", ".mkv", ".mov", ".avi", ".wmv", ".webm", ".m4v", ".flv",
        ".3gp", ".3g2", ".mpg", ".mpeg", ".mts", ".m2ts", ".vob", ".ogv",
        ".asf", ".rm", ".rmvb",
    };

    public static bool IsVideoFile(string? path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return false;
        }
        var ext = Path.GetExtension(path);
        return !string.IsNullOrEmpty(ext) && KotlinVideoExtensions.Contains(ext);
    }

    public static bool IsSvgFile(string? path) =>
        !string.IsNullOrWhiteSpace(path)
        && string.Equals(Path.GetExtension(path), ".svg", StringComparison.OrdinalIgnoreCase);

    /// <summary>
    /// Clamps an animated image frame delay in milliseconds, matching Kotlin/macOS's 20 ms floor
    /// and 100 ms default when metadata reports 0 or missing delay.
    /// </summary>
    public static int ClampAnimationFrameDelayMs(int rawDelayMs) =>
        rawDelayMs <= 0 ? DefaultAnimationFrameDelayMs : Math.Max(MinAnimationFrameDelayMs, rawDelayMs);

    /// <summary>
    /// Builds a bounded frame-sampling plan covering the entire animation timeline
    /// (<c>0 .. frameDelaysMs.Count - 1</c>). When all frames fit within <paramref name="maxKeptFrames"/>,
    /// every frame is kept verbatim. Otherwise <paramref name="maxKeptFrames"/> evenly spaced frames
    /// (always including frame <c>0</c> and the final frame <c>Count - 1</c>) are retained and each
    /// skipped frame's clamped delay is merged into its preceding kept frame so total loop duration
    /// matches the original animation exactly.
    /// </summary>
    public static AnimatedFrameSamplingPlan BuildAnimatedFrameSamplingPlan(
        IReadOnlyList<int> frameDelaysMs,
        int maxKeptFrames)
    {
        var count = frameDelaysMs.Count;
        if (count == 0 || maxKeptFrames <= 0)
        {
            return new AnimatedFrameSamplingPlan(Array.Empty<int>(), Array.Empty<int>());
        }

        if (count <= maxKeptFrames)
        {
            var allIndices = new int[count];
            var allDelays = new int[count];
            for (var i = 0; i < count; i++)
            {
                allIndices[i] = i;
                allDelays[i] = ClampAnimationFrameDelayMs(frameDelaysMs[i]);
            }
            return new AnimatedFrameSamplingPlan(allIndices, allDelays);
        }

        if (maxKeptFrames == 1)
        {
            long totalMs = 0;
            for (var i = 0; i < count; i++)
            {
                totalMs += ClampAnimationFrameDelayMs(frameDelaysMs[i]);
            }
            return new AnimatedFrameSamplingPlan([0], [(int)Math.Min(totalMs, int.MaxValue)]);
        }

        var indices = new int[maxKeptFrames];
        var delays = new int[maxKeptFrames];
        for (var slot = 0; slot < maxKeptFrames; slot++)
        {
            indices[slot] = (int)((long)slot * (count - 1) / (maxKeptFrames - 1));
        }

        for (var slot = 0; slot < maxKeptFrames; slot++)
        {
            var start = indices[slot];
            var endExclusive = slot + 1 < maxKeptFrames ? indices[slot + 1] : count;
            long sumMs = 0;
            for (var i = start; i < endExclusive; i++)
            {
                sumMs += ClampAnimationFrameDelayMs(frameDelaysMs[i]);
            }
            delays[slot] = (int)Math.Min(sumMs, int.MaxValue);
        }

        return new AnimatedFrameSamplingPlan(indices, delays);
    }

    /// <summary>
    /// Computes pre-rotation <c>BitmapTransform.ScaledWidth/ScaledHeight</c> and post-rotation
    /// oriented output dimensions for WinRT <c>BitmapDecoder</c> when decoding with
    /// <c>ExifOrientationMode.RespectExifOrientation</c>.
    /// WinRT applies <c>BitmapTransform</c> scaling BEFORE EXIF orientation rotation, so scaling
    /// must be calculated from raw <paramref name="rawWidth"/>/<paramref name="rawHeight"/> while
    /// the returned pixel buffer has swapped dimensions for 90°/270° EXIF orientations (5–8).
    /// </summary>
    public static DecodedTransformSizes ComputeExifTransformSizes(
        int rawWidth,
        int rawHeight,
        int orientedWidth,
        int orientedHeight,
        int maxPixelSize)
    {
        var safeRawW = Math.Max(1, rawWidth);
        var safeRawH = Math.Max(1, rawHeight);
        var safeOrientedW = Math.Max(1, orientedWidth);
        var safeOrientedH = Math.Max(1, orientedHeight);
        var swapped = safeRawW != safeOrientedW || safeRawH != safeOrientedH;

        var maxDim = Math.Max(safeRawW, safeRawH);
        if (maxPixelSize > 0 && maxDim > maxPixelSize)
        {
            var scale = maxPixelSize / (double)maxDim;
            var scaledRawW = Math.Max(1, (int)Math.Round(safeRawW * scale));
            var scaledRawH = Math.Max(1, (int)Math.Round(safeRawH * scale));
            var outW = swapped ? scaledRawH : scaledRawW;
            var outH = swapped ? scaledRawW : scaledRawH;
            return new DecodedTransformSizes(
                TransformScaledWidth: (uint)scaledRawW,
                TransformScaledHeight: (uint)scaledRawH,
                OutputOrientedWidth: outW,
                OutputOrientedHeight: outH,
                NeedsScaling: true);
        }

        return new DecodedTransformSizes(
            TransformScaledWidth: (uint)safeRawW,
            TransformScaledHeight: (uint)safeRawH,
            OutputOrientedWidth: safeOrientedW,
            OutputOrientedHeight: safeOrientedH,
            NeedsScaling: false);
    }

    /// <summary>
    /// Composites a BGRA8 premultiplied sub-frame onto a full-canvas BGRA8 premultiplied buffer
    /// (used by multi-frame animated WebP decoding when frames specify sub-rectangles).
    /// </summary>
    public static void CompositePremultipliedBgraFrame(
        byte[] canvas,
        int canvasWidth,
        int canvasHeight,
        byte[] framePixels,
        int frameWidth,
        int frameHeight,
        int offsetX,
        int offsetY,
        bool alphaBlend)
    {
        for (var y = 0; y < frameHeight; y++)
        {
            var dstY = offsetY + y;
            if ((uint)dstY >= (uint)canvasHeight)
            {
                continue;
            }
            var srcRow = y * frameWidth * 4;
            var dstRow = dstY * canvasWidth * 4;
            for (var x = 0; x < frameWidth; x++)
            {
                var dstX = offsetX + x;
                if ((uint)dstX >= (uint)canvasWidth)
                {
                    continue;
                }
                var si = srcRow + x * 4;
                var di = dstRow + dstX * 4;
                if (!alphaBlend)
                {
                    canvas[di] = framePixels[si];
                    canvas[di + 1] = framePixels[si + 1];
                    canvas[di + 2] = framePixels[si + 2];
                    canvas[di + 3] = framePixels[si + 3];
                }
                else
                {
                    var sa = framePixels[si + 3];
                    if (sa == 255)
                    {
                        canvas[di] = framePixels[si];
                        canvas[di + 1] = framePixels[si + 1];
                        canvas[di + 2] = framePixels[si + 2];
                        canvas[di + 3] = 255;
                    }
                    else if (sa > 0)
                    {
                        var inv = 255 - sa;
                        canvas[di] = (byte)Math.Min(255, framePixels[si] + (canvas[di] * inv + 127) / 255);
                        canvas[di + 1] = (byte)Math.Min(255, framePixels[si + 1] + (canvas[di + 1] * inv + 127) / 255);
                        canvas[di + 2] = (byte)Math.Min(255, framePixels[si + 2] + (canvas[di + 2] * inv + 127) / 255);
                        canvas[di + 3] = (byte)Math.Min(255, sa + (canvas[di + 3] * inv + 127) / 255);
                    }
                }
            }
        }
    }

    /// <summary>
    /// Exact 1:1 port of Kotlin <c>FileUtils.formatBytes(bytes)</c>: floor to 1 decimal place
    /// (<c>floor(value * 10) / 10</c>) and drop trailing <c>.0</c>.
    /// </summary>
    public static string FormatBytes(long bytes)
    {
        if (bytes <= 0)
        {
            return string.Empty;
        }

        const double kb = 1024.0;
        const double mb = kb * 1024.0;
        const double gb = mb * 1024.0;

        if (bytes < 1024)
        {
            return $"{bytes} B";
        }

        static string FormatFloorOneDecimal(double value, string unit)
        {
            var floored = Math.Floor(value * 10.0) / 10.0;
            return Math.Abs(floored - Math.Truncate(floored)) < 0.001
                ? $"{(long)floored} {unit}"
                : string.Format(CultureInfo.InvariantCulture, "{0:0.0} {1}", floored, unit);
        }

        if (bytes < 1024L * 1024L)
        {
            return FormatFloorOneDecimal(bytes / kb, "KB");
        }
        if (bytes < 1024L * 1024L * 1024L)
        {
            return FormatFloorOneDecimal(bytes / mb, "MB");
        }
        return FormatFloorOneDecimal(bytes / gb, "GB");
    }

    public static string? FormatLabel(string? rawExtension)
    {
        if (string.IsNullOrWhiteSpace(rawExtension))
        {
            return null;
        }
        var trimmed = rawExtension.Trim().TrimStart('.');
        return trimmed.Length == 0 ? null : trimmed.ToUpperInvariant();
    }

    public static string? ResolutionLabel(int? width, int? height) =>
        width is int w && height is int h && w > 0 && h > 0
            ? $"{w} × {h}"
            : null;

    public static string? FileSizeLabel(long bytes)
    {
        var formatted = FormatBytes(bytes);
        return string.IsNullOrEmpty(formatted) ? null : formatted;
    }

    public static string CountBadgeLabel(uint count) =>
        count > 99 ? "99+" : count.ToString(CultureInfo.InvariantCulture);

    public static IReadOnlyList<string> BuildImageInfoLabels(
        string? externalFolderLabel,
        string? fileFormat,
        int? pixelWidth,
        int? pixelHeight,
        long fileSizeBytes)
    {
        var labels = new List<string>(4);
        if (!string.IsNullOrWhiteSpace(externalFolderLabel))
        {
            labels.Add(externalFolderLabel.Trim());
        }
        labels.AddRange(BuildImageMetadataChips(fileFormat, pixelWidth, pixelHeight, fileSizeBytes));
        return labels;
    }

    /// <summary>
    /// Builds the centered <c>FlowRow</c> metadata chips (<c>[format, resolution, size]</c>)
    /// displayed below any optional <c>in_folder</c> pill row, matching Kotlin
    /// <c>ImageSidePreviewView.kt</c> and macOS <c>ImageInfoLabelsView</c>.
    /// </summary>
    public static IReadOnlyList<string> BuildImageMetadataChips(
        string? fileFormat,
        int? pixelWidth,
        int? pixelHeight,
        long fileSizeBytes)
    {
        var chips = new List<string>(3);
        if (FormatLabel(fileFormat) is { } fmt)
        {
            chips.Add(fmt);
        }
        if (ResolutionLabel(pixelWidth, pixelHeight) is { } res)
        {
            chips.Add(res);
        }
        if (FileSizeLabel(fileSizeBytes) is { } size)
        {
            chips.Add(size);
        }
        return chips;
    }

    private static readonly Regex SvgWidthRegex = new(
        @"\bwidth\s*=\s*[""']\s*([0-9]+(?:\.[0-9]+)?)(?:px)?\s*[""']",
        RegexOptions.IgnoreCase | RegexOptions.Compiled);

    private static readonly Regex SvgHeightRegex = new(
        @"\bheight\s*=\s*[""']\s*([0-9]+(?:\.[0-9]+)?)(?:px)?\s*[""']",
        RegexOptions.IgnoreCase | RegexOptions.Compiled);

    private static readonly Regex SvgViewBoxRegex = new(
        @"\bviewBox\s*=\s*[""']\s*[-+0-9.]+\s*[,\s]\s*[-+0-9.]+\s*[,\s]\s*([0-9]+(?:\.[0-9]+)?)\s*[,\s]\s*([0-9]+(?:\.[0-9]+)?)\s*[""']",
        RegexOptions.IgnoreCase | RegexOptions.Compiled);

    /// <summary>
    /// Lightweight <c>&lt;svg&gt;</c> root header parser for <c>width</c>/<c>height</c> or
    /// <c>viewBox</c> dimensions, matching macOS <c>ImageMetadataCache.parseSVGDimensions</c>.
    /// </summary>
    public static (int Width, int Height)? ParseSvgDimensions(string? headerText)
    {
        if (string.IsNullOrWhiteSpace(headerText))
        {
            return null;
        }

        var svgStart = headerText.IndexOf("<svg", StringComparison.OrdinalIgnoreCase);
        if (svgStart < 0)
        {
            return null;
        }
        var svgEnd = headerText.IndexOf('>', svgStart);
        if (svgEnd <= svgStart)
        {
            return null;
        }
        var tag = headerText[svgStart..(svgEnd + 1)];

        var widthMatch = SvgWidthRegex.Match(tag);
        var heightMatch = SvgHeightRegex.Match(tag);
        if (widthMatch.Success
            && heightMatch.Success
            && TryParsePositiveDimension(widthMatch.Groups[1].Value, out var w)
            && TryParsePositiveDimension(heightMatch.Groups[1].Value, out var h))
        {
            return (w, h);
        }

        var viewBoxMatch = SvgViewBoxRegex.Match(tag);
        if (viewBoxMatch.Success
            && TryParsePositiveDimension(viewBoxMatch.Groups[1].Value, out var vbW)
            && TryParsePositiveDimension(viewBoxMatch.Groups[2].Value, out var vbH))
        {
            return (vbW, vbH);
        }

        return null;

        static bool TryParsePositiveDimension(string raw, out int value)
        {
            value = 0;
            if (!double.TryParse(raw, NumberStyles.Float, CultureInfo.InvariantCulture, out var d)
                || !double.IsFinite(d)
                || d <= 0)
            {
                return false;
            }
            var rounded = Math.Round(d, MidpointRounding.AwayFromZero);
            if (rounded is < 1 or > int.MaxValue)
            {
                return false;
            }
            value = (int)rounded;
            return true;
        }
    }

    public static (int Width, int Height)? TryParseSvgDimensionsFromFile(string path)
    {
        if (string.IsNullOrWhiteSpace(path) || !File.Exists(path))
        {
            return null;
        }
        try
        {
            using var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            var buffer = new byte[Math.Min(4096, (int)Math.Min(fs.Length, 4096))];
            var read = fs.Read(buffer, 0, buffer.Length);
            if (read <= 0)
            {
                return null;
            }
            var header = Encoding.UTF8.GetString(buffer, 0, read);
            return ParseSvgDimensions(header);
        }
        catch
        {
            return null;
        }
    }

    /// <summary>
    /// Exact Kotlin <c>ImageInfoLabel.kt</c> + <c>AppUIFont.imageResolutionTextStyle</c> visual tokens.
    /// </summary>
    public const double ImageInfoLabelFontSize = 12.0;
    public const double ImageInfoLabelCornerRadius = 6.0;
    public const double ImageInfoLabelHorizontalPadding = 8.0;
    public const double ImageInfoLabelVerticalPadding = 4.0;
    public const uint ImageInfoLabelBackgroundArgb = 0x8000_0000u; // Black @ 0.50
    public const double ImageInfoLabelTextAlpha = 0.90;
    public const double ImageInfoLabelBottomMargin = 12.0; // AppUISize.small2X
    public const double ImageInfoLabelChipSpacing = 4.0;   // AppUISize.tiny3X
    public const int ImageInfoLabelCharacterSpacing = 42;  // ~0.5sp at 12sp

    /// <summary>
    /// Adapts text card font size within Kotlin <c>AppUIFont.previewAutoSize</c> (<c>15..16 sp</c>)
    /// when the Search Window is configured to a compact height.
    /// </summary>
    public static double ResolveTextCardFontSize(double cardContentHeight) =>
        cardContentHeight < 155.0 ? 15.0 : 16.0;
}

// MARK: - URL Scheme Stripping & 60% Middle Ellipsis (1:1 with Kotlin UrlUtils.kt)

public readonly record struct TextLayoutMetrics(
    int LineCount,
    bool HasVisualOverflow,
    int[] LineEndUtf16Offsets);

/// <summary>
/// 1:1 port of Kotlin <c>UrlUtils.kt</c>: strips the URL scheme (<c>://</c>) and binary-searches
/// single-line or multi-line middle ellipsis (<c>…</c>) at <c>0.6</c> so both host and trailing path stay readable.
/// </summary>
public sealed class UrlMiddleEllipsisFormatter
{
    public const string Ellipsis = "…";

    private readonly ConcurrentDictionary<string, string> _cache = new(StringComparer.Ordinal);
    private readonly int _maxEntries;

    public UrlMiddleEllipsisFormatter(int maxEntries = 512)
    {
        _maxEntries = Math.Max(16, maxEntries);
    }

    public static string RemoveUrlScheme(string url)
    {
        if (string.IsNullOrEmpty(url))
        {
            return string.Empty;
        }
        var idx = url.IndexOf("://", StringComparison.Ordinal);
        return idx < 0 ? url : url[(idx + 3)..];
    }

    public string Format(
        string url,
        int maxLines,
        double availableWidth,
        Func<string, int, double, TextLayoutMetrics> measure,
        string fontCacheKey = "default",
        double ellipsisPosition = 0.6,
        Func<string, double, bool>? fitsSingleLine = null)
    {
        var clampedLines = Math.Max(1, maxLines);
        var text = RemoveUrlScheme(url);
        if (string.IsNullOrEmpty(text) || availableWidth <= 1.0)
        {
            return text;
        }

        var widthBucket = (int)Math.Round(availableWidth * 2.0);
        var posBucket = (int)Math.Round(ellipsisPosition * 100.0);
        var key = $"{text}#{clampedLines}#{widthBucket}#{fontCacheKey}#{posBucket}";
        if (_cache.TryGetValue(key, out var cached))
        {
            return cached;
        }

        var result = ComputeMiddleEllipsis(
            text,
            clampedLines,
            availableWidth,
            measure,
            ellipsisPosition,
            fitsSingleLine);
        if (_cache.Count >= _maxEntries)
        {
            _cache.Clear();
        }
        _cache[key] = result;
        return result;
    }

    private static string ComputeMiddleEllipsis(
        string text,
        int maxLines,
        double availableWidth,
        Func<string, int, double, TextLayoutMetrics> measure,
        double ellipsisPosition,
        Func<string, double, bool>? fitsSingleLine)
    {
        if (maxLines == 1 && fitsSingleLine is not null)
        {
            if (fitsSingleLine(text, availableWidth))
            {
                return text;
            }
        }
        else
        {
            var full = measure(text, maxLines, availableWidth);
            if (!full.HasVisualOverflow && full.LineCount <= maxLines)
            {
                return text;
            }
        }

        var elements = SplitTextElements(text);
        if (elements.Length <= 2)
        {
            return text;
        }

        return maxLines == 1
            ? SingleLineEllipsis(elements, availableWidth, measure, ellipsisPosition, fitsSingleLine)
            : MultiLineEllipsis(text, elements, maxLines, availableWidth, measure, ellipsisPosition, fitsSingleLine);
    }

    private static string SingleLineEllipsis(
        string[] elements,
        double availableWidth,
        Func<string, int, double, TextLayoutMetrics> measure,
        double ellipsisPosition,
        Func<string, double, bool>? fitsSingleLine)
    {
        var left = 1;
        var right = elements.Length;
        var bestFit = Ellipsis;

        while (left <= right)
        {
            var totalLength = (left + right) / 2;
            var availableForText = totalLength - 1;
            if (availableForText <= 0)
            {
                left = totalLength + 1;
                continue;
            }

            var prefixLength = Math.Max(1, (int)(availableForText * ellipsisPosition));
            var suffixLength = Math.Max(0, availableForText - prefixLength);

            var candidate = ConcatPrefixEllipsisSuffix(elements, prefixLength, suffixLength);
            bool fits;
            if (fitsSingleLine is not null)
            {
                fits = fitsSingleLine(candidate, availableWidth);
            }
            else
            {
                var metrics = measure(candidate, 1, availableWidth);
                fits = !metrics.HasVisualOverflow && metrics.LineCount <= 1;
            }

            if (fits)
            {
                bestFit = candidate;
                left = totalLength + 1;
            }
            else
            {
                right = totalLength - 1;
            }
        }

        return bestFit;
    }

    private static string MultiLineEllipsis(
        string text,
        string[] elements,
        int maxLines,
        double availableWidth,
        Func<string, int, double, TextLayoutMetrics> measure,
        double ellipsisPosition,
        Func<string, double, bool>? fitsSingleLine)
    {
        var prior = measure(text, maxLines - 1, availableWidth);
        if (prior.LineEndUtf16Offsets.Length == 0 || prior.LineEndUtf16Offsets[^1] <= 0)
        {
            return SingleLineEllipsis(elements, availableWidth, measure, ellipsisPosition, fitsSingleLine);
        }

        var safeSplit = Math.Min(prior.LineEndUtf16Offsets[^1], text.Length);
        // Never split inside a UTF-16 surrogate pair.
        if (safeSplit > 0 && safeSplit < text.Length && char.IsLowSurrogate(text[safeSplit]))
        {
            safeSplit--;
        }

        var preservedText = text[..safeSplit];
        var remainingText = text[safeSplit..].Trim();
        if (string.IsNullOrEmpty(remainingText))
        {
            return text;
        }

        var remainingElements = SplitTextElements(remainingText);
        var left = 1;
        var right = remainingElements.Length + 1;
        var bestFit = preservedText + Ellipsis;

        while (left <= right)
        {
            var totalLastLineLength = (left + right) / 2;
            var availableForText = totalLastLineLength - 1;
            if (availableForText <= 0)
            {
                left = totalLastLineLength + 1;
                continue;
            }

            var prefixLen = Math.Max(1, (int)(availableForText * ellipsisPosition));
            var suffixLen = Math.Max(0, availableForText - prefixLen);

            var prefixPart = string.Concat(remainingElements.Take(Math.Min(prefixLen, remainingElements.Length)));
            var suffixPart = suffixLen > 0
                ? string.Concat(elements.Skip(Math.Max(0, elements.Length - Math.Min(suffixLen, elements.Length))))
                : string.Empty;
            var candidate = preservedText + prefixPart + Ellipsis + suffixPart;

            var metrics = measure(candidate, maxLines, availableWidth);
            if (!metrics.HasVisualOverflow && metrics.LineCount <= maxLines)
            {
                bestFit = candidate;
                left = totalLastLineLength + 1;
            }
            else
            {
                right = totalLastLineLength - 1;
            }
        }

        return bestFit;
    }

    private static string ConcatPrefixEllipsisSuffix(string[] elements, int prefixLength, int suffixLength)
    {
        var clampedPrefix = Math.Min(prefixLength, elements.Length);
        var prefix = string.Concat(elements.Take(clampedPrefix));
        if (suffixLength <= 0 || clampedPrefix + suffixLength > elements.Length)
        {
            return prefix + Ellipsis;
        }
        var suffix = string.Concat(elements.Skip(elements.Length - suffixLength));
        return prefix + Ellipsis + suffix;
    }

    private static string[] SplitTextElements(string text)
    {
        var list = new List<string>(text.Length);
        var enumerator = StringInfo.GetTextElementEnumerator(text);
        while (enumerator.MoveNext())
        {
            list.Add(enumerator.GetTextElement());
        }
        return list.ToArray();
    }
}

// MARK: - Off-Main File Metadata Cache & FileBottomSolid Resolver (1:1 with FileBottomSolid.kt)

public readonly record struct FileCardMetadata(bool IsDirectory, long? FileSizeBytes);

/// <summary>
/// Off-UI-thread <see cref="FileInfo"/> / <see cref="Directory"/> stat cache keyed by
/// <c>(cardId, path)</c> so overwritten or replaced files re-copied as new history cards never reuse
/// stale metadata.
/// </summary>
public sealed class FileCardMetadataCache
{
    public static readonly FileCardMetadataCache Shared = new();

    private readonly ConcurrentDictionary<string, FileCardMetadata> _cache = new(StringComparer.Ordinal);
    private readonly ConcurrentDictionary<string, Task<FileCardMetadata?>> _inFlight = new(StringComparer.Ordinal);
    private readonly int _maxEntries;

    public FileCardMetadataCache(int maxEntries = 512)
    {
        _maxEntries = Math.Max(16, maxEntries);
    }

    public static string CacheKey(long cardId, string path) => $"{cardId}#{path}";

    public FileCardMetadata? GetCached(long cardId, string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return null;
        }
        return _cache.TryGetValue(CacheKey(cardId, path), out var metadata) ? metadata : null;
    }

    public Task<FileCardMetadata?> LoadAsync(long cardId, string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return Task.FromResult<FileCardMetadata?>(null);
        }

        var key = CacheKey(cardId, path);
        if (_cache.TryGetValue(key, out var cached))
        {
            return Task.FromResult<FileCardMetadata?>(cached);
        }

        return _inFlight.GetOrAdd(key, _ => LoadInternalAsync(key, path));
    }

    private async Task<FileCardMetadata?> LoadInternalAsync(string key, string path)
    {
        try
        {
            var metadata = await Task.Run(() => ReadMetadata(path)).ConfigureAwait(false);
            if (metadata is FileCardMetadata resolved)
            {
                if (_cache.Count >= _maxEntries)
                {
                    _cache.Clear();
                }
                _cache[key] = resolved;
            }
            return metadata;
        }
        finally
        {
            _inFlight.TryRemove(key, out _);
        }
    }

    public static FileCardMetadata? ReadMetadata(string path)
    {
        try
        {
            if (Directory.Exists(path))
            {
                return new FileCardMetadata(IsDirectory: true, FileSizeBytes: null);
            }
            if (File.Exists(path))
            {
                var info = new FileInfo(path);
                return new FileCardMetadata(IsDirectory: false, FileSizeBytes: info.Length);
            }
        }
        catch
        {
            // Ignore unreadable or inaccessible external paths.
        }
        return null;
    }
}

/// <summary>
/// Exact 1:1 port of Kotlin <c>FileBottomSolid.kt</c> (<c>getFileDisplayInfo</c>) and
/// <c>FilesSidePreviewView.kt</c> (<c>FilesPreviewBottomBar</c>).
/// </summary>
public readonly record struct FileCardDisplayInfo(string? Title, string Subtitle)
{
    public static FileCardDisplayInfo Resolve(
        int fileCount,
        string? primaryFileName,
        string? primaryFilePath,
        string? preview,
        string? externalFolderName,
        long fallbackSizeBytes,
        FileCardMetadata? metadata,
        string folderLabel,
        Func<string, string> inFolderFormatter)
    {
        string? title;
        string baseSubtitle;

        if (fileCount > 1)
        {
            title = null;
            var trimmedPreview = (preview ?? string.Empty).Trim();
            baseSubtitle = trimmedPreview.Length == 0 ? (primaryFileName ?? string.Empty) : trimmedPreview;
        }
        else
        {
            if (!string.IsNullOrWhiteSpace(primaryFileName))
            {
                title = primaryFileName;
            }
            else if (!string.IsNullOrWhiteSpace(primaryFilePath))
            {
                title = Path.GetFileName(primaryFilePath.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar));
                if (string.IsNullOrWhiteSpace(title))
                {
                    title = primaryFilePath;
                }
            }
            else
            {
                var trimmed = (preview ?? string.Empty).Trim();
                title = trimmed.Length == 0 ? null : trimmed;
            }

            if (metadata?.IsDirectory == true)
            {
                baseSubtitle = folderLabel;
            }
            else
            {
                var effectiveBytes = metadata?.FileSizeBytes ?? fallbackSizeBytes;
                baseSubtitle = ImageCardDisplayHelper.FormatBytes(effectiveBytes);
            }
        }

        var parts = new List<string>(2);
        if (!string.IsNullOrWhiteSpace(externalFolderName))
        {
            parts.Add(inFolderFormatter(externalFolderName));
        }
        if (!string.IsNullOrWhiteSpace(baseSubtitle))
        {
            parts.Add(baseSubtitle);
        }

        return new FileCardDisplayInfo(title, string.Join(" · ", parts));
    }
}

// MARK: - Rich Text Preview Truncation & Sync Progress Bridge

public static class RichTextPreviewHelper
{
    public const int PreviewMaxLines = 20;
    public const int PreviewMaxChars = 1600;
    public const int MaxRtfInputBytes = 2 * 1024 * 1024;

    /// <summary>
    /// Computes a stable 64-bit hex digest of rich preview markup so equal-length edits (e.g.
    /// <c>&lt;b&gt;Hello&lt;/b&gt;</c> -&gt; <c>&lt;i&gt;Hello&lt;/i&gt;</c>) invalidate both
    /// <c>BodyContentSignature</c> and <c>RichTextPreviewCache</c>.
    /// </summary>
    public static string ComputeContentDigest(string? html, string? rtf)
    {
        if (string.IsNullOrEmpty(html) && string.IsNullOrEmpty(rtf))
        {
            return "0";
        }
        var payload = $"{html ?? string.Empty}\0{rtf ?? string.Empty}";
        var hash = SHA256.HashData(Encoding.UTF8.GetBytes(payload));
        return Convert.ToHexString(hash.AsSpan(0, 8));
    }

    public static string ComputePreviewCacheKey(long cardId, long sizeBytes, string? html, string? rtf) =>
        $"{cardId}-{sizeBytes}-{ComputeContentDigest(html, rtf)}";

    public static RichTextDocument TruncateForPreview(
        RichTextDocument? document,
        int maxLines = PreviewMaxLines,
        int maxChars = PreviewMaxChars)
    {
        var normalized = RichTextDocumentHelpers.Normalize(document);
        var paragraphs = new List<RichTextParagraph>(Math.Min(normalized.Paragraphs.Length, maxLines));
        var remainingChars = Math.Max(0, maxChars);

        foreach (var paragraph in normalized.Paragraphs)
        {
            if (paragraphs.Count >= maxLines || remainingChars <= 0)
            {
                break;
            }

            var runs = new List<RichTextRun>(paragraph.Runs.Length);
            foreach (var run in paragraph.Runs)
            {
                if (remainingChars <= 0)
                {
                    break;
                }
                if (string.IsNullOrEmpty(run.Text))
                {
                    continue;
                }
                if (run.Text.Length <= remainingChars)
                {
                    runs.Add(run);
                    remainingChars -= run.Text.Length;
                }
                else
                {
                    var cut = remainingChars;
                    if (cut > 0 && cut < run.Text.Length && char.IsLowSurrogate(run.Text[cut]))
                    {
                        cut--;
                    }
                    if (cut > 0)
                    {
                        runs.Add(run with { Text = run.Text[..cut] });
                    }
                    remainingChars = 0;
                    break;
                }
            }

            paragraphs.Add(new RichTextParagraph(runs.ToArray()));
            if (remainingChars > 0)
            {
                remainingChars = Math.Max(0, remainingChars - 1);
            }
        }

        return paragraphs.Count == 0
            ? RichTextDocumentHelpers.EmptyDocument()
            : new RichTextDocument(paragraphs.ToArray());
    }

    public static string ToPlainText(RichTextDocument? document)
    {
        if (document is null || document.Paragraphs.Length == 0)
        {
            return string.Empty;
        }
        var sb = new System.Text.StringBuilder();
        for (var i = 0; i < document.Paragraphs.Length; i++)
        {
            if (i > 0)
            {
                sb.Append('\n');
            }
            foreach (var run in document.Paragraphs[i].Runs)
            {
                sb.Append(run.Text);
            }
        }
        return sb.ToString();
    }

    public static RichTextDocument? ParseHtmlPreview(string? html)
    {
        if (string.IsNullOrWhiteSpace(html))
        {
            return null;
        }
        try
        {
            var doc = CrosspasteFfiMethods.ParseHtmlToRichText(html);
            var truncated = TruncateForPreview(doc);
            var plain = ToPlainText(truncated);
            return string.IsNullOrWhiteSpace(plain) ? null : truncated;
        }
        catch
        {
            return null;
        }
    }

    public static RichTextDocument? ParseRtfPreview(string? rtf)
    {
        if (string.IsNullOrWhiteSpace(rtf) || rtf.Length > MaxRtfInputBytes)
        {
            return null;
        }
        try
        {
            var doc = RichTextRtfCodec.FromRtf(
                rtf,
                stripTrailingRichEditPar: true,
                maxParagraphs: PreviewMaxLines,
                maxChars: PreviewMaxChars);
            var truncated = TruncateForPreview(doc);
            var plain = ToPlainText(truncated);
            return string.IsNullOrWhiteSpace(plain) ? null : truncated;
        }
        catch
        {
            return null;
        }
    }
}

/// <summary>
/// Thread-safe latest-value coalescing bridge for <see cref="SyncProgressListener"/>, matching
/// macOS <c>SyncProgressListenerBridge</c> and Kotlin <c>PasteSyncProgressManager</c>.
/// </summary>
public sealed class SyncProgressListenerBridge : SyncProgressListener
{
    public const uint ProgressFillArgb = 0xFFC3_FF93u;

    private readonly object _gate = new();
    private readonly IUiDispatcher _dispatcher;
    private readonly Action<SyncProgressSnapshot> _onDeliver;

    private SyncProgressSnapshot? _pending;
    private bool _drainScheduled;
    private bool _isActive = true;

    public SyncProgressListenerBridge(IUiDispatcher dispatcher, Action<SyncProgressSnapshot> onDeliver)
    {
        _dispatcher = dispatcher;
        _onDeliver = onDeliver;
    }

    public void Invalidate()
    {
        lock (_gate)
        {
            _isActive = false;
            _pending = null;
        }
    }

    public void OnSnapshot(SyncProgressSnapshot snapshot)
    {
        bool shouldSchedule;
        lock (_gate)
        {
            if (!_isActive)
            {
                return;
            }
            _pending = snapshot;
            if (_drainScheduled)
            {
                return;
            }
            _drainScheduled = true;
            shouldSchedule = true;
        }

        if (!shouldSchedule)
        {
            return;
        }

        if (!_dispatcher.TryEnqueue(DrainOnUiThread))
        {
            lock (_gate)
            {
                _drainScheduled = false;
            }
        }
    }

    private void DrainOnUiThread()
    {
        while (true)
        {
            SyncProgressSnapshot? next;
            lock (_gate)
            {
                if (!_isActive)
                {
                    _pending = null;
                    _drainScheduled = false;
                    return;
                }
                if (_pending is not null)
                {
                    next = _pending;
                    _pending = null;
                }
                else
                {
                    _drainScheduled = false;
                    return;
                }
            }

            _onDeliver(next);
        }
    }

    public static double? ComputeProgressFraction(PasteSyncProgressItem? item)
    {
        if (item is null || !float.IsFinite(item.Progress))
        {
            return null;
        }
        return Math.Clamp(item.Progress, 0.0, 1.0);
    }
}
