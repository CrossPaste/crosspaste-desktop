using CrossPaste.FFI;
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
    // CurrentDeviceDialog (`CurrentDeviceDialog.kt`)
    // =========================================================================

    private Border BuildCurrentDeviceCard()
    {
        var local = _devicesStore.Snapshot.LocalDevice;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var unknown = _localeStore.T("unknown");

        var rows = new (string Label, string Value)[]
        {
            (_localeStore.T("device_name"), local.DeviceName),
            (_localeStore.T("user_name"), local.UserName),
            (_localeStore.T("app_version"), local.AppVersion),
            (_localeStore.T("device_id"), local.DeviceId),
            (_localeStore.T("os"), $"{local.PlatformDisplayName} {local.PlatformVersion}"),
            (_localeStore.T("arch"), local.Arch),
            (_localeStore.T("port"), local.Port == 0 ? unknown : local.Port.ToString()),
        };

        var header = new Grid { ColumnSpacing = 12 };
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var headerIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Devices,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(headerIcon, 0);
        header.Children.Add(headerIcon);

        var headerTitle = new TextBlock
        {
            Text = _localeStore.T("current_device"),
            FontFamily = fontFamily,
            FontSize = 20,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(headerTitle, 1);
        header.Children.Add(headerTitle);

        var closeBtn = new Button
        {
            Width = 32,
            Height = 32,
            MinWidth = 32,
            MinHeight = 32,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            },
        };
        closeBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
        closeBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.14);
        closeBtn.Click += (_, _) => _devicesStore.ActiveDialog = null;
        Grid.SetColumn(closeBtn, 2);
        header.Children.Add(closeBtn);

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
        };
        stack.Children.Add(header);
        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("current_device_desc"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        stack.Children.Add(DevicesPagesBuilder.BuildDeviceInfoCard(
            _palette,
            _fontUri,
            rows,
            backgroundArgb: _palette.Scheme.SurfaceContainer,
            showBorder: false));

        var card = DialogComponents.CreateModalCard(_palette, stack);
        card.Loaded += (_, _) => _ = closeBtn.Focus(FocusState.Programmatic);
        return card;
    }

    // =========================================================================
    // EditNoteDialog (`EditNoteDialog.kt`)
    // =========================================================================

    private Border BuildEditNoteCard(DeviceUiModel device)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var note = device.DisplayName;
        DialogButtonHandle? confirmHandle = null;

        void Submit()
        {
            var trimmed = note.Trim();
            if (string.IsNullOrEmpty(trimmed))
            {
                return;
            }

            _devicesStore.UpdateNoteName(device.AppInstanceId, trimmed);
            _devicesStore.ActiveDialog = null;
        }

        var header = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
        };
        header.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Edit,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
        });
        header.Children.Add(new TextBlock
        {
            Text = _localeStore.T("nickname_hint"),
            FontFamily = fontFamily,
            FontSize = 20,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
        });

        var fieldHandle = DialogComponents.CreateDialogTextField(
            palette: _palette,
            fontUri: _fontUri,
            label: _localeStore.T("nickname"),
            placeholder: device.NoteName ?? device.DeviceName,
            initialText: note,
            onTextChanged: next =>
            {
                note = next;
                if (confirmHandle is not null)
                {
                    confirmHandle.IsEnabled = !string.IsNullOrWhiteSpace(note);
                }
            },
            onSubmit: Submit);

        var cancelHandle = DialogComponents.CreateDialogButton(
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
            isEnabled: !string.IsNullOrWhiteSpace(note));

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(cancelHandle.Button);
        actions.Children.Add(confirmHandle.Button);

        var stack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 20 };
        stack.Children.Add(header);
        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("nickname_desc"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        stack.Children.Add(fieldHandle.Container);
        stack.Children.Add(actions);

        var card = DialogComponents.CreateModalCard(_palette, stack);
        card.Loaded += (_, _) =>
        {
            _ = fieldHandle.Input.Focus(FocusState.Programmatic);
            fieldHandle.Input.SelectAll();
        };
        return card;
    }

    // =========================================================================
    // RemoveDeviceDialog (`RemoveDeviceDialog.kt`)
    // =========================================================================

    private Border BuildRemoveDeviceCard(DeviceUiModel device)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var header = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
        };
        header.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Backspace,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
        });
        header.Children.Add(new TextBlock
        {
            Text = _localeStore.T("remove_device"),
            FontFamily = fontFamily,
            FontSize = 20,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
        });

        var cancelHandle = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            () => _devicesStore.ActiveDialog = null);
        var removeHandle = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("remove_device"),
            CrossPasteDialogButtonType.Error,
            () =>
            {
                _devicesStore.RemoveDevice(device.AppInstanceId);
                _devicesStore.ActiveDialog = null;
            });

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(cancelHandle.Button);
        actions.Children.Add(removeHandle.Button);

        var stack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 20 };
        stack.Children.Add(header);
        stack.Children.Add(new TextBlock
        {
            Text = $"{device.DisplayName}\n\n{_localeStore.T("remove_device_confirm_desc")}",
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        stack.Children.Add(actions);

        var card = DialogComponents.CreateModalCard(_palette, stack);
        card.Loaded += (_, _) => _ = cancelHandle.Button.Focus(FocusState.Programmatic);
        return card;
    }
}
