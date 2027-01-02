using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Windows.Foundation;
using Windows.System;
using Windows.UI;
using Colors = Microsoft.UI.Colors;
using DispatcherQueue = Microsoft.UI.Dispatching.DispatcherQueue;
using Path = System.IO.Path;

namespace CrossPaste.Windows;

/// <summary>
/// On-demand paste detail dialog invoked from the card context menu or <c>Ctrl+Y</c>, matching
/// macOS <c>PasteDetailSheetView.swift</c> 1:1 (colored header with source icon and relative time,
/// image pixel dimensions, animated GIF/WebP playback, multi-image file list, URL title,
/// interactive tag toggle strip, checkerboard alpha-composited color preview, and full footer
/// actions).
/// </summary>
internal static class PasteDetailDialog
{
    private enum DetailDialogAction
    {
        None,
        Delete,
        Copy,
        PastePrimary,
        PasteDefault,
    }

    public static async Task ShowAsync(
        XamlRoot xamlRoot,
        PasteDetailViewModel detail,
        IReadOnlyList<PasteTagViewModel> tags,
        string relativeTime,
        ThemePalette palette,
        LocaleStore localeStore,
        HistoryStore historyStore,
        DispatcherQueue dispatcherQueue,
        Action<long> onCopy,
        Action<long, PasteWriteMode> onPaste,
        Func<long, long, Task<IReadOnlySet<long>?>> onToggleTagAsync,
        Action<long> onDelete,
        Func<long, Task<bool>> onDownloadOriginalAsync,
        string? fontUri = null,
        ElementTheme requestedTheme = ElementTheme.Default)
    {
        var isClosed = false;
        var selectedAction = DetailDialogAction.None;
        BitmapImage? activeAnimatedBitmap = null;
        AnimatedFramePlayer? activeFramePlayer = null;
        Action? syncProgressSubscription = null;
        Action? historyStateSubscription = null;
        var linkedTagIds = new HashSet<long>(detail.TagIds);
        var pendingTagIds = new HashSet<long>();
        var tagToggleChain = Task.CompletedTask;

        var dpiScale = xamlRoot.RasterizationScale is double scale and > 0 ? scale : 2.0;
        var layout = PasteDetailLayoutMetrics.Compute(xamlRoot.Size.Width, xamlRoot.Size.Height);

        // --- Header ---
        var fallbackHeaderStyle = ThemePaletteHelper.FallbackCardHeaderStyle(detail.Kind, palette.IsDark);
        var topDivider = CreateDivider(palette);

        var titleText = new TextBlock
        {
            Text = DisplayTextBounds.BoundedLabel(
                string.IsNullOrWhiteSpace(detail.Title)
                    ? localeStore.PasteKindTitle(detail.Kind)
                    : detail.Title),
            FontSize = 15,
            FontWeight = FontWeights.SemiBold,
            MaxLines = 1,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        ThemeBrushHelper.ApplyFontFamily(titleText, fontUri);

        var metaText = new TextBlock
        {
            FontSize = 11,
            MaxLines = 1,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        ThemeBrushHelper.ApplyFontFamily(metaText, fontUri);

        void UpdateHeaderMeta(int? resolvedWidth, int? resolvedHeight, long effectiveBytes)
        {
            var parts = new List<string>(4);
            if (!string.IsNullOrWhiteSpace(relativeTime))
            {
                parts.Add(relativeTime);
            }
            if (!string.IsNullOrWhiteSpace(detail.SourceApp))
            {
                parts.Add(detail.SourceApp);
            }
            if (resolvedWidth is int w && resolvedHeight is int h && w > 0 && h > 0)
            {
                parts.Add($"{w} × {h}");
            }
            if (effectiveBytes > 0)
            {
                var formattedSize = SearchWindowMetrics.FormatFileSize(effectiveBytes);
                if (!string.IsNullOrEmpty(formattedSize))
                {
                    parts.Add(formattedSize);
                }
            }

            metaText.Text = string.Join(" · ", parts);
            metaText.Visibility = parts.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        }

        UpdateHeaderMeta(
            detail.ImageWidth is uint initialW && initialW > 0 ? (int)initialW : null,
            detail.ImageHeight is uint initialH && initialH > 0 ? (int)initialH : null,
            detail.SizeBytes);

        var headerTextStack = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
        headerTextStack.Children.Add(titleText);
        headerTextStack.Children.Add(metaText);

        var sourceIconHost = new ContentPresenter
        {
            Width = SearchWindowMetrics.DetailFallbackBadgeSize,
            Height = SearchWindowMetrics.DetailFallbackBadgeSize,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Content = ThemeBrushHelper.BuildFallbackTypeBadge(
                kind: detail.Kind,
                isDark: palette.IsDark,
                badgeSize: SearchWindowMetrics.DetailFallbackBadgeSize,
                cornerRadius: SearchWindowMetrics.DetailFallbackBadgeCornerRadius,
                glyphSize: SearchWindowMetrics.DetailFallbackBadgeGlyphSize),
        };

        var headerGrid = new Grid
        {
            ColumnSpacing = 12,
            Padding = new Thickness(16, 12, 16, 12),
        };
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(headerTextStack, 0);
        Grid.SetColumn(sourceIconHost, 1);
        headerGrid.Children.Add(headerTextStack);
        headerGrid.Children.Add(sourceIconHost);

        void ApplyDetailHeaderAppearance(uint? sourceBgArgb)
        {
            if (sourceBgArgb is uint extractedBg)
            {
                var headerColors = ThemePaletteHelper.SourceCardHeaderTextColors(
                    extractedBg,
                    SearchWindowMetrics.DetailSourceHeaderSubtitleAlpha);
                headerGrid.Background = ThemeBrushHelper.BrushFromArgb(extractedBg);
                titleText.Foreground = ThemeBrushHelper.BrushFromArgb(headerColors.TitleColor);
                metaText.Foreground = ThemeBrushHelper.BrushFromArgb(headerColors.SubtitleColor);
                topDivider.Height = 1;
                topDivider.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, 0.55);
            }
            else
            {
                headerGrid.Background = ThemeBrushHelper.VerticalGradientBrush(
                    fallbackHeaderStyle.BgTop,
                    fallbackHeaderStyle.BgBottom);
                titleText.Foreground = ThemeBrushHelper.BrushFromArgb(fallbackHeaderStyle.TitleColor);
                metaText.Foreground = ThemeBrushHelper.BrushFromArgb(fallbackHeaderStyle.SubtitleColor);
                topDivider.Height = SearchWindowMetrics.FallbackHeaderDividerHeight;
                topDivider.Background = ThemeBrushHelper.BrushFromArgb(fallbackHeaderStyle.DividerColor);
            }
        }

        uint? initialSourceBg = !string.IsNullOrWhiteSpace(detail.SourceIconPath)
            && CardImageCache.TryGetExtractedHeaderColor(detail.SourceIconPath, out var cachedHeaderColor)
            ? cachedHeaderColor
            : null;
        ApplyDetailHeaderAppearance(initialSourceBg);

        if (!string.IsNullOrWhiteSpace(detail.SourceIconPath))
        {
            var iconPath = detail.SourceIconPath;
            var sizePx = Math.Max((int)Math.Round(SearchWindowMetrics.DetailFallbackBadgeSize * dpiScale), 1);
            var requestSizePx = SourceIconCropper.SideCardRequestSize(sizePx);

            void ApplySourceIcon(SideSourceIconEntry? entry)
            {
                if (entry is null || isClosed)
                {
                    return;
                }
                ApplyDetailHeaderAppearance(entry.ExtractedHeaderArgb);
                sourceIconHost.Content = new Image
                {
                    Source = entry.Bitmap,
                    Width = SearchWindowMetrics.DetailFallbackBadgeSize,
                    Height = SearchWindowMetrics.DetailFallbackBadgeSize,
                    Stretch = Stretch.Uniform,
                };
            }

            if (CardImageCache.TryGetSideSourceIcon(iconPath, requestSizePx, out var cachedIcon))
            {
                ApplySourceIcon(cachedIcon);
            }
            else
            {
                _ = LoadSourceIconAsync(iconPath, requestSizePx, dispatcherQueue, () => isClosed, ApplySourceIcon);
            }
        }

        // --- Body ---
        var bodyStack = new StackPanel
        {
            Spacing = 12,
            Padding = new Thickness(16),
        };

        switch (detail.Kind)
        {
            case PasteKind.Color:
                if (detail.ColorArgb is int argb)
                {
                    var checkerboardCanvas = new Canvas { IsHitTestVisible = false };
                    var swatchColor = ColorFormatting.FromArgbInt32(argb);
                    var swatchFill = new Border
                    {
                        Background = new SolidColorBrush(Color.FromArgb(swatchColor.A, swatchColor.R, swatchColor.G, swatchColor.B)),
                    };
                    var hexStyle = CardColorAccessibility.ResolveCheckerboardTextStyle(
                        argb,
                        palette.Scheme.SurfaceContainerHigh);
                    var hexText = new TextBlock
                    {
                        Text = ColorFormatting.ToKotlinRgbaHexString(argb),
                        FontFamily = new FontFamily("Consolas"),
                        FontSize = 24,
                        FontWeight = FontWeights.SemiBold,
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                        IsTextSelectionEnabled = true,
                        Foreground = ThemeBrushHelper.BrushFromArgb(hexStyle.TextArgb),
                    };
                    var hexBadge = new Border
                    {
                        CornerRadius = new CornerRadius(8),
                        Padding = new Thickness(12, 4, 12, 4),
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                        Background = hexStyle.BadgeBackgroundArgb is uint badgeArgb
                            ? ThemeBrushHelper.BrushFromArgb(badgeArgb)
                            : new SolidColorBrush(Colors.Transparent),
                        Child = hexText,
                    };

                    var swatchGrid = new Grid { Height = layout.ColorSwatchHeight };
                    swatchGrid.Children.Add(checkerboardCanvas);
                    swatchGrid.Children.Add(swatchFill);
                    swatchGrid.Children.Add(hexBadge);
                    swatchGrid.SizeChanged += (_, e) =>
                        ColorPickerDialog.RenderCheckerboard(checkerboardCanvas, e.NewSize.Width, e.NewSize.Height);

                    bodyStack.Children.Add(new Border
                    {
                        CornerRadius = new CornerRadius(10),
                        BorderThickness = new Thickness(1),
                        BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
                        Child = swatchGrid,
                    });
                }
                break;

            case PasteKind.Image:
            {
                var currentDetail = detail;
                var previewGeneration = 0;
                var isRefreshingDetail = false;
                var sawActiveDownload = historyStore.IsDownloadingOriginal(detail.Id)
                    || historyStore.GetSyncProgress(detail.Id) is not null;
                Border? cloudBanner = null;
                var previewContainer = new ContentPresenter
                {
                    Visibility = Visibility.Collapsed,
                };
                var fileListContainer = new ContentPresenter
                {
                    Visibility = Visibility.Collapsed,
                };

                void ApplyImagePreview(PasteDetailViewModel targetDetail)
                {
                    previewGeneration++;
                    var capturedGeneration = previewGeneration;
                    if (activeAnimatedBitmap is not null)
                    {
                        activeAnimatedBitmap.Stop();
                        activeAnimatedBitmap = null;
                    }
                    if (activeFramePlayer is not null)
                    {
                        activeFramePlayer.Dispose();
                        activeFramePlayer = null;
                    }

                    if (string.IsNullOrWhiteSpace(targetDetail.ImagePath) || !File.Exists(targetDetail.ImagePath))
                    {
                        previewContainer.Content = null;
                        previewContainer.Visibility = Visibility.Collapsed;
                        return;
                    }

                    var imagePath = targetDetail.ImagePath;
                    var checkerboardCanvas = new Canvas { IsHitTestVisible = false };
                    var previewImage = new Image
                    {
                        Stretch = Stretch.Uniform,
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                        MaxWidth = layout.ImagePreviewMaxWidth,
                        MaxHeight = layout.ImagePreviewMaxHeight,
                    };

                    var previewHost = new Grid
                    {
                        Height = layout.ImagePreviewMaxHeight,
                        HorizontalAlignment = HorizontalAlignment.Stretch,
                    };
                    previewHost.Children.Add(checkerboardCanvas);
                    previewHost.Children.Add(previewImage);
                    previewHost.SizeChanged += (_, e) =>
                        ColorPickerDialog.RenderCheckerboard(checkerboardCanvas, e.NewSize.Width, e.NewSize.Height);

                    previewContainer.Content = new Border
                    {
                        CornerRadius = new CornerRadius(8),
                        BorderThickness = new Thickness(1),
                        BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, 0.6),
                        Child = previewHost,
                    };
                    previewContainer.Visibility = Visibility.Visible;

                    _ = LoadImagePreviewAsync(
                        targetDetail,
                        imagePath,
                        dpiScale,
                        layout.ImagePreviewMaxWidth,
                        layout.ImagePreviewMaxHeight,
                        previewImage,
                        previewHost,
                        palette,
                        dispatcherQueue,
                        () => isClosed || previewGeneration != capturedGeneration,
                        (w, h, bytes) => UpdateHeaderMeta(w, h, bytes),
                        animBmp => activeAnimatedBitmap = animBmp,
                        framePlayer => activeFramePlayer = framePlayer);
                }

                void ApplyFileList(PasteDetailViewModel targetDetail)
                {
                    if (targetDetail.FilePaths.Length > 0)
                    {
                        fileListContainer.Content = BuildFileListView(targetDetail.FilePaths, palette, localeStore, fontUri);
                        fileListContainer.Visibility = Visibility.Visible;
                    }
                    else
                    {
                        fileListContainer.Content = null;
                        fileListContainer.Visibility = Visibility.Collapsed;
                    }
                }

                if (detail.CloudOriginalPending)
                {
                    var bannerLabel = new TextBlock
                    {
                        FontSize = 12,
                        FontWeight = FontWeights.Medium,
                        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                        VerticalAlignment = VerticalAlignment.Center,
                        TextTrimming = TextTrimming.CharacterEllipsis,
                        MaxLines = 1,
                    };
                    ThemeBrushHelper.ApplyFontFamily(bannerLabel, fontUri);

                    var bannerProgress = new ProgressBar
                    {
                        Minimum = 0.0,
                        Maximum = 1.0,
                        Height = 4,
                        HorizontalAlignment = HorizontalAlignment.Stretch,
                        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                        Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, 0.45),
                        Visibility = Visibility.Collapsed,
                    };

                    var downloadBtn = new Button
                    {
                        Padding = new Thickness(12, 4, 12, 4),
                        MinHeight = 28,
                        CornerRadius = new CornerRadius(14),
                        BorderThickness = new Thickness(0),
                        Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                        VerticalAlignment = VerticalAlignment.Center,
                        Content = new TextBlock
                        {
                            Text = localeStore.T("cloud_download_original_full"),
                            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
                            FontSize = 12,
                            FontWeight = FontWeights.SemiBold,
                            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimary),
                        },
                    };
                    downloadBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.88);
                    downloadBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.80);

