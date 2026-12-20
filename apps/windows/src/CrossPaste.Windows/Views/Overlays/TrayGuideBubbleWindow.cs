using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.UI.ViewManagement;
using WinRT.Interop;
using XamlPath = Microsoft.UI.Xaml.Shapes.Path;

namespace CrossPaste.Windows;

/// <summary>
/// Strictly non-activating, always-on-top WinUI 3 animated speech-bubble callout shown once on
/// first launch to point users to the bottom-right Windows hidden system tray area (<c>^</c>).
/// </summary>
internal sealed class TrayGuideBubbleWindow : Window
{
    private readonly LocaleStore _localeStore;
    private readonly Action _onDismissed;
    private readonly nint _hwnd;
    private readonly DispatcherQueueTimer _autoDismissTimer;
    private readonly Stopwatch _animationStopwatch = new();

    private readonly Grid _rootGrid;
    private readonly XamlPath _backgroundPath;
    private readonly XamlPath _borderPath;
    private readonly XamlPath _accentBorderPath;
    private readonly Grid _bodyHost;
    private readonly StackPanel _contentStack;
    private readonly Border _logoTile;
    private readonly TextBlock _titleText;
    private readonly TextBlock _descText;
    private readonly Border _closeButton;
    private readonly CrossPasteIconView _closeIcon;
    private readonly Border _pointerCuePill;
    private readonly TextBlock _chevronSymbolText;
    private readonly CrossPasteIconView _pointerArrowIcon;
    private readonly TranslateTransform _arrowTranslate;
    private readonly Border _gotItButton;
    private readonly TextBlock _gotItText;

    private ThemePalette _palette;
    private string? _fontUri;
    private TrayAnchorProbe _lastProbe;
    private TrayGuideBubblePlacement _placement;
    private double _dpiScale = 1.0;
    private double _appliedBodyHeightDip = TrayGuideBubbleMetrics.DefaultBodyHeight;

    private bool _isVisible;
    private bool _isDismissed;
    private bool _isClosingForShutdown;
    private bool _isHovered;
    private bool _isCloseHovered;
    private bool _isClosePressed;
    private bool _isGotItHovered;
    private bool _isGotItPressed;
    private bool _isRenderingSubscribed;
    private bool _animationsEnabled = true;
    private int _lastPresentedX = int.MinValue;
    private int _lastPresentedY = int.MinValue;
    private DateTime _autoDismissDeadlineUtc;
    private double _pausedRemainingDismissMs = TrayGuideBubbleMetrics.AutoDismissMs;

