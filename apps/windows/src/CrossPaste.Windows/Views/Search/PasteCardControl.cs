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

internal sealed record PasteCardCallbacks(
    Action<long, bool> OnSelect,
    Action<long, bool> OnDoubleTap,
    Action<bool> OnDragStateChanged,
    Action<long> OnCopy,
    Action<long> OnCut,
    Action<long> OnEdit,
    Action<long> OnOpen,
    Action<long> OnOpenDetail,
    Action<long> OnExtractText,
    Func<PasteKind, IReadOnlyList<PluginContributedMenuItem>> GetPluginMenuItems,
    Action<string, long, string?> OnRunPlugin,
    Action<long> OnDelete,
    Action<long?> OnEditingTitleChanged,
    Func<long, string, Task<bool>> OnCommitTitleAsync,
    Func<long, IReadOnlySet<long>?> OnGetCachedPasteTags,
    Func<long, Task<IReadOnlySet<long>>> OnLoadPasteTagsAsync,
    Func<long, long, Task> OnTogglePasteTagAsync,
    Func<Task<IReadOnlyList<ConnectedDeviceViewModel>>> OnLoadConnectedDevicesAsync,
    Func<long, string, Task> OnSyncToDeviceAsync,
    Func<long, Task<PasteDetailViewModel?>> OnLoadPasteDetailAsync);

/// <summary>
/// 1:1 native WinUI 3 port of Kotlin <c>SidePasteItemView</c> + <c>SidePasteLayoutView</c> +
/// <c>SidePasteTitleView</c> + <c>SidePreviewView</c> + <c>PreSidePreviewView</c> +
/// <c>Top9IndexView</c> + <c>DesktopPasteMenuService</c>.
/// </summary>
internal sealed partial class PasteCardControl : UserControl
{
    private readonly Border _cardContainer;
    private readonly Grid _cardSurfaceHost;
    private readonly Grid _cardLayout;
    private readonly Border _selectionOverlay;
    private readonly Grid _rootGrid;
    private readonly Border _headerBorder;
    private readonly StackPanel _titleColumn;
    private readonly TextBlock _titleText;
    private readonly TextBox _titleEditBox;
    private readonly TextBlock _relativeTimeText;
    private readonly ContentPresenter _headerIconHost;
    private readonly ContentPresenter _bodyHost;
    private readonly Border _top9Badge;
    private readonly TextBlock _top9Text;

    private readonly TitleEditCommitter _titleCommitter = new();
    private readonly ScaleTransform _dragScaleTransform = new() { ScaleX = 1.0, ScaleY = 1.0 };

    private PasteCardViewModel _card;
    private int _index;
    private SearchWindowMetrics _metrics;
    private ThemePalette _palette;
    private LocaleStore _localeStore;
    private IReadOnlyList<PasteTagViewModel> _allTags;
    private IReadOnlyList<ConnectedDeviceViewModel> _connectedDevices;
    private PasteCardCallbacks _callbacks;

    private bool _isSelected;
    private bool _isHovered;
    private bool _isEditingTitle;
    private bool _showTop9;
    private bool _isPanelVisible = true;
    private bool _lastPressWasShift;
    private Point? _lastPressPosition;
    private bool _isDragActive;
    private int _dragSessionGeneration;
    private SoftwareBitmap? _activeDragPreviewBitmap;

    private PasteSyncProgressItem? _syncProgress;
    private PreSidePreviewView? _loadingView;
    private BitmapImage? _activeAnimatedBitmap;
    private AnimatedFramePlayer? _activeFramePlayer;

    private uint? _extractedHeaderArgb;
    private int _headerIconLoadGeneration;
    private int _bodyLoadGeneration;
    private int _titleEditGeneration;
    private bool _titleCommitInFlight;
    private CancellationTokenSource? _loadCts;

    private CancellationToken GetOrCreateLoadToken()
    {
        _loadCts ??= new CancellationTokenSource();
        return _loadCts.Token;
    }

    private void CancelAndDisposeLoadCts()
    {
        var cts = _loadCts;
        _loadCts = null;
        if (cts is not null)
        {
            try
            {
                cts.Cancel();
            }
            catch
            {
                // Ignore best-effort cancellation errors during teardown.
            }
            cts.Dispose();
        }
    }

    private double _appliedCardSize = -1;
    private double _appliedTitleHeight = -1;
    private bool? _appliedThemeIsDark;
    private string? _appliedFontUri;
    private uint? _appliedHeaderBgArgb;
    private string? _appliedDisplayTitle;
    private string? _appliedRelativeTime;
    private int _appliedTop9Index = -1;
    private bool? _appliedTop9Visible;
    private HeaderIconSignature? _appliedHeaderIconSig;
    private BodyContentSignature? _appliedBodySig;
    private BorderVisualState? _appliedBorderState;

    private readonly record struct HeaderIconSignature(
        string? SourceIconPath,
        PasteKind Kind,
        double CardSize,
        double CardTitleHeight,
        bool IsDark);

    private readonly record struct BodyContentSignature(
        long CardId,
        bool IsLoading,
        PasteKind Kind,
        string? Preview,
        int? ColorArgb,
        int? RichBackgroundArgb,
        string? RichPreviewHtml,
        string? RichPreviewRtf,
        uint? CharCount,
        string? ThumbnailPath,
        string? UrlTitle,
        string? UrlRaw,
        uint? ImageWidth,
        uint? ImageHeight,
        long SizeBytes,
        string? PrimaryFileName,
        string? PrimaryFilePath,
        string? ExternalFolderName,
        uint? FileCount,
        bool IsDark,
        string LocaleCode,
        ulong LocaleRevision,
        string? FontUri,
        double CardSize);