                    void SyncDetailCloudBanner()
                    {
                        if (isClosed || !currentDetail.CloudOriginalPending)
                        {
                            return;
                        }
                        var progressItem = historyStore.GetSyncProgress(detail.Id);
                        var active = historyStore.IsDownloadingOriginal(detail.Id) || progressItem is not null;
                        downloadBtn.Visibility = active ? Visibility.Collapsed : Visibility.Visible;
                        downloadBtn.IsEnabled = !active;
                        if (active)
                        {
                            if (progressItem is { } item)
                            {
                                var clamped = Math.Clamp(item.Progress, 0.0f, 1.0f);
                                var pct = (int)Math.Round(clamped * 100.0);
                                bannerLabel.Text = $"{localeStore.T("cloud_downloading_original")} ({pct}%)";
                                bannerProgress.Value = clamped;
                                bannerProgress.Visibility = Visibility.Visible;
                            }
                            else
                            {
                                bannerLabel.Text = localeStore.T("cloud_downloading_original");
                                bannerProgress.Visibility = Visibility.Collapsed;
                            }
                        }
                        else
                        {
                            bannerLabel.Text = localeStore.T("cloud_download_original_full");
                            bannerProgress.Visibility = Visibility.Collapsed;
                        }
                    }

                    async Task RefreshDetailIfUpgradedAsync()
                    {
                        if (isClosed || isRefreshingDetail || !currentDetail.CloudOriginalPending)
                        {
                            return;
                        }
                        isRefreshingDetail = true;
                        try
                        {
                            var refreshed = await historyStore.GetPasteDetailAsync(detail.Id);
                            if (isClosed || refreshed is null)
                            {
                                return;
                            }
                            currentDetail = refreshed;
                            if (!refreshed.CloudOriginalPending)
                            {
                                sawActiveDownload = false;
                                if (cloudBanner is not null)
                                {
                                    cloudBanner.Visibility = Visibility.Collapsed;
                                }
                                UpdateHeaderMeta(
                                    refreshed.ImageWidth is uint refreshedW && refreshedW > 0 ? (int)refreshedW : null,
                                    refreshed.ImageHeight is uint refreshedH && refreshedH > 0 ? (int)refreshedH : null,
                                    refreshed.SizeBytes);
                                ApplyImagePreview(refreshed);
                                ApplyFileList(refreshed);
                            }
                            else
                            {
                                SyncDetailCloudBanner();
                            }
                        }
                        finally
                        {
                            isRefreshingDetail = false;
                        }
                    }