    public TrayGuideBubbleWindow(
        LocaleStore localeStore,
        ThemePalette initialPalette,
        string? initialFontUri,
        Action onDismissed)
    {
        _localeStore = localeStore;
        _palette = initialPalette;
        _fontUri = initialFontUri;
        _onDismissed = onDismissed;

        Title = TrayGuideBubbleMetrics.WindowTitle;

        _backgroundPath = new XamlPath
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _borderPath = new XamlPath
        {
            StrokeThickness = 1.0,
            IsHitTestVisible = false,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _accentBorderPath = new XamlPath
        {
            // Drawn at 2x stroke width under SetWindowRgn clip so the visible accent edge is 1.5 DIP.
            StrokeThickness = 3.0,
            Opacity = 0.0,
            IsHitTestVisible = false,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _logoTile = BuildBrandLogoTile(_palette.BrandGradient, size: 30.0);

        _titleText = new TextBlock
        {
            FontSize = 13.5,
            FontWeight = FontWeights.SemiBold,
            TextWrapping = TextWrapping.Wrap,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _closeIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Close,
            IconSize = 13,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _closeButton = new Border
        {
            Width = 24,
            Height = 24,
            CornerRadius = new CornerRadius(12),
            Background = new SolidColorBrush(Colors.Transparent),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, -2, -4, 0),
            AllowFocusOnInteraction = false,
            Child = _closeIcon,
        };
        _closeButton.PointerEntered += (_, _) =>
        {
            _isCloseHovered = true;
            UpdateButtonStates();
        };
        _closeButton.PointerExited += (_, _) =>
        {
            _isCloseHovered = false;
            _isClosePressed = false;
            UpdateButtonStates();
        };
        _closeButton.PointerCanceled += (_, _) =>
        {
            _isClosePressed = false;
            UpdateButtonStates();
        };
        _closeButton.PointerPressed += (_, e) =>
        {
            if (e.GetCurrentPoint(_closeButton).Properties.IsLeftButtonPressed)
            {
                _isClosePressed = true;
                e.Handled = true;
                UpdateButtonStates();
            }
        };
        _closeButton.PointerReleased += (_, e) =>
        {
            if (_isClosePressed)
            {
                _isClosePressed = false;
                e.Handled = true;
                Dismiss();
            }
        };

        var headerGrid = new Grid
        {
            ColumnSpacing = 10,
        };
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        Grid.SetColumn(_logoTile, 0);
        headerGrid.Children.Add(_logoTile);
        Grid.SetColumn(_titleText, 1);
        headerGrid.Children.Add(_titleText);
        Grid.SetColumn(_closeButton, 2);
        headerGrid.Children.Add(_closeButton);

        _descText = new TextBlock
        {
            FontSize = 12,
            LineHeight = 18,
            TextWrapping = TextWrapping.Wrap,
        };

        _chevronSymbolText = new TextBlock
        {
            Text = "^",
            FontSize = 12,
            FontWeight = FontWeights.Bold,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _arrowTranslate = new TranslateTransform();
        _pointerArrowIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.KeyboardArrowDown,
            IconSize = 15,
            VerticalAlignment = VerticalAlignment.Center,
            RenderTransform = _arrowTranslate,
        };

        var cueContent = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };
        cueContent.Children.Add(_chevronSymbolText);
        cueContent.Children.Add(_pointerArrowIcon);

        _pointerCuePill = new Border
        {
            CornerRadius = new CornerRadius(11),
            Padding = new Thickness(9, 3, 7, 3),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Center,
            Child = cueContent,
        };

        _gotItText = new TextBlock
        {
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _gotItButton = new Border
        {
            CornerRadius = new CornerRadius(14),
            Padding = new Thickness(14, 5, 14, 5),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            AllowFocusOnInteraction = false,
            Child = _gotItText,
        };
        _gotItButton.PointerEntered += (_, _) =>
        {
            _isGotItHovered = true;
            UpdateButtonStates();
        };
        _gotItButton.PointerExited += (_, _) =>
        {
            _isGotItHovered = false;
            _isGotItPressed = false;
            UpdateButtonStates();
        };
        _gotItButton.PointerCanceled += (_, _) =>
        {
            _isGotItPressed = false;
            UpdateButtonStates();
        };
        _gotItButton.PointerPressed += (_, e) =>
        {
            if (e.GetCurrentPoint(_gotItButton).Properties.IsLeftButtonPressed)
            {
                _isGotItPressed = true;
                e.Handled = true;
                UpdateButtonStates();
            }
        };
        _gotItButton.PointerReleased += (_, e) =>
        {
            if (_isGotItPressed)
            {
                _isGotItPressed = false;
                e.Handled = true;
                Dismiss();
            }
        };

        var footerGrid = new Grid
        {
            Margin = new Thickness(0, 2, 0, 0),
        };
        footerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        footerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(_pointerCuePill, 0);
        footerGrid.Children.Add(_pointerCuePill);
        Grid.SetColumn(_gotItButton, 1);
        footerGrid.Children.Add(_gotItButton);

        _contentStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(14, 12, 14, 12),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Top,
        };
        _contentStack.Children.Add(headerGrid);
        _contentStack.Children.Add(_descText);
        _contentStack.Children.Add(footerGrid);
        _contentStack.Loaded += ContentStack_Loaded;

        _bodyHost = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            AllowFocusOnInteraction = false,
            Children = { _contentStack },
        };

        // Keep the outer bubble shell in physical left-to-right coordinates so the XAML bubble
        // silhouette and Win32 GDI SetWindowRgn stay aligned in RTL locales; RTL applies only to
        // _bodyHost.
        _rootGrid = new Grid
        {
            FlowDirection = FlowDirection.LeftToRight,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            AllowFocusOnInteraction = false,
        };
        _rootGrid.Children.Add(_backgroundPath);
        _rootGrid.Children.Add(_bodyHost);
        _rootGrid.Children.Add(_borderPath);
        _rootGrid.Children.Add(_accentBorderPath);

        _rootGrid.PointerEntered += RootGrid_PointerEntered;
        _rootGrid.PointerExited += RootGrid_PointerExited;

        Content = _rootGrid;

        _hwnd = WindowNative.GetWindowHandle(this);
        _autoDismissTimer = DispatcherQueue.CreateTimer();
        _autoDismissTimer.IsRepeating = false;
        _autoDismissTimer.Tick += OnAutoDismissTimerTick;

        ConfigureNonActivatingWindow();
        ApplyAppearance(_palette, _fontUri);
    }

