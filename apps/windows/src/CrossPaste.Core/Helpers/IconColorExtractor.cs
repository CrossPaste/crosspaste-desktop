using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Thin C# adapter over shared Rust <c>crosspaste-ui-core::color</c> dominant icon color
/// extraction (1:1 port of Kotlin <c>DesktopIconColorExtractor.kt</c>).
/// </summary>
public static class IconColorExtractor
{
    /// <summary>
    /// Extracts the dominant header background ARGB color from a tightly packed 4-byte-per-pixel
    /// image buffer (top-down row order).
    /// </summary>
    public static uint? ExtractDominantColorArgb(
        ReadOnlySpan<byte> pixels,
        int width,
        int height,
        bool isBgra = true,
        bool isPremultiplied = true)
    {
        if (width <= 0 || height <= 0)
        {
            return null;
        }

        return CrosspasteFfiMethods.ExtractDominantIconColorFromPixels(
            pixels.ToArray(),
            (uint)width,
            (uint)height,
            isBgra,
            isPremultiplied);
    }
}
