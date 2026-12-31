using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.Foundation;
using Windows.UI.Text;
using FontWeights = Microsoft.UI.Text.FontWeights;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 native WinUI 3 port of Kotlin <c>TutorialButton.kt</c> and macOS <c>TutorialButton.swift</c>:
/// italic <c>labelSmall</c> primary text button that pulses gently 3 times on appear
/// (<c>1.0 -&gt; 0.95 -&gt; 1.0</c>, <c>1000 ms</c> ease-in-out per leg) and then rests so it never
/// keeps the window redrawing.
/// </summary>
internal sealed partial class TutorialButtonControl : UserControl
{
    public const int PulseCount = 3;

    private readonly Button _button;
    private readonly TextBlock _label;
    private readonly ScaleTransform _scaleTransform;
    private readonly Storyboard _pulseStoryboard;

    private ThemePalette _palette;
    private bool _isHovered;
    private bool _hasPulsedThisVisibility;

    public TutorialButtonControl(
        string text,
        ThemePalette palette,
        Action onClick,
        string? fontFamilyUri = null)
    {
        _palette = palette;

        _scaleTransform = new ScaleTransform { ScaleX = 1.0, ScaleY = 1.0 };
        _label = new TextBlock
        {
            Text = text,
            FontSize = 11,
            FontWeight = FontWeights.Medium,
            FontStyle = FontStyle.Italic,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
            RenderTransformOrigin = new Point(0.5, 0.5),
            RenderTransform = _scaleTransform,
            VerticalAlignment = VerticalAlignment.Center,
        };
        if (!string.IsNullOrWhiteSpace(fontFamilyUri))
        {
            _label.FontFamily = new FontFamily(fontFamilyUri);
        }

        var transparent = new SolidColorBrush(Colors.Transparent);
        _button = new Button
        {
            Content = _label,
            Background = transparent,
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(14),
            Padding = new Thickness(12, 6, 12, 6),
            MinWidth = 0,
            MinHeight = 0,
            IsTabStop = false,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _button.Resources["ButtonBackground"] = transparent;
        _button.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.08);
        _button.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.14);
        _button.Resources["ButtonBorderBrush"] = transparent;
        _button.Resources["ButtonBorderBrushPointerOver"] = transparent;
        _button.Resources["ButtonBorderBrushPressed"] = transparent;

        _button.PointerEntered += (_, _) =>
        {
            _isHovered = true;
            UpdateHoverFill();
        };
        _button.PointerExited += (_, _) =>
        {
            _isHovered = false;
            UpdateHoverFill();
        };
        _button.Click += (_, _) => onClick();

        Content = _button;

        _pulseStoryboard = BuildPulseStoryboard(_scaleTransform);

        Loaded += (_, _) =>
        {
            if (Visibility == Visibility.Visible && !_hasPulsedThisVisibility)
            {
                StartPulse();
            }
        };
        Unloaded += (_, _) => StopPulse();
    }

    public void UpdateVisuals(string text, ThemePalette palette, string? fontFamilyUri = null)
    {
        _palette = palette;
        _label.Text = text;
        _label.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
        if (!string.IsNullOrWhiteSpace(fontFamilyUri))
        {
            _label.FontFamily = new FontFamily(fontFamilyUri);
        }

        var hover = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.08);
        var pressed = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.14);
        _button.Resources["ButtonBackgroundPointerOver"] = hover;
        _button.Resources["ButtonBackgroundPressed"] = pressed;
        UpdateHoverFill();
    }

    public void SetShown(bool visible)
    {
        var wasVisible = Visibility == Visibility.Visible;
        Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        if (visible)
        {
            if (!wasVisible && IsLoaded)
            {
                StartPulse();
            }
        }
        else
        {
            _hasPulsedThisVisibility = false;
            StopPulse();
        }
    }

    private void UpdateHoverFill()
    {
        _button.Background = _isHovered
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08)
            : new SolidColorBrush(Colors.Transparent);
    }

    private void StartPulse()
    {
        _hasPulsedThisVisibility = true;
        _pulseStoryboard.Stop();
        _scaleTransform.ScaleX = 1.0;
        _scaleTransform.ScaleY = 1.0;
        _pulseStoryboard.Begin();
    }

    private void StopPulse()
    {
        _pulseStoryboard.Stop();
        _scaleTransform.ScaleX = 1.0;
        _scaleTransform.ScaleY = 1.0;
    }

    private static Storyboard BuildPulseStoryboard(ScaleTransform target)
    {
        var storyboard = new Storyboard();
        var ease = new CubicEase { EasingMode = EasingMode.EaseInOut };

        var animX = new DoubleAnimation
        {
            From = 1.0,
            To = 0.95,
            Duration = new Duration(TimeSpan.FromMilliseconds(1000)),
            AutoReverse = true,
            RepeatBehavior = new RepeatBehavior(PulseCount),
            EasingFunction = ease,
        };
        Storyboard.SetTarget(animX, target);
        Storyboard.SetTargetProperty(animX, "ScaleX");

        var animY = new DoubleAnimation
        {
            From = 1.0,
            To = 0.95,
            Duration = new Duration(TimeSpan.FromMilliseconds(1000)),
            AutoReverse = true,
            RepeatBehavior = new RepeatBehavior(PulseCount),
            EasingFunction = ease,
        };
        Storyboard.SetTarget(animY, target);
        Storyboard.SetTargetProperty(animY, "ScaleY");

        storyboard.Children.Add(animX);
        storyboard.Children.Add(animY);
        return storyboard;
    }
}
