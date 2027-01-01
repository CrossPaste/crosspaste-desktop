using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.System;

namespace CrossPaste.Windows;

// =============================================================================
// Shared Storage / Transfer Primitives & Wrapping Flow Panel
// =============================================================================

internal enum StoragePillStyle
{
    Tonal,
    Text,
    Destructive,
}

internal static class StorageViewPrimitives
{
    private const double SectionCardCornerRadius = 12.0;
    private const double SettingRowMinHeight = 56.0;
    private const double DividerLeadingInset = 56.0;

    public static StackPanel CreatePageStack() => new()
    {
        Orientation = Orientation.Vertical,
        Spacing = 8,
        Padding = new Thickness(16, 0, 16, 16),
    };

    public static TextBlock CreateSectionHeader(ThemePalette palette, string? fontUri, string title, double topPadding) => new()
    {
        Text = title,
        FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
        FontSize = 14,
        FontWeight = FontWeights.SemiBold,
        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionTitleColor),
        Margin = new Thickness(8, topPadding, 8, 4),
    };

    public static Border CreateSectionCard(ThemePalette palette, IReadOnlyList<UIElement> children)
    {
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };
        foreach (var child in children)
        {
            stack.Children.Add(child);
        }

        return new Border
        {
            CornerRadius = new CornerRadius(SectionCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = stack,
        };
    }

    public static Border CreateRowDivider(ThemePalette palette, double leadingInset = DividerLeadingInset) => new()
    {
        Height = 1,
        Margin = new Thickness(leadingInset, 0, 0, 0),
        Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
    };

    public static Border CreateIconBadge(CrossPasteIcon icon, IconColorPair iconColor) => new()
    {
        Width = 32,
        Height = 32,
        CornerRadius = new CornerRadius(8),
        Background = ThemeBrushHelper.BrushFromArgb(iconColor.BgColor),
        VerticalAlignment = VerticalAlignment.Center,
        Child = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = ThemeBrushHelper.BrushFromArgb(iconColor.Color),
        },
    };

    public static Grid CreateRowBody(
        ThemePalette palette,
        string? fontUri,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        FrameworkElement? trailing,
        int titleMaxLines = 1,
        int subtitleMaxLines = 2,
        double titleFontSize = 14.0,
        string? titleTooltip = null,
        string? subtitleTooltip = null)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var grid = new Grid
        {
            ColumnSpacing = 12,
            MinHeight = SettingRowMinHeight,
            Padding = new Thickness(16, 12, 16, 12),
        };

        var col = 0;
        if (icon is CrossPasteIcon ic && iconColor is IconColorPair pair)
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var badge = CreateIconBadge(ic, pair);
            Grid.SetColumn(badge, col++);
            grid.Children.Add(badge);
        }

        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var titleBlock = new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = titleFontSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
            TextWrapping = titleMaxLines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = titleMaxLines,
        };
        if (!string.IsNullOrWhiteSpace(titleTooltip))
        {
            ToolTipService.SetToolTip(titleBlock, titleTooltip);
        }
        textStack.Children.Add(titleBlock);

        if (!string.IsNullOrWhiteSpace(subtitle))
        {
            var subtitleBlock = new TextBlock
            {
                Text = subtitle,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextWrapping = subtitleMaxLines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
                MaxLines = subtitleMaxLines,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            if (!string.IsNullOrWhiteSpace(subtitleTooltip))
            {
                ToolTipService.SetToolTip(subtitleBlock, subtitleTooltip);
            }
            textStack.Children.Add(subtitleBlock);
        }
        Grid.SetColumn(textStack, col++);
        grid.Children.Add(textStack);

        if (trailing is not null)
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            Grid.SetColumn(trailing, col);
            grid.Children.Add(trailing);
        }

        return grid;
    }

    public static UIElement CreateSwitchRow(
        ThemePalette palette,
        string? fontUri,
        string title,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        bool isOn,
        bool enabled,
        Action<bool> onChange,
        string? subtitle = null)
    {
        var suppress = false;
        var toggle = new ToggleSwitch
        {
            Tag = $"storage-switch:{title}",
            IsOn = isOn,
            IsEnabled = enabled,
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        toggle.Toggled += (_, _) =>
        {
            if (suppress || !enabled)
            {
                return;
            }
            onChange(toggle.IsOn);
        };

        var body = CreateRowBody(palette, fontUri, title, subtitle, icon, iconColor, toggle);
        var host = new Border
        {
            Background = new SolidColorBrush(Colors.Transparent),
            Opacity = enabled ? 1.0 : 0.60,
            Child = body,
        };
        if (enabled)
        {
            host.PointerEntered += (_, _) =>
                host.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.04);
            host.PointerExited += (_, _) =>
                host.Background = new SolidColorBrush(Colors.Transparent);
            host.Tapped += (_, e) =>
            {
                if (e.OriginalSource is DependencyObject src && IsDescendantOf(src, toggle))
                {
                    return;
                }
                suppress = true;
                toggle.IsOn = !toggle.IsOn;
                suppress = false;
                onChange(toggle.IsOn);
            };
        }
        return host;
    }

    public static UIElement CreateDropdownRow(
        ThemePalette palette,
        string? fontUri,
        string title,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        int selectedIndex,
        IReadOnlyList<(int Index, string Label)> options,
        Action<int> onSelect,
        string? subtitle = null)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var selectedLabel = options.FirstOrDefault(o => o.Index == selectedIndex).Label
            ?? options.FirstOrDefault().Label
            ?? string.Empty;

        var content = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
        };
        content.Children.Add(new TextBlock
        {
            Text = selectedLabel,
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
        });
        content.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ExpandMore,
            IconSize = 16,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
        });

        var triggerBtn = new Button
        {
            Height = 32,
            MinHeight = 32,
            Padding = new Thickness(12, 0, 10, 0),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
            VerticalAlignment = VerticalAlignment.Center,
            Content = content,
        };
        triggerBtn.Click += (_, _) =>
        {
            var menu = new MenuFlyout
            {
                Placement = FlyoutPlacementMode.BottomEdgeAlignedRight,
            };
            foreach (var (index, label) in options)
            {
                var captured = index;
                var item = new ToggleMenuFlyoutItem
                {
                    Text = label,
                    IsChecked = captured == selectedIndex,
                };
                item.Click += (_, _) => onSelect(captured);
                menu.Items.Add(item);
            }
            menu.ShowAt(triggerBtn);
        };

        return CreateRowBody(palette, fontUri, title, subtitle, icon, iconColor, triggerBtn);
    }

    /// <summary>
    /// Editable numeric counter matching Kotlin <c>Counter(defaultValue, unit, rule)</c> and macOS
    /// <c>StorageCounterRow</c>: decrement button + editable monospaced numeric input + unit + increment button.
    /// </summary>
    public static UIElement CreateCounterRow(
        ThemePalette palette,
        string? fontUri,
        string title,
        string? subtitle,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        int value,
        int min,
        int max,
        int step,
        string unit,
        bool enabled,
        Action<int> onCommit)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var currentValue = value;

        var counterTextBoxStyle = Application.Current.Resources["CrossPasteCounterTextBoxStyle"] as Style;
        var input = new TextBox
        {
            Style = counterTextBoxStyle,
            Text = currentValue.ToString(),
            FontFamily = fontFamily,
            FontSize = 12.5,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
            Background = new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(0),
            Width = 46,
            MinWidth = 46,
            Height = 28,
            MinHeight = 28,
            TextAlignment = TextAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
            IsEnabled = enabled,
        };

        void Commit(int next)
        {
            var clamped = Math.Clamp(next, min, max);
            input.Text = clamped.ToString();
            if (clamped != currentValue)
            {
                currentValue = clamped;
                onCommit(clamped);
            }
        }

        void CommitDraft()
        {
            var trimmed = input.Text?.Trim() ?? string.Empty;
            if (!int.TryParse(trimmed, out var parsed) || parsed < min || parsed > max)
            {
                input.Text = currentValue.ToString();
                return;
            }
            Commit(parsed);
        }

        input.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                CommitDraft();
            }
        };
        input.LostFocus += (_, _) => CommitDraft();

        var minusBtn = CreateStepCircleButton(
            palette,
            CrossPasteIcon.Remove,
            enabled: enabled && (long)currentValue - step >= min,
            onClick: () => Commit((int)Math.Clamp((long)currentValue - step, min, max)));

        var plusBtn = CreateStepCircleButton(
            palette,
            CrossPasteIcon.Add,
            enabled: enabled && (long)currentValue + step <= max,
            onClick: () => Commit((int)Math.Clamp((long)currentValue + step, min, max)));

        var pillContent = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        pillContent.Children.Add(input);
        pillContent.Children.Add(new TextBlock
        {
            Text = unit,
            FontFamily = fontFamily,
            FontSize = 11.5,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        });

        var valuePill = new Border
        {
            Height = 28,
            Padding = new Thickness(8, 0, 8, 0),
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
            VerticalAlignment = VerticalAlignment.Center,
            Child = pillContent,
        };

        var controls = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
            Opacity = enabled ? 1.0 : 0.55,
        };
        controls.Children.Add(minusBtn);
        controls.Children.Add(valuePill);
        controls.Children.Add(plusBtn);

        return CreateRowBody(palette, fontUri, title, subtitle, icon, iconColor, controls, subtitleMaxLines: 3);
    }

    private static Button CreateStepCircleButton(
        ThemePalette palette,
        CrossPasteIcon icon,
        bool enabled,
        Action onClick)
    {
        var btn = new Button
        {
            Width = 26,
            Height = 26,
            MinWidth = 26,
            MinHeight = 26,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(13),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
            IsEnabled = enabled,
            Content = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 14,
                Foreground = enabled
                    ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface)
                    : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.30),
            },
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    public static (Button Button, TextBlock Label) CreateActionPillButton(
        ThemePalette palette,
        string? fontUri,
        string title,
        StoragePillStyle style,
        bool enabled,
        Action onClick)
    {
        var label = new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            MaxLines = 1,
        };
        var button = new Button
        {
            Height = 32,
            MinHeight = 32,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
            Content = label,
        };
        UpdateActionPillEnabled(palette, button, label, style, enabled);
        button.Click += (_, _) => onClick();
        return (button, label);
    }

    public static void UpdateActionPillEnabled(
        ThemePalette palette,
        Button button,
        TextBlock label,
        StoragePillStyle style,
        bool enabled)
    {
        button.IsEnabled = enabled;
        Brush bg;
        Brush hoverBg;
        Brush fg;

        if (!enabled)
        {
            bg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.10);
            hoverBg = bg;
            fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.38);
        }
        else
        {
            switch (style)
            {
                case StoragePillStyle.Tonal:
                    bg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SecondaryContainer);
                    hoverBg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SecondaryContainer, 0.85);
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSecondaryContainer);
                    break;

                case StoragePillStyle.Text:
                    bg = new SolidColorBrush(Colors.Transparent);
                    hoverBg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.08);
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
                    break;

                case StoragePillStyle.Destructive:
                    bg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error);
                    hoverBg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error, 0.88);
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnError);
                    break;

                default:
                    bg = new SolidColorBrush(Colors.Transparent);
                    hoverBg = bg;
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
                    break;
            }
        }

        button.Background = bg;
        button.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        button.Resources["ButtonBackgroundPressed"] = hoverBg;
        button.Resources["ButtonBackgroundDisabled"] = bg;
        label.Foreground = fg;
    }

    private static bool IsDescendantOf(DependencyObject element, DependencyObject ancestor)
    {
        var current = element;
        while (current is not null)
        {
            if (ReferenceEquals(current, ancestor))
            {
                return true;
            }
            current = VisualTreeHelper.GetParent(current);
        }
        return false;
    }
}