                    syncProgressSubscription = () =>
                    {
                        if (isClosed || !currentDetail.CloudOriginalPending)
                        {
                            return;
                        }
                        var active = historyStore.IsDownloadingOriginal(detail.Id)
                            || historyStore.GetSyncProgress(detail.Id) is not null;
                        SyncDetailCloudBanner();
                        if (active)
                        {
                            sawActiveDownload = true;
                        }
                        else if (sawActiveDownload)
                        {
                            sawActiveDownload = false;
                            _ = RefreshDetailIfUpgradedAsync();
                        }
                    };
                    historyStore.SyncProgressChanged += syncProgressSubscription;

                    historyStateSubscription = () =>
                    {
                        if (isClosed || !currentDetail.CloudOriginalPending)
                        {
                            return;
                        }
                        foreach (var item in historyStore.Items)
                        {
                            if (item.Id == detail.Id)
                            {
                                if (!item.CloudOriginalPending)
                                {
                                    _ = RefreshDetailIfUpgradedAsync();
                                }
                                break;
                            }
                        }
                    };
                    historyStore.StateChanged += historyStateSubscription;

                    var topRow = new Grid { ColumnSpacing = 8 };
                    topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                    topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                    topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                    var cloudIcon = new CrossPasteIconView
                    {
                        Icon = CrossPasteIcon.Cloud,
                        IconSize = 16,
                        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                        VerticalAlignment = VerticalAlignment.Center,
                    };
                    Grid.SetColumn(cloudIcon, 0);
                    topRow.Children.Add(cloudIcon);
                    Grid.SetColumn(bannerLabel, 1);
                    topRow.Children.Add(bannerLabel);
                    Grid.SetColumn(downloadBtn, 2);
                    topRow.Children.Add(downloadBtn);

