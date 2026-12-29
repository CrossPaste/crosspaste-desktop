using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace CrossPaste.Windows;

// =============================================================================
// Shared UI Helpers for Extension Views
// =============================================================================

internal static class ExtensionUiHelpers
{
    public static TextBlock CreateSectionHeader(
        ThemePalette palette,
        string? fontUri,
        string title,
        double topPadding = 0)
    {
        return new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionTitleColor),
            Margin = new Thickness(8, topPadding, 8, 4),
            TextWrapping = TextWrapping.Wrap,
        };
    }

    public static Border CreateSectionCard(ThemePalette palette, IEnumerable<UIElement> children)
    {
        var stack = new StackPanel { Orientation = Orientation.Vertical };
        foreach (var child in children)
        {
            stack.Children.Add(child);
        }

        return new Border
        {
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = stack,
        };
    }

    public static Border CreateRowDivider(ThemePalette palette, double leadingInset = 56)
    {
        return new Border
        {
            Height = 1,
            Margin = new Thickness(leadingInset, 0, 0, 0),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
        };
    }

    public static Button CreateInteractiveRowButton(ThemePalette palette, UIElement content)
    {
        var btn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            VerticalContentAlignment = VerticalAlignment.Stretch,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            CornerRadius = new CornerRadius(0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            MinHeight = 56,
            Content = content,
        };
        btn.Resources["ButtonBackgroundPointerOver"] =
            ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.04);
        btn.Resources["ButtonBackgroundPressed"] =
            ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.08);
        return btn;
    }

    public static Button CreateNavRow(
        ThemePalette palette,
        string? fontUri,
        string title,
        string? subtitle,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        Action onClick,
        int subtitleMaxLines = 2,
        bool showBadge = false,
        Action<Ellipse>? onBadgeCreated = null)
    {
        var chevron = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ChevronRight,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };

        FrameworkElement trailing = chevron;
        if (showBadge || onBadgeCreated is not null)
        {
            var trailingRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var dot = new Ellipse
            {
                Width = 6,
                Height = 6,
                Fill = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
                Visibility = showBadge ? Visibility.Visible : Visibility.Collapsed,
            };
            onBadgeCreated?.Invoke(dot);
            trailingRow.Children.Add(dot);
            trailingRow.Children.Add(chevron);
            trailing = trailingRow;
        }

        var body = CreateRowBody(palette, fontUri, title, subtitle, icon, iconColor, trailing, subtitleMaxLines);
        var btn = CreateInteractiveRowButton(palette, body);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    public static Grid CreateRowBody(
        ThemePalette palette,
        string? fontUri,
        string title,
        string? subtitle,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        FrameworkElement? trailing,
        int subtitleMaxLines = 2)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var grid = new Grid
        {
            Padding = new Thickness(16, 12, 16, 12),
            MinHeight = 56,
            ColumnSpacing = 14,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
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
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        if (!string.IsNullOrEmpty(subtitle))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = subtitle,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextWrapping = subtitleMaxLines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = subtitleMaxLines,
            });
        }
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        if (trailing is not null)
        {
            Grid.SetColumn(trailing, 2);
            grid.Children.Add(trailing);
        }

        return grid;
    }
}
