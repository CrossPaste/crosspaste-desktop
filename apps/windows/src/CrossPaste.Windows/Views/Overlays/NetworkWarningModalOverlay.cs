using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Centered in-window modal overlay implementing Kotlin's <c>NetworkWarningDialogHost</c> and
/// <c>NetworkWarningDialog</c> (<c>NetworkWarningDialog.kt</c>) 1:1.
/// </summary>
internal sealed partial class NetworkWarningModalOverlay : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly NetworkProfileStore _networkProfileStore;
    private readonly Func<bool> _isTopmostModal;
    private readonly Action _onObscuredFocusRequested;
    private readonly Grid _cardHost;

    private ThemePalette _palette;
    private string? _fontUri;
    private bool _wasOpen;
    private bool _detached;
    private Border? _activeCard;
    private Control? _primaryFocusTarget;

    public NetworkWarningModalOverlay(
        LocaleStore localeStore,
        NetworkProfileStore networkProfileStore,
        ThemePalette palette,
        string? fontUri,
        Func<bool>? isTopmostModal = null,
        Action? onObscuredFocusRequested = null)
    {
        _localeStore = localeStore;
        _networkProfileStore = networkProfileStore;
        _palette = palette;
        _fontUri = fontUri;
        _isTopmostModal = isTopmostModal ?? (() => true);
        _onObscuredFocusRequested = onObscuredFocusRequested ?? (() => { });

        _cardHost = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            TabFocusNavigation = KeyboardNavigationMode.Cycle,
            XYFocusKeyboardNavigation = XYFocusKeyboardNavigationMode.Enabled,
        };
        _cardHost.GettingFocus += OnCardHostGettingFocus;

        Visibility = Visibility.Collapsed;
        IsHitTestVisible = false;
        PreviewKeyDown += OnOverlayPreviewKeyDown;
        SizeChanged += OnOverlaySizeChanged;

        Refresh();
    }

    public event Action<bool>? ModalOpenChanged;

    public bool IsModalOpen => _networkProfileStore.IsWarningDialogVisible;

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        _fontUri = fontUri;
        if (IsModalOpen)
        {
            Refresh();
        }
    }

    public void FocusActiveModal()
    {
        if (_detached || !IsModalOpen || !_isTopmostModal())
        {
            return;
        }

        if (_primaryFocusTarget is not null && _primaryFocusTarget.IsEnabled)
        {
            _ = _primaryFocusTarget.Focus(FocusState.Programmatic);
        }
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        Children.Clear();
        _cardHost.Children.Clear();
        _activeCard = null;
        _primaryFocusTarget = null;

        var isOpen = IsModalOpen;
        Visibility = isOpen ? Visibility.Visible : Visibility.Collapsed;
        IsHitTestVisible = isOpen;

        if (isOpen)
        {
            var scrim = new Border
            {
                Background = new SolidColorBrush(Colors.Black)
                {
                    Opacity = _palette.IsDark ? 0.45 : 0.25,
                },
            };
            scrim.Tapped += (_, _) => _networkProfileStore.DismissWarning();
            Children.Add(scrim);

            _activeCard = BuildWarningCard();
            UpdateModalCardMaxHeight();
            _cardHost.Children.Add(_activeCard);
            Children.Add(_cardHost);
        }

        if (isOpen != _wasOpen)
        {
            _wasOpen = isOpen;
            ModalOpenChanged?.Invoke(isOpen);
        }

        if (isOpen && _isTopmostModal())
        {
            DispatcherQueue?.TryEnqueue(FocusActiveModal);
        }
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        PreviewKeyDown -= OnOverlayPreviewKeyDown;
        SizeChanged -= OnOverlaySizeChanged;
        _cardHost.GettingFocus -= OnCardHostGettingFocus;
        _cardHost.Children.Clear();
        Children.Clear();
        _activeCard = null;
        _primaryFocusTarget = null;
        Visibility = Visibility.Collapsed;
        IsHitTestVisible = false;
        if (_wasOpen)
        {
            _wasOpen = false;
            ModalOpenChanged?.Invoke(false);
        }
    }

    private void OnOverlaySizeChanged(object sender, SizeChangedEventArgs e)
    {
        UpdateModalCardMaxHeight();
    }

    private void UpdateModalCardMaxHeight()
    {
        if (_activeCard is not null && ActualHeight > 0)
        {
            _activeCard.MaxHeight = Math.Max(200.0, ActualHeight - 32.0);
        }
    }

    private void OnCardHostGettingFocus(UIElement sender, GettingFocusEventArgs args)
    {
        if (!_detached && IsModalOpen && !_isTopmostModal())
        {
            args.TryCancel();
            DispatcherQueue?.TryEnqueue(() =>
            {
                if (!_detached && IsModalOpen && !_isTopmostModal())
                {
                    _onObscuredFocusRequested();
                }
            });
        }
    }

    private void OnOverlayPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape && IsModalOpen && _isTopmostModal())
        {
            e.Handled = true;
            _networkProfileStore.DismissWarning();
        }
    }

    private Border BuildWarningCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var warning = _palette.Warning;

        // Title row: Warning icon (24 epx, warning.color) + 12 epx spacer + headlineSmall title
        var header = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 4, 0, 0),
        };
        header.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Warning,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(warning.Color),
            VerticalAlignment = VerticalAlignment.Center,
        });
        header.Children.Add(new TextBlock
        {
            Text = _localeStore.T("network_warning"),
            FontFamily = fontFamily,
            FontSize = 20,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(warning.OnContainer),
            TextWrapping = TextWrapping.Wrap,
            VerticalAlignment = VerticalAlignment.Center,
        });

        var body = new TextBlock
        {
            Text = _localeStore.T("windows_network_discovery_blocked_warning"),
            FontFamily = fontFamily,
            FontSize = 14,
            LineHeight = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(warning.OnContainer),
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 4, 0, 4),
        };

        var bodyScroll = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = body,
        };

        var dismissButton = CreateWarningTextButton(
            _localeStore.T("network_warning_dismiss"),
            fontFamily,
            warning.OnContainer,
            () => _networkProfileStore.DismissWarning());

        var openSettingsButton = CreateWarningFilledButton(
            _localeStore.T("open_network_settings"),
            fontFamily,
            warning.Color,
            warning.OnColor,
            () => _networkProfileStore.OpenNetworkSettingsAndDismiss());

        _primaryFocusTarget = openSettingsButton;

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(dismissButton);
        actions.Children.Add(openSettingsButton);

        var layout = new Grid { RowSpacing = 16 };
        layout.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        layout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        layout.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        Grid.SetRow(header, 0);
        Grid.SetRow(bodyScroll, 1);
        Grid.SetRow(actions, 2);
        layout.Children.Add(header);
        layout.Children.Add(bodyScroll);
        layout.Children.Add(actions);

        return DialogComponents.CreateModalCard(
            _palette,
            layout,
            width: DialogComponents.StandardDialogWidth,
            backgroundArgb: warning.Surface);
    }

    private static Button CreateWarningTextButton(
        string text,
        FontFamily fontFamily,
        uint textArgb,
        Action onClick)
    {
        var label = new TextBlock
        {
            Text = text,
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(textArgb),
            MaxLines = 1,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var button = new Button
        {
            MinWidth = 56,
            MinHeight = 34,
            Height = 34,
            Padding = new Thickness(14, 0, 14, 0),
            CornerRadius = new CornerRadius(17),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = label,
        };
        button.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(textArgb, 0.08);
        button.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(textArgb, 0.14);
        button.Click += (_, _) => onClick();
        return button;
    }

    private static Button CreateWarningFilledButton(
        string text,
        FontFamily fontFamily,
        uint containerArgb,
        uint contentArgb,
        Action onClick)
    {
        var label = new TextBlock
        {
            Text = text,
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(contentArgb),
            MaxLines = 1,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var button = new Button
        {
            MinWidth = 72,
            MinHeight = 34,
            Height = 34,
            Padding = new Thickness(18, 0, 18, 0),
            CornerRadius = new CornerRadius(17),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(containerArgb),
            Content = label,
        };
        button.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(containerArgb, 0.90);
        button.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(containerArgb, 0.82);
        button.Click += (_, _) => onClick();
        return button;
    }
}
