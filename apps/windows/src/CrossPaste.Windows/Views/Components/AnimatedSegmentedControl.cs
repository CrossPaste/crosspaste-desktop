using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.UI.ViewManagement;

namespace CrossPaste.Windows;

internal readonly record struct AnimatedSegmentedOption(string Key, string Label);

/// <summary>
/// Reusable NativeAOT-safe WinUI 3 animated segmented switcher mirroring macOS
/// <c>CrossPasteAnimatedSegmentedControl</c> and Kotlin <c>AnimatedSegmentedControl.kt</c> 1:1:
/// - Rounded track (<c>SurfaceContainerHighest</c>, 12 epx radius, 4 epx padding)
/// - Content-sized horizontal layout (never stretches full-width by default)
/// - Animated sliding thumb (<c>Surface</c>, 8 epx radius) smoothly interpolating X offset and width
/// - Bold <c>Primary</c> active label, muted <c>OnSurfaceVariant</c> inactive label with subtle hover fill
/// </summary>
internal sealed partial class AnimatedSegmentedControl : Grid
{
    private readonly List<AnimatedSegmentedOption> _options;
    private readonly Action<string> _onSelected;
    private readonly double _itemHorizontalPadding;
    private readonly double _itemVerticalPadding;
    private readonly Border _trackBorder;
    private readonly Grid _trackGrid;
    private readonly Border _indicator;
    private readonly TranslateTransform _indicatorTransform;
    private readonly StackPanel _itemsPanel;
    private readonly string _groupName = $"CrossPasteSegmented_{Guid.NewGuid():N}";
    private readonly List<RadioButton> _itemButtons = new();
    private readonly List<TextBlock> _itemLabels = new();
    private readonly List<TextBlock> _itemWidthReservedLabels = new();

    private ThemePalette _palette;
    private string? _fontUri;
    private int _selectedIndex;
    private int _hoveredIndex = -1;
    private bool _hasPositionedIndicator;
    private bool _suppressCheckedEvents;
    private double _activeTargetX;
    private double _activeTargetWidth;
    private Storyboard? _activeStoryboard;
    private bool _detached;

    public AnimatedSegmentedControl(
        IReadOnlyList<AnimatedSegmentedOption> options,
        string selectedKey,
        ThemePalette palette,
        string? fontUri,
        Action<string> onSelected,
        double itemHorizontalPadding = AnimatedSegmentedControlMetrics.ItemHorizontalPadding,
        double itemVerticalPadding = AnimatedSegmentedControlMetrics.ItemVerticalPadding)
    {
        _options = options.ToList();
        _palette = palette;
        _fontUri = fontUri;
        _onSelected = onSelected;
        _itemHorizontalPadding = itemHorizontalPadding;
        _itemVerticalPadding = itemVerticalPadding;

        _selectedIndex = FindIndexByKey(selectedKey);
        if (_selectedIndex < 0 && _options.Count > 0)
        {
            _selectedIndex = 0;
        }

        HorizontalAlignment = HorizontalAlignment.Left;
        VerticalAlignment = VerticalAlignment.Center;

        _indicatorTransform = new TranslateTransform();
        _indicator = new Border
        {
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Stretch,
            CornerRadius = new CornerRadius(AnimatedSegmentedControlMetrics.IndicatorCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Surface),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, _palette.IsDark ? 0.10 : 0.06),
            BorderThickness = new Thickness(0.5),
            IsHitTestVisible = false,
            Visibility = Visibility.Collapsed,
            RenderTransform = _indicatorTransform,
        };

        _itemsPanel = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 0,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _itemsPanel.SizeChanged += OnLayoutMetricsChanged;

        _trackGrid = new Grid();
        _trackGrid.Children.Add(_indicator);
        _trackGrid.Children.Add(_itemsPanel);

