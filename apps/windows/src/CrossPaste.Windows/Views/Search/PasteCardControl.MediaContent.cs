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
    /// <summary>
    /// 1:1 with Kotlin <c>ImageSidePreviewView.kt</c>: <c>SmartImageDisplayStrategy</c>, 5 epx
    /// <c>TransparentBackground</c> checkerboard, animated GIF/WebP playback paused on window hide,
    /// off-UI-thread EXIF metadata, <c>Broken_image</c> fallback, Material 3 <c>Error</c> count
    /// badge, and centered wrapping <c>ImageInfoLabels</c>.
    /// </summary>
    private UIElement BuildImagePreview(
        PasteCardViewModel card,
        ThemePalette palette,
        LocaleStore localeStore,
        SearchWindowMetrics metrics,
        int generation)
    {
        var contentWidth = metrics.CardSize;
        var contentHeight = metrics.CardContentHeight;
        var dpiScale = CurrentDpiScale();

        var grid = new Grid
        {
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground),
        };

        var imageLayer = new Grid
        {
            Width = contentWidth,
            Height = contentHeight,
        };
        grid.Children.Add(imageLayer);

        var infoLayer = new ContentPresenter
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Bottom,
            IsHitTestVisible = false,
        };
        grid.Children.Add(infoLayer);

        if (card.FileCount is uint count && count > 1)
        {
            grid.Children.Add(CardVisualBuilders.BuildCountBadge(count, palette, FontFamily));
        }

        if (card.CloudOriginalPending)
        {
            grid.Children.Add(BuildCloudOriginalDownloadPill(card.Id, localeStore));
        }

        var formatSource = card.ThumbnailPath ?? card.PrimaryFilePath ?? card.PrimaryFileName;
        var fileFormat = string.IsNullOrWhiteSpace(formatSource) ? null : Path.GetExtension(formatSource);
        var externalFolderLabel = string.IsNullOrWhiteSpace(card.ExternalFolderName)
            ? null
            : localeStore.T("in_folder", ("folder", card.ExternalFolderName));

        CardMediaServices.TryGetImageMetadata(card.Id, card.ThumbnailPath ?? string.Empty, out var cachedMeta);
        var initialWidth = cachedMeta?.PixelWidth ?? (card.ImageWidth is uint iw && iw > 0 ? (int)iw : (int?)null);
        var initialHeight = cachedMeta?.PixelHeight ?? (card.ImageHeight is uint ih && ih > 0 ? (int)ih : (int?)null);
        var initialSize = cachedMeta is { FileSizeBytes: > 0 } ? cachedMeta.FileSizeBytes : card.SizeBytes;

        var initialChips = ImageCardDisplayHelper.BuildImageMetadataChips(
            fileFormat,
            initialWidth,
            initialHeight,
            initialSize);
        if (!string.IsNullOrWhiteSpace(externalFolderLabel) || initialChips.Count > 0)
        {
            infoLayer.Content = CardVisualBuilders.BuildImageInfoLabels(
                externalFolderLabel,
                initialChips,
                contentWidth,
                FontFamily);
        }

        if (string.IsNullOrWhiteSpace(card.ThumbnailPath))
        {
            imageLayer.Children.Add(CardVisualBuilders.BuildBrokenImageFallback(contentHeight, palette));
            return grid;
        }

        var initialDecodeMaxPx = SmartImageDisplayStrategy.Default.ComputeDecodeMaxPixelSize(
            initialWidth,
            initialHeight,
            contentWidth * dpiScale,
            contentHeight * dpiScale);
        var (sliceTargetWidthPx, sliceTargetHeightPx) = ResolveLongScreenshotTopSliceTarget(
            initialWidth,
            initialHeight,
            contentWidth,
            contentHeight,
            dpiScale);

        var isSvg = ImageCardDisplayHelper.IsSvgFile(card.ThumbnailPath);
        if (!isSvg
            && cachedMeta is { IsAnimated: false }
            && CardMediaServices.TryGetSmartImage(
                card.Id,
                card.ThumbnailPath,
                initialDecodeMaxPx,
                out var cachedBitmap,
                topSliceTargetWidthPx: sliceTargetWidthPx,
                topSliceTargetHeightPx: sliceTargetHeightPx))
        {
            if (cachedBitmap is not null)
            {
                MountImageWithCheckerboard(
                    imageLayer,
                    cachedBitmap.Bitmap,
                    cachedBitmap.TopCropped ? cachedBitmap.PixelWidth : (initialWidth ?? cachedBitmap.PixelWidth),
                    cachedBitmap.TopCropped ? cachedBitmap.PixelHeight : (initialHeight ?? cachedBitmap.PixelHeight),
                    contentWidth,
                    contentHeight,
                    dpiScale,
                    topCropped: cachedBitmap.TopCropped);
            }
            else
            {
                imageLayer.Children.Add(CardVisualBuilders.BuildBrokenImageFallback(contentHeight, palette));
            }
        }
        else if (DispatcherQueue is not null)
        {
            _ = LoadImagePreviewAsync(
                card,
                palette,
                externalFolderLabel,
                fileFormat,
                contentWidth,
                contentHeight,
                dpiScale,
                imageLayer,
                infoLayer,
                generation);
        }

        return grid;
    }

    private Button BuildCloudOriginalDownloadPill(long pasteId, LocaleStore localeStore)
    {
        var label = new TextBlock
        {
            FontFamily = FontFamily,
            FontSize = 11,
            FontWeight = FontWeights.SemiBold,
            Foreground = new SolidColorBrush(Colors.White),
            MaxLines = 1,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var row = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Download,
            IconSize = 12,
            Foreground = new SolidColorBrush(Colors.White),
            VerticalAlignment = VerticalAlignment.Center,
        });
        row.Children.Add(label);

        var progressBar = new ProgressBar
        {
            Minimum = 0.0,
            Maximum = 1.0,
            Height = 3,
            MinWidth = 48,
            Foreground = new SolidColorBrush(Colors.White),
            Background = new SolidColorBrush(global::Windows.UI.Color.FromArgb(72, 255, 255, 255)),
            Visibility = Visibility.Collapsed,
        };

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
        };
        stack.Children.Add(row);
        stack.Children.Add(progressBar);

        var normalBg = new SolidColorBrush(global::Windows.UI.Color.FromArgb(168, 0, 0, 0));
        var hoverBg = new SolidColorBrush(global::Windows.UI.Color.FromArgb(210, 0, 0, 0));

        var button = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(12, 12, 0, 0),
            Padding = new Thickness(8, 3, 8, 3),
            MinWidth = 0,
            MinHeight = 22,
            CornerRadius = new CornerRadius(999),
            BorderThickness = new Thickness(1),
            BorderBrush = new SolidColorBrush(global::Windows.UI.Color.FromArgb(48, 255, 255, 255)),
            Background = normalBg,
            Content = stack,
        };
        button.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        button.Resources["ButtonBackgroundPressed"] = hoverBg;
        button.Resources["ButtonBackgroundDisabled"] = normalBg;
        ToolTipService.SetToolTip(button, localeStore.T("cloud_download_original_full"));
        button.Click += (_, _) => _callbacks.OnDownloadOriginal(pasteId);

        _cloudOriginalButton = button;
        _cloudOriginalLabel = label;
        _cloudOriginalProgressBar = progressBar;
        SyncCloudOriginalButtonVisual();
        return button;
    }

    private async Task LoadImagePreviewAsync(
        PasteCardViewModel card,
        ThemePalette palette,
        string? externalFolderLabel,
        string? fileFormat,
        double contentWidth,
        double contentHeight,
        double dpiScale,
        Grid imageLayer,
        ContentPresenter infoLayer,
        int generation)
    {
        var path = card.ThumbnailPath!;
        if (ImageCardDisplayHelper.IsSvgFile(path))
        {
            var svgResult = await CardMediaServices.LoadSvgImageSourceAsync(
                path,
                contentWidth * dpiScale,
                contentHeight * dpiScale,
                DispatcherQueue);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }

            var svgWidth = (card.ImageWidth is uint sw && sw > 0 ? (int)sw : (int?)null) ?? svgResult.ParsedWidth;
            var svgHeight = (card.ImageHeight is uint sh && sh > 0 ? (int)sh : (int?)null) ?? svgResult.ParsedHeight;
            var svgSize = svgResult.FileSizeBytes > 0 ? svgResult.FileSizeBytes : card.SizeBytes;
            var svgChips = ImageCardDisplayHelper.BuildImageMetadataChips(
                fileFormat ?? ".svg",
                svgWidth,
                svgHeight,
                svgSize);
            infoLayer.Content = (!string.IsNullOrWhiteSpace(externalFolderLabel) || svgChips.Count > 0)
                ? CardVisualBuilders.BuildImageInfoLabels(externalFolderLabel, svgChips, contentWidth, FontFamily)
                : null;

            if (svgResult.Source is not null)
            {
                MountSvgWithCheckerboard(imageLayer, svgResult.Source, contentWidth, contentHeight, dpiScale);
            }
            else
            {
                imageLayer.Children.Clear();
                imageLayer.Children.Add(CardVisualBuilders.BuildBrokenImageFallback(contentHeight, palette));
            }
            return;
        }

        var meta = await CardMediaServices.LoadImageMetadataAsync(card.Id, path);
        if (generation != _bodyLoadGeneration || _card.Id != card.Id)
        {
            return;
        }

        var effWidth = meta is { PixelWidth: > 0 }
            ? meta.PixelWidth
            : (card.ImageWidth is uint iw && iw > 0 ? (int)iw : (int?)null);
        var effHeight = meta is { PixelHeight: > 0 }
            ? meta.PixelHeight
            : (card.ImageHeight is uint ih && ih > 0 ? (int)ih : (int?)null);
        var effSize = meta is { FileSizeBytes: > 0 } ? meta.FileSizeBytes : card.SizeBytes;

        var chips = ImageCardDisplayHelper.BuildImageMetadataChips(
            fileFormat,
            effWidth,
            effHeight,
            effSize);
        infoLayer.Content = (!string.IsNullOrWhiteSpace(externalFolderLabel) || chips.Count > 0)
            ? CardVisualBuilders.BuildImageInfoLabels(externalFolderLabel, chips, contentWidth, FontFamily)
            : null;

        var loadToken = GetOrCreateLoadToken();
        if (meta is { IsAnimated: true })
        {
            var animatedDecodeWidth = Math.Clamp((int)Math.Ceiling(contentWidth * dpiScale), 64, 1024);
            var animBitmap = await CardMediaServices.LoadAnimatedBitmapImageAsync(
                path,
                ShouldPlayAnimations,
                DispatcherQueue,
                decodePixelWidth: animatedDecodeWidth,
                cancellationToken: loadToken);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                animBitmap?.Stop();
                return;
            }
            if (animBitmap is not null)
            {
                StopAndClearAnimatedMedia();
                _activeAnimatedBitmap = animBitmap;
                if (ShouldPlayAnimations)
                {
                    animBitmap.Play();
                }
                else
                {
                    animBitmap.Stop();
                }
                MountImageWithCheckerboard(
                    imageLayer,
                    animBitmap,
                    effWidth ?? contentWidth,
                    effHeight ?? contentHeight,
                    contentWidth,
                    contentHeight,
                    dpiScale);
                return;
            }

            // WinUI BitmapImage.IsAnimatedBitmap is false for animated WebP even when WIC reports
            // FrameCount > 1; decode frames via WIC and drive playback with AnimatedFramePlayer.
            var animDecodeMaxPx = SmartImageDisplayStrategy.Default.ComputeDecodeMaxPixelSize(
                effWidth,
                effHeight,
                contentWidth * dpiScale,
                contentHeight * dpiScale);
            var seq = await CardMediaServices.LoadAnimatedFramesAsync(
                card.Id,
                path,
                animDecodeMaxPx,
                DispatcherQueue,
                cancellationToken: loadToken);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }
            if (seq is not null && seq.Frames.Count >= 2)
            {
                StopAndClearAnimatedMedia();
                var targetImage = MountImageWithCheckerboard(
                    imageLayer,
                    seq.Frames[0].Bitmap,
                    effWidth ?? seq.PixelWidth,
                    effHeight ?? seq.PixelHeight,
                    contentWidth,
                    contentHeight,
                    dpiScale);
                _activeFramePlayer = new AnimatedFramePlayer(targetImage, seq.Frames);
                if (ShouldPlayAnimations)
                {
                    _activeFramePlayer.Start();
                }
                return;
            }
        }

        var decodeMaxPx = SmartImageDisplayStrategy.Default.ComputeDecodeMaxPixelSize(
            effWidth,
            effHeight,
            contentWidth * dpiScale,
            contentHeight * dpiScale);
        var (sliceTargetWidthPx, sliceTargetHeightPx) = ResolveLongScreenshotTopSliceTarget(
            effWidth,
            effHeight,
            contentWidth,
            contentHeight,
            dpiScale);
        var entry = await CardMediaServices.LoadSmartImageAsync(
            card.Id,
            path,
            decodeMaxPx,
            DispatcherQueue,
            cancellationToken: loadToken,
            topSliceTargetWidthPx: sliceTargetWidthPx,
            topSliceTargetHeightPx: sliceTargetHeightPx);
        if (generation != _bodyLoadGeneration || _card.Id != card.Id)
        {
            return;
        }

        if (entry is not null)
        {
            MountImageWithCheckerboard(
                imageLayer,
                entry.Bitmap,
                entry.TopCropped ? entry.PixelWidth : (effWidth ?? entry.PixelWidth),
                entry.TopCropped ? entry.PixelHeight : (effHeight ?? entry.PixelHeight),
                contentWidth,
                contentHeight,
                dpiScale,
                topCropped: entry.TopCropped);
        }
        else
        {
            imageLayer.Children.Clear();
            imageLayer.Children.Add(CardVisualBuilders.BuildBrokenImageFallback(contentHeight, palette));
        }
    }

    private static (int TargetWidthPx, int TargetHeightPx) ResolveLongScreenshotTopSliceTarget(
        double? orientedWidth,
        double? orientedHeight,
        double contentWidth,
        double contentHeight,
        double dpiScale)
    {
        if (orientedWidth is > 0 && orientedHeight is > 0
            && SmartImageDisplayStrategy.Default.IsLongScreenshot(orientedWidth.Value, orientedHeight.Value))
        {
            var minTargetPx = SmartImageDisplayStrategy.MinTopSliceTargetPx;
            return (
                Math.Max(minTargetPx, (int)Math.Ceiling(contentWidth * dpiScale)),
                Math.Max(minTargetPx, (int)Math.Ceiling(contentHeight * dpiScale)));
        }
        return (0, 0);
    }

    private static Image MountImageWithCheckerboard(
        Grid imageLayer,
        ImageSource source,
        double srcWidth,
        double srcHeight,
        double contentWidth,
        double contentHeight,
        double dpiScale,
        bool topCropped = false)
    {
        imageLayer.Children.Clear();
        imageLayer.Children.Add(new Image
        {
            Source = CardMediaServices.GetOrCreateCheckerboard(contentWidth, contentHeight, dpiScale),
            Stretch = Stretch.Fill,
            IsHitTestVisible = false,
        });
        imageLayer.Children.Add(CardVisualBuilders.BuildSmartImageHost(
            source,
            srcWidth,
            srcHeight,
            contentWidth,
            contentHeight,
            out var image,
            topCropped: topCropped));
        return image;
    }

    private static void MountSvgWithCheckerboard(
        Grid imageLayer,
        SvgImageSource source,
        double contentWidth,
        double contentHeight,
        double dpiScale)
    {
        imageLayer.Children.Clear();
        imageLayer.Children.Add(new Image
        {
            Source = CardMediaServices.GetOrCreateCheckerboard(contentWidth, contentHeight, dpiScale),
            Stretch = Stretch.Fill,
            IsHitTestVisible = false,
        });
        imageLayer.Children.Add(CardVisualBuilders.BuildSvgImageHost(
            source,
            contentWidth,
            contentHeight));
    }

    /// <summary>
    /// 1:1 with Kotlin <c>FilesSidePreviewView.kt</c> + <c>VideoFilePreviewContent.kt</c> +
    /// <c>FileBottomSolid.kt</c>: off-UI-thread <c>FileCardMetadataCache</c>, 96 epx native stacked
    /// Windows Shell file icons or single-video smart thumbnail + centered 60 epx play overlay,
    /// Material 3 <c>Error</c> count badge, and 60 epx <c>TopBackground</c> bottom solid bar.
    /// </summary>
    private UIElement BuildFilePreview(
        PasteCardViewModel card,
        ThemePalette palette,
        LocaleStore localeStore,
        SearchWindowMetrics metrics,
        int generation)
    {
        var previewWidth = metrics.CardSize;
        var previewHeight = Math.Max(1.0, metrics.CardContentHeight - SearchWindowMetrics.BottomBarHeight);
        var fileCount = (int)(card.FileCount ?? 1);
        var primaryPath = card.PrimaryFilePath;
        var cachedMeta = fileCount <= 1 && !string.IsNullOrWhiteSpace(primaryPath)
            ? FileCardMetadataCache.Shared.GetCached(card.Id, primaryPath)
            : null;

        var previewSlot = new Grid
        {
            Width = previewWidth,
            Height = previewHeight,
            VerticalAlignment = VerticalAlignment.Top,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground),
        };

        var bottomHost = new ContentPresenter
        {
            VerticalAlignment = VerticalAlignment.Bottom,
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };

        var initialInfo = ResolveFileDisplayInfo(card, fileCount, cachedMeta, localeStore);
        bottomHost.Content = CardVisualBuilders.BuildFileBottomSolid(initialInfo, palette, FontFamily);

        var isLikelyVideo = fileCount == 1
            && !string.IsNullOrWhiteSpace(primaryPath)
            && ImageCardDisplayHelper.IsVideoFile(primaryPath)
            && cachedMeta?.IsDirectory != true;

        if (isLikelyVideo
            && CardMediaServices.TryGetVideoThumbnail(card.Id, primaryPath!, out var cachedThumb)
            && cachedThumb is not null)
        {
            previewSlot.Children.Add(CardVisualBuilders.BuildSmartImageHost(
                cachedThumb.Bitmap,
                cachedThumb.PixelWidth,
                cachedThumb.PixelHeight,
                previewWidth,
                previewHeight));
            previewSlot.Children.Add(CardVisualBuilders.BuildVideoPlayOverlay());
        }
        else
        {
            previewSlot.Children.Add(CardVisualBuilders.BuildStackedFileIconView(
                Array.Empty<WriteableBitmap?>(),
                fileCount,
                cachedMeta?.IsDirectory == true,
                palette));
            if (isLikelyVideo)
            {
                previewSlot.Children.Add(CardVisualBuilders.BuildVideoPlayOverlay());
            }
        }

        var root = new Grid
        {
            Children = { previewSlot, bottomHost },
        };

        if (fileCount > 1)
        {
            root.Children.Add(CardVisualBuilders.BuildCountBadge((uint)fileCount, palette, FontFamily));
        }

        if (DispatcherQueue is not null)
        {
            _ = LoadFilePreviewMediaAsync(
                card,
                fileCount,
                palette,
                localeStore,
                previewWidth,
                previewHeight,
                previewSlot,
                bottomHost,
                generation);
        }

        return root;
    }

    private async Task LoadFilePreviewMediaAsync(
        PasteCardViewModel card,
        int fileCount,
        ThemePalette palette,
        LocaleStore localeStore,
        double previewWidth,
        double previewHeight,
        Grid previewSlot,
        ContentPresenter bottomHost,
        int generation)
    {
        var primaryPath = card.PrimaryFilePath;
        FileCardMetadata? metadata = null;
        if (fileCount <= 1 && !string.IsNullOrWhiteSpace(primaryPath))
        {
            metadata = await FileCardMetadataCache.Shared.LoadAsync(card.Id, primaryPath);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }
            var updatedInfo = ResolveFileDisplayInfo(card, fileCount, metadata, localeStore);
            bottomHost.Content = CardVisualBuilders.BuildFileBottomSolid(updatedInfo, palette, FontFamily);
        }

        var dpiScale = CurrentDpiScale();
        var isSingleVideo = fileCount == 1
            && !string.IsNullOrWhiteSpace(primaryPath)
            && ImageCardDisplayHelper.IsVideoFile(primaryPath)
            && metadata?.IsDirectory != true;

        if (isSingleVideo)
        {
            var thumbReqPx = (uint)Math.Max(192, Math.Ceiling(Math.Max(previewWidth, previewHeight) * dpiScale));
            var thumb = await CardMediaServices.LoadVideoThumbnailAsync(card.Id, primaryPath!, thumbReqPx, DispatcherQueue);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }

            if (thumb is not null)
            {
                previewSlot.Children.Clear();
                previewSlot.Children.Add(CardVisualBuilders.BuildSmartImageHost(
                    thumb.Bitmap,
                    thumb.PixelWidth,
                    thumb.PixelHeight,
                    previewWidth,
                    previewHeight));
                previewSlot.Children.Add(CardVisualBuilders.BuildVideoPlayOverlay());
                return;
            }

            // Video thumbnail unavailable -> render native shell icon fallback + persistent play badge.
            var fallbackIconSize = (uint)Math.Ceiling(CardVisualBuilders.FileIconMassiveSize * dpiScale);
            var fallbackIcon = await CardMediaServices.LoadFileIconAsync(primaryPath, fallbackIconSize, DispatcherQueue);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }
            previewSlot.Children.Clear();
            previewSlot.Children.Add(CardVisualBuilders.BuildStackedFileIconView(
                new[] { fallbackIcon },
                fileCount: 1,
                isDirectory: false,
                palette));
            previewSlot.Children.Add(CardVisualBuilders.BuildVideoPlayOverlay());
            return;
        }

        // Load up to 3 native Windows Shell icons for single or multi-file cards.
        var iconPaths = new List<string>(3);
        if (fileCount > 1)
        {
            var detail = await _callbacks.OnLoadPasteDetailAsync(card.Id);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }
            if (detail?.FilePaths is { Length: > 0 } paths)
            {
                for (var i = 0; i < Math.Min(3, paths.Length); i++)
                {
                    if (!string.IsNullOrWhiteSpace(paths[i]))
                    {
                        iconPaths.Add(paths[i]);
                    }
                }
            }
        }
        if (iconPaths.Count == 0)
        {
            if (!string.IsNullOrWhiteSpace(primaryPath))
            {
                iconPaths.Add(primaryPath);
            }
            else if (!string.IsNullOrWhiteSpace(card.PrimaryFileName))
            {
                iconPaths.Add(card.PrimaryFileName);
            }
        }

        var iconSizePx = (uint)Math.Ceiling(CardVisualBuilders.FileIconMassiveSize * dpiScale);
        var loadedIcons = new WriteableBitmap?[Math.Max(1, iconPaths.Count)];
        for (var i = 0; i < iconPaths.Count; i++)
        {
            var isDirIcon = i == 0 && metadata?.IsDirectory == true;
            loadedIcons[i] = await CardMediaServices.LoadFileIconAsync(iconPaths[i], iconSizePx, DispatcherQueue, isDirectory: isDirIcon);
            if (generation != _bodyLoadGeneration || _card.Id != card.Id)
            {
                return;
            }
        }

        previewSlot.Children.Clear();
        previewSlot.Children.Add(CardVisualBuilders.BuildStackedFileIconView(
            loadedIcons,
            fileCount,
            metadata?.IsDirectory == true,
            palette));
    }

    private static FileCardDisplayInfo ResolveFileDisplayInfo(
        PasteCardViewModel card,
        int fileCount,
        FileCardMetadata? metadata,
        LocaleStore localeStore) =>
        FileCardDisplayInfo.Resolve(
            fileCount: fileCount,
            primaryFileName: card.PrimaryFileName,
            primaryFilePath: card.PrimaryFilePath,
            preview: card.Preview,
            externalFolderName: card.ExternalFolderName,
            fallbackSizeBytes: card.SizeBytes,
            metadata: metadata,
            folderLabel: localeStore.T("folder"),
            inFolderFormatter: folder => localeStore.T("in_folder", ("folder", folder)));
}
