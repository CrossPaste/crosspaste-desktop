using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

internal sealed partial class DevicesModalOverlay
{
    // =========================================================================
    // AddDeviceDialog (`AddDeviceDialog.kt`)
    // =========================================================================

    private Border BuildAddDeviceCard(DevicesDialog.AddDevice ownerDialog)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var ipValue = string.Empty;
        var portValue = "13129";
        var isLoading = false;
        var suppressIp = false;

        DialogButtonHandle? cancelHandle = null;
        DialogButtonHandle? confirmHandle = null;
        DialogTextFieldHandle? ipHandle = null;
        DialogTextFieldHandle? portHandle = null;

        void UpdateButtons()
        {
            var valid = DevicesInputValidation.IsValidHost(ipValue)
                && DevicesInputValidation.ParseValidPort(portValue) is not null;
            if (cancelHandle is not null)
            {
                cancelHandle.IsEnabled = !isLoading;
            }
            if (confirmHandle is not null)
            {
                confirmHandle.IsEnabled = valid && !isLoading;
                confirmHandle.IsLoading = isLoading;
            }
            if (ipHandle is not null)
            {
                ipHandle.Input.IsEnabled = !isLoading;
            }
            if (portHandle is not null)
            {
                portHandle.Input.IsEnabled = !isLoading;
            }
        }

        void Submit() => _ = SubmitAsync();

        async Task SubmitAsync()
        {
            if (isLoading
                || !DevicesInputValidation.IsValidHost(ipValue)
                || DevicesInputValidation.ParseValidPort(portValue) is not ushort portNum)
            {
                return;
            }

            var dialedHost = ipValue.Trim();
            isLoading = true;
            _busyAddDeviceDialog = ownerDialog;
            try
            {
                UpdateButtons();
                var outcome = await _devicesStore.AddDeviceManuallyAsync(dialedHost, portNum);
                if (_detached)
                {
                    return;
                }

                // Clear the originating logical dialog instance even if an UnverifiedDevice
                // snapshot already overlaid this form before `AddDeviceManuallyAsync` returned.
                if (DevicesModalLogic.ShouldClearActiveDialogOnAddSuccess(
                    _devicesStore.ActiveDialog,
                    ownerDialog,
                    outcome))
                {
                    if (ReferenceEquals(_busyAddDeviceDialog, ownerDialog))
                    {
                        _busyAddDeviceDialog = null;
                    }
                    _devicesStore.ActiveDialog = null;
                    return;
                }
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] AddDevice submit failed: {ex.Message}");
            }
            finally
            {
                if (ReferenceEquals(_busyAddDeviceDialog, ownerDialog))
                {
                    _busyAddDeviceDialog = null;
                }

                isLoading = false;
                if (!_detached && ReferenceEquals(_renderedActiveDialog, ownerDialog))
                {
                    try
                    {
                        UpdateButtons();
                    }
                    catch (Exception ex)
                    {
                        Trace.TraceWarning($"[DevicesModalOverlay] AddDevice button reset failed: {ex.Message}");
                    }
                }
            }
        }

        var header = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
        };
        header.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Add,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
        });
        header.Children.Add(new TextBlock
        {
            Text = _localeStore.T("add_device_manually"),
            FontFamily = fontFamily,
            FontSize = 20,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
        });

        ipHandle = DialogComponents.CreateDialogTextField(
            palette: _palette,
            fontUri: _fontUri,
            label: _localeStore.T("ip_or_host"),
            placeholder: "192.168.0.10 / myhost.local",
            initialText: ipValue,
            isMonospaced: true,
            onTextChanged: raw =>
            {
                if (suppressIp || ipHandle is null)
                {
                    return;
                }

                var formatted = DevicesInputValidation.SanitizeHostInput(raw);
                if (!string.Equals(formatted, raw, StringComparison.Ordinal))
                {
                    suppressIp = true;
                    try
                    {
                        var caret = Math.Min(formatted.Length, ipHandle.Input.SelectionStart);
                        ipHandle.Input.Text = formatted;
                        ipHandle.Input.SelectionStart = caret;
                    }
                    finally
                    {
                        suppressIp = false;
                    }
                }

                ipValue = formatted;
                UpdateButtons();
            },
            onSubmit: Submit);

        portHandle = DialogComponents.CreateDialogPortField(
            palette: _palette,
            fontUri: _fontUri,
            label: _localeStore.T("port"),
            initialPort: portValue,
            onPortChanged: next =>
            {
                portValue = next;
                UpdateButtons();
            },
            onSubmit: Submit);

        cancelHandle = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            () => _devicesStore.ActiveDialog = null);
        confirmHandle = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("confirm"),
            CrossPasteDialogButtonType.Filled,
            Submit,
            isEnabled: false);

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(cancelHandle.Button);
        actions.Children.Add(confirmHandle.Button);

        var blockedNotice = BuildNetworkDiscoveryBlockedNotice(fontFamily);
        _addDeviceBlockedBanner = blockedNotice;

        var fields = new StackPanel { Orientation = Orientation.Vertical, Spacing = 16 };
        fields.Children.Add(ipHandle.Container);
        fields.Children.Add(portHandle.Container);

        var bodyStack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 16 };
        bodyStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("add_device_manually_desc"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        bodyStack.Children.Add(blockedNotice);
        bodyStack.Children.Add(fields);

        var bodyScroll = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = bodyStack,
        };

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

        var card = DialogComponents.CreateModalCard(_palette, layout);
        _addDeviceCard = card;
        UpdateAddDeviceCardMaxHeight();
        card.Loaded += (_, _) => _ = ipHandle.Input.Focus(FocusState.Programmatic);
        return card;
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>NetworkDiscoveryBlockedNotice</c> (<c>NetworkDiscoveryAdvisor.desktop.kt</c>).
    /// </summary>
    private Border BuildNetworkDiscoveryBlockedNotice(FontFamily fontFamily)
    {
        var warning = _palette.Warning;
        var openSettingsButton = new Button
        {
            Padding = new Thickness(4, 4, 4, 4),
            MinWidth = 0,
            MinHeight = 28,
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            HorizontalAlignment = HorizontalAlignment.Left,
            Content = new TextBlock
            {
                Text = _localeStore.T("open_network_settings"),
                FontFamily = fontFamily,
                FontSize = 13,
                FontWeight = FontWeights.Medium,
                Foreground = ThemeBrushHelper.BrushFromArgb(warning.Color),
            },
        };
        openSettingsButton.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(warning.Color, 0.08);
        openSettingsButton.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(warning.Color, 0.14);
        openSettingsButton.Click += (_, _) => _networkProfileStore.OpenNetworkSettings();

        var inner = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 4,
        };
        inner.Children.Add(new TextBlock
        {
            Text = _localeStore.T("windows_network_discovery_blocked_warning"),
            FontFamily = fontFamily,
            FontSize = 13,
            LineHeight = 19,
            Foreground = ThemeBrushHelper.BrushFromArgb(warning.OnContainer),
            TextWrapping = TextWrapping.Wrap,
        });
        inner.Children.Add(openSettingsButton);

        return new Border
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Background = ThemeBrushHelper.BrushFromArgb(warning.Container),
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(12, 8, 12, 8),
            Visibility = _networkProfileStore.IsLikelyBlocking ? Visibility.Visible : Visibility.Collapsed,
            Child = inner,
        };
    }
}
