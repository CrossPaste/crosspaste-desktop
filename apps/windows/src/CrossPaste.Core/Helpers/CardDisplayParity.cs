using System.Collections.Concurrent;
using System.Globalization;
using System.Text;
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
    public static double RelativeLuminance(uint argb) =>
        CrosspasteFfiMethods.ColorRelativeLuminance(argb);

    /// <summary>
    /// Exact port of Kotlin <c>ColorAccessibility.isDarkColor(color)</c>: <c>luminance &lt; 0.5</c>.
    /// </summary>
    public static bool IsDarkColor(uint argb) =>
        CrosspasteFfiMethods.ColorIsDark(argb);

    /// <summary>
    /// WCAG 2.0 contrast ratio between two opaque ARGB colors.
    /// </summary>
    public static double ContrastRatio(uint argb1, uint argb2) =>
        CrosspasteFfiMethods.ColorContrastRatio(argb1, argb2);

    /// <summary>
    /// Exact 1:1 port of Kotlin <c>ColorAccessibility.getBestTextColor()</c>.
    /// </summary>
    public static uint BestTextColorArgb(uint backgroundArgb) =>
        CrosspasteFfiMethods.ColorBestTextArgb(backgroundArgb);

    /// <summary>
    /// Exact 1:1 port of Kotlin <c>RichTextSidePreviewView.kt</c> lines 52-66:
    /// composites translucent extracted background over <c>palette.Scheme.Background</c> and selects
    /// <c>OnBackground</c> when dark-polarity matches the active theme, or <c>Background</c> when inverted.
    /// </summary>
    public static (uint BackgroundArgb, uint TextArgb) ResolveRichTextColors(
        int? richBackgroundArgb,
        ThemePalette palette)
    {
        var resolved = CrosspasteFfiMethods.ResolveRichTextColors(
            richBackgroundArgb,
            palette.Scheme.Background,
            palette.Scheme.OnBackground,
            palette.IsDark);
        return (resolved.BackgroundArgb, resolved.TextArgb);
    }

    /// <summary>
    /// Composites translucent swatch colors over <paramref name="backdropArgb"/> before computing
    /// WCAG contrast text color for Color paste cards.
    /// </summary>
    public static uint ResolveColorCardTextArgb(int colorArgb, uint backdropArgb) =>
        CrosspasteFfiMethods.ResolveColorCardTextArgb(colorArgb, backdropArgb);

    /// <summary>
    /// Text foreground and optional opaque pill backdrop for a hex label rendered over a
    /// checkerboard swatch preview.
    /// </summary>
    public readonly record struct CheckerboardTextStyle(
        uint TextArgb,
        uint? BadgeBackgroundArgb);

    /// <summary>
    /// Evaluates WCAG contrast independently against both the composited light and dark
    /// checkerboard tiles over <paramref name="surfaceArgb"/>.
    /// </summary>
    public static CheckerboardTextStyle ResolveCheckerboardTextStyle(int colorArgb, uint surfaceArgb)
    {
        var style = CrosspasteFfiMethods.ResolveCheckerboardTextStyle(colorArgb, surfaceArgb);
        return new CheckerboardTextStyle(style.TextArgb, style.BadgeBackgroundArgb);
    }

    /// <summary>
    /// Preserves Kotlin's exact <c>0x8A8A8A8A</c> character-count ink on standard light/dark cards
    /// while boosting legibility on mid-gray extracted HTML backgrounds (~0.18..0.45 luminance).
    /// </summary>
    public static uint ResolveBottomGradientTextArgb(uint backgroundArgb) =>
        CrosspasteFfiMethods.ResolveBottomGradientTextArgb(backgroundArgb);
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
        var m = CrosspasteFfiMethods.ComputePasteDetailLayoutMetrics(hostWidth, hostHeight);
        return new PasteDetailLayoutMetrics(
            m.Width,
            m.MaxHeight,
            m.ImagePreviewMaxWidth,
            m.ImagePreviewMaxHeight,
            m.ColorSwatchHeight);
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

    /// <summary>
    /// Unified static card decode cap (2048 px) exported from <c>crosspaste-ui-core</c>.
    /// </summary>
    public static int CardDecodeMaxCapPx { get; } =
        (int)CrosspasteFfiMethods.SmartImageCardDecodeMaxCap();

    /// <summary>
    /// Minimum target edge (64 px) used when clamping long-screenshot top-slice targets.
    /// </summary>
    public static int MinTopSliceTargetPx { get; } =
        (int)CrosspasteFfiMethods.SmartImageMinTopSliceTargetPx();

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

    internal UiSmartImageStrategyConfig ToFfiConfig() =>
        new(LongScreenshotRatioThreshold, LongScreenshotMinHeight, CropTolerance);

    public SmartImageDisplayResult Compute(double srcWidth, double srcHeight, double dstWidth, double dstHeight)
    {
        var result = CrosspasteFfiMethods.SmartImageCompute(ToFfiConfig(), srcWidth, srcHeight, dstWidth, dstHeight);
        var scale = result.ContentScale switch
        {
            UiSmartImageContentScale.FillWidth => SmartImageContentScale.FillWidth,
            UiSmartImageContentScale.Crop => SmartImageContentScale.Crop,
            _ => SmartImageContentScale.Fit,
        };
        var alignment = result.Alignment == UiSmartImageAlignment.TopCenter
            ? SmartImageAlignment.TopCenter
            : SmartImageAlignment.Center;
        return new SmartImageDisplayResult(scale, alignment);
    }

    public bool IsLongScreenshot(double srcWidth, double srcHeight) =>
        CrosspasteFfiMethods.SmartImageIsLongScreenshot(ToFfiConfig(), srcWidth, srcHeight);

    public (double Width, double Height) ComputeRequestSize(
        double srcWidth,
        double srcHeight,
        double dstWidth,
        double dstHeight)
    {
        var size = CrosspasteFfiMethods.SmartImageComputeRequestSize(
            ToFfiConfig(),
            srcWidth,
            srcHeight,
            dstWidth,
            dstHeight);
        return (size.Width, size.Height);
    }

    public int ComputeDecodeMaxPixelSize(
        double? srcWidth,
        double? srcHeight,
        double targetWidthPx,
        double targetHeightPx,
        int? maxCap = null) =>
        (int)CrosspasteFfiMethods.SmartImageComputeDecodeMaxPixelSize(
            ToFfiConfig(),
            srcWidth,
            srcHeight,
            targetWidthPx,
            targetHeightPx,
            (uint)Math.Max(1, maxCap ?? CardDecodeMaxCapPx),
            unknownSourceScale: 1.0,
            unknownSourceMinPx: 1.0);
}

