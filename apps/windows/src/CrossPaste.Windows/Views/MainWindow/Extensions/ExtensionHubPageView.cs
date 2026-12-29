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
// Extensions Hub (`ExtensionContentView.kt` + `ProxySection.kt`)
// =============================================================================

internal sealed partial class ExtensionHubPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly PluginsStore _pluginsStore;
    private readonly MainWindowRouter _router;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private bool _isProxyExpanded;
    private bool _useManualProxy;
    private string _proxyProtocol;
    private string _proxyHost;
    private string _proxyPort;
    private AnimatedSegmentedControl? _protocolSegmentedControl;
    private Ellipse? _pluginsBadgeDot;
    private bool _detached;

    public ExtensionHubPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        PluginsStore pluginsStore,
        MainWindowRouter router,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _pluginsStore = pluginsStore;
        _router = router;
        _palette = palette;

        var snap = _settingsStore.Snapshot;
        _useManualProxy = snap.UseManualProxy;
        _proxyProtocol = ProxySettingsHelper.NormalizeProtocol(snap.ProxyType);
        _proxyHost = snap.ProxyHost;
        _proxyPort = snap.ProxyPort;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _settingsStore.SettingsChanged += OnSettingsChanged;
        _pluginsStore.CrossMousePromoChanged += OnCrossMousePromoChanged;
        RebuildLayout();
    }

    public void UpdateVisuals(ThemePalette palette)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        RebuildLayout();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _protocolSegmentedControl?.Detach();
        _protocolSegmentedControl = null;
        _pluginsBadgeDot = null;
        _settingsStore.SettingsChanged -= OnSettingsChanged;
        _pluginsStore.CrossMousePromoChanged -= OnCrossMousePromoChanged;
    }

    private void OnCrossMousePromoChanged()
    {
        if (_detached)
        {
            return;
        }

        if (_pluginsBadgeDot is not null)
        {
            _pluginsBadgeDot.Visibility = _pluginsStore.CrossMousePromo.ShowExtensionsBadge
                ? Visibility.Visible
                : Visibility.Collapsed;
        }
    }

    private void OnSettingsChanged(SettingsSnapshot snap)
    {
        if (_detached)
        {
            return;
        }

        _useManualProxy = snap.UseManualProxy;
        _proxyProtocol = ProxySettingsHelper.NormalizeProtocol(snap.ProxyType);
        _proxyHost = snap.ProxyHost;
        _proxyPort = snap.ProxyPort;
        RebuildLayout();
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontUri = _settingsStore.Snapshot.Font;

        _protocolSegmentedControl?.Detach();
        _protocolSegmentedControl = null;
        _pluginsBadgeDot = null;

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        root.Children.Add(BuildProxySectionCard(fontUri));
        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("extension"),
            topPadding: 16));

        var extCard = ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [
                ExtensionUiHelpers.CreateNavRow(
                    _palette,
                    fontUri,
                    title: _localeStore.T("mcp_settings"),
                    subtitle: _localeStore.T("mcp_settings_desc"),
                    icon: CrossPasteIcon.Code,
                    iconColor: _palette.IconColors.Indigo,
                    onClick: () => _router.Navigate(MainWindowRoute.McpSettings)),
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                ExtensionUiHelpers.CreateNavRow(
                    _palette,
                    fontUri,
                    title: _localeStore.T("ocr_settings"),
                    subtitle: _localeStore.T("ocr_macos_system_desc"),
                    icon: CrossPasteIcon.DocumentScanner,
                    iconColor: _palette.IconColors.Violet,
                    onClick: () => _router.Navigate(MainWindowRoute.OcrSettings)),
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                ExtensionUiHelpers.CreateNavRow(
                    _palette,
                    fontUri,
                    title: _localeStore.T("command_line"),
                    subtitle: _localeStore.T("install_cli_tool_desc"),
                    icon: CrossPasteIcon.Terminal,
                    iconColor: _palette.IconColors.Green,
                    onClick: () => _router.Navigate(MainWindowRoute.CliTool)),
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                ExtensionUiHelpers.CreateNavRow(
                    _palette,
                    fontUri,
                    title: _localeStore.T("plugins"),
                    subtitle: _localeStore.T("plugins_desc"),
                    icon: CrossPasteIcon.Extension,
                    iconColor: _palette.IconColors.Purple,
                    onClick: () => _router.Navigate(MainWindowRoute.Plugins),
                    showBadge: _pluginsStore.CrossMousePromo.ShowExtensionsBadge,
                    onBadgeCreated: dot => _pluginsBadgeDot = dot),
            ]);
        root.Children.Add(extCard);

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private Border BuildProxySectionCard(string? fontUri)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var cardStack = new StackPanel { Orientation = Orientation.Vertical };

        var chevron = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ExpandMore,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
            RenderTransformOrigin = new global::Windows.Foundation.Point(0.5, 0.5),
            RenderTransform = new RotateTransform { Angle = _isProxyExpanded ? 180.0 : 0.0 },
        };

        var headerRow = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T("proxy"),
            subtitle: _localeStore.T("proxy_extension_network_requests"),
            icon: CrossPasteIcon.DeviceHub,
            iconColor: _palette.IconColors.Cyan,
            trailing: chevron);

        var headerBtn = ExtensionUiHelpers.CreateInteractiveRowButton(_palette, headerRow);
        headerBtn.Click += (_, _) =>
        {
            _isProxyExpanded = !_isProxyExpanded;
            RebuildLayout();
        };
        cardStack.Children.Add(headerBtn);

        if (_isProxyExpanded)
        {
            var expandedStack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 12,
                Padding = new Thickness(16, 0, 16, 16),
            };

            expandedStack.Children.Add(new Border
            {
                Height = 1,
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            });

            var radioStack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 4,
            };
            radioStack.Children.Add(BuildRadioRow(
                _localeStore.T("no_proxy"),
                selected: !_useManualProxy,
                fontFamily: fontFamily,
                onClick: () =>
                {
                    _useManualProxy = false;
                    _settingsStore.Update(new SettingsPatch(UseManualProxy: false));
                    RebuildLayout();
                }));
            radioStack.Children.Add(BuildRadioRow(
                _localeStore.T("manual_proxy_configuration"),
                selected: _useManualProxy,
                fontFamily: fontFamily,
                onClick: () =>
                {
                    if (!_useManualProxy)
                    {
                        _useManualProxy = true;
                        RebuildLayout();
                    }
                }));
            expandedStack.Children.Add(radioStack);

            if (_useManualProxy)
            {
                var manualStack = new StackPanel
                {
                    Orientation = Orientation.Vertical,
                    Spacing = 14,
                    Padding = new Thickness(8, 0, 0, 0),
                };

                manualStack.Children.Add(BuildProtocolSegmentedControl(fontUri));

                var fieldsGrid = new Grid
                {
                    ColumnSpacing = 8,
                };
                fieldsGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(2, GridUnitType.Star) });
                fieldsGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

                var hostField = DialogComponents.CreateDialogTextField(
                    _palette,
                    fontUri,
                    label: "Host",
                    placeholder: "127.0.0.1",
                    initialText: _proxyHost,
                    isMonospaced: true,
                    onTextChanged: text => _proxyHost = text,
                    onSubmit: SaveManualProxy);
                Grid.SetColumn(hostField.Container, 0);
                fieldsGrid.Children.Add(hostField.Container);

                var portField = DialogComponents.CreateDialogTextField(
                    _palette,
                    fontUri,
                    label: "Port",
                    placeholder: "7890",
                    initialText: _proxyPort,
                    isMonospaced: true,
                    onTextChanged: text => _proxyPort = text,
                    onSubmit: SaveManualProxy);
                Grid.SetColumn(portField.Container, 1);
                fieldsGrid.Children.Add(portField.Container);

                manualStack.Children.Add(fieldsGrid);

                var saveBtn = DialogComponents.CreateDialogButton(
                    _palette,
                    fontUri,
                    _localeStore.T("save_proxy_settings"),
                    CrossPasteDialogButtonType.Filled,
                    SaveManualProxy);
                saveBtn.Button.HorizontalAlignment = HorizontalAlignment.Stretch;
                saveBtn.Button.Height = 38;
                saveBtn.Button.CornerRadius = new CornerRadius(19);
                manualStack.Children.Add(saveBtn.Button);

                expandedStack.Children.Add(manualStack);
            }

            cardStack.Children.Add(expandedStack);
        }

        return new Border
        {
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = cardStack,
        };
    }

    private Button BuildRadioRow(string label, bool selected, FontFamily fontFamily, Action onClick)
    {
        var ring = new Ellipse
        {
            Width = 18,
            Height = 18,
            Stroke = ThemeBrushHelper.BrushFromArgb(
                selected ? _palette.Scheme.Primary : _palette.Scheme.OnSurfaceVariant),
            StrokeThickness = 2,
        };
        var indicator = new Grid { Width = 18, Height = 18 };
        indicator.Children.Add(ring);
        if (selected)
        {
            indicator.Children.Add(new Ellipse
            {
                Width = 10,
                Height = 10,
                Fill = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            });
        }

        var row = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.Children.Add(indicator);
        row.Children.Add(new TextBlock
        {
            Text = label,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            VerticalAlignment = VerticalAlignment.Center,
        });

        var btn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
            Padding = new Thickness(8),
            MinHeight = 36,
            CornerRadius = new CornerRadius(10),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = row,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.05);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.10);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private AnimatedSegmentedControl BuildProtocolSegmentedControl(string? fontUri)
    {
        var control = new AnimatedSegmentedControl(
            options:
            [
                new AnimatedSegmentedOption(ProxySettingsHelper.ProtocolHttp, ProxySettingsHelper.ProtocolHttp),
                new AnimatedSegmentedOption(ProxySettingsHelper.ProtocolSocks, ProxySettingsHelper.ProtocolSocks),
            ],
            selectedKey: _proxyProtocol,
            palette: _palette,
            fontUri: fontUri,
            onSelected: proto => _proxyProtocol = proto);
        _protocolSegmentedControl = control;
        return control;
    }

    private void SaveManualProxy()
    {
        var normalizedProto = ProxySettingsHelper.NormalizeProtocol(_proxyProtocol);
        if (!ProxySettingsHelper.TryValidateManualProxy(_proxyHost, _proxyPort, out var host, out var port)
            || !ProxySettingsHelper.TryBuildManualProxyUri(normalizedProto, host, port, out _))
        {
            _notificationStore.PushLocal(
                title: _localeStore.T("add_device_check_address"),
                messageType: NotificationMessageType.Error,
                durationMs: 3_000);
            return;
        }

        var ok = _settingsStore.Update(new SettingsPatch(
            UseManualProxy: true,
            ProxyType: normalizedProto,
            ProxyHost: host,
            ProxyPort: port));
        if (ok)
        {
            _notificationStore.PushLocal(
                title: _localeStore.T("save_proxy_settings"),
                message: $"{normalizedProto} {host}:{port}",
                messageType: NotificationMessageType.Success,
                durationMs: 2_500);
        }
    }
}

