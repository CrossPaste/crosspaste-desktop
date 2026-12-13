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
    private readonly MainWindowRouter _router;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private bool _isProxyExpanded;
    private bool _useManualProxy;
    private string _proxyProtocol;
    private string _proxyHost;
    private string _proxyPort;
    private AnimatedSegmentedControl? _protocolSegmentedControl;
    private bool _detached;

    public ExtensionHubPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        MainWindowRouter router,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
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
        _settingsStore.SettingsChanged -= OnSettingsChanged;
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
                    onClick: () => _router.Navigate(MainWindowRoute.Plugins)),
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

// =============================================================================
// MCP Server Sub-Page (`McpContentView.kt` / macOS `McpExtensionView`)
// =============================================================================

internal sealed partial class McpSettingsPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private bool _isUpdatingServer;
    private bool _isPortFieldFocused;
    private bool _detached;

    private ToggleSwitch? _enableSwitch;
    private bool _suppressSwitchEvent;
    private TextBox? _portTextBox;
    private Button? _minusBtn;
    private Button? _plusBtn;
    private TextBlock? _commandText;

    public McpSettingsPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _settingsStore.SettingsChanged += OnSettingsChanged;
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
        _settingsStore.SettingsChanged -= OnSettingsChanged;
    }

    private ushort DisplayPort => McpExtensionConfig.ResolvePort(_settingsStore.Snapshot.McpServerPort);

    private void OnSettingsChanged(SettingsSnapshot snap)
    {
        if (_detached)
        {
            return;
        }

        SyncControlsFromSnapshot(snap);
    }

    private void SyncControlsFromSnapshot(SettingsSnapshot snap)
    {
        var port = McpExtensionConfig.ResolvePort(snap.McpServerPort);

        if (_enableSwitch is not null)
        {
            _suppressSwitchEvent = true;
            try
            {
                _enableSwitch.IsOn = snap.EnableMcpServer;
                _enableSwitch.IsEnabled = !_isUpdatingServer;
            }
            finally
            {
                _suppressSwitchEvent = false;
            }
        }

        if (_portTextBox is not null && !_isPortFieldFocused)
        {
            _portTextBox.Text = port.ToString();
        }

        if (_portTextBox is not null)
        {
            _portTextBox.IsEnabled = !_isUpdatingServer;
        }

        if (_minusBtn is not null)
        {
            _minusBtn.IsEnabled = !_isUpdatingServer && port > McpExtensionConfig.MinPort;
        }

        if (_plusBtn is not null)
        {
            _plusBtn.IsEnabled = !_isUpdatingServer && port < McpExtensionConfig.MaxPort;
        }

        if (_commandText is not null)
        {
            _commandText.Text = McpExtensionConfig.ClaudeCommand(port);
        }
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var snap = _settingsStore.Snapshot;
        var fontUri = snap.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var displayPort = McpExtensionConfig.ResolvePort(snap.McpServerPort);

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        // Switch row
        _enableSwitch = new ToggleSwitch
        {
            IsOn = snap.EnableMcpServer,
            IsEnabled = !_isUpdatingServer,
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        _enableSwitch.Toggled += (_, _) =>
        {
            if (_suppressSwitchEvent)
            {
                return;
            }
            UpdateMcpEnabled(_enableSwitch.IsOn);
        };
        var switchRow = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T("mcp_server"),
            subtitle: null,
            icon: CrossPasteIcon.Code,
            iconColor: _palette.IconColors.Indigo,
            trailing: _enableSwitch);

        // Port counter row
        var portControls = BuildPortCounterControl(displayPort);
        var portRow = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T("mcp_server_port"),
            subtitle: null,
            icon: CrossPasteIcon.Code,
            iconColor: _palette.IconColors.Indigo,
            trailing: portControls);

        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [
                switchRow,
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                portRow,
            ]));

        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("mcp_claude_config_hint"),
            topPadding: 16));

        var commandStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 12,
            Padding = new Thickness(16),
        };
        _commandText = new TextBlock
        {
            Text = McpExtensionConfig.ClaudeCommand(displayPort),
            FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
            IsTextSelectionEnabled = true,
        };
        commandStack.Children.Add(_commandText);

        var copyBtn = DialogComponents.CreateDialogButton(
            _palette,
            fontUri,
            _localeStore.T("mcp_copy_config"),
            CrossPasteDialogButtonType.Filled,
            CopyMcpCommandToClipboard);
        copyBtn.Button.HorizontalAlignment = HorizontalAlignment.Left;
        commandStack.Children.Add(copyBtn.Button);

        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, [commandStack]));

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private StackPanel BuildPortCounterControl(ushort displayPort)
    {
        _minusBtn = CreateCounterStepButton(
            CrossPasteIcon.Remove,
            enabled: !_isUpdatingServer && displayPort > McpExtensionConfig.MinPort,
            onClick: () => StepPort(-1));

        var counterTextBoxStyle = Application.Current.Resources["CrossPasteCounterTextBoxStyle"] as Style;
        _portTextBox = new TextBox
        {
            Style = counterTextBoxStyle,
            Text = displayPort.ToString(),
            FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            TextAlignment = TextAlignment.Center,
            Width = 68,
            MinWidth = 68,
            MinHeight = 28,
            Height = 28,
            Padding = new Thickness(4, 0, 4, 0),
            CornerRadius = new CornerRadius(6),
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            IsEnabled = !_isUpdatingServer,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
        };
        _portTextBox.GotFocus += (_, _) => _isPortFieldFocused = true;
        _portTextBox.LostFocus += (_, _) =>
        {
            _isPortFieldFocused = false;
            CommitPortText();
        };
        _portTextBox.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                CommitPortText();
            }
        };

        _plusBtn = CreateCounterStepButton(
            CrossPasteIcon.Add,
            enabled: !_isUpdatingServer && displayPort < McpExtensionConfig.MaxPort,
            onClick: () => StepPort(+1));

        var panel = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        panel.Children.Add(_minusBtn);
        panel.Children.Add(_portTextBox);
        panel.Children.Add(_plusBtn);
        return panel;
    }

    private Button CreateCounterStepButton(CrossPasteIcon icon, bool enabled, Action onClick)
    {
        var btn = new Button
        {
            Width = 26,
            Height = 26,
            MinWidth = 26,
            MinHeight = 26,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(6),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest),
            IsEnabled = enabled,
            Content = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 13,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            },
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private void UpdateMcpEnabled(bool enabled)
    {
        if (_isUpdatingServer)
        {
            SyncControlsFromSnapshot(_settingsStore.Snapshot);
            return;
        }

        _isUpdatingServer = true;
        SyncControlsFromSnapshot(_settingsStore.Snapshot);

        _ = _settingsStore.UpdateAsync(new SettingsPatch(EnableMcpServer: enabled), ok =>
        {
            if (_detached)
            {
                return;
            }

            _isUpdatingServer = false;
            SyncControlsFromSnapshot(_settingsStore.Snapshot);
            if (!ok)
            {
                _notificationStore.PushLocal(
                    title: _localeStore.T("mcp_server_update_failed"),
                    message: _settingsStore.LastErrorMessage,
                    messageType: NotificationMessageType.Error,
                    durationMs: 3_500);
            }
        });
    }

    private void StepPort(int delta)
    {
        var rawText = _portTextBox?.Text?.Trim();
        var basePort = int.TryParse(rawText, out var parsed) ? parsed : DisplayPort;
        var next = (ushort)Math.Clamp(basePort + delta, McpExtensionConfig.MinPort, McpExtensionConfig.MaxPort);
        if (_portTextBox is not null)
        {
            _portTextBox.Text = next.ToString();
        }
        CommitPort(next);
    }

    private void CommitPortText()
    {
        var raw = _portTextBox?.Text;
        if (!McpExtensionConfig.TryParseValidPort(raw, out var port))
        {
            if (_portTextBox is not null)
            {
                _portTextBox.Text = DisplayPort.ToString();
            }
            return;
        }

        CommitPort(port);
    }

    private void CommitPort(ushort port)
    {
        if (port == DisplayPort || _isUpdatingServer)
        {
            if (_portTextBox is not null)
            {
                _portTextBox.Text = DisplayPort.ToString();
            }
            return;
        }

        _isUpdatingServer = true;
        SyncControlsFromSnapshot(_settingsStore.Snapshot);

        _ = _settingsStore.UpdateAsync(new SettingsPatch(McpServerPort: port), ok =>
        {
            if (_detached)
            {
                return;
            }

            _isUpdatingServer = false;
            if (_portTextBox is not null)
            {
                _portTextBox.Text = DisplayPort.ToString();
            }
            SyncControlsFromSnapshot(_settingsStore.Snapshot);
            if (!ok)
            {
                _notificationStore.PushLocal(
                    title: _localeStore.T("mcp_server_update_failed"),
                    message: _settingsStore.LastErrorMessage,
                    messageType: NotificationMessageType.Error,
                    durationMs: 3_500);
            }
        });
    }

    private void CopyMcpCommandToClipboard()
    {
        var command = McpExtensionConfig.ClaudeCommand(DisplayPort);
        try
        {
            var dataPackage = new DataPackage();
            dataPackage.SetText(command);
            Clipboard.SetContent(dataPackage);
            Clipboard.Flush();
            _notificationStore.PushLocal(
                title: _localeStore.T("mcp_config_copied"),
                messageType: NotificationMessageType.Success,
                durationMs: 2_500);
        }
        catch (Exception ex)
        {
            _notificationStore.PushLocal(
                title: ex.Message,
                messageType: NotificationMessageType.Error,
                durationMs: 3_000);
        }
    }
}

