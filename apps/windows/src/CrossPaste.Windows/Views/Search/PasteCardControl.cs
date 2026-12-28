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
    Action<long> OnDownloadOriginal,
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
    private bool _isDownloadingOriginal;
    private Button? _cloudOriginalButton;
    private TextBlock? _cloudOriginalLabel;
    private ProgressBar? _cloudOriginalProgressBar;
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
    private HeaderAppearanceState? _appliedHeaderState;
    private string? _appliedDisplayTitle;
    private string? _appliedRelativeTime;
    private int _appliedTop9Index = -1;
    private bool? _appliedTop9Visible;
    private HeaderIconSignature? _appliedHeaderIconSig;
    private BodyContentSignature? _appliedBodySig;
    private BorderVisualState? _appliedBorderState;

    private readonly record struct HeaderAppearanceState(
        uint? SourceBgArgb,
        PasteKind Kind,
        bool IsDark);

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
        bool CloudOriginalPending,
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
        bool isDownloadingOriginal = false,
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
        _isDownloadingOriginal = isDownloadingOriginal;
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
                ApplyHeaderAppearance(ResolveExtractedSourceHeaderArgb(card), card.Kind, palette.IsDark);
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
                card.CloudOriginalPending,
                palette.IsDark,
                localeSnap.Locale,
                localeSnap.Revision,
                fontUri,
                metrics.CardSize);

            if (forceRebind || _appliedBodySig != bodySig)
            {
                _appliedBodySig = bodySig;
                _cloudOriginalButton = null;
                _cloudOriginalLabel = null;
                _cloudOriginalProgressBar = null;
                _bodyHost.Content = BuildContentArea(card, palette, localeStore, metrics);
            }
            else
            {
                SyncCloudOriginalButtonVisual();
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

    public void UpdateSyncProgress(PasteSyncProgressItem? progress, bool isDownloadingOriginal = false)
    {
        _syncProgress = progress;
        _isDownloadingOriginal = isDownloadingOriginal;
        if (_card.IsLoading && _loadingView is not null)
        {
            _loadingView.UpdateSyncProgress(progress);
        }
        SyncCloudOriginalButtonVisual();
    }

    private void SyncCloudOriginalButtonVisual()
    {
        if (_cloudOriginalButton is null || _cloudOriginalLabel is null || _cloudOriginalProgressBar is null)
        {
            return;
        }

        var progress = _syncProgress?.Progress;
        var active = _isDownloadingOriginal || progress.HasValue;
        _cloudOriginalButton.IsEnabled = !active;
        if (active)
        {
            if (progress is float rawProgress)
            {
                var clamped = Math.Clamp(rawProgress, 0.0f, 1.0f);
                var pct = (int)Math.Round(clamped * 100.0);
                _cloudOriginalLabel.Text = $"{pct}%";
                _cloudOriginalProgressBar.Value = clamped;
                _cloudOriginalProgressBar.Visibility = Visibility.Visible;
            }
            else
            {
                _cloudOriginalLabel.Text = _localeStore.T("cloud_downloading_original");
                _cloudOriginalProgressBar.Visibility = Visibility.Collapsed;
            }
        }
        else
        {
            _cloudOriginalLabel.Text = _localeStore.T("cloud_download_original");
            _cloudOriginalProgressBar.Visibility = Visibility.Collapsed;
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
        _cloudOriginalButton = null;
        _cloudOriginalLabel = null;
        _cloudOriginalProgressBar = null;
        _isDownloadingOriginal = false;
        EndDragState();
        _isHovered = false;
        _extractedHeaderArgb = null;
        _appliedHeaderState = null;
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

    private uint? ResolveExtractedSourceHeaderArgb(PasteCardViewModel card)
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

        return null;
    }

    private void ApplyHeaderAppearance(uint? sourceBgArgb, PasteKind kind, bool isDark, bool force = false)
    {
        var nextState = new HeaderAppearanceState(sourceBgArgb, kind, isDark);
        if (!force && _appliedHeaderState == nextState)
        {
            return;
        }

        _appliedHeaderState = nextState;
        if (sourceBgArgb is uint extractedBg)
        {
            var headerColors = ThemePaletteHelper.SourceCardHeaderTextColors(
                extractedBg,
                SearchWindowMetrics.SourceHeaderSubtitleAlpha);
            _headerBorder.Background = ThemeBrushHelper.BrushFromArgb(extractedBg);
            _headerBorder.BorderThickness = new Thickness(0);
            _headerBorder.BorderBrush = null;
            var fgBrush = ThemeBrushHelper.BrushFromArgb(headerColors.TitleColor);
            _titleText.FontWeight = FontWeights.Medium;
            _titleText.Foreground = fgBrush;
            _titleEditBox.FontWeight = FontWeights.Medium;
            _titleEditBox.Foreground = fgBrush;
            _titleEditBox.SelectionHighlightColor = ThemeBrushHelper.BrushFromArgb(headerColors.TitleColor, 0.30);
            _relativeTimeText.FontWeight = FontWeights.Light;
            _relativeTimeText.Foreground = ThemeBrushHelper.BrushFromArgb(headerColors.SubtitleColor);
        }
        else
        {
            var style = ThemePaletteHelper.FallbackCardHeaderStyle(kind, isDark);
            _headerBorder.Background = ThemeBrushHelper.VerticalGradientBrush(style.BgTop, style.BgBottom);
            _headerBorder.BorderThickness = new Thickness(0, 0, 0, SearchWindowMetrics.FallbackHeaderDividerHeight);
            _headerBorder.BorderBrush = ThemeBrushHelper.BrushFromArgb(style.DividerColor);
            var titleBrush = ThemeBrushHelper.BrushFromArgb(style.TitleColor);
            _titleText.FontWeight = FontWeights.SemiBold;
            _titleText.Foreground = titleBrush;
            _titleEditBox.FontWeight = FontWeights.SemiBold;
            _titleEditBox.Foreground = titleBrush;
            _titleEditBox.SelectionHighlightColor = ThemeBrushHelper.BrushFromArgb(style.TitleColor, 0.30);
            _relativeTimeText.FontWeight = FontWeights.Normal;
            _relativeTimeText.Foreground = ThemeBrushHelper.BrushFromArgb(style.SubtitleColor);
        }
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
}