// MARK: - Image & Video Display Helpers (1:1 with Kotlin FileUtils & ImageSidePreviewView)

public readonly record struct DecodedTransformSizes(
    uint TransformScaledWidth,
    uint TransformScaledHeight,
    int OutputOrientedWidth,
    int OutputOrientedHeight,
    bool NeedsScaling);

public readonly record struct LongScreenshotTopSlicePlan(
    uint ScaledWidth,
    uint ScaledHeight,
    bool NeedsScaling,
    uint BoundsX,
    uint BoundsY,
    uint SliceWidth,
    uint SliceHeight);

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

    public static bool IsVideoFile(string? path) =>
        !string.IsNullOrWhiteSpace(path) && CrosspasteFfiMethods.IsVideoFilePath(path);

    public static bool IsSvgFile(string? path) =>
        !string.IsNullOrWhiteSpace(path) && CrosspasteFfiMethods.IsSvgFilePath(path);

    /// <summary>
    /// Clamps an animated image frame delay in milliseconds, matching Kotlin/macOS's 20 ms floor
    /// and 100 ms default when metadata reports 0 or missing delay.
    /// </summary>
    public static int ClampAnimationFrameDelayMs(int rawDelayMs) =>
        CrosspasteFfiMethods.ClampAnimationFrameDelayMs(rawDelayMs);

    /// <summary>
    /// Builds a bounded frame-sampling plan covering the entire animation timeline.
    /// </summary>
    public static AnimatedFrameSamplingPlan BuildAnimatedFrameSamplingPlan(
        IReadOnlyList<int> frameDelaysMs,
        int maxKeptFrames)
    {
        if (frameDelaysMs.Count == 0 || maxKeptFrames <= 0)
        {
            return new AnimatedFrameSamplingPlan(Array.Empty<int>(), Array.Empty<int>());
        }
        var array = frameDelaysMs as int[] ?? frameDelaysMs.ToArray();
        var plan = CrosspasteFfiMethods.BuildAnimatedFrameSamplingPlan(array, (uint)maxKeptFrames);
        return new AnimatedFrameSamplingPlan(plan.KeptFrameIndices, plan.MergedFrameDelaysMs);
    }

    /// <summary>
    /// Computes pre-rotation <c>BitmapTransform.ScaledWidth/ScaledHeight</c> and post-rotation
    /// oriented output dimensions for WinRT <c>BitmapDecoder</c>.
    /// </summary>
    public static DecodedTransformSizes ComputeExifTransformSizes(
        int rawWidth,
        int rawHeight,
        int orientedWidth,
        int orientedHeight,
        int maxPixelSize)
    {
        var r = CrosspasteFfiMethods.ComputeExifTransformSizes(
            rawWidth,
            rawHeight,
            orientedWidth,
            orientedHeight,
            maxPixelSize);
        return new DecodedTransformSizes(
            r.TransformScaledWidth,
            r.TransformScaledHeight,
            r.OutputOrientedWidth,
            r.OutputOrientedHeight,
            r.NeedsScaling);
    }

    /// <summary>
    /// Maximum WIC <c>BitmapTransform.ScaledHeight</c> supported when slicing tall screenshots.
    /// </summary>
    public const uint MaxWicScaledHeight = 65535u;

    /// <summary>
    /// Computes a WIC <c>BitmapTransform</c> scale + top-slice crop plan for tall
    /// <see cref="SmartImageContentScale.FillWidth"/> long screenshots so card previews decode
    /// only the visible top band at crisp display width instead of allocating a multi-megapixel
    /// full-height texture or blurring down to a tiny width under a max-dimension cap.
    /// Returns <c>null</c> for non-long-screenshots, detail views (<paramref name="targetWidthPx"/> &lt;= 0),
    /// or EXIF-rotated images where pre-rotation bounds would not match oriented top coordinates.
    /// </summary>
    public static LongScreenshotTopSlicePlan? TryComputeLongScreenshotTopSlicePlan(
        int rawWidth,
        int rawHeight,
        int orientedWidth,
        int orientedHeight,
        bool isNormalExifOrientation,
        int targetWidthPx,
        int targetHeightPx,
        int? maxDimCapPx = null,
        SmartImageDisplayStrategy? strategy = null,
        uint maxScaledHeight = MaxWicScaledHeight)
    {
        var resolvedCap = maxDimCapPx ?? SmartImageDisplayStrategy.CardDecodeMaxCapPx;
        if (rawWidth <= 0
            || rawHeight <= 0
            || orientedWidth <= 0
            || orientedHeight <= 0
            || targetWidthPx <= 0
            || targetHeightPx <= 0
            || resolvedCap <= 0
            || maxScaledHeight == 0)
        {
            return null;
        }

        var strat = strategy ?? SmartImageDisplayStrategy.Default;
        var plan = CrosspasteFfiMethods.SmartImageComputeLongScreenshotTopSlicePlan(
            strat.ToFfiConfig(),
            (uint)rawWidth,
            (uint)rawHeight,
            (uint)orientedWidth,
            (uint)orientedHeight,
            isNormalExifOrientation,
            (uint)targetWidthPx,
            (uint)targetHeightPx,
            (uint)resolvedCap,
            maxScaledHeight);
        if (plan is null)
        {
            return null;
        }

        return new LongScreenshotTopSlicePlan(
            ScaledWidth: plan.ScaledWidth,
            ScaledHeight: plan.ScaledHeight,
            NeedsScaling: plan.NeedsScaling,
            BoundsX: plan.BoundsX,
            BoundsY: plan.BoundsY,
            SliceWidth: plan.SliceWidth,
            SliceHeight: plan.SliceHeight);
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
    /// Exact 1:1 port of Kotlin <c>FileUtils.formatBytes(bytes)</c>.
    /// </summary>
    public static string FormatBytes(long bytes) =>
        CrosspasteFfiMethods.FormatCardBytes(bytes);

    public static string? FormatLabel(string? rawExtension) =>
        CrosspasteFfiMethods.ImageFormatLabel(rawExtension);

    public static string? ResolutionLabel(int? width, int? height) =>
        CrosspasteFfiMethods.ImageResolutionLabel(width, height);

    public static string? FileSizeLabel(long bytes) =>
        CrosspasteFfiMethods.ImageFileSizeLabel(bytes);

    public static string CountBadgeLabel(uint count) =>
        CrosspasteFfiMethods.CountBadgeLabel(count);

    public static IReadOnlyList<string> BuildImageInfoLabels(
        string? externalFolderLabel,
        string? fileFormat,
        int? pixelWidth,
        int? pixelHeight,
        long fileSizeBytes) =>
        CrosspasteFfiMethods.BuildImageInfoLabels(
            externalFolderLabel,
            fileFormat,
            pixelWidth,
            pixelHeight,
            fileSizeBytes);

    /// <summary>
    /// Builds the centered <c>FlowRow</c> metadata chips (<c>[format, resolution, size]</c>)
    /// displayed below any optional <c>in_folder</c> pill row.
    /// </summary>
    public static IReadOnlyList<string> BuildImageMetadataChips(
        string? fileFormat,
        int? pixelWidth,
        int? pixelHeight,
        long fileSizeBytes) =>
        CrosspasteFfiMethods.BuildImageMetadataChips(
            fileFormat,
            pixelWidth,
            pixelHeight,
            fileSizeBytes);

    /// <summary>
    /// Lightweight <c>&lt;svg&gt;</c> root header parser for <c>width</c>/<c>height</c> or
    /// <c>viewBox</c> dimensions, backed by <c>crosspaste-ui-core</c>.
    /// </summary>
    public static (int Width, int Height)? ParseSvgDimensions(string? headerText)
    {
        if (string.IsNullOrWhiteSpace(headerText))
        {
            return null;
        }
        if (CrosspasteFfiMethods.ParseSvgDimensions(headerText) is { } dims)
        {
            return (dims.Width, dims.Height);
        }
        return null;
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
        CrosspasteFfiMethods.ResolveTextCardFontSize(cardContentHeight);
}

// MARK: - Shared Display & Preview Text Bounds (crosspaste-ui-core single source of truth)

public static class DisplayTextBounds
{
    public const int CardRichTextMaxLines = 12;
    public const int CardRichTextMaxChars = 600;
    public const int DetailTextPreviewMaxChars = 200_000;
    public const int DisplayLabelMaxChars = 512;
    public const int DetailUrlLabelMaxChars = 2_048;
    public const int UrlEllipsisMaxInputChars = 2_048;

    public static UiTextPreviewLimits GetLimits() =>
        CrosspasteFfiMethods.UiTextPreviewLimits();

    /// <summary>
    /// Bounds and sanitizes <paramref name="text"/> locally in <c>O(maxChars)</c> without
    /// marshalling multi-megabyte strings across UniFFI, matching
    /// <c>crosspaste_ui_core::sanitize_bounded_display_text</c> 1:1 on Unicode scalar boundaries.
    /// </summary>
    public static UiBoundedDisplayText SanitizeBounded(string? text, int maxChars)
    {
        if (string.IsNullOrEmpty(text))
        {
            return new UiBoundedDisplayText(string.Empty, WasTruncated: false);
        }
        return SanitizeBoundedSpan(text.AsSpan(), originalText: text, maxChars);
    }

    public static string BoundedLabel(string? text) =>
        SanitizeBounded(text, DisplayLabelMaxChars).Text;

    public static UiBoundedDisplayText BoundedDetailUrl(string? url) =>
        SanitizeBounded(url, DetailUrlLabelMaxChars);

    public static UiBoundedDisplayText BoundedDetailText(string? text) =>
        SanitizeBounded(text, DetailTextPreviewMaxChars);

    /// <summary>
    /// Pre-clamps an arbitrarily long URL locally in <c>O(maxChars)</c> while preserving head and
    /// tail segments, matching <c>crosspaste_ui_core::clamp_url_input_for_ellipsis</c> 1:1.
    /// </summary>
    public static string ClampUrlInputForEllipsis(string? url, int maxChars = UrlEllipsisMaxInputChars) =>
        string.IsNullOrEmpty(url)
            ? string.Empty
            : ClampUrlSpanForEllipsis(url.AsSpan(), originalText: url, maxChars);

    /// <summary>
    /// Strips any leading <c>&lt;scheme&gt;://</c> and pre-clamps the remaining slice locally
    /// without marshalling oversized URLs or data URIs across UniFFI.
    /// </summary>
    public static string StripUrlSchemeAndClampForEllipsis(string? url, int maxChars = UrlEllipsisMaxInputChars)
    {
        if (string.IsNullOrEmpty(url))
        {
            return string.Empty;
        }
        var span = url.AsSpan();
        var schemeIdx = span.IndexOf("://".AsSpan(), StringComparison.Ordinal);
        if (schemeIdx >= 0)
        {
            return ClampUrlSpanForEllipsis(span[(schemeIdx + 3)..], originalText: null, maxChars);
        }
        return ClampUrlSpanForEllipsis(span, originalText: url, maxChars);
    }

    private static UiBoundedDisplayText SanitizeBoundedSpan(
        ReadOnlySpan<char> span,
        string? originalText,
        int maxChars)
    {
        if (span.IsEmpty)
        {
            return new UiBoundedDisplayText(string.Empty, WasTruncated: false);
        }
        if (maxChars <= 0)
        {
            return new UiBoundedDisplayText(string.Empty, WasTruncated: true);
        }

        var hasNul = false;
        var count = 0;
        var i = 0;
        var cutoff = -1;
        while (i < span.Length)
        {
            if (count == maxChars)
            {
                cutoff = i;
                break;
            }
            var c = span[i];
            if (c == '\0')
            {
                hasNul = true;
            }
            i += StepForwardScalar(span, i);
            count++;
        }

        if (cutoff >= 0)
        {
            var prefix = span[..cutoff];
            var sanitized = hasNul ? ReplaceNul(prefix) : prefix.ToString();
            return new UiBoundedDisplayText(string.Concat(sanitized, "…"), WasTruncated: true);
        }
        if (hasNul)
        {
            return new UiBoundedDisplayText(ReplaceNul(span), WasTruncated: false);
        }
        return new UiBoundedDisplayText(originalText ?? span.ToString(), WasTruncated: false);
    }

    private static string ClampUrlSpanForEllipsis(
        ReadOnlySpan<char> span,
        string? originalText,
        int maxChars)
    {
        if (maxChars <= 0 || span.IsEmpty)
        {
            return string.Empty;
        }
        if (maxChars <= 3)
        {
            return SanitizeBoundedSpan(span, originalText, maxChars).Text;
        }

        var count = 0;
        var i = 0;
        var exceedsLimit = false;
        var hasNulInPrefix = false;
        while (i < span.Length)
        {
            if (count == maxChars)
            {
                exceedsLimit = true;
                break;
            }
            if (span[i] == '\0')
            {
                hasNulInPrefix = true;
            }
            i += StepForwardScalar(span, i);
            count++;
        }

        if (!exceedsLimit)
        {
            return hasNulInPrefix ? ReplaceNul(span) : (originalText ?? span.ToString());
        }

        var available = maxChars - 1; // 1 scalar for '…'
        var rawHead = (int)Math.Round(available * 0.6, MidpointRounding.AwayFromZero);
        var headLen = Math.Clamp(rawHead, 1, Math.Max(1, available - 1));
        var tailLen = available - headLen;

        var headEnd = 0;
        for (var h = 0; h < headLen && headEnd < span.Length; h++)
        {
            headEnd += StepForwardScalar(span, headEnd);
        }

        var tailStart = span.Length;
        for (var t = 0; t < tailLen && tailStart > 0; t++)
        {
            tailStart -= StepBackwardScalar(span, tailStart);
        }

        var headSpan = span[..headEnd];
        var tailSpan = tailLen > 0 ? span[tailStart..] : ReadOnlySpan<char>.Empty;
        var headStr = headSpan.IndexOf('\0') >= 0 ? ReplaceNul(headSpan) : headSpan.ToString();
        var tailStr = tailSpan.IsEmpty
            ? string.Empty
            : (tailSpan.IndexOf('\0') >= 0 ? ReplaceNul(tailSpan) : tailSpan.ToString());
        return string.Concat(headStr, "…", tailStr);
    }

    private static int StepForwardScalar(ReadOnlySpan<char> span, int index) =>
        char.IsHighSurrogate(span[index]) && index + 1 < span.Length && char.IsLowSurrogate(span[index + 1])
            ? 2
            : 1;

    private static int StepBackwardScalar(ReadOnlySpan<char> span, int endIndex) =>
        endIndex >= 2 && char.IsLowSurrogate(span[endIndex - 1]) && char.IsHighSurrogate(span[endIndex - 2])
            ? 2
            : 1;

    private static string ReplaceNul(ReadOnlySpan<char> span)
    {
        var chars = new char[span.Length];
        for (var i = 0; i < span.Length; i++)
        {
            chars[i] = span[i] == '\0' ? '\uFFFD' : span[i];
        }
        return new string(chars);
    }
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

    public static string RemoveUrlScheme(string url) =>
        string.IsNullOrEmpty(url) ? string.Empty : CrosspasteFfiMethods.RemoveUrlScheme(url);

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
        var text = DisplayTextBounds.StripUrlSchemeAndClampForEllipsis(url);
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
        var inFolderLabel = !string.IsNullOrWhiteSpace(externalFolderName)
            ? inFolderFormatter(externalFolderName)
            : null;
        var resolved = CrosspasteFfiMethods.ResolveFileCardDisplayInfo(
            fileCount: (uint)Math.Max(0, fileCount),
            primaryFileName: primaryFileName,
            primaryFilePath: primaryFilePath,
            preview: preview ?? string.Empty,
            inFolderLabel: inFolderLabel,
            fallbackSizeBytes: fallbackSizeBytes,
            isDirectory: metadata?.IsDirectory,
            metadataFileSizeBytes: metadata?.FileSizeBytes,
            folderLabel: folderLabel);
        return new FileCardDisplayInfo(resolved.Title, resolved.Subtitle);
    }
}