// =============================================================================
// CLI Tool Sub-Page (`CliToolContentView.kt` + `CliToolSettingView.kt`)
// =============================================================================

internal sealed partial class CliToolPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private CliToolStatus _status = CliToolPresentation.DefaultProbingStatus();
    private bool _isProbingShells = true;
    private bool _isInstalling;
    private bool _detached;

    public CliToolPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        RebuildLayout();
        RefreshStatusAsync();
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
        _detached = true;
    }

    private void RefreshStatusAsync()
    {
        _isProbingShells = true;
        _ = Task.Run(() =>
        {
            CliToolStatus next;
            try
            {
                next = CrosspasteFfiMethods.InspectCliTool(probeShells: true);
            }
            catch
            {
                next = CliToolPresentation.DefaultProbingStatus() with { State = CliSymlinkState.BinaryMissing };
            }

            DispatcherQueue.TryEnqueue(() =>
            {
                if (_detached)
                {
                    return;
                }
                _status = next;
                _isProbingShells = false;
                RebuildLayout();
            });
        });
    }

    private void PerformInstallAsync()
    {
        if (_isInstalling)
        {
            return;
        }

        _isInstalling = true;
        RebuildLayout();

        _ = Task.Run(() =>
        {
            CliInstallResult result;
            CliToolStatus refreshed;
            try
            {
                result = CrosspasteFfiMethods.InstallCliTool();
                refreshed = CrosspasteFfiMethods.InspectCliTool(probeShells: true);
            }
            catch
            {
                result = CliInstallResult.Failure;
                refreshed = _status;
            }

            DispatcherQueue.TryEnqueue(() =>
            {
                if (_detached)
                {
                    return;
                }

                _isInstalling = false;
                _status = refreshed;
                _isProbingShells = false;
                RebuildLayout();

                switch (result)
                {
                    case CliInstallResult.Success:
                        _notificationStore.PushLocal(
                            title: _localeStore.T("cli_tool_installed"),
                            message: _localeStore.T("cli_tool_windows_path_added"),
                            messageType: NotificationMessageType.Success,
                            durationMs: 4_000);
                        break;
                    case CliInstallResult.Cancelled:
                        break;
                    default:
                        _notificationStore.PushLocal(
                            title: _localeStore.T("install_cli_tool_failed"),
                            messageType: NotificationMessageType.Error,
                            durationMs: 4_000);
                        break;
                }
            });
        });
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontUri = _settingsStore.Snapshot.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);