    private readonly record struct BorderVisualState(bool IsSelected, bool IsHovered, bool IsDark);

    public PasteCardControl(
        PasteCardViewModel card,
        int index,
        SearchWindowMetrics metrics,
        ThemePalette palette,
        LocaleStore localeStore,
        IReadOnlyList<PasteTagViewModel> allTags,
        IReadOnlyList<ConnectedDeviceViewModel> connectedDevices,
        PasteCardCallbacks callbacks,
        string? fontUri = null,
        UIElement? shadowReceiver = null)
    {
        _card = card;
        _index = index;
        _metrics = metrics;
        _palette = palette;
        _localeStore = localeStore;
        _allTags = allTags;
        _connectedDevices = connectedDevices;
        _callbacks = callbacks;

        _titleText = new TextBlock
        {
            FontSize = metrics.CardTitleFontSize,
            FontWeight = FontWeights.Medium,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            IsTextSelectionEnabled = false,
        };
        _titleText.Tapped += TitleText_Tapped;

        // Chromeless inline title editor matching Kotlin SidePasteTitleView BasicTextField
        // and macOS InlineTitleTextField (transparent fill, zero border, contrast text/selection).
        _titleEditBox = new TextBox
        {
            Style = Application.Current.Resources["CrossPasteInlineTagTextBoxStyle"] as Style,
            FontSize = metrics.CardTitleFontSize,
            FontWeight = FontWeights.Medium,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
            AcceptsReturn = false,
            TextWrapping = TextWrapping.NoWrap,
            Visibility = Visibility.Collapsed,
        };
        _titleEditBox.KeyDown += TitleEditBox_KeyDown;
        _titleEditBox.LostFocus += TitleEditBox_LostFocus;

        _relativeTimeText = new TextBlock
        {
            FontSize = metrics.CardTimeFontSize,
            FontWeight = FontWeights.Light,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            Visibility = Visibility.Collapsed,
        };

        _titleColumn = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Spacing = metrics.CardTitleSpacing,
            Margin = new Thickness(0, 0, 8, 0),
        };
        _titleColumn.Children.Add(_titleText);
        _titleColumn.Children.Add(_titleEditBox);
        _titleColumn.Children.Add(_relativeTimeText);

        _headerIconHost = new ContentPresenter
        {
            VerticalAlignment = VerticalAlignment.Stretch,
            HorizontalAlignment = HorizontalAlignment.Right,
            IsHitTestVisible = false,
        };

        var headerGrid = new Grid
        {
            Padding = new Thickness(16, 0, 0, 0),
            ColumnSpacing = 0,
        };
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(_titleColumn, 0);
        Grid.SetColumn(_headerIconHost, 1);
        headerGrid.Children.Add(_titleColumn);
        headerGrid.Children.Add(_headerIconHost);

        _headerBorder = new Border
        {
            CornerRadius = new CornerRadius(
                SearchWindowMetrics.CardCornerRadius,
                SearchWindowMetrics.CardCornerRadius,
                0,
                0),
            Child = headerGrid,
        };