// MARK: - Rich Text Preview Truncation & Sync Progress Bridge

public static class RichTextPreviewHelper
{
    public const int PreviewMaxLines = DisplayTextBounds.CardRichTextMaxLines;
    public const int PreviewMaxChars = DisplayTextBounds.CardRichTextMaxChars;
    public const int MaxRtfInputBytes = 2 * 1024 * 1024;

    /// <summary>
    /// Computes a stable 64-bit hex digest of rich preview markup so equal-length edits (e.g.
    /// <c>&lt;b&gt;Hello&lt;/b&gt;</c> -&gt; <c>&lt;i&gt;Hello&lt;/i&gt;</c>) invalidate both
    /// <c>BodyContentSignature</c> and <c>RichTextPreviewCache</c>.
    /// </summary>
    public static string ComputeContentDigest(string? html, string? rtf) =>
        CrosspasteFfiMethods.ComputeRichTextPreviewDigest(html, rtf);

    public static string ComputePreviewCacheKey(long cardId, long sizeBytes, string? html, string? rtf) =>
        CrosspasteFfiMethods.ComputeRichTextPreviewCacheKey(cardId, sizeBytes, html, rtf);

    public static RichTextDocument TruncateForPreview(
        RichTextDocument? document,
        int maxLines = PreviewMaxLines,
        int maxChars = PreviewMaxChars)
    {
        var normalized = RichTextDocumentHelpers.Normalize(document);
        return CrosspasteFfiMethods.TruncateRichTextForPreview(
            normalized,
            (uint)Math.Max(0, maxLines),
            (uint)Math.Max(0, maxChars));
    }

    public static string ToPlainText(RichTextDocument? document) =>
        document is null || document.Paragraphs.Length == 0
            ? string.Empty
            : CrosspasteFfiMethods.RichTextToPlainText(document);

    public static RichTextDocument? ParseHtmlPreview(string? html)
    {
        if (string.IsNullOrWhiteSpace(html))
        {
            return null;
        }
        try
        {
            return CrosspasteFfiMethods.ParseHtmlPreview(html, PreviewMaxLines, PreviewMaxChars);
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