    public nint Hwnd => _hwnd;
    public bool IsWindowVisible => _isVisible;

    public void ShowWithAnchor(TrayAnchorProbe probe, ThemePalette palette, string? fontUri)
    {
        if (_isClosingForShutdown || _isDismissed)
        {
            return;
        }

        _lastProbe = probe;
        _dpiScale = probe.DpiScale > 0 ? probe.DpiScale : 1.0;
        _animationsEnabled = CheckSystemAnimationsEnabled();

        ApplyAppearance(palette, fontUri, repositionIfVisible: false);
        ComputeAndApplyPlacement(probe, show: true);

        _isVisible = true;
        _isHovered = false;
        _pausedRemainingDismissMs = TrayGuideBubbleMetrics.AutoDismissMs;
        StartAutoDismissTimer(TrayGuideBubbleMetrics.AutoDismissMs);

        if (_animationsEnabled)
        {
            _animationStopwatch.Restart();
            ApplyAnimationSample(TrayGuideBubbleMetrics.EvaluateAnimationFrame(
                elapsedMs: 0.0,
                animationsEnabled: true,
                tailEdge: _placement.TailEdge));
            StartAnimationLoop();
        }
        else
        {
            ApplyAnimationSample(TrayGuideBubbleMetrics.EvaluateAnimationFrame(
                elapsedMs: 0.0,
                animationsEnabled: false,
                tailEdge: _placement.TailEdge));
        }
    }

    public void Reposition(TrayAnchorProbe probe)
    {
        if (_isClosingForShutdown || _isDismissed || !_isVisible)
        {
            return;
        }

        _lastProbe = probe;
        _dpiScale = probe.DpiScale > 0 ? probe.DpiScale : 1.0;
        ComputeAndApplyPlacement(probe, show: false);
    }

