using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Input;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using WinRT.Interop;

namespace CrossPaste.Windows;

/// <summary>
/// Strictly non-activating, always-on-top WinUI 3 floating Quick Paste Panel
/// (<c>CrossPaste Paste Panel</c>, <c>300 × 420</c>), styled to match macOS
/// <c>PastePanelListPanel</c> and <c>PastePanelContentView</c>:
/// <list type="bullet">
///   <item>Truly borderless Win32 chrome (strips residual non-client frame styles and disables DWM's default border so zero white frame ever appears).</item>
///   <item>Windows 11 always-active frosted acrylic backdrop (<see cref="AlwaysActiveDesktopAcrylicBackdrop"/>) with native DWM rounded corners, drop shadow, and subtle translucent glass rim; opaque rounded card fallback on Windows 10.</item>
///   <item><c>44 epx</c> clickable history rows (source icon or paste type icon + single-line ellipsis title), infinite cursor pagination, highlight tracking by paste ID, macOS-style lingering <see cref="VerticalOverlayScrollbar"/>, and an embedded <see cref="NotificationToastOverlay"/>.</item>
/// </list>
/// </summary>
internal sealed class FloatingPastePanelWindow : Window
{
    private readonly PastePanelStore _store;
    private readonly LocaleStore _localeStore;
    private readonly NotificationStore _notificationStore;
    private readonly Action<PasteCardViewModel> _onRowClick;
    private readonly Action _onWindowHideRequested;
    private readonly Func<ICrossPasteHost?>? _getActiveHost;

    private readonly nint _hwnd;
    private readonly bool _useAcrylicSurface;
    private readonly Border _surfaceBorder;
    private readonly Grid _contentHost;
    private readonly ScrollViewer _scrollViewer;
    private readonly StackPanel _rowsPanel;
    private readonly VerticalOverlayScrollbar _verticalScrollbar;
    private readonly Grid _emptyStatePanel;
    private readonly TextBlock _emptyStateText;
    private readonly NotificationToastOverlay _toastOverlay;

    private const int MaxRowIconCacheEntries = 64;

    private readonly List<RowVisual> _renderedRows = new();
    private readonly Dictionary<string, BitmapImage> _rowIconCache = new(StringComparer.OrdinalIgnoreCase);

    private AlwaysActiveDesktopAcrylicBackdrop? _acrylicBackdrop;
    private ThemePalette _palette;
    private string? _fontUri;
    private bool _isVisible;
    private bool _isClosingForShutdown;
    private long? _hoveredPasteId;
    private long? _pressedPasteId;

    private sealed class RowVisual
    {
        public required PasteCardViewModel Card { get; set; }
        public required Border Root { get; init; }
        public required TextBlock TitleText { get; init; }
    }

    public FloatingPastePanelWindow(
        PastePanelStore store,
        LocaleStore localeStore,
        NotificationStore notificationStore,
        ThemePalette initialPalette,
        string? initialFontUri,
        Action<PasteCardViewModel> onRowClick,
        Action onWindowHideRequested,
        Func<ICrossPasteHost?>? getActiveHost = null)
    {
        _store = store;
        _localeStore = localeStore;
        _notificationStore = notificationStore;
        _palette = initialPalette;
        _fontUri = initialFontUri;
        _onRowClick = onRowClick;
        _onWindowHideRequested = onWindowHideRequested;
        _getActiveHost = getActiveHost;

        Title = PastePanelMetrics.PanelWindowTitle;

        _rowsPanel = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Hidden,
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Content = _rowsPanel,
        };
        _scrollViewer.ViewChanged += ScrollViewer_ViewChanged;

        _verticalScrollbar = new VerticalOverlayScrollbar();
        _verticalScrollbar.Attach(_scrollViewer, _rowsPanel);

        _emptyStateText = new TextBlock
        {
            FontSize = 14,
            TextWrapping = TextWrapping.Wrap,
            TextAlignment = TextAlignment.Center,
            MaxLines = 3,
            MaxWidth = PastePanelMetrics.PanelWidth * 0.8,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _emptyStatePanel = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            Visibility = Visibility.Collapsed,
            Children = { _emptyStateText },
        };

        _toastOverlay = new NotificationToastOverlay(
            _notificationStore,
            _palette,
            topPadding: 8.0,
            horizontalMargin: 8.0,
            minWidth: 220.0,
            maxWidth: PastePanelMetrics.PanelWidth - 16.0);