#if DEBUG
        const bool isDebugBuild = true;
#else
        const bool isDebugBuild = false;
#endif

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        // Status / Action Card
        var statusRow = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T(CliToolPresentation.TitleKey(_status.State)),
            subtitle: _localeStore.T(CliToolPresentation.SubtitleKey(_status.State, isDebugBuild)),
            icon: CrossPasteIcon.Terminal,
            iconColor: _palette.IconColors.Green,
            trailing: BuildTrailingStatusControl(fontFamily),
            subtitleMaxLines: 4);
        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, [statusRow]));

        // Executable path
        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("executable_path"),
            topPadding: 16));

        FrameworkElement pathElement;
        if (!string.IsNullOrEmpty(_status.BinaryPath))
        {
            pathElement = new TextBlock
            {
                Text = _status.BinaryPath,
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                IsTextSelectionEnabled = true,
            };
        }
        else if (_status.State == CliSymlinkState.Probing)
        {
            pathElement = new TextBlock
            {
                Text = "…",
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            };
        }
        else
        {
            pathElement = new TextBlock
            {
                Text = _localeStore.T("cli_binary_missing"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                TextWrapping = TextWrapping.Wrap,
            };
        }
        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [new Border { Padding = new Thickness(16), Child = pathElement }]));

        // Shell availability
        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("shell_availability"),
            topPadding: 16));

        var shellItems = new List<UIElement>();
        if (_isProbingShells && _status.Shells.Length == 0)
        {
            shellItems.Add(BuildShellRow("…", resolvedPath: null, available: false, statusText: string.Empty, fontFamily));
        }
        else
        {
            for (var i = 0; i < _status.Shells.Length; i++)
            {
                if (i > 0)
                {
                    shellItems.Add(ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 16));
                }

                var shell = _status.Shells[i];
                shellItems.Add(BuildShellRow(
                    shell.Shell,
                    shell.ResolvedPath,
                    shell.Available,
                    _localeStore.T(shell.Available ? "available" : "unavailable"),
                    fontFamily));
            }
        }
        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, shellItems));

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private FrameworkElement? BuildTrailingStatusControl(FontFamily fontFamily)
    {
        if (_status.State == CliSymlinkState.Installed)
        {
            return new TextBlock
            {
                Text = _localeStore.T("cli_tool_installed"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
        }

        if (CliToolPresentation.IsActionable(_status.State))
        {
            var actionKey = _isInstalling ? "installing" : CliToolPresentation.ActionKey(_status.State);
            var btn = new Button
            {
                IsEnabled = !_isInstalling,
                Padding = new Thickness(10, 4, 10, 4),
                MinHeight = 30,
                CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(0),
                Background = new SolidColorBrush(Colors.Transparent),
                VerticalAlignment = VerticalAlignment.Center,
                Content = new TextBlock
                {
                    Text = _localeStore.T(actionKey),
                    FontFamily = fontFamily,
                    FontSize = 13,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(
                        _isInstalling ? _palette.Scheme.OnSurfaceVariant : _palette.Scheme.Primary),
                },
            };
            btn.Resources["ButtonBackgroundPointerOver"] =
                ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08);
            btn.Resources["ButtonBackgroundPressed"] =
                ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.14);
            btn.Click += (_, _) => PerformInstallAsync();
            return btn;
        }

        if (_status.State == CliSymlinkState.BinaryMissing)
        {
            return new TextBlock
            {
                Text = _localeStore.T("cli_binary_missing"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
            };
        }

        return null;
    }

    private UIElement BuildShellRow(
        string shell,
        string? resolvedPath,
        bool available,
        string statusText,
        FontFamily fontFamily)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            MinHeight = 44,
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = shell,
            FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
        });
        if (!string.IsNullOrEmpty(resolvedPath))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = resolvedPath,
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 11,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
            });
        }
        Grid.SetColumn(textStack, 0);
        grid.Children.Add(textStack);

        if (!string.IsNullOrEmpty(statusText))
        {
            var statusLabel = new TextBlock
            {
                Text = statusText,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(
                    available ? _palette.Scheme.Primary : _palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(statusLabel, 1);
            grid.Children.Add(statusLabel);
        }

        return grid;
    }
}