    public void ApplyAppearance(ThemePalette palette, string? fontUri, bool repositionIfVisible = true)
    {
        _palette = palette;
        _fontUri = fontUri;

        var targetTheme = palette.IsDark ? ElementTheme.Dark : ElementTheme.Light;
        if (_rootGrid.RequestedTheme != targetTheme)
        {
            _rootGrid.RequestedTheme = targetTheme;
        }

        _rootGrid.FlowDirection = FlowDirection.LeftToRight;
        _bodyHost.FlowDirection = _localeStore.IsRightToLeft
            ? FlowDirection.RightToLeft
            : FlowDirection.LeftToRight;

        Win32Interop.ApplyTrayGuideBubbleStyle(_hwnd, palette.IsDark);

        var bubbleBg = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBackground);
        _rootGrid.Background = bubbleBg;
        _backgroundPath.Fill = bubbleBg;
        _borderPath.Stroke = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, 0.75);
        _accentBorderPath.Stroke = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);

        _logoTile.Background = BuildBrandGradientBrush(palette.BrandGradient);
        _titleText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface);
        _descText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant);
        _pointerCuePill.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.PrimaryContainer, 0.85);
        _chevronSymbolText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimaryContainer);
        _pointerArrowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
        _gotItText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimary);

        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        _titleText.FontFamily = fontFamily;
        _descText.FontFamily = fontFamily;
        _gotItText.FontFamily = fontFamily;

        var title = _localeStore.T("windows_tray_guide_title");
        var desc = _localeStore.T("windows_tray_guide_desc");
        var gotIt = _localeStore.T("windows_tray_guide_got_it");
        var dismissName = _localeStore.T("windows_tray_guide_dismiss");

        _titleText.Text = title;
        _descText.Text = desc;
        _gotItText.Text = gotIt;
        AutomationProperties.SetName(_closeButton, dismissName);
        AutomationProperties.SetName(_gotItButton, gotIt);

        UpdateButtonStates();

        if (repositionIfVisible && _isVisible && !_isDismissed)
        {
            ComputeAndApplyPlacement(_lastProbe, show: false);
        }
    }

    public void Dismiss()
    {
        if (_isDismissed)
        {
            return;
        }

        _isDismissed = true;
        _isVisible = false;
        StopAnimationLoop();
        _autoDismissTimer.Stop();
        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
        _onDismissed();
    }

    public void CloseForShutdown()
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        _isClosingForShutdown = true;
        _isDismissed = true;
        _isVisible = false;
        StopAnimationLoop();
        _autoDismissTimer.Stop();
        _autoDismissTimer.Tick -= OnAutoDismissTimerTick;
        _rootGrid.PointerEntered -= RootGrid_PointerEntered;
        _rootGrid.PointerExited -= RootGrid_PointerExited;
        _contentStack.Loaded -= ContentStack_Loaded;
        Win32Interop.RemoveNoActivateSubclassTree(_hwnd);
        Close();
    }

    private void ConfigureNonActivatingWindow()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);

        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = true;
            presenter.IsResizable = false;
            presenter.IsMinimizable = false;
            presenter.IsMaximizable = false;
            presenter.SetBorderAndTitleBar(hasBorder: false, hasTitleBar: false);
        }

        Win32Interop.ApplyTrayGuideBubbleStyle(_hwnd, _palette.IsDark);
        Win32Interop.InstallNoActivateSubclass(_hwnd);

        appWindow.Closing += (_, args) =>
        {
            if (!_isClosingForShutdown)
            {
                args.Cancel = true;
                Dismiss();
            }
        };
    }

    private void ContentStack_Loaded(object sender, RoutedEventArgs e)
    {
        if (_isClosingForShutdown || _isDismissed || !_isVisible)
        {
            return;
        }

        var measured = MeasureBodyHeightDip();
        if (Math.Abs(measured - _appliedBodyHeightDip) > 2.0)
        {
            ComputeAndApplyPlacement(_lastProbe, show: false);
        }
    }

    private void ComputeAndApplyPlacement(TrayAnchorProbe probe, bool show)
    {
        var measuredBodyHeight = MeasureBodyHeightDip();
        _appliedBodyHeightDip = measuredBodyHeight;
        _placement = TrayGuideBubbleMetrics.ComputePlacement(probe, measuredBodyHeight);
        _lastPresentedX = int.MinValue;
        _lastPresentedY = int.MinValue;

        _bodyHost.Margin = _placement.TailEdge switch
        {
            TrayGuideTailEdge.Top => new Thickness(0, TrayGuideBubbleMetrics.TailHeight, 0, 0),
            TrayGuideTailEdge.Left => new Thickness(TrayGuideBubbleMetrics.TailHeight, 0, 0, 0),
            TrayGuideTailEdge.Right => new Thickness(0, 0, TrayGuideBubbleMetrics.TailHeight, 0),
            _ => new Thickness(0, 0, 0, TrayGuideBubbleMetrics.TailHeight),
        };

        _pointerArrowIcon.Icon = _placement.TailEdge switch
        {
            TrayGuideTailEdge.Top => CrossPasteIcon.KeyboardArrowUp,
            TrayGuideTailEdge.Left => CrossPasteIcon.ChevronLeft,
            TrayGuideTailEdge.Right => CrossPasteIcon.ChevronRight,
            _ => CrossPasteIcon.KeyboardArrowDown,
        };

        UpdateBubblePaths();

        Win32Interop.ApplyTrayGuideBubbleStyle(_hwnd, _palette.IsDark);
        ApplyBubbleRegion(_placement.WindowRect, _dpiScale, _placement.TailCenterFraction, _placement.TailEdge);

        var initialRect = _placement.WindowRect;
        if (show && _animationsEnabled)
        {
            var initialSample = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
                elapsedMs: 0.0,
                animationsEnabled: true,
                tailEdge: _placement.TailEdge);
            initialRect = initialRect with
            {
                X = _placement.WindowRect.X + (int)Math.Round(initialSample.OffsetXDip * _dpiScale),
                Y = _placement.WindowRect.Y + (int)Math.Round(initialSample.OffsetYDip * _dpiScale),
            };
        }

        if (show)
        {
            Win32Interop.ShowWindowNoActivateTopMost(_hwnd, initialRect);
            Win32Interop.InstallNoActivateSubclassTree(_hwnd);
        }
        else
        {
            Win32Interop.MoveResizeNoActivateTopMost(_hwnd, initialRect);
        }

        _lastPresentedX = initialRect.X;
        _lastPresentedY = initialRect.Y;
    }

    private double MeasureBodyHeightDip()
    {
        _contentStack.Measure(new Size(TrayGuideBubbleMetrics.BodyWidth, double.PositiveInfinity));
        var desired = _contentStack.DesiredSize.Height;
        if (desired <= 0 || double.IsNaN(desired) || double.IsInfinity(desired))
        {
            return TrayGuideBubbleMetrics.DefaultBodyHeight;
        }

        // Add 4 DIP breathing room for fractional DPI font rounding.
        return Math.Clamp(
            Math.Ceiling(desired + 4.0),
            TrayGuideBubbleMetrics.MinBodyHeight,
            TrayGuideBubbleMetrics.MaxBodyHeight);
    }

    private void UpdateButtonStates()
    {
        _closeButton.Background = _isClosePressed
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.16)
            : _isCloseHovered
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.10)
                : new SolidColorBrush(Colors.Transparent);
        _closeIcon.Foreground = ThemeBrushHelper.BrushFromArgb(
            (_isCloseHovered || _isClosePressed) ? _palette.Scheme.OnSurface : _palette.Scheme.OnSurfaceVariant);

        _gotItButton.Background = _isGotItPressed
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.78)
            : _isGotItHovered
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.88)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
    }

    private void RootGrid_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        if (!_isVisible || _isDismissed || _isHovered)
        {
            return;
        }

        _isHovered = true;
        if (_autoDismissTimer.IsRunning)
        {
            _pausedRemainingDismissMs = Math.Max(
                TrayGuideBubbleMetrics.MinResumeDismissMs,
                (_autoDismissDeadlineUtc - DateTime.UtcNow).TotalMilliseconds);
            _autoDismissTimer.Stop();
        }

        // Settle the window smoothly while hovered so buttons never move beneath the cursor.
        StopAnimationLoop();
        SettleAtRest();
    }

    private void RootGrid_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        if (!_isVisible || _isDismissed || !_isHovered)
        {
            return;
        }

        _isHovered = false;
        var resumeMs = Math.Max(TrayGuideBubbleMetrics.MinResumeDismissMs, _pausedRemainingDismissMs);
        StartAutoDismissTimer(resumeMs);
    }

    private void StartAutoDismissTimer(double delayMs)
    {
        var clamped = Math.Clamp(delayMs, 500.0, 60_000.0);
        _autoDismissDeadlineUtc = DateTime.UtcNow.AddMilliseconds(clamped);
        _autoDismissTimer.Stop();
        _autoDismissTimer.Interval = TimeSpan.FromMilliseconds(clamped);
        _autoDismissTimer.Start();
    }

    private void OnAutoDismissTimerTick(DispatcherQueueTimer sender, object args)
    {
        if (_isVisible && !_isDismissed && !_isHovered)
        {
            Dismiss();
        }
    }

    private void StartAnimationLoop()
    {
        if (_isRenderingSubscribed)
        {
            return;
        }

        CompositionTarget.Rendering += OnCompositionRendering;
        _isRenderingSubscribed = true;
    }

    private void StopAnimationLoop()
    {
        if (!_isRenderingSubscribed)
        {
            return;
        }

        CompositionTarget.Rendering -= OnCompositionRendering;
        _isRenderingSubscribed = false;
        _animationStopwatch.Stop();
    }

    private void OnCompositionRendering(object? sender, object args)
    {
        if (!_isVisible || _isDismissed || _isClosingForShutdown || _isHovered)
        {
            StopAnimationLoop();
            return;
        }

        var sample = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
            elapsedMs: _animationStopwatch.Elapsed.TotalMilliseconds,
            animationsEnabled: _animationsEnabled,
            tailEdge: _placement.TailEdge);

        ApplyAnimationSample(sample);

        if (!sample.IsAnimating)
        {
            StopAnimationLoop();
        }
    }

    private void ApplyAnimationSample(TrayGuideAnimationSample sample)
    {
        _bodyHost.Opacity = sample.ContentOpacity;
        _arrowTranslate.X = sample.ArrowOffsetXDip;
        _arrowTranslate.Y = sample.ArrowOffsetYDip;
        _accentBorderPath.Opacity = sample.AccentBorderOpacity;

        var targetX = _placement.WindowRect.X + (int)Math.Round(sample.OffsetXDip * _dpiScale);
        var targetY = _placement.WindowRect.Y + (int)Math.Round(sample.OffsetYDip * _dpiScale);
        if ((targetX != _lastPresentedX || targetY != _lastPresentedY) && _placement.WindowRect.Width > 0)
        {
            _lastPresentedX = targetX;
            _lastPresentedY = targetY;
            Win32Interop.MoveTrayGuideWindowNoActivate(_hwnd, targetX, targetY);
        }
    }

    private void SettleAtRest()
    {
        ApplyAnimationSample(new TrayGuideAnimationSample(
            OffsetXDip: 0.0,
            OffsetYDip: 0.0,
            ContentOpacity: 1.0,
            ArrowOffsetXDip: 0.0,
            ArrowOffsetYDip: 0.0,
            AccentBorderOpacity: 0.45,
            IsAnimating: false));
    }

    private void UpdateBubblePaths()
    {
        var dipWidth = _placement.WindowRect.Width > 0 && _dpiScale > 0
            ? _placement.WindowRect.Width / _dpiScale
            : TrayGuideBubbleMetrics.BodyWidth;
        var dipHeight = _placement.WindowRect.Height > 0 && _dpiScale > 0
            ? _placement.WindowRect.Height / _dpiScale
            : TrayGuideBubbleMetrics.DefaultBodyHeight + TrayGuideBubbleMetrics.TailHeight;

        _backgroundPath.Data = CreateBubbleGeometry(
            dipWidth,
            dipHeight,
            TrayGuideBubbleMetrics.CornerRadius,
            TrayGuideBubbleMetrics.TailWidth,
            TrayGuideBubbleMetrics.TailHeight,
            _placement.TailCenterFraction,
            _placement.TailEdge,
            inset: 0.0);

        _borderPath.Data = CreateBubbleGeometry(
            dipWidth,
            dipHeight,
            TrayGuideBubbleMetrics.CornerRadius,
            TrayGuideBubbleMetrics.TailWidth,
            TrayGuideBubbleMetrics.TailHeight,
            _placement.TailCenterFraction,
            _placement.TailEdge,
            inset: 0.5);

        _accentBorderPath.Data = CreateBubbleGeometry(
            dipWidth,
            dipHeight,
            TrayGuideBubbleMetrics.CornerRadius,
            TrayGuideBubbleMetrics.TailWidth,
            TrayGuideBubbleMetrics.TailHeight,
            _placement.TailCenterFraction,
            _placement.TailEdge,
            inset: 0.0);
    }

    private void ApplyBubbleRegion(
        PixelRect rect,
        double dpiScale,
        double tailCenterFraction,
        TrayGuideTailEdge tailEdge)
    {
        var scale = dpiScale > 0 ? dpiScale : 1.0;
        var cornerRadiusPx = Math.Max(1, (int)Math.Round(TrayGuideBubbleMetrics.CornerRadius * scale));
        var tailWidthPx = Math.Max(4, (int)Math.Round(TrayGuideBubbleMetrics.TailWidth * scale));
        var tailHeightPx = Math.Max(2, (int)Math.Round(TrayGuideBubbleMetrics.TailHeight * scale));

        Win32Interop.ApplyTrayGuideBubbleRegion(
            _hwnd,
            rect.Width,
            rect.Height,
            cornerRadiusPx,
            tailWidthPx,
            tailHeightPx,
            tailCenterFraction,
            tailEdge);
    }

    private static PathGeometry CreateBubbleGeometry(
        double width,
        double height,
        double cornerRadius,
        double tailWidth,
        double tailHeight,
        double tailCenterFraction,
        TrayGuideTailEdge tailEdge,
        double inset = 0.0)
    {
        var left = inset;
        var top = inset;
        var right = Math.Max(left + 1.0, width - inset);
        var bottom = Math.Max(top + 1.0, height - inset);
        var innerWidth = right - left;
        var innerHeight = bottom - top;

        var isSideTail = tailEdge is TrayGuideTailEdge.Left or TrayGuideTailEdge.Right;
        var bodyDimX = isSideTail ? Math.Max(0.0, innerWidth - tailHeight) : innerWidth;
        var bodyDimY = isSideTail ? innerHeight : Math.Max(0.0, innerHeight - tailHeight);
        var cr = Math.Min(
            Math.Max(0.0, cornerRadius - inset),
            Math.Min(bodyDimX / 2.0, bodyDimY / 2.0));
        var halfTail = tailWidth / 2.0;

        PathFigure figure;
        if (tailEdge == TrayGuideTailEdge.Top)
        {
            var cx = left + BubbleWindowMetrics.ComputeTailCenterX(innerWidth, cr, tailWidth, tailCenterFraction);
            var bodyTop = Math.Min(bottom - cr * 2.0, top + tailHeight);
            figure = new PathFigure
            {
                StartPoint = new Point(left + cr, bodyTop),
                IsClosed = true,
                IsFilled = true,
            };

            // Top edge left of tail -> upward tail tip -> top edge right of tail -> top-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(cx - halfTail, bodyTop) });
            figure.Segments.Add(new LineSegment { Point = new Point(cx, top) });
            figure.Segments.Add(new LineSegment { Point = new Point(cx + halfTail, bodyTop) });
            figure.Segments.Add(new LineSegment { Point = new Point(right - cr, bodyTop) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(right, bodyTop + cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Right edge -> bottom-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(right, bottom - cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(right - cr, bottom),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Bottom edge -> bottom-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(left + cr, bottom) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(left, bottom - cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Left edge -> top-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(left, bodyTop + cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(left + cr, bodyTop),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });
        }
        else if (tailEdge == TrayGuideTailEdge.Left)
        {
            var cy = top + BubbleWindowMetrics.ComputeTailCenterX(innerHeight, cr, tailWidth, tailCenterFraction);
            var bodyLeft = Math.Min(right - cr * 2.0, left + tailHeight);
            figure = new PathFigure
            {
                StartPoint = new Point(bodyLeft + cr, top),
                IsClosed = true,
                IsFilled = true,
            };

            // Top edge -> top-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(right - cr, top) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(right, top + cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Right edge -> bottom-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(right, bottom - cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(right - cr, bottom),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Bottom edge -> bottom-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(bodyLeft + cr, bottom) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(bodyLeft, bottom - cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Left edge below tail -> leftward tail tip -> left edge above tail -> top-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(bodyLeft, cy + halfTail) });
            figure.Segments.Add(new LineSegment { Point = new Point(left, cy) });
            figure.Segments.Add(new LineSegment { Point = new Point(bodyLeft, cy - halfTail) });
            figure.Segments.Add(new LineSegment { Point = new Point(bodyLeft, top + cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(bodyLeft + cr, top),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });
        }
        else if (tailEdge == TrayGuideTailEdge.Right)
        {
            var cy = top + BubbleWindowMetrics.ComputeTailCenterX(innerHeight, cr, tailWidth, tailCenterFraction);
            var bodyRight = Math.Max(left + cr * 2.0, right - tailHeight);
            figure = new PathFigure
            {
                StartPoint = new Point(left + cr, top),
                IsClosed = true,
                IsFilled = true,
            };

            // Top edge -> top-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(bodyRight - cr, top) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(bodyRight, top + cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Right edge above tail -> rightward tail tip -> right edge below tail -> bottom-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(bodyRight, cy - halfTail) });
            figure.Segments.Add(new LineSegment { Point = new Point(right, cy) });
            figure.Segments.Add(new LineSegment { Point = new Point(bodyRight, cy + halfTail) });
            figure.Segments.Add(new LineSegment { Point = new Point(bodyRight, bottom - cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(bodyRight - cr, bottom),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Bottom edge -> bottom-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(left + cr, bottom) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(left, bottom - cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Left edge -> top-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(left, top + cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(left + cr, top),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });
        }
        else
        {
            var cx = left + BubbleWindowMetrics.ComputeTailCenterX(innerWidth, cr, tailWidth, tailCenterFraction);
            var bodyBottom = Math.Max(top + cr * 2.0, bottom - tailHeight);
            figure = new PathFigure
            {
                StartPoint = new Point(left + cr, top),
                IsClosed = true,
                IsFilled = true,
            };

            // Top edge -> top-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(right - cr, top) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(right, top + cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Right edge -> bottom-right corner
            figure.Segments.Add(new LineSegment { Point = new Point(right, bodyBottom - cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(right - cr, bodyBottom),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Bottom edge right of tail -> downward tail tip -> bottom edge left of tail -> bottom-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(cx + halfTail, bodyBottom) });
            figure.Segments.Add(new LineSegment { Point = new Point(cx, bottom) });
            figure.Segments.Add(new LineSegment { Point = new Point(cx - halfTail, bodyBottom) });
            figure.Segments.Add(new LineSegment { Point = new Point(left + cr, bodyBottom) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(left, bodyBottom - cr),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });

            // Left edge -> top-left corner
            figure.Segments.Add(new LineSegment { Point = new Point(left, top + cr) });
            figure.Segments.Add(new ArcSegment
            {
                Point = new Point(left + cr, top),
                Size = new Size(cr, cr),
                SweepDirection = SweepDirection.Clockwise,
            });
        }

        var geometry = new PathGeometry();
        geometry.Figures.Add(figure);
        return geometry;
    }

    private static Border BuildBrandLogoTile(BrandGradient brandGradientColors, double size)
    {
        var whiteBrush = new SolidColorBrush(Colors.White);
        var canvas = new Canvas
        {
            Width = CrossPasteGlyphSpec.Viewport,
            Height = CrossPasteGlyphSpec.Viewport,
            IsHitTestVisible = false,
        };

        foreach (var spec in CrossPasteGlyphSpec.Strokes)
        {
            var cap = spec.FlatCapWhenComplete ? PenLineCap.Flat : PenLineCap.Round;
            canvas.Children.Add(new XamlPath
            {
                Stroke = whiteBrush,
                StrokeThickness = spec.StrokeWidth,
                StrokeStartLineCap = cap,
                StrokeEndLineCap = cap,
                StrokeLineJoin = PenLineJoin.Round,
                Data = CreateGlyphPathGeometry(spec.Start, spec.Segments, isClosed: false),
                IsHitTestVisible = false,
            });
        }

        canvas.Children.Add(new XamlPath
        {
            Fill = whiteBrush,
            Data = CreateGlyphPathGeometry(
                CrossPasteGlyphSpec.ShoulderStart,
                CrossPasteGlyphSpec.ShoulderSegments,
                isClosed: true),
            IsHitTestVisible = false,
        });

        return new Border
        {
            Width = size,
            Height = size,
            CornerRadius = new CornerRadius(size / 4.0),
            Background = BuildBrandGradientBrush(brandGradientColors),
            Padding = new Thickness(size * 0.1),
            VerticalAlignment = VerticalAlignment.Center,
            IsHitTestVisible = false,
            Child = new Viewbox
            {
                Stretch = Stretch.Uniform,
                Child = canvas,
            },
        };
    }

    private static LinearGradientBrush BuildBrandGradientBrush(BrandGradient colors)
    {
        var brush = new LinearGradientBrush
        {
            StartPoint = new Point(0.5, 0.0),
            EndPoint = new Point(0.5, 1.0),
        };
        brush.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(colors.Top), Offset = 0.0 });
        brush.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(colors.Middle), Offset = 0.5 });
        brush.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(colors.Bottom), Offset = 1.0 });
        return brush;
    }

    private static PathGeometry CreateGlyphPathGeometry(
        GlyphPoint start,
        IReadOnlyList<GlyphSegment> segments,
        bool isClosed)
    {
        var figure = new PathFigure
        {
            StartPoint = new Point(start.X, start.Y),
            IsClosed = isClosed,
            IsFilled = isClosed,
        };

        foreach (var seg in segments)
        {
            if (seg.IsCubic)
            {
                figure.Segments.Add(new BezierSegment
                {
                    Point1 = new Point(seg.Control1.X, seg.Control1.Y),
                    Point2 = new Point(seg.Control2.X, seg.Control2.Y),
                    Point3 = new Point(seg.End.X, seg.End.Y),
                });
            }
            else
            {
                figure.Segments.Add(new LineSegment
                {
                    Point = new Point(seg.End.X, seg.End.Y),
                });
            }
        }

        var geometry = new PathGeometry();
        geometry.Figures.Add(figure);
        return geometry;
    }

    private static bool CheckSystemAnimationsEnabled()
    {
        try
        {
            return new UISettings().AnimationsEnabled;
        }
        catch
        {
            return true;
        }
    }
}
