using System.Diagnostics;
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
/// Centered in-window modal overlay with scrim backdrop matching Kotlin Compose <c>Dialog</c> /
/// <c>AlertDialog</c> and macOS <c>DevicesModalOverlay</c>.
/// Preserves active modal state across background <see cref="DevicesSnapshot"/> updates.
/// </summary>
internal sealed partial class DevicesModalOverlay : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly DevicesStore _devicesStore;
    private readonly NetworkProfileStore _networkProfileStore;
    private readonly Border _scrim;
    private readonly Grid _cardHost;

    private ThemePalette _palette;
    private string? _fontUri;
    private ulong _appliedLocaleRevision;
    private string? _activePairingDeviceId;
    private PairingV3DialogController? _activePairingController;
    private DevicesDialog? _renderedActiveDialog;
    private DevicesDialog? _busyAddDeviceDialog;
    private Border? _addDeviceCard;
    private Border? _addDeviceBlockedBanner;
    private Control? _previouslyFocusedControl;
    private bool _isModalOpen;
    private bool _detached;

    private bool IsNonPairingDialogBusy =>
        _busyAddDeviceDialog is not null
        && ReferenceEquals(_devicesStore.ActiveDialog, _busyAddDeviceDialog);

    public DevicesModalOverlay(
        LocaleStore localeStore,
        DevicesStore devicesStore,
        NetworkProfileStore networkProfileStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _devicesStore = devicesStore;
        _networkProfileStore = networkProfileStore;
        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeStore.Snapshot.Revision;

        Visibility = Visibility.Collapsed;

        _scrim = new Border
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        _scrim.Tapped += (_, _) => HandleBackdropClick();

        _cardHost = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            TabFocusNavigation = KeyboardNavigationMode.Cycle,
            XYFocusKeyboardNavigation = XYFocusKeyboardNavigationMode.Enabled,
        };
        _cardHost.PreviewKeyDown += OnCardHostPreviewKeyDown;

        Children.Add(_scrim);
        Children.Add(_cardHost);
        SizeChanged += OnOverlaySizeChanged;

        ApplyScrimBrush();
        Refresh();
    }

    private void OnOverlaySizeChanged(object sender, SizeChangedEventArgs e)
    {
        UpdateAddDeviceCardMaxHeight();
    }

    private void UpdateAddDeviceCardMaxHeight()
    {
        if (_addDeviceCard is not null && ActualHeight > 0)
        {
            _addDeviceCard.MaxHeight = Math.Max(200.0, ActualHeight - 32.0);
        }
    }

    public bool IsModalOpen => _isModalOpen;
    public event Action<bool>? ModalOpenChanged;

    /// <summary>
    /// Live-updates the inline <c>NetworkDiscoveryBlockedNotice</c> banner inside an open
    /// Add Device dialog without resetting typed IP/port inputs.
    /// </summary>
    public void RefreshNetworkWarningState()
    {
        if (_detached || _addDeviceBlockedBanner is null)
        {
            return;
        }

        _addDeviceBlockedBanner.Visibility = _networkProfileStore.IsLikelyBlocking
            ? Visibility.Visible
            : Visibility.Collapsed;
    }

    public void FocusActiveModal()
    {
        if (_detached || !_isModalOpen)
        {
            return;
        }

        DispatcherQueue?.TryEnqueue(() =>
        {
            if (_detached || !_isModalOpen)
            {
                return;
            }

            if (XamlRoot is not null
                && FocusManager.GetFocusedElement(XamlRoot) is DependencyObject current
                && IsDescendantOf(current, _cardHost))
            {
                return;
            }

            if (_activePairingController is not null && _activePairingController.CanFocusPinInput)
            {
                _activePairingController.FocusPinInput();
                return;
            }

            if (FocusManager.FindFirstFocusableElement(_cardHost) is Control target && target.IsEnabled)
            {
                _ = target.Focus(FocusState.Programmatic);
            }
        });
    }

    private static bool IsDescendantOf(DependencyObject element, DependencyObject ancestor)
    {
        var current = element;
        while (current is not null)
        {
            if (ReferenceEquals(current, ancestor))
            {
                return true;
            }

            current = VisualTreeHelper.GetParent(current);
        }

        return false;
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        if (_detached)
        {
            return;
        }

        var localeRevision = _localeStore.Snapshot.Revision;
        if (Equals(_palette, palette)
            && string.Equals(_fontUri, fontUri, StringComparison.Ordinal)
            && _appliedLocaleRevision == localeRevision)
        {
            return;
        }

        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeRevision;
        ApplyScrimBrush();
        RebuildForAppearanceChange();
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        var unverified = _devicesStore.Snapshot.UnverifiedDevice;
        if (unverified is not null)
        {
            // Keep `_devicesStore.ActiveDialog` and `_busyAddDeviceDialog` intact while the
            // Pairing v3 verification dialog overlays the card so an in-flight AddDevice request
            // that triggered this unverified device can still clear its own logical dialog on
            // returning `Added`.
            _renderedActiveDialog = null;
            _addDeviceCard = null;
            _addDeviceBlockedBanner = null;

            if (string.Equals(_activePairingDeviceId, unverified.AppInstanceId, StringComparison.Ordinal)
                && _activePairingController is not null)
            {
                // Update active Pairing v3 dialog in-place so focus & PIN input survive snapshots.
                _activePairingController.UpdateFromSnapshot(_devicesStore.Snapshot, unverified);
            }
            else
            {
                TeardownPairingController(cancelActiveSession: true);
                _activePairingDeviceId = unverified.AppInstanceId;
                _activePairingController = new PairingV3DialogController(
                    _localeStore,
                    _devicesStore,
                    unverified,
                    _palette,
                    _fontUri);
                _cardHost.Children.Clear();
                _cardHost.Children.Add(_activePairingController.Root);
            }

            SetModalOpen(true);
            return;
        }

        // Unverified device cleared: tear down pairing controller without cancelling if already trusted.
        if (_activePairingController is not null)
        {
            TeardownPairingController(cancelActiveSession: true);
        }

        var dialog = _devicesStore.ActiveDialog;
        if (dialog is null)
        {
            _renderedActiveDialog = null;
            _busyAddDeviceDialog = null;
            _addDeviceCard = null;
            _addDeviceBlockedBanner = null;
            _cardHost.Children.Clear();
            SetModalOpen(false);
            return;
        }

        if (ReferenceEquals(_renderedActiveDialog, dialog) && _cardHost.Children.Count > 0)
        {
            RefreshNetworkWarningState();
            UpdateAddDeviceCardMaxHeight();
            SetModalOpen(true);
            return;
        }

        _renderedActiveDialog = dialog;
        _addDeviceCard = null;
        _addDeviceBlockedBanner = null;
        _cardHost.Children.Clear();
        _cardHost.Children.Add(BuildDialogCard(dialog));
        UpdateAddDeviceCardMaxHeight();
        SetModalOpen(true);
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        SizeChanged -= OnOverlaySizeChanged;
        _cardHost.PreviewKeyDown -= OnCardHostPreviewKeyDown;
        TeardownPairingController(cancelActiveSession: true);
        _renderedActiveDialog = null;
        _busyAddDeviceDialog = null;
        _addDeviceCard = null;
        _addDeviceBlockedBanner = null;
        _cardHost.Children.Clear();
        _previouslyFocusedControl = null;
        SetModalOpen(false);
    }

    private void SetModalOpen(bool isOpen)
    {
        if (_isModalOpen == isOpen)
        {
            Visibility = isOpen ? Visibility.Visible : Visibility.Collapsed;
            return;
        }

        if (isOpen)
        {
            if (XamlRoot is not null && FocusManager.GetFocusedElement(XamlRoot) is Control focused)
            {
                _previouslyFocusedControl = focused;
            }
            _isModalOpen = true;
            Visibility = Visibility.Visible;
            ModalOpenChanged?.Invoke(true);
            FocusActiveModal();
        }
        else
        {
            _isModalOpen = false;
            Visibility = Visibility.Collapsed;
            ModalOpenChanged?.Invoke(false);

            var toRestore = _previouslyFocusedControl;
            _previouslyFocusedControl = null;
            if (toRestore is not null && toRestore.IsLoaded && toRestore.IsEnabled)
            {
                DispatcherQueue?.TryEnqueue(() =>
                {
                    if (!_detached && !_isModalOpen && toRestore.IsLoaded && toRestore.IsEnabled)
                    {
                        _ = toRestore.Focus(FocusState.Programmatic);
                    }
                });
            }
        }
    }

    private void OnCardHostPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (_detached || !_isModalOpen)
        {
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            if (_activePairingController is not null)
            {
                _activePairingController.CancelPairing();
            }
            else if (!IsNonPairingDialogBusy)
            {
                _devicesStore.ActiveDialog = null;
            }
        }
    }

    private void ApplyScrimBrush()
    {
        _scrim.Background = ThemeBrushHelper.BrushFromArgb(0xFF00_0000u, _palette.IsDark ? 0.55 : 0.32);
    }

    private void RebuildForAppearanceChange()
    {
        if (_activePairingController is not null)
        {
            _activePairingController.UpdateAppearance(_palette, _fontUri);
            return;
        }

        // Never tear down an actively submitting AddDevice form on theme/font change.
        if (IsNonPairingDialogBusy)
        {
            return;
        }

        if (_renderedActiveDialog is not null)
        {
            var current = _renderedActiveDialog;
            _renderedActiveDialog = null;
            _addDeviceCard = null;
            _addDeviceBlockedBanner = null;
            _cardHost.Children.Clear();
            _cardHost.Children.Add(BuildDialogCard(current));
            _renderedActiveDialog = current;
            FocusActiveModal();
        }
    }

    private void HandleBackdropClick()
    {
        if (_activePairingController is not null)
        {
            _activePairingController.CancelPairing();
            return;
        }

        if (IsNonPairingDialogBusy)
        {
            return;
        }

        if (_devicesStore.ActiveDialog is not null)
        {
            _devicesStore.ActiveDialog = null;
        }
    }

    private void TeardownPairingController(bool cancelActiveSession)
    {
        if (_activePairingController is null)
        {
            return;
        }

        _activePairingController.Dispose(cancelActiveSession);
        _activePairingController = null;
        _activePairingDeviceId = null;
    }

    private UIElement BuildDialogCard(DevicesDialog dialog) => dialog switch
    {
        DevicesDialog.CurrentDevice => BuildCurrentDeviceCard(),
        DevicesDialog.AddDevice add => BuildAddDeviceCard(add),
        DevicesDialog.EditNote edit => BuildEditNoteCard(edit.Device),
        DevicesDialog.RemoveDevice remove => BuildRemoveDeviceCard(remove.Device),
        _ => new Grid(),
    };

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

    // =========================================================================
    // EditNoteDialog (`EditNoteDialog.kt`)
    // =========================================================================

    private Border BuildEditNoteCard(PairedDeviceViewModel device)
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

    private Border BuildRemoveDeviceCard(PairedDeviceViewModel device)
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

    // =========================================================================
    // PairingV3TrustDeviceDialog (`PairingV3TrustDeviceDialog.kt`)
    // =========================================================================

    private sealed class PairingV3DialogController
    {
        private readonly LocaleStore _localeStore;
        private readonly DevicesStore _devicesStore;
        private PairedDeviceViewModel _device;
        private ThemePalette _palette;
        private string? _fontUri;

        private readonly TextBlock _titleText;
        private readonly TextBlock _descText;
        private readonly Border _peerBadge;
        private readonly TextBlock _peerNameText;
        private readonly TextBlock _peerOsText;
        private readonly TextBlock _fingerprintText;
        private readonly Grid _pinRowHost;
        private readonly Border[] _digitBorders = new Border[DevicesInputValidation.PinLength];
        private readonly TextBlock[] _digitTexts = new TextBlock[DevicesInputValidation.PinLength];
        private readonly Border[] _digitCarets = new Border[DevicesInputValidation.PinLength];
        private readonly DispatcherTimer _caretBlinkTimer;
        private readonly TextBox _hiddenPinInput;
        private readonly PointerEventHandler _pinPointerReleasedHandler;
        private readonly TextBlock _errorText;
        private readonly TextBlock _terminalStateText;
        private readonly StackPanel _actionsPanel;

        private DialogButtonHandle _cancelHandle;
        private DialogButtonHandle _primaryHandle;

        private string _pinInput = string.Empty;
        private bool _isLoading;
        private PairingV3UiError? _uiError;
        private PairingV3Recovery _recovery = PairingV3Recovery.None;
        private readonly TokenAutoConfirmGate _autoConfirmGate = new();
        private bool _pinFocused;
        private bool _needsAutoFocus = true;
        private bool _caretVisible = true;
        private bool _suppressPinChange;
        private long? _lastTokenGeneration;
        private bool _disposed;

        public PairingV3DialogController(
            LocaleStore localeStore,
            DevicesStore devicesStore,
            PairedDeviceViewModel device,
            ThemePalette palette,
            string? fontUri)
        {
            _localeStore = localeStore;
            _devicesStore = devicesStore;
            _device = device;
            _palette = palette;
            _fontUri = fontUri;

            var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);

            // Title row (`PairingV3DialogTitle`: headlineSmall 24px Regular, 16px icon spacing)
            // Use a 2-column Grid with wrapping so long translations (e.g. French/Spanish) wrap
            // cleanly inside the 360px dialog width instead of overflowing a horizontal StackPanel.
            var header = new Grid
            {
                ColumnSpacing = 16,
                Margin = new Thickness(0, 4, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
            };
            header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            var keyIcon = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Key,
                IconSize = 24,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(keyIcon, 0);
            header.Children.Add(keyIcon);
            _titleText = new TextBlock
            {
                Text = localeStore.T("pairing_v3_enter_pin_title"),
                FontFamily = fontFamily,
                FontSize = 24,
                FontWeight = FontWeights.Normal,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                TextWrapping = TextWrapping.Wrap,
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(_titleText, 1);
            header.Children.Add(_titleText);

            // Description (`bodyMedium`: 14px Regular)
            _descText = new TextBlock
            {
                Text = localeStore.T("pairing_v3_enter_pin_desc", ("device", device.DisplayName)),
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
            };

            // Peer identity row (`DeviceRowContent(style = tokenDeviceStyle)`: flat on dialog bg,
            // `background`-filled 48×48 platform badge, 16px spacing, trailing monospace fingerprint)
            var peerGrid = new Grid { ColumnSpacing = 16 };
            peerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            peerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            peerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            _peerBadge = DevicesPagesBuilder.CreateDevicePlatformBadge(palette, device.PlatformKind, palette.Info.Color);
            _peerBadge.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Background);
            Grid.SetColumn(_peerBadge, 0);
            peerGrid.Children.Add(_peerBadge);

            var peerInfoStack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 2,
                VerticalAlignment = VerticalAlignment.Center,
            };
            _peerNameText = new TextBlock
            {
                Text = device.DisplayName,
                FontFamily = fontFamily,
                FontSize = 15,
                FontWeight = FontWeights.SemiBold,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnBackground),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
            };
            _peerOsText = new TextBlock
            {
                Text = $"{device.PlatformDisplayName} {device.PlatformVersion}",
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
            };
            peerInfoStack.Children.Add(_peerNameText);
            peerInfoStack.Children.Add(_peerOsText);
            Grid.SetColumn(peerInfoStack, 1);
            peerGrid.Children.Add(peerInfoStack);

            _fingerprintText = new TextBlock
            {
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                FlowDirection = FlowDirection.LeftToRight,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
                Visibility = Visibility.Collapsed,
            };
            Grid.SetColumn(_fingerprintText, 2);
            peerGrid.Children.Add(_fingerprintText);

            // 6-digit PIN input row (`36x48`, `12` radius, SpaceBetween — 1:1 Kotlin `TokenInputRow.kt`)
            // Always LeftToRight so RTL locales (e.g. Persian) never reverse the 6-digit PIN boxes.
            var boxesGrid = new Grid
            {
                FlowDirection = FlowDirection.LeftToRight,
                IsHitTestVisible = false,
            };
            for (var i = 0; i < DevicesInputValidation.PinLength; i++)
            {
                boxesGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                if (i < DevicesInputValidation.PinLength - 1)
                {
                    boxesGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                }

                var digitText = new TextBlock
                {
                    FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                    FontSize = 28,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                var caret = new Border
                {
                    Width = 1.5,
                    Height = 28,
                    CornerRadius = new CornerRadius(0.75),
                    Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                    IsHitTestVisible = false,
                    Visibility = Visibility.Collapsed,
                };
                var boxContent = new Grid();
                boxContent.Children.Add(digitText);
                boxContent.Children.Add(caret);
                var box = new Border
                {
                    Width = TokenViewMetrics.DigitBoxWidth,
                    Height = TokenViewMetrics.DigitBoxHeight,
                    CornerRadius = new CornerRadius(TokenViewMetrics.DigitBoxCornerRadius),
                    Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
                    BorderThickness = new Thickness(1),
                    Child = boxContent,
                };
                Grid.SetColumn(box, i * 2);
                boxesGrid.Children.Add(box);
                _digitBorders[i] = box;
                _digitTexts[i] = digitText;
                _digitCarets[i] = caret;
            }

            _caretBlinkTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(530) };
            _caretBlinkTimer.Tick += (_, _) =>
            {
                if (_disposed)
                {
                    _caretBlinkTimer.Stop();
                    return;
                }

                _caretVisible = !_caretVisible;
                SyncPinBoxesVisuals();
            };

            var pinInputScope = new InputScope();
            pinInputScope.Names.Add(new InputScopeName(InputScopeNameValue.Number));

            _hiddenPinInput = new TextBox
            {
                Style = Application.Current.Resources["CrossPasteHiddenPinTextBoxStyle"] as Style,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                VerticalAlignment = VerticalAlignment.Stretch,
                Height = TokenViewMetrics.DigitBoxHeight,
                MinWidth = 0,
                MinHeight = TokenViewMetrics.DigitBoxHeight,
                MaxLength = 0,
                Opacity = 0.0,
                InputScope = pinInputScope,
                SelectionFlyout = null,
                ContextFlyout = null,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(0),
            };
            _hiddenPinInput.GotFocus += (_, _) =>
            {
                _pinFocused = true;
                _needsAutoFocus = false;
                _caretVisible = true;
                SnapPinSelectionToEnd();
                SyncPinBoxesVisuals();
            };
            _hiddenPinInput.LostFocus += (_, _) =>
            {
                _pinFocused = false;
                _caretVisible = true;
                SyncPinBoxesVisuals();
            };
            _pinPointerReleasedHandler = (_, _) =>
            {
                if (!_disposed && !InputLocked && !IsTerminal)
                {
                    SnapPinSelectionToEnd();
                }
            };
            _hiddenPinInput.AddHandler(UIElement.PointerReleasedEvent, _pinPointerReleasedHandler, handledEventsToo: true);
            _hiddenPinInput.TextChanged += OnHiddenPinTextChanged;
            _hiddenPinInput.KeyDown += OnHiddenPinKeyDown;

            _pinRowHost = new Grid
            {
                Background = new SolidColorBrush(Colors.Transparent),
            };
            _pinRowHost.Children.Add(boxesGrid);
            _pinRowHost.Children.Add(_hiddenPinInput);
            _pinRowHost.Tapped += (_, e) =>
            {
                e.Handled = true;
                FocusPinInput();
            };

            // Error & terminal state feedback
            _errorText = new TextBlock
            {
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error),
                TextWrapping = TextWrapping.Wrap,
                Visibility = Visibility.Collapsed,
            };
            _terminalStateText = new TextBlock
            {
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                Visibility = Visibility.Collapsed,
            };

            // Action buttons (M3 AlertDialog `28px` below body)
            _cancelHandle = DialogComponents.CreateDialogButton(
                palette,
                fontUri,
                localeStore.T("cancel"),
                CrossPasteDialogButtonType.Text,
                CancelPairing);
            _primaryHandle = DialogComponents.CreateDialogButton(
                palette,
                fontUri,
                localeStore.T("confirm"),
                CrossPasteDialogButtonType.Filled,
                HandlePrimaryAction,
                isEnabled: false);

            _actionsPanel = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8,
                Margin = new Thickness(0, 28, 0, 0),
                HorizontalAlignment = HorizontalAlignment.Right,
            };
            _actionsPanel.Children.Add(_cancelHandle.Button);
            _actionsPanel.Children.Add(_primaryHandle.Button);

            var bodyStack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 24,
                Margin = new Thickness(0, 20, 0, 0),
            };
            bodyStack.Children.Add(_descText);
            bodyStack.Children.Add(peerGrid);
            bodyStack.Children.Add(_pinRowHost);
            bodyStack.Children.Add(_errorText);
            bodyStack.Children.Add(_terminalStateText);

            var stack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 0 };
            stack.Children.Add(header);
            stack.Children.Add(bodyStack);
            stack.Children.Add(_actionsPanel);

            Root = DialogComponents.CreateModalCard(
                palette,
                stack,
                width: 360.0,
                backgroundArgb: palette.Scheme.SurfaceContainerHigh,
                cornerRadius: 28.0,
                padding: 24.0,
                showBorder: palette.IsDark);
            Root.Loaded += OnLoaded;

            _lastTokenGeneration = CurrentSession?.TokenGeneration;
            SyncAllVisuals();
        }

        public Border Root { get; }
        public bool CanFocusPinInput => !_disposed && !InputLocked && !IsTerminal;

        private PairingSessionViewModel? CurrentSession =>
            _devicesStore.LatestInitiatorSession(_device.AppInstanceId);

        private bool HasSession => CurrentSession is not null;
        private bool IsTerminal => CurrentSession?.State.IsTerminal() == true;
        private bool PinComplete => _pinInput.Length == DevicesInputValidation.PinLength;
        private bool CanRetry => _recovery != PairingV3Recovery.None && (_recovery == PairingV3Recovery.RetryStart || HasSession);
        private bool ShowConfirm => !IsTerminal && _uiError is null;
        private bool CanSubmit => HasSession && !IsTerminal && _uiError is null && _recovery == PairingV3Recovery.None && PinComplete;
        private bool CanAutoSubmit => CanSubmit && !_isLoading;
        private bool InputLocked => _isLoading || !HasSession || _uiError is not null || _recovery != PairingV3Recovery.None;

        public void UpdateFromSnapshot(DevicesSnapshot snapshot, PairedDeviceViewModel updatedDevice)
        {
            if (_disposed)
            {
                return;
            }

            _device = updatedDevice;
            var session = CurrentSession;
            var nextGen = session?.TokenGeneration;
            if (nextGen != _lastTokenGeneration)
            {
                _lastTokenGeneration = nextGen;
                ClearPinInput();
                _uiError = null;
                _recovery = PairingV3Recovery.None;
                _needsAutoFocus = true;
                FocusPinInput();
            }

            SyncAllVisuals();
            TryAutoSubmit();
        }

        public void UpdateAppearance(ThemePalette palette, string? fontUri)
        {
            if (_disposed)
            {
                return;
            }

            _palette = palette;
            _fontUri = fontUri;
            var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
            _titleText.FontFamily = fontFamily;
            _descText.FontFamily = fontFamily;
            _peerNameText.FontFamily = fontFamily;
            _peerOsText.FontFamily = fontFamily;
            _errorText.FontFamily = fontFamily;
            _terminalStateText.FontFamily = fontFamily;
            Root.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHigh);
            Root.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, palette.IsDark ? 0.6 : 0.35);
            Root.BorderThickness = new Thickness(palette.IsDark ? 1 : 0);
            _peerBadge.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Background);
            SyncAllVisuals();
        }

        public void CancelPairing()
        {
            if (_disposed || _isLoading)
            {
                return;
            }

            var session = CurrentSession;
            var peerId = _device.AppInstanceId;
            _ = CancelPairingCoreAsync(session, peerId);
        }

        public void Dispose(bool cancelActiveSession)
        {
            if (_disposed)
            {
                return;
            }

            _disposed = true;
            _caretBlinkTimer.Stop();
            _hiddenPinInput.RemoveHandler(UIElement.PointerReleasedEvent, _pinPointerReleasedHandler);
            Root.Loaded -= OnLoaded;
            if (cancelActiveSession
                && _devicesStore.LatestActiveInitiatorSession(_device.AppInstanceId) is { } active)
            {
                _devicesStore.PairingV3CancelDetached(active.SessionId);
            }
        }

        private void OnLoaded(object sender, RoutedEventArgs e)
        {
            if (_disposed)
            {
                return;
            }

            var session = CurrentSession;
            if (session is null || session.State.IsTerminal())
            {
                StartPairing();
            }

            FocusPinInput();
        }

        private void OnHiddenPinTextChanged(object sender, TextChangedEventArgs e)
        {
            if (_suppressPinChange || _disposed)
            {
                return;
            }

            var sanitized = DevicesInputValidation.SanitizePinInput(_hiddenPinInput.Text);
            if (!string.Equals(sanitized, _hiddenPinInput.Text, StringComparison.Ordinal))
            {
                _suppressPinChange = true;
                try
                {
                    _hiddenPinInput.Text = sanitized;
                    _hiddenPinInput.SelectionStart = sanitized.Length;
                }
                finally
                {
                    _suppressPinChange = false;
                }
            }

            _pinInput = sanitized;
            _caretVisible = true;
            if (_caretBlinkTimer.IsEnabled)
            {
                _caretBlinkTimer.Stop();
            }
            SyncAllVisuals();
            TryAutoSubmit();
        }

        private void OnHiddenPinKeyDown(object sender, KeyRoutedEventArgs e)
        {
            if (_disposed)
            {
                return;
            }

            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                if (CanSubmit)
                {
                    SubmitPin();
                }
            }
            else if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                CancelPairing();
            }
        }

        public void FocusPinInput()
        {
            if (_disposed || InputLocked || IsTerminal)
            {
                return;
            }

            Root.DispatcherQueue?.TryEnqueue(() =>
            {
                if (_disposed || InputLocked || IsTerminal)
                {
                    return;
                }

                _hiddenPinInput.IsEnabled = true;
                _ = _hiddenPinInput.Focus(FocusState.Programmatic);
                SnapPinSelectionToEnd();
            });
        }

        private void SnapPinSelectionToEnd()
        {
            _hiddenPinInput.SelectionStart = _hiddenPinInput.Text.Length;
            _hiddenPinInput.SelectionLength = 0;
        }

        private void ClearPinInput()
        {
            _pinInput = string.Empty;
            _suppressPinChange = true;
            try
            {
                _hiddenPinInput.Text = string.Empty;
            }
            finally
            {
                _suppressPinChange = false;
            }
        }

        private void HandlePrimaryAction()
        {
            if (CanRetry)
            {
                RetryPairing();
            }
            else if (ShowConfirm && CanSubmit)
            {
                SubmitPin();
            }
        }

        private void StartPairing()
        {
            if (_disposed || _isLoading)
            {
                return;
            }

            _ = StartPairingCoreAsync();
        }

        private async Task StartPairingCoreAsync()
        {
            _isLoading = true;
            _uiError = null;
            _needsAutoFocus = true;
            try
            {
                SyncAllVisuals();

                var result = await _devicesStore.PairingV3StartAsync(_device.AppInstanceId);
                if (_disposed)
                {
                    return;
                }

                ApplyResult(result);
                FocusPinInput();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 start failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private void TryAutoSubmit()
        {
            if (!_disposed && _autoConfirmGate.TryConsume(CanAutoSubmit))
            {
                SubmitPin();
            }
        }

        private void SubmitPin()
        {
            var sessionId = CurrentSession?.SessionId;
            if (_disposed || _isLoading || string.IsNullOrEmpty(sessionId))
            {
                return;
            }

            _ = SubmitPinCoreAsync(sessionId);
        }

        private async Task SubmitPinCoreAsync(string sessionId)
        {
            _autoConfirmGate.MarkConsumed();
            _isLoading = true;
            _uiError = null;
            var submittedPin = _pinInput;
            try
            {
                SyncAllVisuals();

                var result = await _devicesStore.PairingV3SubmitPinAsync(sessionId, submittedPin);
                if (_disposed)
                {
                    return;
                }

                if (result is PairingV3UiResult.Error err
                    && err.Reason == PairingV3UiError.IncorrectPin
                    && err.Recovery == PairingV3Recovery.RefreshOffer)
                {
                    // 1:1 with Kotlin `autoRefreshAfterIncorrectPin`: show incorrect PIN for 1s,
                    // then automatically refresh the offer, clear PIN, and restore focus.
                    _uiError = PairingV3UiError.IncorrectPin;
                    _recovery = PairingV3Recovery.None;
                    SyncAllVisuals();

                    await Task.Delay(1000);
                    if (_disposed)
                    {
                        return;
                    }

                    _uiError = null;
                    SyncAllVisuals();

                    var refreshed = await _devicesStore.PairingV3RecoverAsync(sessionId);
                    if (_disposed)
                    {
                        return;
                    }

                    ClearPinInput();
                    _needsAutoFocus = true;
                    ApplyResult(refreshed);
                    FocusPinInput();
                }
                else
                {
                    ApplyResult(result);
                }
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 submit PIN failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private void RetryPairing()
        {
            if (_disposed || _isLoading)
            {
                return;
            }

            var currentSessionId = CurrentSession?.SessionId;
            switch (_recovery)
            {
                case PairingV3Recovery.RetryStart:
                    StartPairing();
                    break;

                case PairingV3Recovery.RefreshOffer:
                case PairingV3Recovery.RetryCommit:
                    if (!string.IsNullOrEmpty(currentSessionId))
                    {
                        _ = RecoverPairingCoreAsync(currentSessionId);
                    }
                    break;

                case PairingV3Recovery.Restart:
                    if (!string.IsNullOrEmpty(currentSessionId))
                    {
                        _ = RestartPairingCoreAsync(currentSessionId);
                    }
                    break;
            }
        }

        private async Task RecoverPairingCoreAsync(string sessionId)
        {
            _isLoading = true;
            _uiError = null;
            _needsAutoFocus = true;
            try
            {
                SyncAllVisuals();
                var recovered = await _devicesStore.PairingV3RecoverAsync(sessionId);
                if (_disposed)
                {
                    return;
                }

                ApplyResult(recovered);
                FocusPinInput();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 recover failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private async Task RestartPairingCoreAsync(string sessionId)
        {
            _isLoading = true;
            _uiError = null;
            _needsAutoFocus = true;
            try
            {
                SyncAllVisuals();
                var restarted = await _devicesStore.PairingV3RestartAsync(sessionId, _device.AppInstanceId);
                if (_disposed)
                {
                    return;
                }

                ClearPinInput();
                ApplyResult(restarted);
                FocusPinInput();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 restart failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private async Task CancelPairingCoreAsync(PairingSessionViewModel? session, string peerId)
        {
            _isLoading = true;
            try
            {
                SyncAllVisuals();
                if (session is not null)
                {
                    if (session.State.IsTerminal())
                    {
                        _ = await _devicesStore.PairingV3DismissAsync(session.SessionId);
                    }
                    else
                    {
                        _ = await _devicesStore.PairingV3CancelAsync(session.SessionId);
                    }
                }

                _devicesStore.IgnoreVerifyDevice(peerId);
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 cancel failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private void SafeSyncAllVisuals()
        {
            if (_disposed)
            {
                return;
            }

            try
            {
                SyncAllVisuals();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 visual sync failed: {ex.Message}");
            }
        }

        private void ApplyResult(PairingV3UiResult result)
        {
            _isLoading = false;
            switch (result)
            {
                case PairingV3UiResult.SessionReady:
                case PairingV3UiResult.Paired:
                    _uiError = null;
                    _recovery = PairingV3Recovery.None;
                    break;

                case PairingV3UiResult.Error err:
                    _uiError = err.Reason;
                    _recovery = err.Recovery;
                    break;
            }

            SyncAllVisuals();
        }

        private void SyncAllVisuals()
        {
            var session = CurrentSession;

            _peerNameText.Text = _device.DisplayName;
            _peerOsText.Text = $"{_device.PlatformDisplayName} {_device.PlatformVersion}";

            if (!string.IsNullOrEmpty(session?.PeerKeyFingerprintDisplay))
            {
                _fingerprintText.Text = session.PeerKeyFingerprintDisplay;
                _fingerprintText.Visibility = Visibility.Visible;
            }
            else
            {
                _fingerprintText.Visibility = Visibility.Collapsed;
            }

            _pinRowHost.Visibility = IsTerminal ? Visibility.Collapsed : Visibility.Visible;
            _pinRowHost.Opacity = InputLocked ? 0.5 : 1.0;
            _hiddenPinInput.IsEnabled = !InputLocked && !IsTerminal;
            SyncPinBoxesVisuals();

            if (_uiError is PairingV3UiError err)
            {
                _errorText.Text = _localeStore.T(err.CopyKey());
                _errorText.Visibility = Visibility.Visible;
            }
            else
            {
                _errorText.Visibility = Visibility.Collapsed;
            }

            if (session is not null && session.State.IsTerminal())
            {
                _terminalStateText.Text = _localeStore.T(session.State.CopyKey());
                _terminalStateText.Visibility = Visibility.Visible;
            }
            else
            {
                _terminalStateText.Visibility = Visibility.Collapsed;
            }

            _cancelHandle.Title = _localeStore.T(IsTerminal ? "pairing_v3_dismiss" : "cancel");
            _cancelHandle.IsEnabled = !_isLoading;

            if (CanRetry)
            {
                _primaryHandle.Button.Visibility = Visibility.Visible;
                _primaryHandle.Title = _localeStore.T("retry");
                _primaryHandle.IsEnabled = !_isLoading;
                _primaryHandle.IsLoading = _isLoading;
            }
            else if (ShowConfirm)
            {
                _primaryHandle.Button.Visibility = Visibility.Visible;
                _primaryHandle.Title = _localeStore.T("confirm");
                _primaryHandle.IsEnabled = CanSubmit;
                _primaryHandle.IsLoading = _isLoading;
            }
            else
            {
                _primaryHandle.Button.Visibility = Visibility.Collapsed;
            }

            if (!InputLocked && !IsTerminal && _needsAutoFocus)
            {
                FocusPinInput();
            }
        }

        private void SyncPinBoxesVisuals()
        {
            var hasError = _uiError is not null;
            var activeIndex = Math.Min(_pinInput.Length, DevicesInputValidation.PinLength - 1);
            var primaryBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
            var anyCaretActive = false;

            for (var i = 0; i < DevicesInputValidation.PinLength; i++)
            {
                var ch = i < _pinInput.Length ? _pinInput[i].ToString() : string.Empty;
                var isActive = _pinFocused && i == activeIndex && !InputLocked;
                var showCaretSlot = isActive && ch.Length == 0 && !hasError;
                if (showCaretSlot)
                {
                    anyCaretActive = true;
                }

                _digitTexts[i].Text = ch;
                _digitTexts[i].Foreground = hasError
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error)
                    : primaryBrush;

                _digitCarets[i].Background = primaryBrush;
                _digitCarets[i].Visibility = showCaretSlot && _caretVisible
                    ? Visibility.Visible
                    : Visibility.Collapsed;

                _digitBorders[i].Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest);
                _digitBorders[i].BorderBrush = ThemeBrushHelper.BrushFromArgb(
                    hasError
                        ? _palette.Scheme.Error
                        : (isActive ? _palette.Scheme.Primary : _palette.Scheme.OutlineVariant));
                _digitBorders[i].BorderThickness = new Thickness(isActive || hasError ? 2 : 1);
            }

            if (anyCaretActive)
            {
                if (!_caretBlinkTimer.IsEnabled)
                {
                    _caretBlinkTimer.Start();
                }
            }
            else if (_caretBlinkTimer.IsEnabled)
            {
                _caretBlinkTimer.Stop();
            }
        }
    }
}