/// <summary>
/// Minimal NativeAOT-safe wrapping horizontal panel matching Compose <c>FlowRow</c>.
/// </summary>
internal sealed partial class FlowWrapPanel : Panel
{
    public double HorizontalSpacing { get; set; } = 8.0;
    public double VerticalSpacing { get; set; } = 8.0;

    protected override Size MeasureOverride(Size availableSize)
    {
        var maxWidth = double.IsInfinity(availableSize.Width) ? double.MaxValue : availableSize.Width;
        var unconstrained = new Size(maxWidth, double.PositiveInfinity);

        double x = 0;
        double y = 0;
        double lineHeight = 0;
        double usedWidth = 0;

        foreach (var child in Children)
        {
            child.Measure(unconstrained);
            var desired = child.DesiredSize;
            if (x > 0 && x + desired.Width > maxWidth)
            {
                x = 0;
                y += lineHeight + VerticalSpacing;
                lineHeight = 0;
            }

            lineHeight = Math.Max(lineHeight, desired.Height);
            x += desired.Width + HorizontalSpacing;
            usedWidth = Math.Max(usedWidth, Math.Min(x - HorizontalSpacing, maxWidth));
        }

        return new Size(usedWidth, y + lineHeight);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        double x = 0;
        double y = 0;
        double lineHeight = 0;

        foreach (var child in Children)
        {
            var desired = child.DesiredSize;
            if (x > 0 && x + desired.Width > finalSize.Width)
            {
                x = 0;
                y += lineHeight + VerticalSpacing;
                lineHeight = 0;
            }

            child.Arrange(new Rect(x, y, desired.Width, desired.Height));
            lineHeight = Math.Max(lineHeight, desired.Height);
            x += desired.Width + HorizontalSpacing;
        }

        return finalSize;
    }
}
