using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace CrossPaste.Windows;

/// <summary>
/// Converts packed ARGB colors from <see cref="ThemePalette"/> into WinUI <see cref="Color"/>
/// and <see cref="SolidColorBrush"/> values, and maps <see cref="PasteKind"/> to shared icons.
/// </summary>
internal static class ThemeBrushHelper
{
    private const int MaxBrushCacheEntries = 512;
    private const int MaxFontFamilyCacheEntries = 64;

    // UI-thread-local caches eliminate per-scroll-frame / per-hover SolidColorBrush allocations.
    // Callers never mutate SolidColorBrush.Color on returned instances.
    [ThreadStatic]
    private static Dictionary<uint, SolidColorBrush>? _brushCache;

    [ThreadStatic]
    private static Dictionary<string, FontFamily>? _fontFamilyCache;

    public static Color ColorFromArgb(uint argb) => Color.FromArgb(
        (byte)((argb >> 24) & 0xFF),
        (byte)((argb >> 16) & 0xFF),
        (byte)((argb >> 8) & 0xFF),
        (byte)(argb & 0xFF));

    public static Color ColorFromArgb(int argb) => ColorFromArgb(unchecked((uint)argb));

    public static Color ColorFromArgb(uint argb, double alphaMultiplier)
    {
        var baseAlpha = ((argb >> 24) & 0xFF) / 255.0;
        var a = (byte)Math.Round(Math.Clamp(baseAlpha * alphaMultiplier, 0.0, 1.0) * 255.0);
        return Color.FromArgb(
            a,
            (byte)((argb >> 16) & 0xFF),
            (byte)((argb >> 8) & 0xFF),
            (byte)(argb & 0xFF));
    }

    public static SolidColorBrush BrushFromArgb(uint argb)
    {
        var cache = _brushCache ??= new Dictionary<uint, SolidColorBrush>(64);
        if (cache.TryGetValue(argb, out var existing))
        {
            return existing;
        }

        if (cache.Count >= MaxBrushCacheEntries)
        {
            cache.Clear();
        }
        var created = new SolidColorBrush(ColorFromArgb(argb));
        cache[argb] = created;
        return created;
    }

    public static SolidColorBrush BrushFromArgb(int argb) => BrushFromArgb(unchecked((uint)argb));

    public static SolidColorBrush BrushFromArgb(uint argb, double alphaMultiplier)
    {
        var c = ColorFromArgb(argb, alphaMultiplier);
        var packed = ((uint)c.A << 24) | ((uint)c.R << 16) | ((uint)c.G << 8) | c.B;
        return BrushFromArgb(packed);
    }

    public static FontFamily ResolveFontFamily(string? fontUri)
    {
        var family = FontUriHelper.FamilyNameFromUri(fontUri);
        if (string.IsNullOrEmpty(family))
        {
            return FontFamily.XamlAutoFontFamily;
        }

        var cache = _fontFamilyCache ??= new Dictionary<string, FontFamily>(StringComparer.Ordinal);
        if (cache.TryGetValue(family, out var existing))
        {
            return existing;
        }

        if (cache.Count >= MaxFontFamilyCacheEntries)
        {
            cache.Clear();
        }
        var created = new FontFamily(family);
        cache[family] = created;
        return created;
    }

    public static void ApplyFontFamily(Microsoft.UI.Xaml.Controls.Control control, string? fontUri)
    {
        control.FontFamily = ResolveFontFamily(fontUri);
    }

    public static void ApplyFontFamily(Microsoft.UI.Xaml.Controls.TextBlock textBlock, string? fontUri)
    {
        textBlock.FontFamily = ResolveFontFamily(fontUri);
    }

    /// <summary>
    /// Exact Kotlin <c>PasteTypeExt.kt</c> / <c>SearchTrailingIcon.kt</c> icon mapping.
    /// </summary>
    public static CrossPasteIcon IconForKind(PasteKind? kind) => kind switch
    {
        null => CrossPasteIcon.Category,
        PasteKind.Image => CrossPasteIcon.Image,
        PasteKind.File => CrossPasteIcon.Docs,
        PasteKind.Url => CrossPasteIcon.Link,
        PasteKind.Color => CrossPasteIcon.Palette,
        PasteKind.Html => CrossPasteIcon.Code,
        PasteKind.Rtf => CrossPasteIcon.Article,
        _ => CrossPasteIcon.Title,
    };

    /// <summary>
    /// Exact Kotlin <c>PlatformExt.kt</c> / macOS <c>DevicePlatformKind.icon</c> icon mapping.
    /// </summary>
    public static CrossPasteIcon IconForPlatform(DevicePlatformKind kind) => kind switch
    {
        DevicePlatformKind.Windows => CrossPasteIcon.DeviceWindows,
        DevicePlatformKind.Macos => CrossPasteIcon.DeviceMacos,
        DevicePlatformKind.Linux => CrossPasteIcon.DeviceLinux,
        DevicePlatformKind.Iphone => CrossPasteIcon.DeviceIphone,
        DevicePlatformKind.IphoneDuo => CrossPasteIcon.DeviceIphoneDuo,
        DevicePlatformKind.Ipad => CrossPasteIcon.DeviceIpad,
        DevicePlatformKind.Android => CrossPasteIcon.DeviceAndroid,
        DevicePlatformKind.Harmony => CrossPasteIcon.DeviceHarmony,
        DevicePlatformKind.ChromeExtension => CrossPasteIcon.ChromeExtension,
        _ => CrossPasteIcon.Devices,
    };
}