// =============================================================================
// Native Windows OCR Settings Sub-Page (`Windows.Media.Ocr` / macOS `OCRSettingsView`)
// =============================================================================

internal sealed partial class OcrSettingsPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private IReadOnlyList<WindowsOcrLanguageInfo> _availableLanguages = Array.Empty<WindowsOcrLanguageInfo>();
    private WindowsOcrLanguageInfo? _fallbackLanguage;
    private WindowsOcrLanguageMode _mode = WindowsOcrLanguageMode.Auto;
    private string? _selectedLanguageTag;
    private string? _missingLanguageTag;
    private bool _detached;

    public OcrSettingsPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _settingsStore.SettingsChanged += OnSettingsChanged;
        ReloadSystemLanguagesAndPreferences();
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
        _settingsStore.SettingsChanged -= OnSettingsChanged;
    }

    private void OnSettingsChanged(SettingsSnapshot _)
    {
        if (_detached)
        {
            return;
        }

        if (!WindowsOcrPreferencesStore.Default.HasExplicitPreference())
        {
            LoadPreferencesForCurrentLanguages();
        }
        RebuildLayout();
    }

    private void ReloadSystemLanguagesAndPreferences()
    {
        _availableLanguages = WindowsOcrService.GetAvailableLanguages();
        _fallbackLanguage = WindowsOcrService.GetEffectiveFallbackLanguageInfo();
        LoadPreferencesForCurrentLanguages();
    }

    private void LoadPreferencesForCurrentLanguages()
    {
        var installedTags = _availableLanguages.Select(static l => l.LanguageTag).ToArray();
        var config = WindowsOcrPreferencesStore.Default.Load(
            _settingsStore.Snapshot.OcrLanguage,
            installedTags);
        _mode = config.Mode;
        _selectedLanguageTag = config.SelectedLanguageTag;
        _missingLanguageTag = config.MissingLanguageTag;
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontUri = _settingsStore.Snapshot.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("ocr_recognition_language"),
            topPadding: 0));

        var modeContent = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 12,
            Padding = new Thickness(16),
        };
        modeContent.Children.Add(BuildModeSegmentedControl(fontFamily));

        var modeDesc = _localeStore.T(
            _mode == WindowsOcrLanguageMode.Auto
                ? "ocr_windows_auto_desc"
                : "ocr_windows_custom_desc");
        modeContent.Children.Add(new TextBlock
        {
            Text = modeDesc,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        if (_mode == WindowsOcrLanguageMode.Auto && _fallbackLanguage is not null)
        {
            modeContent.Children.Add(new TextBlock
            {
                Text = $"{_fallbackLanguage.DisplayName} ({_fallbackLanguage.LanguageTag})",
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 11,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, [modeContent]));

        if (_availableLanguages.Count == 0)
        {
            root.Children.Add(BuildWarningBanner(
                _localeStore.T("ocr_windows_no_languages"),
                fontFamily));
        }
        else if (_mode == WindowsOcrLanguageMode.Custom)
        {
            if (!string.IsNullOrWhiteSpace(_missingLanguageTag))
            {
                var fallbackInfo = _fallbackLanguage ?? _availableLanguages[0];
                var fallbackDisplay = $"{fallbackInfo.DisplayName} ({fallbackInfo.LanguageTag})";
                root.Children.Add(BuildWarningBanner(
                    _localeStore.T(
                        "ocr_windows_selected_language_missing",
                        ("language", _missingLanguageTag),
                        ("fallback", fallbackDisplay)),
                    fontFamily));
            }

            root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
                _palette,
                fontUri,
                _localeStore.T("ocr_available_languages"),
                topPadding: 16));

            var langRows = new List<UIElement>(_availableLanguages.Count * 2);
            for (var i = 0; i < _availableLanguages.Count; i++)
            {
                if (i > 0)
                {
                    langRows.Add(ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 16));
                }

                var lang = _availableLanguages[i];
                var isSelected = !string.IsNullOrEmpty(_selectedLanguageTag)
                    && string.Equals(lang.LanguageTag, _selectedLanguageTag, StringComparison.OrdinalIgnoreCase);
                langRows.Add(BuildLanguageOptionRow(lang, isSelected, fontFamily));
            }

            root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, langRows));
        }

        // System Windows Language Settings + Refresh card
        var manageRow = ExtensionUiHelpers.CreateNavRow(
            _palette,
            fontUri,
            title: _localeStore.T("ocr_windows_manage_languages"),
            subtitle: _localeStore.T("ocr_windows_manage_languages_desc"),
            icon: CrossPasteIcon.Language,
            iconColor: _palette.IconColors.Blue,
            onClick: () => Win32Interop.OpenShellTarget("ms-settings:regionlanguage"),
            subtitleMaxLines: 2);

        var refreshBody = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T("refresh"),
            subtitle: null,
            icon: CrossPasteIcon.Refresh,
            iconColor: _palette.IconColors.Violet,
            trailing: null);
        var refreshBtn = ExtensionUiHelpers.CreateInteractiveRowButton(_palette, refreshBody);
        refreshBtn.Click += (_, _) =>
        {
            ReloadSystemLanguagesAndPreferences();
            RebuildLayout();
        };

        var manageCard = ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [
                manageRow,
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                refreshBtn,
            ]);
        manageCard.Margin = new Thickness(0, 12, 0, 0);
        root.Children.Add(manageCard);

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private Border BuildModeSegmentedControl(FontFamily fontFamily)
    {
        var grid = new Grid { ColumnSpacing = 4 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var modes = new[]
        {
            (Mode: WindowsOcrLanguageMode.Auto, Label: _localeStore.T("ocr_language_auto")),
            (Mode: WindowsOcrLanguageMode.Custom, Label: _localeStore.T("ocr_language_custom")),
        };

        for (var i = 0; i < modes.Length; i++)
        {
            var entry = modes[i];
            var isSelected = _mode == entry.Mode;
            var btn = new Button
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Height = 32,
                MinHeight = 32,
                Padding = new Thickness(8, 0, 8, 0),
                CornerRadius = new CornerRadius(8),
                BorderThickness = new Thickness(0),
                Background = isSelected
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
                    : new SolidColorBrush(Colors.Transparent),
                Content = new TextBlock
                {
                    Text = entry.Label,
                    FontFamily = fontFamily,
                    FontSize = 13,
                    FontWeight = isSelected ? FontWeights.SemiBold : FontWeights.Normal,
                    Foreground = ThemeBrushHelper.BrushFromArgb(
                        isSelected ? _palette.Scheme.OnPrimaryContainer : _palette.Scheme.OnSurfaceVariant),
                },
            };
            btn.Click += (_, _) =>
            {
                if (_mode == entry.Mode)
                {
                    return;
                }

                if (entry.Mode == WindowsOcrLanguageMode.Auto)
                {
                    var preserved = _selectedLanguageTag ?? _missingLanguageTag;
                    if (!WindowsOcrPreferencesStore.Default.TrySaveAuto(preserved, out var saveError))
                    {
                        ReportPreferenceSaveError(saveError);
                        return;
                    }
                    _mode = WindowsOcrLanguageMode.Auto;
                    _missingLanguageTag = null;
                }
                else
                {
                    var chosen = _selectedLanguageTag
                        ?? _fallbackLanguage?.LanguageTag
                        ?? (_availableLanguages.Count > 0 ? _availableLanguages[0].LanguageTag : null);
                    if (!WindowsOcrPreferencesStore.Default.TrySaveCustomLanguage(chosen, out var saveError))
                    {
                        ReportPreferenceSaveError(saveError);
                        return;
                    }
                    _mode = WindowsOcrLanguageMode.Custom;
                    _selectedLanguageTag = chosen;
                    _missingLanguageTag = null;
                }
                RebuildLayout();
            };
            Grid.SetColumn(btn, i);
            grid.Children.Add(btn);
        }

        return new Border
        {
            Padding = new Thickness(3),
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest),
            Child = grid,
        };
    }

    private Button BuildLanguageOptionRow(
        WindowsOcrLanguageInfo lang,
        bool isSelected,
        FontFamily fontFamily)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            MinHeight = 48,
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var indicator = new Grid
        {
            Width = 18,
            Height = 18,
            VerticalAlignment = VerticalAlignment.Center,
        };
        indicator.Children.Add(new Ellipse
        {
            Width = 18,
            Height = 18,
            Stroke = ThemeBrushHelper.BrushFromArgb(
                isSelected ? _palette.Scheme.Primary : _palette.Scheme.OnSurfaceVariant),
            StrokeThickness = 2,
        });
        if (isSelected)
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
        Grid.SetColumn(indicator, 0);
        grid.Children.Add(indicator);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = lang.DisplayName,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = isSelected ? FontWeights.Medium : FontWeights.Normal,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = lang.LanguageTag,
            FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            MaxLines = 1,
        });
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var btn = ExtensionUiHelpers.CreateInteractiveRowButton(_palette, grid);
        btn.MinHeight = 48;
        btn.Click += (_, _) =>
        {
            if (!WindowsOcrPreferencesStore.Default.TrySaveCustomLanguage(lang.LanguageTag, out var saveError))
            {
                ReportPreferenceSaveError(saveError);
                return;
            }
            _mode = WindowsOcrLanguageMode.Custom;
            _selectedLanguageTag = lang.LanguageTag;
            _missingLanguageTag = null;
            RebuildLayout();
        };
        return btn;
    }

    private Border BuildWarningBanner(string message, FontFamily fontFamily)
    {
        var warningGrid = new Grid
        {
            ColumnSpacing = 10,
            Padding = new Thickness(12),
        };
        warningGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        warningGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var warnIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.InfoFilled,
            IconSize = 16,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 1, 0, 0),
        };
        Grid.SetColumn(warnIcon, 0);
        warningGrid.Children.Add(warnIcon);

        var warnText = new TextBlock
        {
            Text = message,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        };
        Grid.SetColumn(warnText, 1);
        warningGrid.Children.Add(warnText);

        return new Border
        {
            Margin = new Thickness(0, 4, 0, 0),
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error, 0.12),
            Child = warningGrid,
        };
    }

    private void ReportPreferenceSaveError(string? detail)
    {
        _notificationStore.PushLocal(
            title: _localeStore.T("save_failed"),
            message: detail,
            messageType: NotificationMessageType.Error,
            durationMs: 3_500);
    }
}