                    var bannerStack = new StackPanel
                    {
                        Orientation = Orientation.Vertical,
                        Spacing = 6,
                    };
                    bannerStack.Children.Add(topRow);
                    bannerStack.Children.Add(bannerProgress);

                    cloudBanner = new Border
                    {
                        Padding = new Thickness(12, 8, 12, 8),
                        CornerRadius = new CornerRadius(10),
                        Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainer),
                        BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
                        BorderThickness = new Thickness(1),
                        Child = bannerStack,
                    };
                    SyncDetailCloudBanner();
                    bodyStack.Children.Add(cloudBanner);

                    downloadBtn.Click += async (_, _) =>
                    {
                        sawActiveDownload = true;
                        var loaded = await onDownloadOriginalAsync(detail.Id);
                        if (isClosed)
                        {
                            return;
                        }
                        if (loaded)
                        {
                            sawActiveDownload = false;
                            await RefreshDetailIfUpgradedAsync();
                        }
                        else
                        {
                            sawActiveDownload = false;
                            SyncDetailCloudBanner();
                        }
                    };

                    // Close any race where a background upgrade completed between detail fetch and dialog open.
                    historyStateSubscription();
                }

                bodyStack.Children.Add(previewContainer);
                bodyStack.Children.Add(fileListContainer);
                ApplyImagePreview(currentDetail);
                ApplyFileList(currentDetail);
                break;
            }

            case PasteKind.File:
                bodyStack.Children.Add(BuildFileListView(detail.FilePaths, palette, localeStore, fontUri));
                break;

            case PasteKind.Url:
                if (!string.IsNullOrWhiteSpace(detail.UrlTitle))
                {
                    var urlTitleBlock = new TextBlock
                    {
                        Text = DisplayTextBounds.BoundedLabel(detail.UrlTitle),
                        FontSize = 14,
                        FontWeight = FontWeights.SemiBold,
                        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                        TextWrapping = TextWrapping.Wrap,
                        IsTextSelectionEnabled = true,
                    };
                    ThemeBrushHelper.ApplyFontFamily(urlTitleBlock, fontUri);
                    bodyStack.Children.Add(urlTitleBlock);
                }
                if (!string.IsNullOrWhiteSpace(detail.Url))
                {
                    var boundedUrl = DisplayTextBounds.BoundedDetailUrl(detail.Url);
                    bodyStack.Children.Add(new TextBlock
                    {
                        Text = boundedUrl.Text,
                        FontFamily = new FontFamily("Consolas"),
                        FontSize = 13,
                        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                        TextWrapping = TextWrapping.Wrap,
                        IsTextSelectionEnabled = !boundedUrl.WasTruncated,
                    });
                }
                break;

            default:
                var rawBodyText = !string.IsNullOrEmpty(detail.FullText)
                    ? detail.FullText
                    : !string.IsNullOrEmpty(detail.Html)
                        ? detail.Html
                        : detail.Rtf ?? string.Empty;
                var bodyText = DisplayTextBounds.BoundedDetailText(rawBodyText).Text;
                if (string.IsNullOrEmpty(bodyText))
                {
                    var emptyBlock = new TextBlock
                    {
                        Text = localeStore.T("no_text_preview_available"),
                        FontSize = 13,
                        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                    };
                    ThemeBrushHelper.ApplyFontFamily(emptyBlock, fontUri);
                    bodyStack.Children.Add(emptyBlock);
                }
                else
                {
                    var contentBlock = new TextBlock
                    {
                        Text = bodyText,
                        FontSize = 13,
                        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                        TextWrapping = TextWrapping.Wrap,
                        IsTextSelectionEnabled = true,
                    };
                    ThemeBrushHelper.ApplyFontFamily(contentBlock, fontUri);
                    bodyStack.Children.Add(contentBlock);
                }
                break;
        }

        var bodyScroll = new ScrollViewer
        {
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            Content = bodyStack,
        };

        // --- Interactive Tag Strip ---
        UIElement? tagStripSection = null;
        if (tags.Count > 0)
        {
            var tagRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 6,
                Padding = new Thickness(16, 8, 16, 8),
            };
            var refreshTagChips = new List<Action>(tags.Count);

            foreach (var tag in tags)
            {
                var capturedTag = tag;
                var dot = new Ellipse
                {
                    Width = 8,
                    Height = 8,
                    Fill = ThemeBrushHelper.BrushFromArgb(unchecked((uint)capturedTag.Color)),
                    VerticalAlignment = VerticalAlignment.Center,
                };
                var label = new TextBlock
                {
                    Text = capturedTag.Name,
                    FontSize = 11,
                    VerticalAlignment = VerticalAlignment.Center,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                };
                ThemeBrushHelper.ApplyFontFamily(label, fontUri);

                var checkIcon = new CrossPasteIconView
                {
                    Icon = CrossPasteIcon.Check,
                    IconSize = 11,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                    VerticalAlignment = VerticalAlignment.Center,
                };

                var pillContent = new StackPanel
                {
                    Orientation = Orientation.Horizontal,
                    Spacing = 5,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                pillContent.Children.Add(dot);
                pillContent.Children.Add(label);
                pillContent.Children.Add(checkIcon);

                var pillButton = new Button
                {
                    Content = pillContent,
                    Padding = new Thickness(10, 4, 10, 4),
                    MinWidth = 0,
                    MinHeight = 0,
                    CornerRadius = new CornerRadius(999),
                    BorderThickness = new Thickness(0),
                };

                void ApplyTagChipStyle()
                {
                    var isLinked = linkedTagIds.Contains(capturedTag.Id);
                    label.FontWeight = isLinked ? FontWeights.SemiBold : FontWeights.Normal;
                    checkIcon.Visibility = isLinked ? Visibility.Visible : Visibility.Collapsed;
                    var bg = isLinked
                        ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.18)
                        : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.06);
                    var hoverBg = isLinked
                        ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.25)
                        : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.10);
                    pillButton.Background = bg;
                    pillButton.Resources["ButtonBackgroundPointerOver"] = hoverBg;
                    pillButton.Resources["ButtonBackgroundPressed"] = hoverBg;
                }

                ApplyTagChipStyle();
                refreshTagChips.Add(ApplyTagChipStyle);

                pillButton.Click += async (_, _) =>
                {
                    if (isClosed || !pendingTagIds.Add(capturedTag.Id))
                    {
                        return;
                    }
                    pillButton.IsEnabled = false;
                    var previousToggle = tagToggleChain;
                    var currentToggleTcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                    tagToggleChain = currentToggleTcs.Task;
                    try
                    {
                        await previousToggle;
                        var updated = await onToggleTagAsync(detail.Id, capturedTag.Id);
                        if (isClosed)
                        {
                            return;
                        }
                        if (updated is not null)
                        {
                            linkedTagIds = new HashSet<long>(updated);
                            foreach (var refresh in refreshTagChips)
                            {
                                refresh();
                            }
                        }
                    }
                    finally
                    {
                        currentToggleTcs.TrySetResult();
                        pendingTagIds.Remove(capturedTag.Id);
                        if (!isClosed)
                        {
                            pillButton.IsEnabled = true;
                        }
                    }
                };

                tagRow.Children.Add(pillButton);
            }

            var tagScroll = new ScrollViewer
            {
                HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
                VerticalScrollBarVisibility = ScrollBarVisibility.Disabled,
                Content = tagRow,
            };

            var tagContainer = new StackPanel { Spacing = 0 };
            tagContainer.Children.Add(CreateDivider(palette));
            tagContainer.Children.Add(tagScroll);
            tagStripSection = tagContainer;
        }

        // --- Dialog & Footer ---
        ContentDialog? dialog = null;

        void CompleteWith(DetailDialogAction action)
        {
            selectedAction = action;
            dialog?.Hide();
        }

        var deleteIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Delete,
            IconSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error),
            VerticalAlignment = VerticalAlignment.Center,
        };
        var deleteLabel = new TextBlock
        {
            Text = localeStore.T("delete"),
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error),
            VerticalAlignment = VerticalAlignment.Center,
        };
        ThemeBrushHelper.ApplyFontFamily(deleteLabel, fontUri);

        var deleteContent = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        deleteContent.Children.Add(deleteIcon);
        deleteContent.Children.Add(deleteLabel);

        var deleteButton = new Button
        {
            Content = deleteContent,
            Padding = new Thickness(10, 6, 12, 6),
            MinWidth = 0,
            MinHeight = 32,
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
        };
        deleteButton.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error, 0.10);
        deleteButton.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error, 0.16);
        deleteButton.Click += (_, _) => CompleteWith(DetailDialogAction.Delete);

        var copyButton = DialogComponents.CreateDialogButton(
            palette,
            fontUri,
            localeStore.T("copy"),
            CrossPasteDialogButtonType.Text,
            () => CompleteWith(DetailDialogAction.Copy),
            compact: true);

        var pastePrimaryButton = DialogComponents.CreateDialogButton(
            palette,
            fontUri,
            localeStore.T("paste_primary_type"),
            CrossPasteDialogButtonType.Tonal,
            () => CompleteWith(DetailDialogAction.PastePrimary),
            compact: true);

        var pasteButton = DialogComponents.CreateDialogButton(
            palette,
            fontUri,
            localeStore.T("paste"),
            CrossPasteDialogButtonType.Filled,
            () => CompleteWith(DetailDialogAction.PasteDefault),
            compact: true);

        var cancelButton = DialogComponents.CreateDialogButton(
            palette,
            fontUri,
            localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            () => CompleteWith(DetailDialogAction.None),
            compact: true);

        var rightActions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
        };
        rightActions.Children.Add(copyButton.Button);
        rightActions.Children.Add(pastePrimaryButton.Button);
        rightActions.Children.Add(pasteButton.Button);
        rightActions.Children.Add(cancelButton.Button);

        var footerGrid = new Grid
        {
            ColumnSpacing = 8,
            Padding = new Thickness(12, 10, 12, 10),
        };
        footerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        footerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        Grid.SetColumn(deleteButton, 0);
        Grid.SetColumn(rightActions, 1);
        footerGrid.Children.Add(deleteButton);
        footerGrid.Children.Add(rightActions);

        // --- Assemble Root Grid ---
        var rootGrid = new Grid
        {
            Width = layout.Width,
            MaxHeight = layout.MaxHeight,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHigh),
        };
        rootGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        rootGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        rootGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        rootGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        rootGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        rootGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        Grid.SetRow(headerGrid, 0);
        rootGrid.Children.Add(headerGrid);

        Grid.SetRow(topDivider, 1);
        rootGrid.Children.Add(topDivider);

        Grid.SetRow(bodyScroll, 2);
        rootGrid.Children.Add(bodyScroll);

        if (tagStripSection is not null)
        {
            Grid.SetRow((FrameworkElement)tagStripSection, 3);
            rootGrid.Children.Add(tagStripSection);
        }

        var bottomDivider = CreateDivider(palette);
        Grid.SetRow(bottomDivider, 4);
        rootGrid.Children.Add(bottomDivider);

        Grid.SetRow(footerGrid, 5);
        rootGrid.Children.Add(footerGrid);

        rootGrid.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                CompleteWith(DetailDialogAction.None);
            }
            else if (e.Key == VirtualKey.Enter && e.OriginalSource is not Button)
            {
                e.Handled = true;
                CompleteWith(DetailDialogAction.PasteDefault);
            }
        };

        var hostElement = xamlRoot.Content as FrameworkElement;
        dialog = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Content = rootGrid,
            RequestedTheme = requestedTheme,
            FlowDirection = localeStore.IsRightToLeft ? FlowDirection.RightToLeft : FlowDirection.LeftToRight,
        };
        dialog.Resources["ContentDialogPadding"] = new Thickness(0);
        dialog.Resources["ContentDialogMaxWidth"] = layout.Width + 4.0;
        dialog.Resources["ContentDialogMinWidth"] = Math.Min(layout.Width, PasteDetailLayoutMetrics.DefaultWidth);
        dialog.Resources["ContentDialogMaxHeight"] = layout.MaxHeight + 4.0;
        dialog.Opened += (_, _) =>
        {
            // Explicitly focus the safe primary action ("Paste") rather than the first footer
            // button ("Delete") so pressing Enter/Space immediately after opening never deletes
            // clipboard history items.
            pasteButton.Button.Focus(FocusState.Programmatic);
        };
        dialog.PreviewKeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                CompleteWith(DetailDialogAction.None);
            }
        };

        TypedEventHandler<FrameworkElement, object>? onActualThemeChanged = null;
        if (hostElement is not null)
        {
            onActualThemeChanged = (sender, _) => dialog.RequestedTheme = sender.ActualTheme;
            hostElement.ActualThemeChanged += onActualThemeChanged;
        }

        try
        {
            await dialog.ShowAsync();
        }
        finally
        {
            isClosed = true;
            if (syncProgressSubscription is not null)
            {
                historyStore.SyncProgressChanged -= syncProgressSubscription;
            }
            if (historyStateSubscription is not null)
            {
                historyStore.StateChanged -= historyStateSubscription;
            }
            if (activeAnimatedBitmap is not null)
            {
                activeAnimatedBitmap.Stop();
                activeAnimatedBitmap = null;
            }
            if (activeFramePlayer is not null)
            {
                activeFramePlayer.Dispose();
                activeFramePlayer = null;
            }
            if (hostElement is not null && onActualThemeChanged is not null)
            {
                hostElement.ActualThemeChanged -= onActualThemeChanged;
            }
        }

        switch (selectedAction)
        {
            case DetailDialogAction.Delete:
                onDelete(detail.Id);
                break;
            case DetailDialogAction.Copy:
                onCopy(detail.Id);
                break;
            case DetailDialogAction.PastePrimary:
                onPaste(detail.Id, PasteWriteMode.PrimaryOnly);
                break;
            case DetailDialogAction.PasteDefault:
                onPaste(detail.Id, PasteWriteMode.Default);
                break;
        }
    }

    private static async Task LoadSourceIconAsync(
        string iconPath,
        int requestSizePx,
        DispatcherQueue dispatcherQueue,
        Func<bool> isClosed,
        Action<SideSourceIconEntry?> applyIcon)
    {
        try
        {
            var entry = await CardImageCache.LoadSideSourceIconAsync(iconPath, requestSizePx, dispatcherQueue);
            if (!isClosed())
            {
                applyIcon(entry);
            }
        }
        catch
        {
            // Keep fallback paste-kind icon on load failure.
        }
    }

    private static async Task LoadImagePreviewAsync(
        PasteDetailViewModel detail,
        string imagePath,
        double dpiScale,
        double previewMaxWidth,
        double previewMaxHeight,
        Image previewImage,
        Grid previewHost,
        ThemePalette palette,
        DispatcherQueue dispatcherQueue,
        Func<bool> isClosed,
        Action<int?, int?, long> onMetadataResolved,
        Action<BitmapImage> onAnimatedBitmapCreated,
        Action<AnimatedFramePlayer> onFramePlayerCreated)
    {
        try
        {
            if (ImageCardDisplayHelper.IsSvgFile(imagePath))
            {
                var svgResult = await CardMediaServices.LoadSvgImageSourceAsync(
                    imagePath,
                    previewMaxWidth * dpiScale,
                    previewMaxHeight * dpiScale,
                    dispatcherQueue);
                if (isClosed())
                {
                    return;
                }

                var svgWidth = (detail.ImageWidth is uint sw && sw > 0 ? (int)sw : (int?)null) ?? svgResult.ParsedWidth;
                var svgHeight = (detail.ImageHeight is uint sh && sh > 0 ? (int)sh : (int?)null) ?? svgResult.ParsedHeight;
                var svgBytes = svgResult.FileSizeBytes > 0 ? svgResult.FileSizeBytes : detail.SizeBytes;
                onMetadataResolved(svgWidth, svgHeight, svgBytes);

                if (svgResult.Source is not null)
                {
                    previewImage.Source = svgResult.Source;
                }
                else
                {
                    previewHost.Children.Clear();
                    previewHost.Children.Add(CardVisualBuilders.BuildBrokenImageFallback(previewMaxHeight, palette));
                }
                return;
            }

            var meta = await CardMediaServices.LoadImageMetadataAsync(detail.Id, imagePath);
            if (isClosed())
            {
                return;
            }

            var effWidth = meta is { PixelWidth: > 0 }
                ? meta.PixelWidth
                : (detail.ImageWidth is uint iw && iw > 0 ? (int)iw : (int?)null);
            var effHeight = meta is { PixelHeight: > 0 }
                ? meta.PixelHeight
                : (detail.ImageHeight is uint ih && ih > 0 ? (int)ih : (int?)null);
            var effBytes = meta is { FileSizeBytes: > 0 } ? meta.FileSizeBytes : detail.SizeBytes;
            onMetadataResolved(effWidth, effHeight, effBytes);

            if (meta is { IsAnimated: true })
            {
                var animDecodeWidth = Math.Clamp((int)Math.Ceiling(previewMaxWidth * dpiScale), 128, 1024);
                var animBitmap = await CardMediaServices.LoadAnimatedBitmapImageAsync(
                    imagePath,
                    autoPlay: true,
                    dispatcherQueue,
                    decodePixelWidth: animDecodeWidth);
                if (isClosed())
                {
                    animBitmap?.Stop();
                    return;
                }
                if (animBitmap is not null)
                {
                    onAnimatedBitmapCreated(animBitmap);
                    previewImage.Source = animBitmap;
                    animBitmap.Play();
                    return;
                }

                var animDecodeMaxPx = SmartImageDisplayStrategy.Default.ComputeDecodeMaxPixelSize(
                    effWidth,
                    effHeight,
                    previewMaxWidth * dpiScale,
                    previewMaxHeight * dpiScale);
                var seq = await CardMediaServices.LoadAnimatedFramesAsync(detail.Id, imagePath, animDecodeMaxPx, dispatcherQueue);
                if (isClosed())
                {
                    return;
                }
                if (seq is not null && seq.Frames.Count >= 2)
                {
                    onMetadataResolved(effWidth ?? seq.PixelWidth, effHeight ?? seq.PixelHeight, effBytes);
                    var player = new AnimatedFramePlayer(previewImage, seq.Frames);
                    onFramePlayerCreated(player);
                    player.Start();
                    return;
                }
            }

            var decodeMaxPx = SmartImageDisplayStrategy.Default.ComputeDecodeMaxPixelSize(
                effWidth,
                effHeight,
                previewMaxWidth * dpiScale,
                previewMaxHeight * dpiScale);
            var entry = await CardMediaServices.LoadSmartImageAsync(detail.Id, imagePath, decodeMaxPx, dispatcherQueue);
            if (isClosed())
            {
                return;
            }
            if (entry is not null)
            {
                onMetadataResolved(effWidth ?? entry.PixelWidth, effHeight ?? entry.PixelHeight, effBytes);
                previewImage.Source = entry.Bitmap;
            }
            else
            {
                previewHost.Children.Clear();
                previewHost.Children.Add(CardVisualBuilders.BuildBrokenImageFallback(previewMaxHeight, palette));
            }
        }
        catch
        {
            if (!isClosed())
            {
                previewHost.Children.Clear();
                previewHost.Children.Add(CardVisualBuilders.BuildBrokenImageFallback(previewMaxHeight, palette));
            }
        }
    }

    private static StackPanel BuildFileListView(
        string[] paths,
        ThemePalette palette,
        LocaleStore localeStore,
        string? fontUri)
    {
        var panel = new StackPanel { Spacing = 6 };
        var countLabel = new TextBlock
        {
            Text = localeStore.T("file_count", ("count", paths.Length.ToString())),
            FontSize = 11,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
        };
        ThemeBrushHelper.ApplyFontFamily(countLabel, fontUri);
        panel.Children.Add(countLabel);

        foreach (var path in paths)
        {
            var fileName = Path.GetFileName(path);
            if (string.IsNullOrEmpty(fileName))
            {
                fileName = path;
            }

            var rowGrid = new Grid { ColumnSpacing = 8 };
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var icon = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Docs,
                IconSize = 15,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
            var nameBlock = new TextBlock
            {
                Text = fileName,
                FontSize = 13,
                FontWeight = FontWeights.Medium,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
                VerticalAlignment = VerticalAlignment.Center,
            };
            ThemeBrushHelper.ApplyFontFamily(nameBlock, fontUri);

            Grid.SetColumn(icon, 0);
            Grid.SetColumn(nameBlock, 1);
            rowGrid.Children.Add(icon);
            rowGrid.Children.Add(nameBlock);

            var rowBorder = new Border
            {
                Padding = new Thickness(8, 5, 8, 5),
                CornerRadius = new CornerRadius(6),
                Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.04),
                Child = rowGrid,
            };
            ToolTipService.SetToolTip(rowBorder, path);
            panel.Children.Add(rowBorder);
        }

        return panel;
    }

    private static Border CreateDivider(ThemePalette palette) => new()
    {
        Height = 1,
        HorizontalAlignment = HorizontalAlignment.Stretch,
        Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, 0.55),
    };
}