        _bodyHost = new ContentPresenter
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _cardLayout = new Grid();
        _cardLayout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(metrics.CardTitleHeight) });
        _cardLayout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(_headerBorder, 0);
        Grid.SetRow(_bodyHost, 1);
        _cardLayout.Children.Add(_headerBorder);
        _cardLayout.Children.Add(_bodyHost);

        _cardSurfaceHost = new Grid();
        _cardSurfaceHost.Children.Add(_cardLayout);

        _cardContainer = new Border
        {
            CornerRadius = new CornerRadius(SearchWindowMetrics.CardCornerRadius),
            BorderThickness = new Thickness(0),
            Child = _cardSurfaceHost,
        };
        if (shadowReceiver is not null)
        {
            var shadow = new ThemeShadow();
            shadow.Receivers.Add(shadowReceiver);
            _cardContainer.Shadow = shadow;
            _cardContainer.Translation = new Vector3(0, 0, 4);
        }

        // Overlay stroke sharing the exact outer CardSize bounds and CardCornerRadius with
        // _cardContainer (matching macOS strokeBorder and Kotlin Modifier.clip + Modifier.border),
        // so the 3 epx selection border sits completely flush with the card's rounded corners.
        _selectionOverlay = new Border
        {
            CornerRadius = new CornerRadius(SearchWindowMetrics.CardCornerRadius),
            BorderThickness = new Thickness(0.5),
            BorderBrush = new SolidColorBrush(Colors.Transparent),
            IsHitTestVisible = false,
        };

        _top9Text = new TextBlock
        {
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = new SolidColorBrush(Colors.White),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _top9Badge = new Border
        {
            MinWidth = 20,
            Height = 16,
            Padding = new Thickness(2, 0, 2, 0),
            CornerRadius = new CornerRadius(2),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(16, 0, 0, 8),
            Visibility = Visibility.Collapsed,
            IsHitTestVisible = false,
            Child = _top9Text,
        };

        _rootGrid = new Grid
        {
            RenderTransformOrigin = new Point(0.5, 0.5),
            RenderTransform = _dragScaleTransform,
        };
        _rootGrid.Children.Add(_cardContainer);
        _rootGrid.Children.Add(_selectionOverlay);
        _rootGrid.Children.Add(_top9Badge);
        _rootGrid.DragStarting += Card_DragStarting;
        _rootGrid.DropCompleted += Card_DropCompleted;

        Content = _rootGrid;

        PointerEntered += (_, _) =>
        {
            _isHovered = true;
            UpdateBorderVisual();
        };
        PointerExited += (_, _) =>
        {
            _isHovered = false;
            UpdateBorderVisual();
        };
        PointerPressed += Card_PointerPressed;
        DoubleTapped += Card_DoubleTapped;
        Loaded += Card_Loaded;
        Unloaded += Card_Unloaded;

        var flyout = new MenuFlyout();
        flyout.Opening += ContextFlyout_Opening;
        _rootGrid.ContextFlyout = flyout;
        // Caller attaches this control to the visual tree (so XamlRoot carries the true HiDPI
        // RasterizationScale) before invoking BindData once — avoiding double binding and 1x decodes.
    }

    public long PasteId => _card.Id;

    public bool IsEditingTitle => _isEditingTitle;

    public bool HasActiveTitleEditSession => _isEditingTitle || _titleCommitInFlight;

    public void BindData(
        PasteCardViewModel card,
        int index,
        SearchWindowMetrics metrics,
        ThemePalette palette,
        LocaleStore localeStore,
        IReadOnlyList<PasteTagViewModel> allTags,
        IReadOnlyList<ConnectedDeviceViewModel> connectedDevices,
        bool isSelected,
        bool showTop9,
        string relativeTime,
        PasteSyncProgressItem? syncProgress = null,
        bool isPanelVisible = true,
        string? fontUri = null,
        bool forceRebind = false)
    {
        _card = card;
        _index = index;
        _metrics = metrics;
        _palette = palette;
        _localeStore = localeStore;
        _allTags = allTags;
        _connectedDevices = connectedDevices;
        _isSelected = isSelected;
        _showTop9 = showTop9;
        _syncProgress = syncProgress;
        _isPanelVisible = isPanelVisible;
        UpdateCanDrag();

        if (forceRebind || !string.Equals(_appliedFontUri, fontUri, StringComparison.Ordinal))
        {
            _appliedFontUri = fontUri;
            var resolvedFont = ThemeBrushHelper.ResolveFontFamily(fontUri);
            FontFamily = resolvedFont;
            _titleText.FontFamily = resolvedFont;
            _titleEditBox.FontFamily = resolvedFont;
            _relativeTimeText.FontFamily = resolvedFont;
            _top9Text.FontFamily = resolvedFont;
        }

        if (forceRebind || Math.Abs(_appliedCardSize - metrics.CardSize) > 0.01)
        {
            _appliedCardSize = metrics.CardSize;
            Width = metrics.CardSize;
            Height = metrics.CardSize;
            _rootGrid.Width = metrics.CardSize;
            _rootGrid.Height = metrics.CardSize;
        }

        if (forceRebind || Math.Abs(_appliedTitleHeight - metrics.CardTitleHeight) > 0.01)
        {
            _appliedTitleHeight = metrics.CardTitleHeight;
            if (_cardLayout.RowDefinitions.Count > 0)
            {
                _cardLayout.RowDefinitions[0].Height = new GridLength(metrics.CardTitleHeight);
            }
            _headerIconHost.Height = metrics.CardTitleHeight;
            _titleText.FontSize = metrics.CardTitleFontSize;
            _titleEditBox.FontSize = metrics.CardTitleFontSize;
            _relativeTimeText.FontSize = metrics.CardTimeFontSize;
            _titleColumn.Spacing = metrics.CardTitleSpacing;
        }

        if (forceRebind || _appliedThemeIsDark != palette.IsDark)
        {
            _appliedThemeIsDark = palette.IsDark;
            _cardContainer.Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground);
            _top9Badge.Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.ImportantColor);
            _top9Text.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimary);
        }

        if (card.IsLoading)
        {
            _cardLayout.Visibility = Visibility.Collapsed;
            if (_loadingView is null)
            {
                _loadingView = new PreSidePreviewView(metrics, palette, syncProgress);
                _loadingView.SetPanelVisibility(_isPanelVisible);
                _cardSurfaceHost.Children.Add(_loadingView);
            }
            else
            {
                _loadingView.Visibility = Visibility.Visible;
                _loadingView.UpdateThemeAndMetrics(metrics, palette);
                _loadingView.UpdateSyncProgress(syncProgress);
                _loadingView.SetPanelVisibility(_isPanelVisible);
            }

            StopAndClearAnimatedMedia();
        }
        else
        {
            if (_loadingView is not null)
            {
                _loadingView.SetPanelVisibility(false);
                _loadingView.Visibility = Visibility.Collapsed;
            }
            _cardLayout.Visibility = Visibility.Visible;

            var displayTitle = DisplayTextBounds.BoundedLabel(GetDisplayTitle());
            if (forceRebind || !string.Equals(_appliedDisplayTitle, displayTitle, StringComparison.Ordinal))
            {
                _appliedDisplayTitle = displayTitle;
                _titleText.Text = displayTitle;
                ToolTipService.SetToolTip(_titleText, displayTitle);
            }

            if (forceRebind || !string.Equals(_appliedRelativeTime, relativeTime, StringComparison.Ordinal))
            {
                _appliedRelativeTime = relativeTime;
                _relativeTimeText.Text = relativeTime;
                _relativeTimeText.Visibility = string.IsNullOrEmpty(relativeTime)
                    ? Visibility.Collapsed
                    : Visibility.Visible;
            }

            var headerIconSig = new HeaderIconSignature(
                card.SourceIconPath,
                card.Kind,
                metrics.CardSize,
                metrics.CardTitleHeight,
                palette.IsDark);

            if (forceRebind || _appliedHeaderIconSig != headerIconSig)
            {
                _appliedHeaderIconSig = headerIconSig;
                UpdateHeaderIconAndExtractedColor(card, palette, metrics);
            }
            else
            {
                ApplyHeaderColors(ResolveEffectiveHeaderBackgroundArgb(card, palette));
            }

            var localeSnap = localeStore.Snapshot;
            var bodySig = new BodyContentSignature(
                card.Id,
                card.IsLoading,
                card.Kind,
                card.Preview,
                card.ColorArgb,
                card.RichBackgroundArgb,
                card.RichPreviewHtml,
                card.RichPreviewRtf,
                card.CharCount,
                card.ThumbnailPath,
                card.UrlTitle,
                card.UrlRaw,
                card.ImageWidth,
                card.ImageHeight,
                card.SizeBytes,
                card.PrimaryFileName,
                card.PrimaryFilePath,
                card.ExternalFolderName,
                card.FileCount,
                palette.IsDark,
                localeSnap.Locale,
                localeSnap.Revision,
                fontUri,
                metrics.CardSize);

            if (forceRebind || _appliedBodySig != bodySig)
            {
                _appliedBodySig = bodySig;
                _bodyHost.Content = BuildContentArea(card, palette, localeStore, metrics);
            }
        }

        if (forceRebind || _appliedTop9Index != index)
        {
            _appliedTop9Index = index;
            _top9Text.Text = $"#{index + 1}";
        }

        var top9Visible = showTop9 && index < 9;
        if (forceRebind || _appliedTop9Visible != top9Visible)
        {
            _appliedTop9Visible = top9Visible;
            _top9Badge.Visibility = top9Visible ? Visibility.Visible : Visibility.Collapsed;
        }

        UpdateBorderVisual(forceRebind);
    }

    public void UpdateSyncProgress(PasteSyncProgressItem? progress)
    {
        _syncProgress = progress;
        if (_card.IsLoading && _loadingView is not null)
        {
            _loadingView.UpdateSyncProgress(progress);
        }
    }

    private bool ShouldPlayAnimations => _isPanelVisible && IsLoaded;

    public void SetPanelVisibility(bool isVisible)
    {
        _isPanelVisible = isVisible;
        if (!isVisible)
        {
            EndDragState();
        }
        ApplyAnimationPlaybackState(ShouldPlayAnimations);
    }

    /// <summary>
    /// Cancels in-flight asynchronous media loads and stops/disposes any active animations when
    /// the card is permanently evicted from the strip.
    /// </summary>
    public void DetachFromStrip()
    {
        _headerIconLoadGeneration++;
        _bodyLoadGeneration++;
        _titleEditGeneration++;
        CancelAndDisposeLoadCts();
        if (_isEditingTitle)
        {
            _isEditingTitle = false;
            _titleEditBox.Visibility = Visibility.Collapsed;
            _titleText.Visibility = Visibility.Visible;
            _callbacks.OnEditingTitleChanged(null);
        }
        StopAndClearAnimatedMedia();
        if (_loadingView is not null)
        {
            _loadingView.SetPanelVisibility(false);
            _cardSurfaceHost.Children.Remove(_loadingView);
            _loadingView = null;
        }
        _bodyHost.Content = null;
        _headerIconHost.Content = null;
        EndDragState();
        _isHovered = false;
        _extractedHeaderArgb = null;
        _appliedHeaderBgArgb = null;
        _appliedHeaderIconSig = null;
        _appliedBodySig = null;
        _appliedBorderState = null;
        _appliedDisplayTitle = null;
        RenderTransform = null;
    }

    private void Card_Loaded(object sender, RoutedEventArgs e)
    {
        ApplyAnimationPlaybackState(ShouldPlayAnimations);
    }

    private void Card_Unloaded(object sender, RoutedEventArgs e)
    {
        ApplyAnimationPlaybackState(isPlaying: false);
        EndDragState();
    }

    private void ApplyAnimationPlaybackState(bool isPlaying)
    {
        var shouldPlay = isPlaying && IsLoaded;
        _loadingView?.SetPanelVisibility(shouldPlay && _card.IsLoading);
        if (_activeAnimatedBitmap is not null)
        {
            if (shouldPlay)
            {
                _activeAnimatedBitmap.Play();
            }
            else
            {
                _activeAnimatedBitmap.Stop();
            }
        }
        if (_activeFramePlayer is not null)
        {
            if (shouldPlay)
            {
                _activeFramePlayer.Start();
            }
            else
            {
                _activeFramePlayer.Stop();
            }
        }
    }

    private void StopAndClearAnimatedMedia()
    {
        if (_activeAnimatedBitmap is not null)
        {
            _activeAnimatedBitmap.Stop();
            _activeAnimatedBitmap = null;
        }
        if (_activeFramePlayer is not null)
        {
            _activeFramePlayer.Dispose();
            _activeFramePlayer = null;
        }
    }

    public void UpdateRelativeTime(string relativeTime)
    {
        if (!string.Equals(_appliedRelativeTime, relativeTime, StringComparison.Ordinal))
        {
            _appliedRelativeTime = relativeTime;
            _relativeTimeText.Text = relativeTime;
            _relativeTimeText.Visibility = string.IsNullOrEmpty(relativeTime)
                ? Visibility.Collapsed
                : Visibility.Visible;
        }
    }

    public void UpdateSelectionAndBadges(bool isSelected, bool showTop9)
    {
        _isSelected = isSelected;
        _showTop9 = showTop9;
        var top9Visible = _showTop9 && _index < 9;
        if (_appliedTop9Visible != top9Visible)
        {
            _appliedTop9Visible = top9Visible;
            _top9Badge.Visibility = top9Visible ? Visibility.Visible : Visibility.Collapsed;
        }
        UpdateBorderVisual(force: false);
    }

    private string GetDisplayTitle() =>
        string.IsNullOrWhiteSpace(_card.Title)
            ? _localeStore.PasteKindTitle(_card.Kind)
            : _card.Title!;

    private uint ResolveEffectiveHeaderBackgroundArgb(PasteCardViewModel card, ThemePalette palette)
    {
        if (!string.IsNullOrWhiteSpace(card.SourceIconPath))
        {
            if (CardImageCache.TryGetExtractedHeaderColor(card.SourceIconPath, out var cached) && cached.HasValue)
            {
                return cached.Value;
            }
            if (_extractedHeaderArgb.HasValue)
            {
                return _extractedHeaderArgb.Value;
            }
        }

        return ThemePaletteHelper.HeaderBackgroundArgb(palette, card.Kind);
    }

    private void ApplyHeaderColors(uint headerBgArgb, bool force = false)
    {
        if (!force && _appliedHeaderBgArgb == headerBgArgb)
        {
            return;
        }

        _appliedHeaderBgArgb = headerBgArgb;
        var headerFgArgb = SearchWindowMetrics.BestTextColorArgb(headerBgArgb);
        _headerBorder.Background = ThemeBrushHelper.BrushFromArgb(headerBgArgb);
        var fgBrush = ThemeBrushHelper.BrushFromArgb(headerFgArgb);
        _titleText.Foreground = fgBrush;
        _titleEditBox.Foreground = fgBrush;
        _titleEditBox.SelectionHighlightColor = ThemeBrushHelper.BrushFromArgb(headerFgArgb, 0.30);
        _relativeTimeText.Foreground = fgBrush;
    }

    private void UpdateBorderVisual(bool force = false)
    {
        var nextState = new BorderVisualState(_isSelected, _isHovered, _palette.IsDark);
        if (!force && _appliedBorderState == nextState)
        {
            return;
        }

        _appliedBorderState = nextState;
        // Keep ThemeShadow Translation.Z constant at 4 so hovering cards sliding under a
        // stationary pointer does not trigger WinUI shadow depth re-compositing; _selectionOverlay
        // provides crisp border hover feedback.
        if (_isSelected)
        {
            _selectionOverlay.BorderThickness = new Thickness(SearchWindowMetrics.SelectionBorderWidth);
            _selectionOverlay.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.ImportantColor);
        }
        else
        {
            _selectionOverlay.BorderThickness = new Thickness(0.5);
            _selectionOverlay.BorderBrush = _isHovered
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Outline, 0.24)
                : ThemeBrushHelper.BrushFromArgb(_palette.Ui.LightBorderColor);
        }
    }

    private void UpdateCanDrag()
    {
        _rootGrid.CanDrag = !_card.IsLoading && !_isEditingTitle;
    }

    private static bool IsShiftCurrentlyDown()
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Shift);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }

    private void Card_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        var point = e.GetCurrentPoint(_cardContainer);
        var props = point.Properties;
        var isShiftPressed = (e.KeyModifiers & VirtualKeyModifiers.Shift) != 0;
        _lastPressWasShift = isShiftPressed;
        if (props.IsLeftButtonPressed)
        {
            _lastPressPosition = point.Position;
            _callbacks.OnSelect(_card.Id, isShiftPressed);
        }
        else if (props.IsRightButtonPressed && !_isSelected)
        {
            _callbacks.OnSelect(_card.Id, false);
        }
    }

    private void Card_DoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        if (_isEditingTitle || _lastPressWasShift || IsShiftCurrentlyDown())
        {
            return;
        }
        e.Handled = true;
        _callbacks.OnDoubleTap(_card.Id, false);
    }

    private sealed record CapturedDragPreview(SoftwareBitmap Bitmap, Point AnchorPoint);

    private async void Card_DragStarting(UIElement sender, DragStartingEventArgs args)
    {
        if (_card.IsLoading || _isEditingTitle)
        {
            args.Cancel = true;
            return;
        }

        var snapshotCard = _card;
        var dragSessionGen = ++_dragSessionGeneration;
        // Prefer the element-relative DIP press position from PointerPressed rather than
        // DragStartingEventArgs.GetPosition, which returns mis-scaled physical coordinates on
        // high-DPI displays (microsoft-ui-xaml#5520) and pushes the drag preview off-center.
        var grabPoint = _lastPressPosition
            ?? new Point(_cardContainer.ActualWidth / 2.0, _cardContainer.ActualHeight / 2.0);
        _isDragActive = true;
        _callbacks.OnDragStateChanged(true);
        args.AllowedOperations = DataPackageOperation.Copy;
        args.Data.RequestedOperation = DataPackageOperation.Copy;

        var deferral = args.GetDeferral();
        CapturedDragPreview? dragPreview = null;
        try
        {
            // Fetch full paste detail off the UI thread concurrently while rendering the scaled,
            // translucent drag preview on the UI thread (before dimming the source card).
            Task<PasteDetailViewModel?> detailTask = CardDragPayloadBuilder.RequiresDetailFetch(snapshotCard)
                ? _callbacks.OnLoadPasteDetailAsync(snapshotCard.Id).WaitAsync(TimeSpan.FromSeconds(5))
                : Task.FromResult<PasteDetailViewModel?>(null);

            dragPreview = await TryCaptureDragPreviewAsync(grabPoint);

            PasteDetailViewModel? detail = null;
            try
            {
                detail = await detailTask;
            }
            catch
            {
                detail = null;
            }

            if (_dragSessionGeneration != dragSessionGen)
            {
                dragPreview?.Bitmap.Dispose();
                args.Cancel = true;
                return;
            }

            var payload = CardDragPayloadBuilder.Build(snapshotCard, detail);
            if (!payload.HasPayload)
            {
                dragPreview?.Bitmap.Dispose();
                args.Cancel = true;
                EndDragState();
                return;
            }

            var populatedAny = false;

            if (!string.IsNullOrEmpty(payload.Html))
            {
                args.Data.SetHtmlFormat(HtmlFormatHelper.CreateHtmlFormat(payload.Html));
                populatedAny = true;
            }

            if (!string.IsNullOrEmpty(payload.Rtf))
            {
                args.Data.SetRtf(payload.Rtf);
                populatedAny = true;
            }

            if (payload.WebUri is not null)
            {
                args.Data.SetWebLink(payload.WebUri);
                populatedAny = true;
            }

            if (!string.IsNullOrEmpty(payload.Text))
            {
                args.Data.SetText(payload.Text);
                populatedAny = true;
            }

            if (payload.StorageEntries.Count > 0)
            {
                var storageItems = new List<IStorageItem>(payload.StorageEntries.Count);
                StorageFile? bitmapFile = null;
                foreach (var entry in payload.StorageEntries)
                {
                    try
                    {
                        if (entry.IsDirectory)
                        {
                            var folder = await StorageFolder.GetFolderFromPathAsync(entry.Path);
                            storageItems.Add(folder);
                        }
                        else
                        {
                            var file = await StorageFile.GetFileFromPathAsync(entry.Path);
                            storageItems.Add(file);
                            if (bitmapFile is null
                                && payload.BitmapFilePath is not null
                                && string.Equals(entry.Path, payload.BitmapFilePath, StringComparison.OrdinalIgnoreCase))
                            {
                                bitmapFile = file;
                            }
                        }
                    }
                    catch
                    {
                        // Skip inaccessible or concurrently deleted file entries.
                    }
                }

                if (_dragSessionGeneration != dragSessionGen)
                {
                    dragPreview?.Bitmap.Dispose();
                    args.Cancel = true;
                    return;
                }

                if (storageItems.Count > 0)
                {
                    args.Data.SetStorageItems(storageItems, readOnly: true);
                    populatedAny = true;
                }

                if (bitmapFile is not null)
                {
                    args.Data.SetBitmap(RandomAccessStreamReference.CreateFromFile(bitmapFile));
                    populatedAny = true;
                }
            }

            if (!populatedAny)
            {
                dragPreview?.Bitmap.Dispose();
                args.Cancel = true;
                EndDragState();
                return;
            }

            if (dragPreview is not null)
            {
                _activeDragPreviewBitmap?.Dispose();
                _activeDragPreviewBitmap = dragPreview.Bitmap;
                args.DragUI.SetContentFromSoftwareBitmap(dragPreview.Bitmap, dragPreview.AnchorPoint);
                dragPreview = null;
            }

            ApplyDragSourceVisual(isDragging: true);
        }
        catch
        {
            dragPreview?.Bitmap.Dispose();
            args.Cancel = true;
            EndDragState();
        }
        finally
        {
            deferral.Complete();
        }
    }

    private async Task<CapturedDragPreview?> TryCaptureDragPreviewAsync(Point grabPoint)
    {
        try
        {
            var cardWidth = _cardContainer.ActualWidth;
            var cardHeight = _cardContainer.ActualHeight;
            if (cardWidth <= 0 || cardHeight <= 0)
            {
                return null;
            }

            var previewSize = CardDragVisualHelper.ComputePreviewSize(cardWidth, cardHeight);
            if (previewSize.Width <= 0 || previewSize.Height <= 0)
            {
                return null;
            }

            var renderTarget = new RenderTargetBitmap();
            await renderTarget.RenderAsync(_cardContainer, previewSize.Width, previewSize.Height);
            if (renderTarget.PixelWidth <= 0 || renderTarget.PixelHeight <= 0)
            {
                return null;
            }

            var pixelBuffer = await renderTarget.GetPixelsAsync();
            var pixels = pixelBuffer.ToArray();
            if (pixels.Length < renderTarget.PixelWidth * renderTarget.PixelHeight * 4)
            {
                return null;
            }

            CardDragVisualHelper.ApplyPremultipliedOpacity(pixels, CardDragVisualHelper.PreviewOpacity);

            var bitmap = SoftwareBitmap.CreateCopyFromBuffer(
                pixels.AsBuffer(),
                BitmapPixelFormat.Bgra8,
                renderTarget.PixelWidth,
                renderTarget.PixelHeight,
                BitmapAlphaMode.Premultiplied);

            var anchor = CardDragVisualHelper.ComputeAnchorPoint(
                grabPoint.X,
                grabPoint.Y,
                cardWidth,
                cardHeight,
                renderTarget.PixelWidth,
                renderTarget.PixelHeight);

            return new CapturedDragPreview(bitmap, new Point(anchor.X, anchor.Y));
        }
        catch
        {
            return null;
        }
    }

    private void ApplyDragSourceVisual(bool isDragging)
    {
        _rootGrid.Opacity = isDragging ? CardDragVisualHelper.SourceDimOpacity : 1.0;
        var scale = isDragging ? CardDragVisualHelper.SourceDragScale : 1.0;
        _dragScaleTransform.ScaleX = scale;
        _dragScaleTransform.ScaleY = scale;
    }

    private void Card_DropCompleted(UIElement sender, DropCompletedEventArgs args)
    {
        EndDragState();
    }

    private void EndDragState()
    {
        _dragSessionGeneration++;
        _lastPressPosition = null;
        ApplyDragSourceVisual(isDragging: false);
        if (_activeDragPreviewBitmap is not null)
        {
            _activeDragPreviewBitmap.Dispose();
            _activeDragPreviewBitmap = null;
        }
        if (_isDragActive)
        {
            _isDragActive = false;
            _callbacks.OnDragStateChanged(false);
        }
    }

    private void TitleText_Tapped(object sender, TappedRoutedEventArgs e)
    {
        if (_lastPressWasShift || IsShiftCurrentlyDown())
        {
            return;
        }
        e.Handled = true;
        BeginInlineTitleEdit();
    }

    private void BeginInlineTitleEdit()
    {
        if (_isEditingTitle)
        {
            return;
        }

        _isEditingTitle = true;
        UpdateCanDrag();
        _callbacks.OnEditingTitleChanged(_card.Id);
        _titleCommitter.Reset();
        _titleEditBox.Text = GetDisplayTitle();
        ToolTipService.SetToolTip(_titleText, null);
        _titleText.Visibility = Visibility.Collapsed;
        _titleEditBox.Visibility = Visibility.Visible;
        _titleEditBox.Focus(FocusState.Programmatic);
        _titleEditBox.SelectAll();
    }

    private void TitleEditBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter)
        {
            e.Handled = true;
            _ = CommitInlineTitleEditAsync();
        }
        else if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            CancelInlineTitleEdit();
        }
    }

    internal void CommitInlineTitleEditIfActive()
    {
        if (_isEditingTitle)
        {
            _ = CommitInlineTitleEditAsync();
        }
    }

    private void TitleEditBox_LostFocus(object sender, RoutedEventArgs e)
    {
        CommitInlineTitleEditIfActive();
    }

    private async Task CommitInlineTitleEditAsync()
    {
        var editGeneration = _titleEditGeneration;
        var targetPasteId = _card.Id;
        var original = GetDisplayTitle();
        _titleCommitInFlight = true;
        try
        {
            await _titleCommitter.CommitAsync(
                text: _titleEditBox.Text,
                originalTitle: original,
                updateNameAsync: newTitle => _callbacks.OnCommitTitleAsync(targetPasteId, newTitle),
                onRevert: () =>
                {
                    if (_titleEditGeneration != editGeneration || _card.Id != targetPasteId)
                    {
                        return;
                    }
                    CancelInlineTitleEdit();
                },
                onSaved: savedTitle =>
                {
                    if (_titleEditGeneration != editGeneration || _card.Id != targetPasteId)
                    {
                        return;
                    }
                    var boundedSavedTitle = DisplayTextBounds.BoundedLabel(savedTitle);
                    _appliedDisplayTitle = boundedSavedTitle;
                    _titleText.Text = boundedSavedTitle;
                    ToolTipService.SetToolTip(_titleText, boundedSavedTitle);
                    EndInlineTitleEdit();
                },
                onFailure: () =>
                {
                    if (_titleEditGeneration != editGeneration || _card.Id != targetPasteId)
                    {
                        return;
                    }
                    CancelInlineTitleEdit();
                });
        }
        finally
        {
            _titleCommitInFlight = false;
        }
    }

    private void CancelInlineTitleEdit()
    {
        _titleEditBox.Text = GetDisplayTitle();
        EndInlineTitleEdit();
    }

    private void EndInlineTitleEdit()
    {
        _isEditingTitle = false;
        UpdateCanDrag();
        _callbacks.OnEditingTitleChanged(null);
        _titleEditBox.Visibility = Visibility.Collapsed;
        _titleText.Visibility = Visibility.Visible;
        ToolTipService.SetToolTip(_titleText, _titleText.Text);
    }

    private async void ContextFlyout_Opening(object? sender, object e)
    {
        if (sender is not MenuFlyout flyout)
        {
            return;
        }

        if (!_isSelected)
        {
            _callbacks.OnSelect(_card.Id, false);
        }

        var cardId = _card.Id;
        var initialTags = _callbacks.OnGetCachedPasteTags(cardId) ?? new HashSet<long>();
        var initialDevices = _connectedDevices;
        // Populate synchronously before WinUI measures and opens the flyout so the very first
        // right-click never opens empty, then update in place if fresh async results differ.
        RebuildContextMenu(flyout, initialTags, initialDevices, batchImagePaths: null);

        var shouldShowSyncTo = !_card.IsRemote;
        var tagsTask = _callbacks.OnLoadPasteTagsAsync(cardId);
        var devicesTask = shouldShowSyncTo
            ? _callbacks.OnLoadConnectedDevicesAsync()
            : Task.FromResult<IReadOnlyList<ConnectedDeviceViewModel>>(_connectedDevices);
        Task<PasteDetailViewModel?>? detailTask = !_card.IsLoading
            && _card.Kind == PasteKind.Image
            && (_card.FileCount ?? 1) > 1
            ? _callbacks.OnLoadPasteDetailAsync(cardId)
            : null;

        if (detailTask is not null)
        {
            await Task.WhenAll(tagsTask, devicesTask, detailTask);
        }
        else
        {
            await Task.WhenAll(tagsTask, devicesTask);
        }

        if (_card.Id != cardId || !flyout.IsOpen)
        {
            return;
        }

        var freshTags = tagsTask.Result;
        var freshDevices = devicesTask.Result;
        var batchPaths = detailTask?.Result?.FilePaths;
        _connectedDevices = freshDevices;

        var tagsChanged = freshTags.Count != initialTags.Count || !freshTags.SetEquals(initialTags);
        var devicesChanged = freshDevices.Count != initialDevices.Count
            || !freshDevices.Select(d => d.AppInstanceId).SequenceEqual(initialDevices.Select(d => d.AppInstanceId));
        var ocrChanged = batchPaths is not null
            && WindowsOcrEligibility.CanExtractText(_card, batchPaths) != WindowsOcrEligibility.CanExtractText(_card, null);

        if (tagsChanged || devicesChanged || ocrChanged)
        {
            RebuildContextMenu(flyout, freshTags, freshDevices, batchPaths);
        }
    }

    private void RebuildContextMenu(
        MenuFlyout flyout,
        IReadOnlySet<long> linkedTags,
        IReadOnlyList<ConnectedDeviceViewModel> connectedDevices,
        IReadOnlyList<string>? batchImagePaths = null)
    {
        flyout.Items.Clear();

        // 1. Primary actions ordered identically to Kotlin DesktopPasteMenuService
        AddMenuItem(flyout, _localeStore.T("copy"), () => _callbacks.OnCopy(_card.Id));

        if (!_card.IsLoading)
        {
            if (_card.Kind is PasteKind.Image or PasteKind.File && !_card.IsRefFiles)
            {
                AddMenuItem(flyout, _localeStore.T("cut"), () => _callbacks.OnCut(_card.Id));
            }

            switch (_card.Kind)
            {
                case PasteKind.Text:
                case PasteKind.Html:
                    AddMenuItem(flyout, _localeStore.T("edit"), () => _callbacks.OnEdit(_card.Id));
                    break;
                case PasteKind.Image:
                    AddMenuItem(flyout, _localeStore.T("edit"), () => _callbacks.OnOpen(_card.Id));
                    break;
                case PasteKind.Color:
                case PasteKind.Url:
                case PasteKind.Rtf:
                case PasteKind.File:
                    AddMenuItem(flyout, _localeStore.T("open"), () => _callbacks.OnOpen(_card.Id));
                    break;
            }

            AddMenuItem(flyout, _localeStore.T("quick_preview"), () => _callbacks.OnOpenDetail(_card.Id));

            // 1b. Contributed actions (ordered 1:1 with Kotlin DesktopPasteComponentModule:
            // ExtractTextMenuContributor followed by PluginMenuContributor).
            if (WindowsOcrEligibility.CanExtractText(_card, batchImagePaths))
            {
                AddMenuItem(flyout, _localeStore.T("extract_text"), () => _callbacks.OnExtractText(_card.Id));
            }

            var pluginMenuItems = _callbacks.GetPluginMenuItems(_card.Kind);
            foreach (var pluginItem in pluginMenuItems)
            {
                var capturedDir = pluginItem.DirectoryPath;
                if (pluginItem.Actions.Count == 0)
                {
                    AddMenuItem(flyout, pluginItem.Label, () => _callbacks.OnRunPlugin(capturedDir, _card.Id, null));
                }
                else
                {
                    var pluginSub = new MenuFlyoutSubItem { Text = pluginItem.Label };
                    foreach (var action in pluginItem.Actions)
                    {
                        var capturedActionId = action.Id;
                        var actionItem = new MenuFlyoutItem { Text = action.Label };
                        actionItem.Click += (_, _) => _callbacks.OnRunPlugin(capturedDir, _card.Id, capturedActionId);
                        pluginSub.Items.Add(actionItem);
                    }
                    flyout.Items.Add(pluginSub);
                }
            }
        }

        // 2. Tags submenu
        if (!_card.IsLoading)
        {
            var tagsSub = new MenuFlyoutSubItem { Text = _localeStore.T("tags") };
            if (_allTags.Count == 0)
            {
                tagsSub.Items.Add(new MenuFlyoutItem { Text = _localeStore.T("no_tags"), IsEnabled = false });
            }
            else
            {
                var tagItemStyle = Application.Current.Resources["CrossPasteTagToggleMenuFlyoutItemStyle"] as Style;
                foreach (var tag in _allTags)
                {
                    var capturedTagId = tag.Id;
                    var dotIcon = new PathIcon
                    {
                        Width = 14,
                        Height = 14,
                        Data = new EllipseGeometry
                        {
                            Center = new Point(7, 7),
                            RadiusX = 4.5,
                            RadiusY = 4.5,
                        },
                        Foreground = ThemeBrushHelper.BrushFromArgb(unchecked((uint)tag.Color)),
                    };
                    var toggleItem = new ToggleMenuFlyoutItem
                    {
                        Style = tagItemStyle,
                        Text = tag.Name,
                        IsChecked = linkedTags.Contains(capturedTagId),
                        Icon = dotIcon,
                    };
                    toggleItem.Click += (_, _) => _ = _callbacks.OnTogglePasteTagAsync(_card.Id, capturedTagId);
                    tagsSub.Items.Add(toggleItem);
                }
            }
            flyout.Items.Add(tagsSub);

            // 3. Sync to submenu (hidden on remote cards because sync_paste_to_device rejects them)
            if (!_card.IsRemote)
            {
                var syncSub = new MenuFlyoutSubItem { Text = _localeStore.T("sync_to") };
                if (connectedDevices.Count == 0)
                {
                    syncSub.Items.Add(new MenuFlyoutItem { Text = _localeStore.T("no_connected_devices"), IsEnabled = false });
                }
                else
                {
                    foreach (var device in connectedDevices)
                    {
                        var capturedDeviceId = device.AppInstanceId;
                        var devItem = new MenuFlyoutItem { Text = device.DisplayName };
                        devItem.Click += (_, _) => _ = _callbacks.OnSyncToDeviceAsync(_card.Id, capturedDeviceId);
                        syncSub.Items.Add(devItem);
                    }
                }
                flyout.Items.Add(syncSub);
            }
        }

        flyout.Items.Add(new MenuFlyoutSeparator());
        AddMenuItem(flyout, _localeStore.T("delete"), () => _callbacks.OnDelete(_card.Id));
    }

    private static void AddMenuItem(MenuFlyout flyout, string text, Action onClick)
    {
        var item = new MenuFlyoutItem { Text = text };
        item.Click += (_, _) => onClick();
        flyout.Items.Add(item);
    }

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