        _trackBorder = new Border
        {
            CornerRadius = new CornerRadius(AnimatedSegmentedControlMetrics.TrackCornerRadius),
            Padding = new Thickness(AnimatedSegmentedControlMetrics.TrackPadding),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest),
            Child = _trackGrid,
        };
        Children.Add(_trackBorder);

        BuildOptionButtons();
        ApplyItemVisuals();

        Loaded += OnLoaded;
        Unloaded += OnUnloaded;
    }

    public int SelectedIndex => _selectedIndex;

    public string? SelectedKey =>
        _selectedIndex >= 0 && _selectedIndex < _options.Count
            ? _options[_selectedIndex].Key
            : null;

    public void SetSelectedKey(string key, bool animate = true)
    {
        var index = FindIndexByKey(key);
        if (index >= 0)
        {
            SetSelectedIndex(index, animate);
        }
    }

    public void SetSelectedIndex(int index, bool animate = true)
    {
        var clamped = AnimatedSegmentedControlMetrics.ClampSelectedIndex(index, _options.Count);
        if (clamped < 0 || clamped == _selectedIndex)
        {
            return;
        }

        _selectedIndex = clamped;
        ApplyItemVisuals();
        UpdateIndicatorPosition(animate);
    }

    public void UpdateTheme(ThemePalette palette, string? fontUri = null)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        if (fontUri is not null)
        {
            _fontUri = fontUri;
        }

        _trackBorder.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest);
        _indicator.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Surface);
        _indicator.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, _palette.IsDark ? 0.10 : 0.06);

        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        for (var i = 0; i < _itemLabels.Count; i++)
        {
            _itemLabels[i].FontFamily = fontFamily;
            _itemWidthReservedLabels[i].FontFamily = fontFamily;
        }

        ApplyItemVisuals();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        StopActiveAnimation();
        Loaded -= OnLoaded;
        Unloaded -= OnUnloaded;
        _itemsPanel.SizeChanged -= OnLayoutMetricsChanged;
        for (var i = 0; i < _itemButtons.Count; i++)
        {
            _itemButtons[i].SizeChanged -= OnLayoutMetricsChanged;
        }
    }

    private void BuildOptionButtons()
    {
        var plainRadioButtonStyle = Application.Current.Resources["CrossPastePlainRadioButtonStyle"] as Style;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        _suppressCheckedEvents = true;
        try
        {
            for (var i = 0; i < _options.Count; i++)
            {
                var index = i;
                var option = _options[i];
                // Reserve Bold width with an invisible sibling so toggling Bold/Normal on selection
                // never shifts sibling segments or triggers a mid-animation SizeChanged pass.
                var reservedBoldLabel = new TextBlock
                {
                    Text = option.Label,
                    FontFamily = fontFamily,
                    FontSize = AnimatedSegmentedControlMetrics.LabelFontSize,
                    FontWeight = FontWeights.Bold,
                    MaxLines = 1,
                    Opacity = 0,
                    IsHitTestVisible = false,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                AutomationProperties.SetAccessibilityView(reservedBoldLabel, AccessibilityView.Raw);

                var label = new TextBlock
                {
                    Text = option.Label,
                    FontFamily = fontFamily,
                    FontSize = AnimatedSegmentedControlMetrics.LabelFontSize,
                    MaxLines = 1,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                var labelHost = new Grid();
                labelHost.Children.Add(reservedBoldLabel);
                labelHost.Children.Add(label);

                var button = new RadioButton
                {
                    Style = plainRadioButtonStyle,
                    GroupName = _groupName,
                    IsChecked = index == _selectedIndex,
                    Padding = new Thickness(
                        _itemHorizontalPadding,
                        _itemVerticalPadding,
                        _itemHorizontalPadding,
                        _itemVerticalPadding),
                    CornerRadius = new CornerRadius(AnimatedSegmentedControlMetrics.IndicatorCornerRadius),
                    Background = new SolidColorBrush(Colors.Transparent),
                    Content = labelHost,
                };
                AutomationProperties.SetName(button, option.Label);

                button.SizeChanged += OnLayoutMetricsChanged;
                button.PointerEntered += (_, _) =>
                {
                    if (_detached)
                    {
                        return;
                    }

                    _hoveredIndex = index;
                    ApplyItemVisuals();
                };
                button.PointerExited += (_, _) =>
                {
                    if (_detached)
                    {
                        return;
                    }

                    if (_hoveredIndex == index)
                    {
                        _hoveredIndex = -1;
                        ApplyItemVisuals();
                    }
                };
                button.Checked += (_, _) =>
                {
                    if (_detached || _suppressCheckedEvents || index == _selectedIndex)
                    {
                        return;
                    }

                    _selectedIndex = index;
                    ApplyItemVisuals();
                    UpdateIndicatorPosition(animate: true);
                    _onSelected(_options[index].Key);
                };

                _itemButtons.Add(button);
                _itemLabels.Add(label);
                _itemWidthReservedLabels.Add(reservedBoldLabel);
                _itemsPanel.Children.Add(button);
            }
        }
        finally
        {
            _suppressCheckedEvents = false;
        }
    }

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        if (!_detached)
        {
            UpdateIndicatorPosition(animate: false);
        }
    }

    private void OnUnloaded(object sender, RoutedEventArgs e)
    {
        StopActiveAnimation();
    }

    private void OnLayoutMetricsChanged(object sender, SizeChangedEventArgs e)
    {
        if (!_detached)
        {
            UpdateIndicatorPosition(animate: false);
        }
    }

    private void ApplyItemVisuals()
    {
        var activeFg = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        var inactiveFg = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant);
        var hoverBg = ThemeBrushHelper.BrushFromArgb(
            _palette.Scheme.OnSurface,
            AnimatedSegmentedControlMetrics.HoverFillOpacity);
        var transparent = new SolidColorBrush(Colors.Transparent);

        _suppressCheckedEvents = true;
        try
        {
            for (var i = 0; i < _itemButtons.Count; i++)
            {
                var isSelected = i == _selectedIndex;
                var isHovered = i == _hoveredIndex && !isSelected;

                if (_itemButtons[i].IsChecked != isSelected)
                {
                    _itemButtons[i].IsChecked = isSelected;
                }
                _itemLabels[i].FontWeight = isSelected ? FontWeights.Bold : FontWeights.Normal;
                _itemLabels[i].Foreground = isSelected ? activeFg : inactiveFg;
                _itemButtons[i].Background = isHovered ? hoverBg : transparent;
            }
        }
        finally
        {
            _suppressCheckedEvents = false;
        }
    }

    private void UpdateIndicatorPosition(bool animate)
    {
        if (_detached || _selectedIndex < 0 || _selectedIndex >= _itemButtons.Count)
        {
            return;
        }

        var widths = new double[_itemButtons.Count];
        for (var i = 0; i < _itemButtons.Count; i++)
        {
            var w = _itemButtons[i].ActualWidth;
            if (w <= 0)
            {
                return;
            }
            widths[i] = w;
        }

        var trackHeight = _itemsPanel.ActualHeight;
        if (trackHeight <= 0)
        {
            return;
        }

        var geometry = AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry(widths, _selectedIndex, trackHeight);
        if (geometry is not SegmentedIndicatorGeometry target || target.Width <= 0)
        {
            return;
        }

        if (!animate && _activeStoryboard is not null)
        {
            if (Math.Abs(_activeTargetX - target.OffsetX) < 0.5
                && Math.Abs(_activeTargetWidth - target.Width) < 0.5)
            {
                return;
            }
        }

        var durationMs = animate && _hasPositionedIndicator
            ? AnimatedSegmentedControlMetrics.EffectiveAnimationDurationMs(IsAnimationsEnabled())
            : 0;

        if (durationMs <= 0)
        {
            StopActiveAnimation();
            _indicatorTransform.X = target.OffsetX;
            _indicator.Width = target.Width;
            _indicator.Visibility = Visibility.Visible;
            _hasPositionedIndicator = true;
            return;
        }

        var startX = _indicatorTransform.X;
        var startWidth = double.IsNaN(_indicator.Width) || _indicator.Width <= 0
            ? target.Width
            : _indicator.Width;

        StopActiveAnimation();

        if (Math.Abs(startX - target.OffsetX) < 0.5 && Math.Abs(startWidth - target.Width) < 0.5)
        {
            _indicatorTransform.X = target.OffsetX;
            _indicator.Width = target.Width;
            _indicator.Visibility = Visibility.Visible;
            return;
        }

        _indicatorTransform.X = startX;
        _indicator.Width = startWidth;
        _indicator.Visibility = Visibility.Visible;

        var duration = new Duration(TimeSpan.FromMilliseconds(durationMs));
        var easing = new CubicEase { EasingMode = EasingMode.EaseOut };

        var slideAnim = new DoubleAnimation
        {
            From = startX,
            To = target.OffsetX,
            Duration = duration,
            EasingFunction = easing,
            EnableDependentAnimation = true,
        };
        Storyboard.SetTarget(slideAnim, _indicatorTransform);
        Storyboard.SetTargetProperty(slideAnim, "X");

        var widthAnim = new DoubleAnimation
        {
            From = startWidth,
            To = target.Width,
            Duration = duration,
            EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut },
            EnableDependentAnimation = true,
        };
        Storyboard.SetTarget(widthAnim, _indicator);
        Storyboard.SetTargetProperty(widthAnim, "Width");

        var storyboard = new Storyboard();
        storyboard.Children.Add(slideAnim);
        storyboard.Children.Add(widthAnim);
        storyboard.Completed += (_, _) =>
        {
            if (ReferenceEquals(_activeStoryboard, storyboard))
            {
                _activeStoryboard = null;
                storyboard.Stop();
                _indicatorTransform.X = target.OffsetX;
                _indicator.Width = target.Width;
            }
        };

        _activeTargetX = target.OffsetX;
        _activeTargetWidth = target.Width;
        _activeStoryboard = storyboard;
        storyboard.Begin();
    }

    private void StopActiveAnimation()
    {
        if (_activeStoryboard is null)
        {
            return;
        }

        var currentX = _indicatorTransform.X;
        var currentWidth = _indicator.Width;
        var sb = _activeStoryboard;
        _activeStoryboard = null;
        sb.Stop();
        _indicatorTransform.X = currentX;
        if (!double.IsNaN(currentWidth) && currentWidth > 0)
        {
            _indicator.Width = currentWidth;
        }
    }

    private int FindIndexByKey(string key)
    {
        for (var i = 0; i < _options.Count; i++)
        {
            if (string.Equals(_options[i].Key, key, StringComparison.OrdinalIgnoreCase))
            {
                return i;
            }
        }
        return -1;
    }

    private static bool IsAnimationsEnabled()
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
