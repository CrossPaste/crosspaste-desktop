using System.Numerics;
using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;
using Windows.Graphics.Imaging;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;
using Windows.UI.Core;

namespace CrossPaste.Windows;

internal sealed partial class PasteCardControl
{
    private void UpdateHeaderIconAndExtractedColor(
        PasteCardViewModel card,
        ThemePalette palette,
        SearchWindowMetrics metrics)
    {
        var generation = ++_headerIconLoadGeneration;
        var iconPath = card.SourceIconPath;

        if (string.IsNullOrWhiteSpace(iconPath))
        {
            _extractedHeaderArgb = null;
            ApplyHeaderColors(ThemePaletteHelper.HeaderBackgroundArgb(palette, card.Kind), force: true);
            _headerIconHost.Content = BuildDefaultSideTypeIcon(card.Kind, palette, metrics);
            return;
        }

        var dpiScale = XamlRoot?.RasterizationScale is double scale and > 0 ? scale : 2.0;
        var sizePx = Math.Max((int)Math.Round(metrics.CardTitleHeight * dpiScale), 1);
        var requestSizePx = SourceIconCropper.SideCardRequestSize(sizePx);

        if (CardImageCache.TryGetSideSourceIcon(iconPath, requestSizePx, out var cachedEntry))
        {
            if (cachedEntry is not null)
            {
                _extractedHeaderArgb = cachedEntry.ExtractedHeaderArgb;
                ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(card, palette), force: true);
                _headerIconHost.Content = BuildCroppedSourceIcon(cachedEntry, metrics);
            }
            else
            {
                _extractedHeaderArgb = null;
                ApplyHeaderColors(ThemePaletteHelper.HeaderBackgroundArgb(palette, card.Kind), force: true);
                _headerIconHost.Content = BuildDefaultSideTypeIcon(card.Kind, palette, metrics);
            }
            return;
        }

