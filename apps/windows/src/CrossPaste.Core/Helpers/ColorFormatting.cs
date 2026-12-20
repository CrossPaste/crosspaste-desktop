using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct ArgbColor(byte A, byte R, byte G, byte B);

/// <summary>
/// Color formatting and parsing helpers backed by shared Rust <c>crosspaste-ui-core::color</c>.
/// </summary>
public static class ColorFormatting
{
    public static ArgbColor FromArgbInt32(int argb)
    {
        var value = unchecked((uint)argb);
        return new ArgbColor(
            A: (byte)((value >> 24) & 0xFF),
            R: (byte)((value >> 16) & 0xFF),
            G: (byte)((value >> 8) & 0xFF),
            B: (byte)(value & 0xFF));
    }

    public static string ToHexString(int argb) =>
        CrosspasteFfiMethods.FormatArgbHex(argb);

    /// <summary>
    /// Formats a signed 32-bit ARGB integer (<c>0xAARRGGBB</c>) identically to Kotlin
    /// <c>PasteColor.toHexString()</c>: always 8 uppercase hex digits <c>#RRGGBBAA</c> (alpha last).
    /// </summary>
    public static string ToKotlinRgbaHexString(int argb) =>
        CrosspasteFfiMethods.FormatKotlinRgbaHex(argb);

    /// <summary>
    /// Formats a signed 32-bit ARGB integer in CSS/Kotlin CLI <c>#RRGGBB</c> (opaque) or
    /// <c>#RRGGBBAA</c> (alpha last) notation, matching macOS <c>ColorFormatting.rgbaHexString</c>.
    /// </summary>
    public static string ToRgbaHexString(int argb) =>
        CrosspasteFfiMethods.FormatRgbaHex(argb);

    /// <summary>
    /// Parses <c>#RRGGBB</c> (alpha = <c>0xFF</c>) or <c>#RRGGBBAA</c> (alpha last, matching
    /// Kotlin <c>PasteContentEditor.parseColorHex</c>) into a signed 32-bit ARGB integer.
    /// </summary>
    public static bool TryParseHexColor(string? raw, out int argb)
    {
        argb = 0;
        if (string.IsNullOrWhiteSpace(raw))
        {
            return false;
        }

        var parsed = CrosspasteFfiMethods.ParseHexColor(raw);
        if (!parsed.HasValue)
        {
            return false;
        }

        argb = parsed.Value;
        return true;
    }

    public static int PackArgb(byte a, byte r, byte g, byte b) =>
        unchecked((int)(((uint)a << 24) | ((uint)r << 16) | ((uint)g << 8) | b));
}
