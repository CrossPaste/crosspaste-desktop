using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

/// <summary>
/// Renders live <see cref="NotificationStore"/> toasts as a top-centered overlay
/// (mirrors Kotlin <c>NotificationHost.kt</c> and macOS <c>NotificationToastOverlay</c>).
/// </summary>
internal sealed partial class NotificationToastOverlay : Grid
{
    private readonly NotificationStore _store;
    private readonly StackPanel _toastStack;
    private readonly double _minWidth;
    private readonly double _maxWidth;
    private ThemePalette _palette;
    private string? _fontUri;

    public NotificationToastOverlay(
        NotificationStore store,
        ThemePalette palette,
        double topPadding = 16.0,
        double horizontalMargin = 16.0,
        double? minWidth = null,
        double? maxWidth = null)
    {
        _store = store;
        _palette = palette;
        _minWidth = minWidth ?? MainWindowMetrics.NotificationMinWidth;
        _maxWidth = maxWidth ?? MainWindowMetrics.NotificationMaxWidth;

        HorizontalAlignment = HorizontalAlignment.Stretch;
        VerticalAlignment = VerticalAlignment.Top;
        IsHitTestVisible = false;

        _toastStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(horizontalMargin, topPadding, horizontalMargin, 0),
            MinWidth = _minWidth,
            MaxWidth = _maxWidth,
        };

        Children.Add(_toastStack);
        _store.StateChanged += OnStoreStateChanged;
        Rebuild();
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        _palette = palette;
        _fontUri = fontUri;
        Rebuild();
    }

    public void Detach()
    {
        _store.StateChanged -= OnStoreStateChanged;
    }

    private void OnStoreStateChanged()
    {
        Rebuild();
    }

    private void Rebuild()
    {
        _toastStack.Children.Clear();
        var toasts = _store.ActiveToasts;
        IsHitTestVisible = toasts.Count > 0;

        foreach (var toast in toasts)
        {
            _toastStack.Children.Add(BuildToastCard(toast));
        }
    }

    private Border BuildToastCard(UiNotification toast)
    {
        var (icon, iconColor, borderColor) = ResolveStyle(toast.MessageType);
        var hasMessage = !string.IsNullOrWhiteSpace(toast.Message);
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var grid = new Grid
        {
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = ThemeBrushHelper.BrushFromArgb(iconColor),
            VerticalAlignment = hasMessage ? VerticalAlignment.Top : VerticalAlignment.Center,
            Margin = hasMessage ? new Thickness(0, 2, 0, 0) : new Thickness(0),
        };
        Grid.SetColumn(iconView, 0);
        grid.Children.Add(iconView);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };

        textStack.Children.Add(new TextBlock
        {
            Text = toast.Title,
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });

        if (hasMessage)
        {
            textStack.Children.Add(new TextBlock
            {
                Text = toast.Message!,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var closeIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Close,
            IconSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
        };
        var closeHost = new Border
        {
            Width = 28,
            Height = 28,
            CornerRadius = new CornerRadius(14),
            Background = new SolidColorBrush(Colors.Transparent),
            VerticalAlignment = hasMessage ? VerticalAlignment.Top : VerticalAlignment.Center,
            Margin = new Thickness(0, hasMessage ? -4 : 0, -4, 0),
            Child = closeIcon,
        };
        closeHost.PointerEntered += (_, _) =>
        {
            closeHost.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
            closeIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        };
        closeHost.PointerExited += (_, _) =>
        {
            closeHost.Background = new SolidColorBrush(Colors.Transparent);
            closeIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant);
        };
        var toastId = toast.Id;
        closeHost.Tapped += (_, e) =>
        {
            e.Handled = true;
            _store.Dismiss(toastId);
        };

        Grid.SetColumn(closeHost, 2);
        grid.Children.Add(closeHost);

        return new Border
        {
            MinWidth = _minWidth,
            MaxWidth = _maxWidth,
            Padding = new Thickness(14, 10, 14, 10),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(borderColor),
            BorderThickness = new Thickness(1),
            Child = grid,
        };
    }

    private (CrossPasteIcon Icon, uint IconColor, uint BorderColor) ResolveStyle(NotificationMessageType type) => type switch
    {
        NotificationMessageType.Success => (CrossPasteIcon.CheckCircleFilled, _palette.Success.Color, _palette.Success.Container),
        NotificationMessageType.Warning => (CrossPasteIcon.WarningFilled, _palette.Warning.Color, _palette.Warning.Container),
        NotificationMessageType.Error => (CrossPasteIcon.ErrorFilled, _palette.Scheme.Error, _palette.Scheme.ErrorContainer),
        _ => (CrossPasteIcon.InfoFilled, _palette.Info.Color, _palette.Scheme.OutlineVariant),
    };
}