// =============================================================================
// Plugins Sub-Page (`PluginsContentView.kt` / macOS `PluginsExtensionView`)
// =============================================================================

internal sealed partial class PluginsPageView : Grid
{
    private const double DisabledContentAlpha = 0.38;

    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly PluginsStore _pluginsStore;
    private readonly Action<PluginItemViewModel> _onRequestEnablePlugin;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private bool _detached;

    public PluginsPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        PluginsStore pluginsStore,
        Action<PluginItemViewModel> onRequestEnablePlugin,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _pluginsStore = pluginsStore;
        _onRequestEnablePlugin = onRequestEnablePlugin;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _pluginsStore.PluginsChanged += OnPluginsChanged;
        RebuildLayout();

        // Opening the page picks up plugins copied in since the last scan (Kotlin PluginsContentView.kt).
        _pluginsStore.Reload();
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
        _pluginsStore.PluginsChanged -= OnPluginsChanged;
    }

    private void OnPluginsChanged()
    {
        if (_detached)
        {
            return;
        }

        RebuildLayout();
    }

    private string ResolvePluginsDirectory() =>
        !string.IsNullOrEmpty(_pluginsStore.PluginsDirectory)
            ? _pluginsStore.PluginsDirectory
            : (_settingsStore.PluginsDirectory() ?? string.Empty);

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontUri = _settingsStore.Snapshot.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var pluginsDir = ResolvePluginsDirectory();

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        var folderRow = ExtensionUiHelpers.CreateNavRow(
            _palette,
            fontUri,
            title: _localeStore.T("plugin_directory"),
            subtitle: string.IsNullOrEmpty(pluginsDir) ? "—" : pluginsDir,
            icon: CrossPasteIcon.Folder,
            iconColor: _palette.IconColors.Amber,
            onClick: () =>
            {
                var dir = ResolvePluginsDirectory();
                if (!string.IsNullOrEmpty(dir))
                {
                    Win32Interop.OpenShellTarget(dir);
                }
            },
            subtitleMaxLines: 1);

        FrameworkElement? reloadTrailing = _pluginsStore.IsReloading
            ? new ProgressRing
            {
                IsActive = true,
                Width = 16,
                Height = 16,
                VerticalAlignment = VerticalAlignment.Center,
            }
            : null;
        var reloadRowBody = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T("plugin_reload"),
            subtitle: _localeStore.T("plugin_reload_desc"),
            icon: CrossPasteIcon.Refresh,
            iconColor: _palette.IconColors.Blue,
            trailing: reloadTrailing);
        var reloadBtn = ExtensionUiHelpers.CreateInteractiveRowButton(_palette, reloadRowBody);
        reloadBtn.Click += (_, _) => _pluginsStore.Reload();

        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [
                folderRow,
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                reloadBtn,
            ]));

        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("installed_plugins"),
            topPadding: 16));

        var plugins = _pluginsStore.Plugins;
        if (plugins.Count == 0)
        {
            root.Children.Add(ExtensionUiHelpers.CreateSectionCard(
                _palette,
                [
                    new Border
                    {
                        Padding = new Thickness(16),
                        Child = new TextBlock
                        {
                            Text = _localeStore.T("no_plugins_found"),
                            FontFamily = fontFamily,
                            FontSize = 13,
                            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                            TextWrapping = TextWrapping.Wrap,
                        },
                    },
                ]));
        }
        else
        {
            var rows = new List<UIElement>(plugins.Count * 2);
            for (var i = 0; i < plugins.Count; i++)
            {
                if (i > 0)
                {
                    rows.Add(ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56));
                }

                rows.Add(BuildPluginRow(plugins[i], fontFamily));
            }

            root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, rows));
        }

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private UIElement BuildPluginRow(PluginItemViewModel plugin, FontFamily fontFamily)
    {
        var titleBrush = plugin.Toggleable
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, DisabledContentAlpha);

        Brush subtitleBrush;
        if (plugin.HasErrorStatus)
        {
            subtitleBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error);
        }
        else if (plugin.Toggleable)
        {
            subtitleBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant);
        }
        else
        {
            subtitleBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, DisabledContentAlpha);
        }

        var toggle = new ToggleSwitch
        {
            IsOn = plugin.Enabled,
            IsEnabled = plugin.Toggleable,
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        var suppressToggle = false;
        toggle.Toggled += (_, _) =>
        {
            if (suppressToggle)
            {
                return;
            }

            if (!plugin.Toggleable)
            {
                suppressToggle = true;
                toggle.IsOn = plugin.Enabled;
                suppressToggle = false;
                return;
            }

            if (toggle.IsOn)
            {
                // Keep visual state off until user explicitly approves the consent modal.
                suppressToggle = true;
                toggle.IsOn = false;
                suppressToggle = false;
                _onRequestEnablePlugin(plugin);
            }
            else
            {
                _pluginsStore.SetEnabled(plugin.DirectoryPath, enabled: false);
            }
        };

        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            MinHeight = 60,
            ColumnSpacing = 14,
            Background = new SolidColorBrush(Colors.Transparent),
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.BgColor),
            VerticalAlignment = VerticalAlignment.Center,
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Extension,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.Color),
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
            Text = plugin.DisplayName,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = titleBrush,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        if (!string.IsNullOrEmpty(plugin.StatusText))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = plugin.StatusText,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = subtitleBrush,
                TextWrapping = TextWrapping.Wrap,
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 2,
            });
        }
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        Grid.SetColumn(toggle, 2);
        grid.Children.Add(toggle);

        if (plugin.Toggleable)
        {
            textStack.Tapped += (_, _) =>
            {
                if (plugin.Enabled)
                {
                    _pluginsStore.SetEnabled(plugin.DirectoryPath, enabled: false);
                }
                else
                {
                    _onRequestEnablePlugin(plugin);
                }
            };
        }

        return grid;
    }
}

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
        int subtitleMaxLines = 2)
    {
        var chevron = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ChevronRight,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };

        var body = CreateRowBody(palette, fontUri, title, subtitle, icon, iconColor, chevron, subtitleMaxLines);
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
