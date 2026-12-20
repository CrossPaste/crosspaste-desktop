using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Thin C# adapter over shared Rust <c>crosspaste-ui-core::color</c> source-icon alpha-trim and
/// side-card bleed-crop math (1:1 port of Kotlin <c>AppSourceIconAlphaTrim</c> and
/// <c>AppSourceIconCropTransformation</c>).
/// </summary>
public static class SourceIconCropper
{
    public const byte AlphaThresholdByte = 4;
    public const float MarginRatio = 0.025f;
    public const float MinTrimRatio = 0.02f;
    public const float TypicalPaddingRatio = 0.075f;
    public const float CropTop = 0.12f;
    public const float CropBottom = 0.12f;
    public const float CropLeft = 0.0f;
    public const float CropRight = 0.12f;

    /// <summary>
    /// Over-requested decode size for <c>SideAppSourceIcon</c>
    /// (<c>AppSourceIconCropTransformation.requestSize</c>).
    /// </summary>
    public static int SideCardRequestSize(int sizePx) =>
        sizePx <= 0
            ? 1
            : (int)CrosspasteFfiMethods.SourceIconSideCardRequestSize((uint)sizePx);

    /// <summary>
    /// Computes the rendered size for a side-card source icon inside <paramref name="titleHeight"/>
    /// while capping horizontal width at <paramref name="maxWidth"/>.
    /// </summary>
    public static (double Width, double Height) SideCardDisplaySize(
        double imageWidth,
        double imageHeight,
        double titleHeight,
        double maxWidth)
    {
        var size = CrosspasteFfiMethods.SourceIconSideCardDisplaySize(
            imageWidth,
            imageHeight,
            titleHeight,
            maxWidth);
        return (size.Width, size.Height);
    }

    /// <summary>
    /// Detects uniform symmetric transparent padding around an icon's opaque pixels.
    /// Accepts tightly packed 4-byte-per-pixel RGBA8888 or BGRA8888 (top-down row order,
    /// alpha at byte offset 3).
    /// </summary>
    public static int DetectSymmetricTrim(ReadOnlySpan<byte> pixels, int width, int height)
    {
        if (width <= 0 || height <= 0)
        {
            return 0;
        }

        return (int)CrosspasteFfiMethods.SourceIconDetectSymmetricTrim(
            pixels.ToArray(),
            (uint)width,
            (uint)height);
    }

    /// <summary>
    /// Computes the side-card bleed-crop rectangle after applying symmetric alpha trim:
    /// crops top 12%, bottom 12%, left 0%, right 12%.
    /// </summary>
    public static PixelRect? SideCardCropRect(int width, int height, int trim)
    {
        if (width < 4 || height < 4)
        {
            return null;
        }

        var rect = CrosspasteFfiMethods.SourceIconSideCardCropRect(
            (uint)width,
            (uint)height,
            (uint)Math.Max(0, trim));
        return rect is null
            ? null
            : new PixelRect((int)rect.X, (int)rect.Y, (int)rect.Width, (int)rect.Height);
    }

    /// <summary>
    /// Extracts the sub-rectangle <paramref name="cropRect"/> from a tightly packed 4-byte-per-pixel
    /// top-down pixel buffer.
    /// </summary>
    public static byte[] CropPixels(ReadOnlySpan<byte> pixels, int width, int height, PixelRect cropRect)
    {
        if (width <= 0 || height <= 0)
        {
            return Array.Empty<byte>();
        }

        return CrosspasteFfiMethods.SourceIconCropPixels(
            pixels.ToArray(),
            (uint)width,
            (uint)height,
            new IconCropRect(
                X: (uint)Math.Max(0, cropRect.X),
                Y: (uint)Math.Max(0, cropRect.Y),
                Width: (uint)Math.Max(0, cropRect.Width),
                Height: (uint)Math.Max(0, cropRect.Height)));
    }
}