        // Render default type icon immediately as placeholder while the cropped source icon decodes asynchronously.
        _extractedHeaderArgb = CardImageCache.TryGetExtractedHeaderColor(iconPath, out var cachedColor)
            ? cachedColor
            : null;
        ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(card, palette), force: true);
        _headerIconHost.Content = BuildDefaultSideTypeIcon(card.Kind, palette, metrics);

        if (DispatcherQueue is null)
        {
            return;
        }

        _ = LoadSourceIconAsync(iconPath, requestSizePx, generation, metrics);
    }

    private async Task LoadSourceIconAsync(
        string iconPath,
        int requestSizePx,
        int generation,
        SearchWindowMetrics metrics)
    {
        var entry = await CardImageCache.LoadSideSourceIconAsync(iconPath, requestSizePx, DispatcherQueue);
        if (generation != _headerIconLoadGeneration
            || !string.Equals(_card.SourceIconPath, iconPath, StringComparison.Ordinal))
        {
            return;
        }

        if (entry is not null)
        {
            _extractedHeaderArgb = entry.ExtractedHeaderArgb;
            ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(_card, _palette));
            _headerIconHost.Content = BuildCroppedSourceIcon(entry, metrics);
        }
    }

    private static UIElement BuildCroppedSourceIcon(SideSourceIconEntry entry, SearchWindowMetrics metrics)
    {
        var maxIconWidth = Math.Max(36.0, metrics.CardSize * SearchWindowMetrics.MaxSideIconWidthRatio);
        var (displayWidth, displayHeight) = SourceIconCropper.SideCardDisplaySize(
            entry.Width,
            entry.Height,
            metrics.CardTitleHeight,
            maxIconWidth);

        return new Image
        {
            Source = entry.Bitmap,
            Width = displayWidth,
            Height = displayHeight,
            Stretch = Stretch.Fill,
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0),
        };
    }

    private static UIElement BuildDefaultSideTypeIcon(PasteKind kind, ThemePalette palette, SearchWindowMetrics metrics)
    {
        // 1:1 port of Kotlin SideDefaultPasteTypeIcon.kt:
        // full title-bar height, 6 epx left corners, opaque bgColor, 8 epx horizontal padding,
        // and 48 epx (clamped to title height) Material Symbols icon.
        var iconColors = ThemePaletteHelper.DefaultTypeIconColors(palette, kind);
        var iconSize = Math.Min(SearchWindowMetrics.DefaultSideIconSize, metrics.CardTitleHeight);
        return new Border
        {
            Height = metrics.CardTitleHeight,
            VerticalAlignment = VerticalAlignment.Stretch,
            CornerRadius = new CornerRadius(
                SearchWindowMetrics.DefaultSideIconCornerRadius, 0,
                0, SearchWindowMetrics.DefaultSideIconCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(iconColors.BgColor),
            Padding = new Thickness(
                SearchWindowMetrics.DefaultSideIconHorizontalPadding, 0,
                SearchWindowMetrics.DefaultSideIconHorizontalPadding, 0),
            Child = new CrossPasteIconView
            {
                Icon = ThemeBrushHelper.IconForKind(kind),
                IconSize = iconSize,
                Foreground = ThemeBrushHelper.BrushFromArgb(iconColors.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
    }

    private UIElement BuildContentArea(
        PasteCardViewModel card,
        ThemePalette palette,
        LocaleStore localeStore,
        SearchWindowMetrics metrics)
    {
        var generation = ++_bodyLoadGeneration;
        StopAndClearAnimatedMedia();

        return card.Kind switch
        {
            PasteKind.Color => BuildColorPreview(card, palette),
            PasteKind.Url => BuildUrlPreview(card, palette, metrics, generation),
            PasteKind.Image => BuildImagePreview(card, palette, localeStore, metrics, generation),
            PasteKind.File => BuildFilePreview(card, palette, localeStore, metrics, generation),
            PasteKind.Html or PasteKind.Rtf => BuildRichTextPreview(card, palette, localeStore, metrics, generation),
            _ => BuildTextPreview(card, palette, localeStore, metrics),
        };
    }

    private double CurrentDpiScale() =>
        XamlRoot?.RasterizationScale is double scale and > 0 ? scale : 1.0;

    /// <summary>
    /// 1:1 with Kotlin <c>TextSidePreviewView.kt</c>: 12 epx padding, 15..16 epx / 1.25x line height,
    /// max 9 lines, and 36 epx <c>BottomGradient</c> character count.
    /// </summary>
    private UIElement BuildTextPreview(
        PasteCardViewModel card,
        ThemePalette palette,
        LocaleStore localeStore,
        SearchWindowMetrics metrics)
    {
        var fontSize = ImageCardDisplayHelper.ResolveTextCardFontSize(metrics.CardContentHeight);
        var container = new Grid
        {
            Width = metrics.CardSize,
            Height = metrics.CardContentHeight,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground),
            Clip = new RectangleGeometry { Rect = new Rect(0, 0, metrics.CardSize, metrics.CardContentHeight) },
        };

        var previewText = new TextBlock
        {
            Text = card.Preview ?? string.Empty,
            Margin = new Thickness(12),
            FontSize = fontSize,
            LineHeight = fontSize * 1.25,
            LineStackingStrategy = LineStackingStrategy.BlockLineHeight,
            TextWrapping = TextWrapping.Wrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 9,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnBackground),
            VerticalAlignment = VerticalAlignment.Top,
        };
        if (FontFamily is not null)
        {
            previewText.FontFamily = FontFamily;
        }
        container.Children.Add(previewText);

        if (card.CharCount is uint charCount)
        {
            container.Children.Add(CardVisualBuilders.BuildBottomGradient(
                localeStore.T("character_count", ("count", charCount.ToString())),
                palette.Ui.PasteBackground,
                FontFamily));
        }

        return container;
    }

    /// <summary>
    /// 1:1 with Kotlin <c>RichTextSidePreviewView.kt</c>: theme-composited extracted background,
    /// theme-polarity-matched ink, off-UI-thread HTML/RTF preview parsing (including on-demand load
    /// for &gt;16 KiB RTF up to 2 MiB), 14 epx / 1.25x line height <c>RichTextBlock</c>, and
    /// background-matched <c>BottomGradient</c>.
    /// </summary>
    private UIElement BuildRichTextPreview(
        PasteCardViewModel card,
        ThemePalette palette,
        LocaleStore localeStore,
        SearchWindowMetrics metrics,
        int generation)
    {
        var (bgArgb, textArgb) = CardColorAccessibility.ResolveRichTextColors(card.RichBackgroundArgb, palette);
        var container = new Grid
        {
            Width = metrics.CardSize,
            Height = metrics.CardContentHeight,
            Background = ThemeBrushHelper.BrushFromArgb(bgArgb),
            Clip = new RectangleGeometry { Rect = new Rect(0, 0, metrics.CardSize, metrics.CardContentHeight) },
        };

        var textHost = new ContentPresenter
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        container.Children.Add(textHost);

        var cacheKey = RichTextPreviewHelper.ComputePreviewCacheKey(
            card.Id,
            card.SizeBytes,
            card.RichPreviewHtml,
            card.RichPreviewRtf);
        if (CardMediaServices.TryGetRichTextPreview(cacheKey, out var cachedDoc) && cachedDoc is not null)
        {
            textHost.Content = CardVisualBuilders.BuildRichTextBlock(cachedDoc, textArgb, FontFamily);
        }
        else
        {
            var fallbackText = new TextBlock
            {
                Text = card.Preview ?? string.Empty,
                Margin = new Thickness(12),
                FontSize = CardVisualBuilders.RichTextFontSize,
                LineHeight = CardVisualBuilders.RichTextLineHeight,
                LineStackingStrategy = LineStackingStrategy.BlockLineHeight,
                TextWrapping = TextWrapping.Wrap,
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 9,
                Foreground = ThemeBrushHelper.BrushFromArgb(textArgb),
                VerticalAlignment = VerticalAlignment.Top,
            };
            if (FontFamily is not null)
            {
                fallbackText.FontFamily = FontFamily;
            }
            textHost.Content = fallbackText;

            if (!string.IsNullOrWhiteSpace(card.RichPreviewHtml)
                || !string.IsNullOrWhiteSpace(card.RichPreviewRtf)
                || card.Kind == PasteKind.Rtf)
            {
                _ = LoadRichTextPreviewAsync(card, cacheKey, textArgb, textHost, generation);
            }
        }

        if (card.CharCount is uint charCount)
        {
            container.Children.Add(CardVisualBuilders.BuildBottomGradient(
                localeStore.T("character_count", ("count", charCount.ToString())),
                bgArgb,
                FontFamily));
        }

        return container;
    }

    private async Task LoadRichTextPreviewAsync(
        PasteCardViewModel card,
        string cacheKey,
        uint textArgb,
        ContentPresenter textHost,
        int generation)
    {
        var html = card.RichPreviewHtml;
        var rtf = card.RichPreviewRtf;

        if (string.IsNullOrWhiteSpace(html)
            && string.IsNullOrWhiteSpace(rtf)
            && card.Kind == PasteKind.Rtf)
        {
            var detail = await _callbacks.OnLoadPasteDetailAsync(card.Id);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }
            rtf = detail?.Rtf;
            if (string.IsNullOrWhiteSpace(rtf) || rtf.Length > RichTextPreviewHelper.MaxRtfInputBytes)
            {
                return;
            }
        }

        var doc = await CardMediaServices.LoadRichTextPreviewAsync(cacheKey, html, rtf);
        if (generation != _bodyLoadGeneration || _card.Id != card.Id || doc is null)
        {
            return;
        }

        textHost.Content = CardVisualBuilders.BuildRichTextBlock(doc, textArgb, FontFamily);
    }

    /// <summary>
    /// 1:1 with Kotlin <c>ColorSidePreviewView.kt</c>: full-bleed color over <c>PasteBackground</c>,
    /// centered 24 epx <c>#RRGGBBAA</c> hex string in alpha-composited WCAG contrast ink.
    /// </summary>
    private UIElement BuildColorPreview(PasteCardViewModel card, ThemePalette palette)
    {
        var argb = card.ColorArgb ?? unchecked((int)0xFF80_8080);
        var bgUint = unchecked((uint)argb);
        var fgUint = CardColorAccessibility.ResolveColorCardTextArgb(argb, palette.Ui.PasteBackground);
        var hex = ColorFormatting.ToKotlinRgbaHexString(argb);

        var label = new TextBlock
        {
            Text = hex,
            FontSize = 24,
            FontWeight = FontWeights.Normal,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgUint),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        if (FontFamily is not null)
        {
            label.FontFamily = FontFamily;
        }

        return new Grid
        {
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground),
            Children =
            {
                new Border
                {
                    Background = ThemeBrushHelper.BrushFromArgb(bgUint),
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                    VerticalAlignment = VerticalAlignment.Stretch,
                },
                label,
            },
        };
    }

    /// <summary>
    /// 1:1 with Kotlin <c>UrlSidePreviewView.kt</c> + <c>UrlBottomSolid.kt</c>: smart OpenGraph
    /// preview with <c>PasteUrlIcon</c> fallback above a 60 epx <c>TopBackground</c> bottom solid bar
    /// using scheme-stripped 60% middle ellipsis.
    /// </summary>
    private UIElement BuildUrlPreview(
        PasteCardViewModel card,
        ThemePalette palette,
        SearchWindowMetrics metrics,
        int generation)
    {
        var previewHeight = Math.Max(1.0, metrics.CardContentHeight - SearchWindowMetrics.BottomBarHeight);
        var previewWidth = metrics.CardSize;

        var previewSlot = new Grid
        {
            Width = previewWidth,
            Height = previewHeight,
            VerticalAlignment = VerticalAlignment.Top,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground),
        };

        if (!string.IsNullOrWhiteSpace(card.ThumbnailPath))
        {
            var dpiScale = CurrentDpiScale();
            var maxPx = SmartImageDisplayStrategy.Default.ComputeDecodeMaxPixelSize(
                srcWidth: null,
                srcHeight: null,
                targetWidthPx: previewWidth * dpiScale,
                targetHeightPx: previewHeight * dpiScale);

            if (CardMediaServices.TryGetSmartImage(card.Id, card.ThumbnailPath, maxPx, out var cached)
                && cached is not null)
            {
                previewSlot.Children.Add(CardVisualBuilders.BuildSmartImageHost(
                    cached.Bitmap,
                    cached.PixelWidth,
                    cached.PixelHeight,
                    previewWidth,
                    previewHeight));
            }
            else
            {
                previewSlot.Children.Add(CardVisualBuilders.BuildUrlFallbackIcon(palette));
                if (DispatcherQueue is not null)
                {
                    _ = LoadUrlOpenGraphImageAsync(
                        card.Id,
                        card.ThumbnailPath,
                        maxPx,
                        previewWidth,
                        previewHeight,
                        previewSlot,
                        generation);
                }
            }
        }
        else
        {
            previewSlot.Children.Add(CardVisualBuilders.BuildUrlFallbackIcon(palette));
        }

        var bottomBar = CardVisualBuilders.BuildUrlBottomSolid(
            card.UrlTitle,
            card.UrlRaw ?? card.Preview ?? string.Empty,
            metrics.CardSize,
            palette,
            FontFamily);

        return new Grid
        {
            Children = { previewSlot, bottomBar },
        };
    }

    private async Task LoadUrlOpenGraphImageAsync(
        long cardId,
        string path,
        int maxPixelSize,
        double previewWidth,
        double previewHeight,
        Grid previewSlot,
        int generation)
    {
        var entry = await CardMediaServices.LoadSmartImageAsync(cardId, path, maxPixelSize, DispatcherQueue);
        if (generation != _bodyLoadGeneration || _card.Id != cardId || entry is null)
        {
            return;
        }

        previewSlot.Children.Clear();
        previewSlot.Children.Add(CardVisualBuilders.BuildSmartImageHost(
            entry.Bitmap,
            entry.PixelWidth,
            entry.PixelHeight,
            previewWidth,
            previewHeight));
    }
}