        _contentHost = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        _contentHost.Children.Add(_scrollViewer);
        _contentHost.Children.Add(_emptyStatePanel);
        _contentHost.Children.Add(_verticalScrollbar);
        _contentHost.Children.Add(_toastOverlay);

        _useAcrylicSurface = Win32Interop.SupportsWindows11Blur && DesktopAcrylicController.IsSupported();

        // Windows 11 DWM rounds top-level windows at 8 epx; matching inner corner radius hugs the
        // rounded DWM perimeter seamlessly while Win10 clips at 12 epx via SetWindowRgn.
        var cornerRadius = Win32Interop.SupportsWindows11Blur ? 8.0 : PastePanelMetrics.PanelCornerRadius;
        _surfaceBorder = new Border
        {
            CornerRadius = new CornerRadius(cornerRadius),
            BorderThickness = new Thickness(1),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            AllowFocusOnInteraction = false,
            Child = _contentHost,
        };
        _surfaceBorder.PointerExited += SurfaceBorder_PointerExited;

        Content = _surfaceBorder;

        _hwnd = WindowNative.GetWindowHandle(this);
        ConfigureNonActivatingWindow();

        _store.StateChanged += OnStoreStateChanged;
        ApplyAppearance(_palette, _fontUri);
    }

    public nint Hwnd => _hwnd;
    public bool IsWindowVisible => _isVisible;

    public void ShowAt(PixelRect rect, double dpiScale)
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        _hoveredPasteId = null;
        _pressedPasteId = null;
        if (_useAcrylicSurface && _acrylicBackdrop is null)
        {
            _acrylicBackdrop = new AlwaysActiveDesktopAcrylicBackdrop(_palette);
            SystemBackdrop = _acrylicBackdrop;
        }
        _scrollViewer.ChangeView(null, 0, null, disableAnimation: true);
        _verticalScrollbar.ResetVisibility();

        Win32Interop.ApplyNonActivatingToolWindowStyle(_hwnd);
        ApplyCornerStyling(rect, dpiScale);
        Win32Interop.ShowWindowNoActivateTopMost(_hwnd, rect);
        Win32Interop.InstallNoActivateSubclassTree(_hwnd);
        _isVisible = true;
        _verticalScrollbar.SyncFromScrollViewer(revealIfOffsetChanged: false);
    }

    public void MoveTo(PixelRect rect, double dpiScale)
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        ApplyCornerStyling(rect, dpiScale);
        Win32Interop.MoveResizeNoActivateTopMost(_hwnd, rect);
    }

    public void HideWindow()
    {
        var wasVisible = _isVisible;
        _isVisible = false;
        _hoveredPasteId = null;
        _pressedPasteId = null;
        _verticalScrollbar.ResetVisibility();
        _rowsPanel.Children.Clear();
        _renderedRows.Clear();
        _renderedRows.TrimExcess();
        _rowIconCache.Clear();
        _rowIconCache.TrimExcess();
        if (_useAcrylicSurface && _acrylicBackdrop is not null)
        {
            SystemBackdrop = null;
            _acrylicBackdrop = null;
        }
        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
        if (wasVisible)
        {
            MemoryPressureReleaser.TryReclaimOnHide(_getActiveHost?.Invoke(), MemoryReclaimScope.SecondaryWindow);
        }
    }

    public void ApplyAppearance(ThemePalette palette, string? fontUri)
    {
        _palette = palette;
        _fontUri = fontUri;

        _surfaceBorder.RequestedTheme = palette.IsDark ? ElementTheme.Dark : ElementTheme.Light;
        _surfaceBorder.FlowDirection = _localeStore.IsRightToLeft
            ? FlowDirection.RightToLeft
            : FlowDirection.LeftToRight;

        if (_useAcrylicSurface)
        {
            _acrylicBackdrop?.UpdateAppearance(palette);
            _surfaceBorder.Background = new SolidColorBrush(Colors.Transparent);
            _surfaceBorder.BorderBrush = ThemeBrushHelper.BrushFromArgb(
                palette.Scheme.OnSurface,
                palette.IsDark ? 0.12 : 0.10);
        }
        else
        {
            _surfaceBorder.Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.GeneralBackground);
            _surfaceBorder.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBorder);
        }

        if (Win32Interop.SupportsWindows11Blur)
        {
            Win32Interop.ApplyPastePanelDwmChrome(_hwnd, palette.IsDark);
        }

        _emptyStateText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant);
        ThemeBrushHelper.ApplyFontFamily(_emptyStateText, fontUri);
        _emptyStateText.Text = _localeStore.T("no_pasteboard_activity_detected_yet");

        _verticalScrollbar.UpdateTheme(palette);
        _toastOverlay.UpdateAppearance(palette, fontUri);
        if (_isVisible)
        {
            RebuildRows(forceRebuild: true);
        }
    }

    public void CloseForShutdown()
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        _isClosingForShutdown = true;
        _isVisible = false;
        _store.StateChanged -= OnStoreStateChanged;
        _scrollViewer.ViewChanged -= ScrollViewer_ViewChanged;
        _surfaceBorder.PointerExited -= SurfaceBorder_PointerExited;
        _verticalScrollbar.Detach();
        _toastOverlay.Detach();
        SystemBackdrop = null;
        _acrylicBackdrop = null;
        Win32Interop.RemoveNoActivateSubclassTree(_hwnd);
        Close();
    }

    private void ConfigureNonActivatingWindow()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);

        ExtendsContentIntoTitleBar = true;

        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = true;
            presenter.IsResizable = false;
            presenter.IsMinimizable = false;
            presenter.IsMaximizable = false;
            presenter.SetBorderAndTitleBar(hasBorder: false, hasTitleBar: false);
        }

        if (_useAcrylicSurface)
        {
            _acrylicBackdrop = new AlwaysActiveDesktopAcrylicBackdrop(_palette);
            SystemBackdrop = _acrylicBackdrop;
        }

        Win32Interop.ApplyNonActivatingToolWindowStyle(_hwnd);
        if (Win32Interop.SupportsWindows11Blur)
        {
            Win32Interop.ApplyPastePanelDwmChrome(_hwnd, _palette.IsDark);
        }
        Win32Interop.InstallNoActivateSubclass(_hwnd);

        appWindow.Closing += (_, args) =>
        {
            if (!_isClosingForShutdown)
            {
                args.Cancel = true;
                _onWindowHideRequested();
            }
        };
    }

    private void ApplyCornerStyling(PixelRect rect, double dpiScale)
    {
        if (Win32Interop.SupportsWindows11Blur)
        {
            Win32Interop.ApplyPastePanelDwmChrome(_hwnd, _palette.IsDark);
        }
        else
        {
            var radiusPx = PastePanelMetrics.ScaleDipToPixels(PastePanelMetrics.PanelCornerRadius, dpiScale);
            Win32Interop.ApplyRoundRectRegion(_hwnd, rect.Width, rect.Height, radiusPx);
        }
    }

    private void SurfaceBorder_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        if (_hoveredPasteId is null && _pressedPasteId is null)
        {
            return;
        }

        _hoveredPasteId = null;
        _pressedPasteId = null;
        var highlightedId = _store.HighlightedPasteId;
        foreach (var visual in _renderedRows)
        {
            ApplyRowStateBrush(visual, visual.Card.Id == highlightedId);
        }
    }

    private void OnStoreStateChanged()
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        RebuildRows(forceRebuild: false);
    }

    private void RebuildRows(bool forceRebuild)
    {
        var items = _store.Items;
        var isEmpty = items.Count == 0;
        _emptyStatePanel.Visibility = isEmpty ? Visibility.Visible : Visibility.Collapsed;
        _scrollViewer.Visibility = isEmpty ? Visibility.Collapsed : Visibility.Visible;

        if (isEmpty)
        {
            _rowsPanel.Children.Clear();
            _renderedRows.Clear();
            _verticalScrollbar.ResetVisibility();
            return;
        }

        if (!forceRebuild && HasSameRowIdentities(items))
        {
            RefreshRowHighlightsAndTitles(items);
            return;
        }

        if (!forceRebuild && IsPureTailAppend(items))
        {
            var appendFont = ThemeBrushHelper.ResolveFontFamily(_fontUri);
            var appendHighlightedId = _store.HighlightedPasteId;
            for (var i = _renderedRows.Count; i < items.Count; i++)
            {
                var card = items[i];
                var row = BuildRowVisual(card, appendFont, card.Id == appendHighlightedId);
                _renderedRows.Add(row);
                _rowsPanel.Children.Add(row.Root);
            }
            return;
        }

        _rowsPanel.Children.Clear();
        _renderedRows.Clear();

        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var highlightedId = _store.HighlightedPasteId;

        foreach (var card in items)
        {
            var row = BuildRowVisual(card, fontFamily, card.Id == highlightedId);
            _renderedRows.Add(row);
            _rowsPanel.Children.Add(row.Root);
        }
    }

    private bool IsPureTailAppend(IReadOnlyList<PasteCardViewModel> items)
    {
        if (_renderedRows.Count == 0 || items.Count <= _renderedRows.Count)
        {
            return false;
        }

        for (var i = 0; i < _renderedRows.Count; i++)
        {
            var prev = _renderedRows[i].Card;
            var next = items[i];
            if (prev.Id != next.Id
                || prev.Kind != next.Kind
                || prev.IsLoading != next.IsLoading
                || !string.Equals(prev.SourceIconPath, next.SourceIconPath, StringComparison.Ordinal))
            {
                return false;
            }
        }

        return true;
    }

    private bool HasSameRowIdentities(IReadOnlyList<PasteCardViewModel> items)
    {
        if (items.Count != _renderedRows.Count)
        {
            return false;
        }

        for (var i = 0; i < items.Count; i++)
        {
            var prev = _renderedRows[i].Card;
            var next = items[i];
            if (prev.Id != next.Id
                || prev.Kind != next.Kind
                || prev.IsLoading != next.IsLoading
                || !string.Equals(prev.SourceIconPath, next.SourceIconPath, StringComparison.Ordinal))
            {
                return false;
            }
        }

        return true;
    }

    private void RefreshRowHighlightsAndTitles(IReadOnlyList<PasteCardViewModel> items)
    {
        var highlightedId = _store.HighlightedPasteId;
        for (var i = 0; i < items.Count; i++)
        {
            var visual = _renderedRows[i];
            var card = items[i];
            visual.Card = card;

            var typeName = LocalizedPasteKindName(card.Kind);
            var title = DisplayTextBounds.BoundedLabel(
                PastePanelRowFormatter.FormatRowTitle(card, typeName));
            if (!string.Equals(visual.TitleText.Text, title, StringComparison.Ordinal))
            {
                visual.TitleText.Text = title;
            }

            ApplyRowStateBrush(visual, isHighlighted: card.Id == highlightedId);
        }
    }

    private RowVisual BuildRowVisual(
        PasteCardViewModel card,
        FontFamily fontFamily,
        bool isHighlighted)
    {
        var typeName = LocalizedPasteKindName(card.Kind);
        var title = DisplayTextBounds.BoundedLabel(
            PastePanelRowFormatter.FormatRowTitle(card, typeName));

        var rowGrid = new Grid
        {
            ColumnSpacing = PastePanelMetrics.RowIconTextSpacing,
            VerticalAlignment = VerticalAlignment.Center,
        };
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var icon = BuildRowIcon(card);
        Grid.SetColumn(icon, 0);
        rowGrid.Children.Add(icon);

        var titleText = new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            MaxLines = 1,
            TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(titleText, 1);
        rowGrid.Children.Add(titleText);

        var root = new Border
        {
            Height = PastePanelMetrics.RowHeight,
            Padding = new Thickness(PastePanelMetrics.RowHorizontalPadding, 0, PastePanelMetrics.RowHorizontalPadding, 0),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Background = new SolidColorBrush(Colors.Transparent),
            AllowFocusOnInteraction = false,
            Child = rowGrid,
        };

        var visual = new RowVisual
        {
            Card = card,
            Root = root,
            TitleText = titleText,
        };
        ApplyRowStateBrush(visual, isHighlighted);

        root.PointerEntered += (_, _) =>
        {
            _hoveredPasteId = visual.Card.Id;
            ApplyRowStateBrush(visual, visual.Card.Id == _store.HighlightedPasteId);
        };
        root.PointerExited += (_, _) =>
        {
            if (_hoveredPasteId == visual.Card.Id)
            {
                _hoveredPasteId = null;
            }
            if (_pressedPasteId == visual.Card.Id)
            {
                _pressedPasteId = null;
            }
            ApplyRowStateBrush(visual, visual.Card.Id == _store.HighlightedPasteId);
        };
        root.PointerPressed += (_, e) =>
        {
            var props = e.GetCurrentPoint(root).Properties;
            if (props.IsLeftButtonPressed)
            {
                _pressedPasteId = visual.Card.Id;
                ApplyRowStateBrush(visual, visual.Card.Id == _store.HighlightedPasteId);
                e.Handled = true;
            }
        };
        root.PointerCanceled += (_, _) =>
        {
            if (_pressedPasteId == visual.Card.Id)
            {
                _pressedPasteId = null;
                ApplyRowStateBrush(visual, visual.Card.Id == _store.HighlightedPasteId);
            }
        };
        root.PointerReleased += (_, e) =>
        {
            if (_pressedPasteId == visual.Card.Id)
            {
                _pressedPasteId = null;
                ApplyRowStateBrush(visual, visual.Card.Id == _store.HighlightedPasteId);
                e.Handled = true;
                _onRowClick(visual.Card);
            }
        };

        return visual;
    }

    private FrameworkElement BuildRowIcon(PasteCardViewModel card)
    {
        if (!string.IsNullOrWhiteSpace(card.SourceIconPath) && File.Exists(card.SourceIconPath))
        {
            try
            {
                if (!_rowIconCache.TryGetValue(card.SourceIconPath, out var bitmap))
                {
                    if (_rowIconCache.Count >= MaxRowIconCacheEntries)
                    {
                        _rowIconCache.Clear();
                    }
                    bitmap = new BitmapImage(new Uri(card.SourceIconPath))
                    {
                        DecodePixelWidth = 64,
                    };
                    _rowIconCache[card.SourceIconPath] = bitmap;
                }
                var image = new Image
                {
                    Source = bitmap,
                    Width = PastePanelMetrics.RowIconSize,
                    Height = PastePanelMetrics.RowIconSize,
                    Stretch = Stretch.Uniform,
                };
                var container = new Border
                {
                    Width = PastePanelMetrics.RowIconSize,
                    Height = PastePanelMetrics.RowIconSize,
                    CornerRadius = new CornerRadius(4),
                    VerticalAlignment = VerticalAlignment.Center,
                    Child = image,
                };
                image.ImageFailed += (_, _) =>
                {
                    if (!_isClosingForShutdown)
                    {
                        container.Child = BuildDefaultTypeIcon(card.Kind);
                    }
                };
                return container;
            }
            catch
            {
                // Fall back to paste-type vector icon if cached source icon fails to decode.
            }
        }

        return BuildDefaultTypeIcon(card.Kind);
    }

    private FrameworkElement BuildDefaultTypeIcon(PasteKind kind)
    {
        var iconColors = ThemePaletteHelper.DefaultTypeIconColors(_palette, kind);
        return new CrossPasteIconView
        {
            Icon = ThemeBrushHelper.IconForKind(kind),
            IconSize = PastePanelMetrics.RowIconSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(iconColors.Color),
            VerticalAlignment = VerticalAlignment.Center,
        };
    }

    private void ApplyRowStateBrush(RowVisual visual, bool isHighlighted)
    {
        if (isHighlighted)
        {
            visual.Root.Background = _useAcrylicSurface
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer, 0.88)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer);
            visual.TitleText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer);
        }
        else if (_pressedPasteId == visual.Card.Id)
        {
            visual.Root.Background = ThemeBrushHelper.BrushFromArgb(
                _palette.Scheme.OnSurface,
                _palette.IsDark ? 0.14 : 0.11);
            visual.TitleText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        }
        else if (_hoveredPasteId == visual.Card.Id)
        {
            visual.Root.Background = ThemeBrushHelper.BrushFromArgb(
                _palette.Scheme.OnSurface,
                _palette.IsDark ? 0.08 : 0.06);
            visual.TitleText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        }
        else
        {
            visual.Root.Background = new SolidColorBrush(Colors.Transparent);
            visual.TitleText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        }
    }

    private void ScrollViewer_ViewChanged(object? sender, ScrollViewerViewChangedEventArgs e)
    {
        CheckLoadMoreThreshold();
    }

    private void CheckLoadMoreThreshold()
    {
        if (!_store.HasMore || _store.IsLoadingMore)
        {
            return;
        }

        var count = _store.Items.Count;
        var viewportHeight = _scrollViewer.ViewportHeight;
        if (count == 0 || viewportHeight <= 0)
        {
            return;
        }

        // Mirrors Kotlin PastePanelContent.kt (`last >= totalItemsCount - 5`).
        var lastVisibleIndex = (int)Math.Floor(
            (_scrollViewer.VerticalOffset + viewportHeight) / PastePanelMetrics.RowHeight);
        if (lastVisibleIndex >= count - PastePanelMetrics.LoadMoreThreshold)
        {
            _store.LoadMore();
        }
    }

    private string LocalizedPasteKindName(PasteKind kind) => kind switch
    {
        PasteKind.Text => _localeStore.T("text"),
        PasteKind.Html => _localeStore.T("html"),
        PasteKind.Rtf => _localeStore.T("rtf"),
        PasteKind.Url => _localeStore.T("url"),
        PasteKind.Image => _localeStore.T("image"),
        PasteKind.File => _localeStore.T("file"),
        PasteKind.Color => _localeStore.T("color"),
        _ => SearchWindowMetrics.DefaultTypeTitle(kind),
    };
}
