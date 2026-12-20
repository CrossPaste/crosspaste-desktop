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

