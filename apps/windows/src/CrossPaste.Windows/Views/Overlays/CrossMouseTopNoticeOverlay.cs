using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

/// <summary>
/// Non-blocking, manual-close lightweight CrossMouse notice card anchored at the top of
/// <see cref="CrossPasteMainWindow"/> (reusing <see cref="NotificationToastOverlay"/>'s compact
/// rounded card language while staying strictly isolated from global <see cref="NotificationStore"/>
/// so Search Window and Floating Paste Panel are never affected).
/// </summary>
internal sealed partial class CrossMouseTopNoticeOverlay : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly PluginsStore _pluginsStore;
    private readonly Func<bool> _isDeferred;
    private readonly Action _onNavigateToPlugins;
    private readonly double _topPadding;
    private readonly StackPanel _hostStack;

    private ThemePalette _palette;
    private string? _fontUri;
    private bool _detached;

    public CrossMouseTopNoticeOverlay(
        LocaleStore localeStore,
        PluginsStore pluginsStore,
        ThemePalette palette,
        string? fontUri,
        Func<bool> isDeferred,
        Action onNavigateToPlugins,
        double topPadding = 68.0)
    {
        _localeStore = localeStore;
        _pluginsStore = pluginsStore;
        _palette = palette;
        _fontUri = fontUri;
        _isDeferred = isDeferred;
        _onNavigateToPlugins = onNavigateToPlugins;
        _topPadding = topPadding;

        HorizontalAlignment = HorizontalAlignment.Stretch;
        VerticalAlignment = VerticalAlignment.Top;
        Background = null;
        IsHitTestVisible = false;
        Visibility = Visibility.Collapsed;

        _hostStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(16, _topPadding, 16, 0),
            MinWidth = MainWindowMetrics.NotificationMinWidth,
            MaxWidth = 396.0,
        };
        Children.Add(_hostStack);

        _pluginsStore.CrossMousePromoChanged += OnPromoChanged;
        Refresh();
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        _fontUri = fontUri;
        Refresh();
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        _hostStack.Children.Clear();

        var promo = _pluginsStore.CrossMousePromo;
        var shouldShow = promo.ShowMainWindowNotice
            && promo.NoticeKind != CrossMousePromoKind.None
            && !_isDeferred();

        Visibility = shouldShow ? Visibility.Visible : Visibility.Collapsed;
        IsHitTestVisible = shouldShow;

        if (shouldShow)
        {
            _hostStack.Children.Add(BuildNoticeCard(promo.NoticeKind, promo.CrossmouseBundled));
        }
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _pluginsStore.CrossMousePromoChanged -= OnPromoChanged;
    }

    private void OnPromoChanged()
    {
        Refresh();
    }

    private Border BuildNoticeCard(CrossMousePromoKind kind, bool isBundled)
    {
        var isOwned = kind == CrossMousePromoKind.OwnedInstall;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var titleKey = isOwned ? "crossmouse_notice_owned_title" : "crossmouse_notice_trial_title";
        var descKey = isOwned
            ? (isBundled ? "crossmouse_notice_owned_bundled_desc" : "crossmouse_notice_owned_install_desc")
            : (isBundled ? "crossmouse_notice_trial_bundled_desc" : "crossmouse_notice_trial_install_desc");
        var ctaKey = isOwned
            ? (isBundled ? "crossmouse_owned_enable_cta" : "crossmouse_owned_install_cta")
            : (isBundled ? "crossmouse_notice_try_cta" : "crossmouse_owned_install_cta");

        var rootStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
        };

        var topGrid = new Grid
        {
            ColumnSpacing = 10,
        };
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.BgColor),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 1, 0, 0),
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Extension,
                IconSize = 16,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        topGrid.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(titleKey),
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(descKey),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        Grid.SetColumn(textStack, 1);
        topGrid.Children.Add(textStack);

        var closeLabel = _localeStore.T("close");
        var closeBtn = new Button
        {
            Width = 28,
            Height = 28,
            MinWidth = 0,
            MinHeight = 0,
            Padding = new Thickness(0),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(14),
            Background = new SolidColorBrush(Colors.Transparent),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, -4, -4, 0),
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        closeBtn.Resources["ButtonBackgroundPointerOver"] =
            ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
        closeBtn.Resources["ButtonBackgroundPressed"] =
            ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12);
        ToolTipService.SetToolTip(closeBtn, closeLabel);
        AutomationProperties.SetName(closeBtn, closeLabel);
        closeBtn.Click += (_, _) => _pluginsStore.DismissCrossMouseNotice();
        Grid.SetColumn(closeBtn, 2);
        topGrid.Children.Add(closeBtn);

        rootStack.Children.Add(topGrid);

        var ctaBtn = new Button
        {
            Content = _localeStore.T(ctaKey),
            FontFamily = fontFamily,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(12),
            Padding = new Thickness(12, 5, 12, 5),
            MinHeight = 26,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        ctaBtn.Click += (_, _) =>
        {
            _pluginsStore.CompleteCrossMouseNoticeAction();
            _onNavigateToPlugins();
            _pluginsStore.ActivateOrInstallCrossMouse();
        };
        rootStack.Children.Add(ctaBtn);

        return new Border
        {
            MinWidth = MainWindowMetrics.NotificationMinWidth,
            MaxWidth = 396.0,
            Padding = new Thickness(14, 10, 14, 10),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = isOwned
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.32)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            Child = rootStack,
        };
    }
}
