using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Modal overlay mounted inside <see cref="CrossPasteMainWindow"/> for:
/// <list type="bullet">
///   <item><description>Notification Center "Clear all" confirmation (<c>NotificationCenterContentView.kt</c>)</description></item>
///   <item><description>Update Available dialog (<c>UpdateAvailableDialog.kt</c> / macOS <c>UpdateAvailableModalOverlay</c>)</description></item>
/// </list>
/// </summary>
internal sealed partial class UpdateAndNotificationModalOverlay : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly UpdateCheckStore _updateStore;

    private ThemePalette _palette;
    private string? _fontUri;
    private bool _showClearNotificationsConfirm;
    private bool _wasOpen;
    private bool _detached;
    private Control? _primaryFocusTarget;

    public UpdateAndNotificationModalOverlay(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        UpdateCheckStore updateStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _updateStore = updateStore;
        _palette = palette;
        _fontUri = fontUri;

        Visibility = Visibility.Collapsed;
        IsHitTestVisible = false;
        PreviewKeyDown += OnOverlayPreviewKeyDown;

        _updateStore.StateChanged += OnUpdateStateChanged;
        Refresh();
    }

    public event Action<bool>? ModalOpenChanged;

    public bool IsModalOpen =>
        _showClearNotificationsConfirm
        || (_updateStore.ShowUpdateDialog && _updateStore.LatestEvaluation is { HasUpdate: true });

    public void ShowClearNotificationsConfirm()
    {
        if (_detached)
        {
            return;
        }

        _showClearNotificationsConfirm = true;
        Refresh();
    }

    public void DismissClearNotificationsConfirm()
    {
        if (_showClearNotificationsConfirm)
        {
            _showClearNotificationsConfirm = false;
            Refresh();
        }
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        _palette = palette;
        _fontUri = fontUri;
        if (IsModalOpen)
        {
            Refresh();
        }
    }

    public void FocusActiveModal()
    {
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
            scrim.Tapped += (_, _) => DismissActiveModal();
            Children.Add(scrim);

            if (_showClearNotificationsConfirm)
            {
                Children.Add(BuildClearNotificationsCard());
            }
            else if (_updateStore.LatestEvaluation is { HasUpdate: true } eval)
            {
                Children.Add(BuildUpdateAvailableCard(eval));
            }
        }

        if (isOpen != _wasOpen)
        {
            _wasOpen = isOpen;
            ModalOpenChanged?.Invoke(isOpen);
        }

        if (isOpen)
        {
            DispatcherQueue.TryEnqueue(FocusActiveModal);
        }
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _updateStore.StateChanged -= OnUpdateStateChanged;
        PreviewKeyDown -= OnOverlayPreviewKeyDown;
    }

    private void OnUpdateStateChanged()
    {
        Refresh();
    }

    private void DismissActiveModal()
    {
        if (_showClearNotificationsConfirm)
        {
            DismissClearNotificationsConfirm();
        }
        else if (_updateStore.ShowUpdateDialog)
        {
            _updateStore.DismissDialog();
        }
    }

    private void OnOverlayPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape && IsModalOpen)
        {
            e.Handled = true;
            DismissActiveModal();
        }
    }

    private Border BuildClearNotificationsCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
        };

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("notification_center_clear_all"),
            FontFamily = fontFamily,
            FontSize = 17,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("notification_center_clear_confirm"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        var cancelBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            DismissClearNotificationsConfirm);

        var confirmBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("notification_center_clear_all"),
            CrossPasteDialogButtonType.Error,
            () =>
            {
                DismissClearNotificationsConfirm();
                _notificationStore.ClearSavedNotifications();
            });

        _primaryFocusTarget = cancelBtn.Button;

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(cancelBtn.Button);
        actions.Children.Add(confirmBtn.Button);
        stack.Children.Add(actions);

        return DialogComponents.CreateModalCard(_palette, stack, width: 340);
    }

    private Border BuildUpdateAvailableCard(UpdateCheckEvaluation eval)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
        };

        var phase = _updateStore.InstallPhase;
        var titleText = phase == UpdateInstallPhase.ReadyToInstall
            ? _localeStore.T("update_ready")
            : $"{_localeStore.T("update_available")} v{eval.LatestVersion}";

        stack.Children.Add(new TextBlock
        {
            Text = titleText,
            FontFamily = fontFamily,
            FontSize = 18,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });

        var isFailed = phase == UpdateInstallPhase.Failed && !string.IsNullOrWhiteSpace(_updateStore.FailureReasonKey);
        var descText = phase switch
        {
            UpdateInstallPhase.ReadyToInstall => _localeStore.T("update_ready_dialog_desc"),
            UpdateInstallPhase.Downloading => $"{_localeStore.T("update_downloading")} ({_updateStore.DownloadProgressPercent}%)",
            UpdateInstallPhase.Verifying => _localeStore.T("update_verifying"),
            UpdateInstallPhase.Installing => _localeStore.T("update_restarting"),
            UpdateInstallPhase.Failed when isFailed => _localeStore.T(_updateStore.FailureReasonKey!),
            _ => _localeStore.T("update_available_dialog_desc"),
        };

        stack.Children.Add(new TextBlock
        {
            Text = descText,
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(
                isFailed ? _palette.Scheme.Error : _palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        if (phase is UpdateInstallPhase.Downloading or UpdateInstallPhase.Verifying)
        {
            stack.Children.Add(new ProgressBar
            {
                Minimum = 0,
                Maximum = 100,
                Value = _updateStore.DownloadProgressPercent,
                IsIndeterminate = phase == UpdateInstallPhase.Verifying || _updateStore.DownloadProgressPercent <= 0,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            });
        }

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };

        if (phase is UpdateInstallPhase.Downloading or UpdateInstallPhase.Verifying)
        {
            var cancelBtn = DialogComponents.CreateDialogButton(
                _palette,
                _fontUri,
                _localeStore.T("cancel"),
                CrossPasteDialogButtonType.Text,
                () => _updateStore.CancelActiveDownload());
            var laterBtn = DialogComponents.CreateDialogButton(
                _palette,
                _fontUri,
                _localeStore.T("later"),
                CrossPasteDialogButtonType.Filled,
                () => _updateStore.DismissDialog());
            _primaryFocusTarget = laterBtn.Button;
            actions.Children.Add(cancelBtn.Button);
            actions.Children.Add(laterBtn.Button);
        }
        else if (phase == UpdateInstallPhase.Installing)
        {
            var restartingBtn = DialogComponents.CreateDialogButton(
                _palette,
                _fontUri,
                _localeStore.T("update_restarting"),
                CrossPasteDialogButtonType.Filled,
                () => { });
            restartingBtn.Button.IsEnabled = false;
            actions.Children.Add(restartingBtn.Button);
        }
        else
        {
            var laterBtn = DialogComponents.CreateDialogButton(
                _palette,
                _fontUri,
                _localeStore.T("later"),
                CrossPasteDialogButtonType.Text,
                () => _updateStore.DismissDialog());

            var primaryLabelKey = phase == UpdateInstallPhase.ReadyToInstall
                ? "update_restart_now"
                : (_updateStore.Channel == WindowsUpdateChannel.Store ? "update_now" : "update_download");

            var primaryBtn = DialogComponents.CreateDialogButton(
                _palette,
                _fontUri,
                _localeStore.T(primaryLabelKey),
                CrossPasteDialogButtonType.Filled,
                () => _updateStore.TriggerPrimaryUpdateAction(
                    _settingsStore.Snapshot,
                    _localeStore,
                    _notificationStore));

            _primaryFocusTarget = primaryBtn.Button;
            actions.Children.Add(laterBtn.Button);
            actions.Children.Add(primaryBtn.Button);
        }

        stack.Children.Add(actions);

        return DialogComponents.CreateModalCard(_palette, stack, width: 360);
    }
}
