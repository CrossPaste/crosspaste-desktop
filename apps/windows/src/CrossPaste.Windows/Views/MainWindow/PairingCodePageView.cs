using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Microsoft.UI.Xaml.Media.Imaging;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 Windows WinUI 3 implementation of Kotlin <c>PairingCodeContentView.kt</c> and macOS
/// <c>PairingCodePageView</c>:
/// - Displays the live 30-second rotating QR pairing code rendered via <see cref="QrCodeBitmapRenderer"/>
/// - Shows the conditional Pairing v3 acceptance-window lock banner
/// - Updates countdown, lock banner, and QR bitmap in-place across <see cref="DevicesSnapshot"/> updates
/// - Exposes the <c>allow_remote_show_pairing_code</c> switch bound to <see cref="SettingsStore"/>.
/// </summary>
internal sealed partial class PairingCodePageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly DevicesStore _devicesStore;
    private readonly DispatcherTimer _countdownTimer;

    private readonly Border _cardBorder;
    private readonly ScrollViewer _scrollViewer;
    private readonly Border _scannerIconBadge;
    private readonly CrossPasteIconView _scannerIcon;
    private readonly Border _lockedBanner;
    private readonly TextBlock _lockedBannerText;
    private readonly TextBlock _titleText;
    private readonly TextBlock _subtitleText;
    private readonly Border _qrBoxBorder;
    private readonly Border _qrImageClip;
    private readonly Image _qrImage;
    private readonly CrossPasteIconView _loadingSpinnerIcon;
    private readonly StackPanel _qrUnavailablePanel;
    private readonly CrossPasteIconView _qrUnavailableIcon;
    private readonly TextBlock _qrUnavailableText;
    private readonly CrossPasteIconView _securityIcon;
    private readonly TextBlock _securityText;
    private readonly TextBlock _expiryText;
    private readonly Border _remoteToggleContainer;
    private readonly TextBlock _remoteToggleLabel;
    private readonly ToggleSwitch _remoteToggleSwitch;

    private Storyboard? _loadingStoryboard;
    private ThemePalette _palette;
    private string? _cachedQrPayload;
    private bool _qrUnavailable;
    private bool _suppressToggle;
    private bool _detached;

    public PairingCodePageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        DevicesStore devicesStore,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _devicesStore = devicesStore;
        _palette = palette;

        Margin = new Thickness(16, 0, 16, 16);

        // Top QR scanner icon badge (48x48, 16 radius)
        _scannerIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.QrCodeScanner,
            IconSize = 32,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _scannerIconBadge = new Border
        {
            Width = 48,
            Height = 48,
            CornerRadius = new CornerRadius(16),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = _scannerIcon,
        };

        // Conditional acceptance-window lock banner
        _lockedBannerText = new TextBlock
        {
            FontSize = 12,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
        };
        _lockedBanner = new Border
        {
            Padding = new Thickness(16, 12, 16, 12),
            CornerRadius = new CornerRadius(16),
            Margin = new Thickness(0, 16, 0, 0),
            Visibility = Visibility.Collapsed,
            Child = _lockedBannerText,
        };

        // Title + Subtitle
        _titleText = new TextBlock
        {
            FontSize = 24,
            FontWeight = FontWeights.Bold,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 16, 0, 0),
        };
        _subtitleText = new TextBlock
        {
            FontSize = 12,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 8, 0, 0),
        };

        // Elevated white QR card (24 radius, 1 outlineVariant border)
        _qrImage = new Image
        {
            Stretch = Stretch.Uniform,
            Visibility = Visibility.Collapsed,
        };
        _qrImageClip = new Border
        {
            CornerRadius = new CornerRadius(12),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            Child = _qrImage,
        };
        _loadingSpinnerIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Autorenew,
            IconSize = 40,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _qrUnavailableIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Warning,
            IconSize = 36,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        _qrUnavailableText = new TextBlock
        {
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        _qrUnavailablePanel = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Visibility = Visibility.Collapsed,
        };
        _qrUnavailablePanel.Children.Add(_qrUnavailableIcon);
        _qrUnavailablePanel.Children.Add(_qrUnavailableText);

        var qrInnerGrid = new Grid();
        qrInnerGrid.Children.Add(_qrImageClip);
        qrInnerGrid.Children.Add(_loadingSpinnerIcon);
        qrInnerGrid.Children.Add(_qrUnavailablePanel);

        _qrBoxBorder = new Border
        {
            Width = 240,
            Height = 240,
            CornerRadius = new CornerRadius(24),
            Background = new SolidColorBrush(Colors.White),
            BorderThickness = new Thickness(1),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 16, 0, 0),
            Child = qrInnerGrid,
        };

        // Security protection row
        _securityIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.VerifiedUser,
            IconSize = 16,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _securityText = new TextBlock
        {
            FontSize = 11,
            FontWeight = FontWeights.Medium,
            VerticalAlignment = VerticalAlignment.Center,
        };
        var securityRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 16, 0, 0),
        };
        securityRow.Children.Add(_securityIcon);
        securityRow.Children.Add(_securityText);

        // Live 30s expiry countdown
        _expiryText = new TextBlock
        {
            FontSize = 11,
            FontWeight = FontWeights.Medium,
            CharacterSpacing = 45,
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            Margin = new Thickness(0, 8, 0, 0),
        };

        // `allow_remote_show_pairing_code` switch row
        _remoteToggleLabel = new TextBlock
        {
            FontSize = 14,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _remoteToggleSwitch = new ToggleSwitch
        {
            OnContent = null,
            OffContent = null,
            MinWidth = 0,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _remoteToggleSwitch.Toggled += (_, _) =>
        {
            if (_suppressToggle)
            {
                return;
            }

            var next = _remoteToggleSwitch.IsOn;
            if (next != _settingsStore.Snapshot.EnableRemoteShowPairingCode)
            {
                if (!_settingsStore.Update(new SettingsPatch(EnableRemoteShowPairingCode: next)))
                {
                    _suppressToggle = true;
                    try
                    {
                        _remoteToggleSwitch.IsOn = _settingsStore.Snapshot.EnableRemoteShowPairingCode;
                    }
                    finally
                    {
                        _suppressToggle = false;
                    }
                }
            }
        };

        var toggleGrid = new Grid { ColumnSpacing = 12 };
        toggleGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        toggleGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(_remoteToggleLabel, 0);
        toggleGrid.Children.Add(_remoteToggleLabel);
        Grid.SetColumn(_remoteToggleSwitch, 1);
        toggleGrid.Children.Add(_remoteToggleSwitch);

        _remoteToggleContainer = new Border
        {
            MinHeight = 56,
            Padding = new Thickness(16, 12, 16, 12),
            CornerRadius = new CornerRadius(12),
            Margin = new Thickness(0, 16, 0, 8),
            Background = new SolidColorBrush(Colors.Transparent),
            Child = toggleGrid,
        };
        _remoteToggleContainer.PointerEntered += (_, _) =>
            _remoteToggleContainer.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.04);
        _remoteToggleContainer.PointerExited += (_, _) =>
            _remoteToggleContainer.Background = new SolidColorBrush(Colors.Transparent);
        _remoteToggleContainer.Tapped += (_, e) =>
        {
            if (e.OriginalSource is DependencyObject src && IsInsideToggle(src, _remoteToggleContainer))
            {
                return;
            }

            _remoteToggleSwitch.IsOn = !_remoteToggleSwitch.IsOn;
        };

        var contentStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
            Padding = new Thickness(32, 16, 32, 16),
        };
        contentStack.Children.Add(_scannerIconBadge);
        contentStack.Children.Add(_lockedBanner);
        contentStack.Children.Add(_titleText);
        contentStack.Children.Add(_subtitleText);
        contentStack.Children.Add(_qrBoxBorder);
        contentStack.Children.Add(securityRow);
        contentStack.Children.Add(_expiryText);
        contentStack.Children.Add(_remoteToggleContainer);

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = contentStack,
        };

        _cardBorder = new Border
        {
            CornerRadius = new CornerRadius(24),
            BorderThickness = new Thickness(1),
            Child = _scrollViewer,
        };
        Children.Add(_cardBorder);

        SizeChanged += OnViewSizeChanged;

        _countdownTimer = new DispatcherTimer
        {
            Interval = TimeSpan.FromMilliseconds(250),
        };
        _countdownTimer.Tick += (_, _) => UpdateCountdownLabel();
        _countdownTimer.Start();

        UpdateVisuals(palette);
        UpdateFromDevicesSnapshot(_devicesStore.Snapshot);
    }

    public void UpdateVisuals(ThemePalette palette)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);

        _cardBorder.Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBackground);
        _cardBorder.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBorder);

        _scannerIconBadge.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.PrimaryContainer);
        _scannerIcon.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimaryContainer);

        _lockedBanner.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.ErrorContainer);
        _lockedBannerText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnErrorContainer);
        _lockedBannerText.FontFamily = fontFamily;
        _lockedBannerText.Text = _localeStore.T("pairing_v3_window_locked");

        _titleText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface);
        _titleText.FontFamily = fontFamily;
        _titleText.Text = _localeStore.T("qr_scan_title");

        _subtitleText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant);
        _subtitleText.FontFamily = fontFamily;
        _subtitleText.Text = _localeStore.T("qr_scan_instruction");

        _qrBoxBorder.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant);
        _loadingSpinnerIcon.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
        _qrUnavailableIcon.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error);
        _qrUnavailableText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error);
        _qrUnavailableText.FontFamily = fontFamily;
        _qrUnavailableText.Text = _localeStore.T("unavailable");

        _securityIcon.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Success.Color);
        _securityText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant);
        _securityText.FontFamily = fontFamily;
        _securityText.Text = _localeStore.T("qr_security_protection");

        _expiryText.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Outline);
        _expiryText.FontFamily = fontFamily;

        _remoteToggleLabel.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface);
        _remoteToggleLabel.FontFamily = fontFamily;
        _remoteToggleLabel.Text = _localeStore.T("allow_remote_show_pairing_code");

        _suppressToggle = true;
        try
        {
            _remoteToggleSwitch.IsOn = _settingsStore.Snapshot.EnableRemoteShowPairingCode;
        }
        finally
        {
            _suppressToggle = false;
        }

        UpdateCountdownLabel();
    }

    public void UpdateFromDevicesSnapshot(DevicesSnapshot snapshot)
    {
        if (_detached)
        {
            return;
        }

        _lockedBanner.Visibility = snapshot.AcceptanceLocked ? Visibility.Visible : Visibility.Collapsed;

        var payload = snapshot.QrCodePayload;
        if (!string.Equals(payload, _cachedQrPayload, StringComparison.Ordinal))
        {
            _cachedQrPayload = payload;
            RenderQrPayload(payload);
        }

        UpdateCountdownLabel();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        SizeChanged -= OnViewSizeChanged;
        _countdownTimer.Stop();
        _loadingStoryboard?.Stop();
        _loadingStoryboard = null;
    }

    private void OnViewSizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (e.NewSize.Width <= 0)
        {
            return;
        }

        var qrSize = PairingCodeMetrics.QrDisplaySize(e.NewSize.Width);
        _qrBoxBorder.Width = qrSize;
        _qrBoxBorder.Height = qrSize;
        _loadingSpinnerIcon.IconSize = Math.Clamp(qrSize * 0.22, 28, 48);
    }

    private void RenderQrPayload(string? payload)
    {
        if (string.IsNullOrEmpty(payload))
        {
            _qrUnavailable = false;
            _qrImage.Source = null;
            _qrImage.Visibility = Visibility.Collapsed;
            _qrUnavailablePanel.Visibility = Visibility.Collapsed;
            _loadingSpinnerIcon.Visibility = Visibility.Visible;
            _loadingStoryboard ??= DevicesPagesBuilder.AttachSpinAnimation(_loadingSpinnerIcon);
            return;
        }

        var rendered = QrCodeBitmapRenderer.Render(payload);
        if (rendered is null)
        {
            _qrUnavailable = true;
            _loadingStoryboard?.Stop();
            _loadingStoryboard = null;
            _loadingSpinnerIcon.Visibility = Visibility.Collapsed;
            _qrImage.Source = null;
            _qrImage.Visibility = Visibility.Collapsed;
            _qrUnavailablePanel.Visibility = Visibility.Visible;
            return;
        }

        _qrUnavailable = false;
        _loadingStoryboard?.Stop();
        _loadingStoryboard = null;
        _loadingSpinnerIcon.Visibility = Visibility.Collapsed;
        _qrUnavailablePanel.Visibility = Visibility.Collapsed;

        var bitmap = new WriteableBitmap(rendered.Width, rendered.Height);
        using (var stream = bitmap.PixelBuffer.AsStream())
        {
            stream.Write(rendered.BgraPixels, 0, rendered.BgraPixels.Length);
        }
        bitmap.Invalidate();

        _qrImage.Source = bitmap;
        _qrImage.Visibility = Visibility.Visible;
    }

    private void UpdateCountdownLabel()
    {
        if (_detached)
        {
            return;
        }

        if (_qrUnavailable)
        {
            _expiryText.Text = _localeStore.T("unavailable");
            return;
        }

        var nowMillis = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        var seconds = PairingCodeMetrics.QrSecondsRemaining(
            _devicesStore.Snapshot.QrCodeExpiresAt,
            nowMillis);
        _expiryText.Text = _localeStore.T(
            "qr_expiry_info",
            ("seconds", seconds.ToString()));
    }

    private static bool IsInsideToggle(DependencyObject source, DependencyObject stopAt)
    {
        var current = source;
        while (current is not null && !ReferenceEquals(current, stopAt))
        {
            if (current is ToggleSwitch)
            {
                return true;
            }

            current = VisualTreeHelper.GetParent(current);
        }

        return false;
    }
}
