using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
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

    public static LinearGradientBrush VerticalGradientBrush(uint topArgb, uint bottomArgb)
    {
        var brush = new LinearGradientBrush
        {
            StartPoint = new Point(0.5, 0.0),
            EndPoint = new Point(0.5, 1.0),
        };
        brush.GradientStops.Add(new GradientStop { Color = ColorFromArgb(topArgb), Offset = 0.0 });
        brush.GradientStops.Add(new GradientStop { Color = ColorFromArgb(bottomArgb), Offset = 1.0 });
        return brush;
    }

    public static LinearGradientBrush DiagonalGradientBrush(uint topLeadingArgb, uint bottomTrailingArgb)
    {
        var brush = new LinearGradientBrush
        {
            StartPoint = new Point(0.0, 0.0),
            EndPoint = new Point(1.0, 1.0),
        };
        brush.GradientStops.Add(new GradientStop { Color = ColorFromArgb(topLeadingArgb), Offset = 0.0 });
        brush.GradientStops.Add(new GradientStop { Color = ColorFromArgb(bottomTrailingArgb), Offset = 1.0 });
        return brush;
    }

    /// <summary>
    /// Builds the source-style full-height bleed-cropped squircle icon rendered flush against the
    /// trailing edge of fallback clipboard card headers, matching <c>SideAppSourceIcon</c>'s
    /// <c>88:76</c> (<c>12%</c> top/bottom/trailing crop) footprint.
    /// </summary>
    public static UIElement BuildFallbackBleedHeaderIcon(
        PasteKind kind,
        bool isDark,
        FallbackCardHeaderIconMetrics metrics)
    {
        var style = ThemePaletteHelper.FallbackCardHeaderStyle(kind, isDark);
        var sheenAlpha = isDark ? 0x29u : 0x38u; // ~16% dark / ~22% light top-leading gloss
        var sheenBrush = new LinearGradientBrush
        {
            StartPoint = new Point(0.0, 0.0),
            EndPoint = new Point(0.5, 0.5),
        };
        sheenBrush.GradientStops.Add(new GradientStop
        {
            Color = ColorFromArgb((sheenAlpha << 24) | 0x00FF_FFFFu),
            Offset = 0.0,
        });
        sheenBrush.GradientStops.Add(new GradientStop
        {
            Color = ColorFromArgb(0x00FF_FFFFu),
            Offset = 1.0,
        });

        var contentGrid = new Grid();
        contentGrid.Children.Add(new Border
        {
            CornerRadius = new CornerRadius(metrics.CornerRadius),
            Background = sheenBrush,
            IsHitTestVisible = false,
        });
        contentGrid.Children.Add(new CrossPasteIconView
        {
            Icon = FallbackHeaderIconForKind(kind),
            IconSize = metrics.GlyphSize,
            Foreground = BrushFromArgb(style.BadgeIconColor),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 0, metrics.GlyphTrailingPadding, 0),
        });

        var bleedY = -(metrics.VirtualSize - metrics.SlotHeight) / 2.0;
        var bleedTrailing = -(metrics.VirtualSize - (metrics.SlotWidth - metrics.LeadingInset));
        var squircle = new Border
        {
            Width = metrics.VirtualSize,
            Height = metrics.VirtualSize,
            CornerRadius = new CornerRadius(metrics.CornerRadius),
            Background = DiagonalGradientBrush(style.BadgeBgTop, style.BadgeBgBottom),
            BorderBrush = BrushFromArgb(style.BadgeBorder),
            BorderThickness = new Thickness(metrics.BorderWidth),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(metrics.LeadingInset, bleedY, bleedTrailing, bleedY),
            Child = contentGrid,
        };

        var slot = new Grid
        {
            Width = metrics.SlotWidth,
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Stretch,
            Clip = new RectangleGeometry
            {
                Rect = new Rect(0, 0, metrics.SlotWidth, metrics.SlotHeight),
            },
        };

        var shadowScale = Math.Clamp(metrics.LeadingInset / 5.2, 0.45, 1.0);
        (double Spread, byte Alpha)[] shadowPasses = isDark
            ? [(2.4 * shadowScale, 0x16), (1.1 * shadowScale, 0x24)]
            : [(2.4 * shadowScale, 0x0B), (1.1 * shadowScale, 0x14)];
        foreach (var (spread, alpha) in shadowPasses)
        {
            const double dy = 1.0;
            slot.Children.Add(new Border
            {
                Width = metrics.VirtualSize + 2.0 * spread,
                Height = metrics.VirtualSize + 2.0 * spread,
                CornerRadius = new CornerRadius(metrics.CornerRadius + spread),
                Background = BrushFromArgb((uint)alpha << 24),
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Center,
                Margin = new Thickness(
                    metrics.LeadingInset - spread,
                    bleedY - spread + dy,
                    bleedTrailing - spread,
                    bleedY - spread - dy),
                IsHitTestVisible = false,
            });
        }

        slot.Children.Add(squircle);
        return slot;
    }

    /// <summary>
    /// Builds the floating app-style solid squircle type badge rendered in detail dialog headers
    /// when no source app icon is available.
    /// </summary>
    public static Border BuildFallbackTypeBadge(
        PasteKind kind,
        bool isDark,
        double badgeSize,
        double cornerRadius,
        double glyphSize,
        double borderWidth = 0.75,
        double trailingMargin = 0.0)
    {
        var style = ThemePaletteHelper.FallbackCardHeaderStyle(kind, isDark);
        return new Border
        {
            Width = badgeSize,
            Height = badgeSize,
            CornerRadius = new CornerRadius(cornerRadius),
            Background = DiagonalGradientBrush(style.BadgeBgTop, style.BadgeBgBottom),
            BorderBrush = BrushFromArgb(style.BadgeBorder),
            BorderThickness = new Thickness(borderWidth),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 0, trailingMargin, 0),
            Child = new CrossPasteIconView
            {
                Icon = FallbackHeaderIconForKind(kind),
                IconSize = glyphSize,
                Foreground = BrushFromArgb(style.BadgeIconColor),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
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
    /// Icon rendered inside fallback card and detail header squircle badges, giving
    /// <see cref="PasteKind.Unknown"/> its own clipboard glyph distinct from <see cref="PasteKind.Text"/>.
    /// </summary>
    public static CrossPasteIcon FallbackHeaderIconForKind(PasteKind kind) => kind switch
    {
        PasteKind.Unknown => CrossPasteIcon.ContentPaste,
        _ => IconForKind(kind),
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
