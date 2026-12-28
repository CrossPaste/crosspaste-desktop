using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;
using Windows.UI.Core;
using WinRT.Interop;

namespace CrossPaste.Windows;

public sealed partial class CrossPasteMainWindow
{
    private void OnSettingsChanged(SettingsSnapshot next)
    {
        var previous = _lastAppliedSettings;
        _lastAppliedSettings = next;

        // Avoid tearing down the Appearance page (and cancelling its 3-second Search Window height
        // preview timer or slider pointer capture) when only SearchWindowHeight changed.
        if (previous is not null
            && _router.CurrentRoute == MainWindowRoute.AppearanceSettings
            && previous.ThemeMode == next.ThemeMode
            && string.Equals(previous.Font, next.Font, StringComparison.Ordinal)
            && previous.ShowPastePanelButton == next.ShowPastePanelButton
            && previous.PastePanelButtonSize == next.PastePanelButtonSize
            && previous.EnableSearchWindowAnimation == next.EnableSearchWindowAnimation
            && previous.SearchWindowCoverTaskbar == next.SearchWindowCoverTaskbar
            && previous.ShowTutorial == next.ShowTutorial
            && previous.SearchWindowHeight != next.SearchWindowHeight)
        {
            return;
        }

        ApplyVisualsAndRebuild();
    }

    private void OnSettingsErrorChanged(string? _)
    {
        UpdateErrorBanner();
    }

    private void OnLocaleChanged(LocaleSnapshot _)
    {
        ApplyVisualsAndRebuild();
    }

    private void OnNotificationStateChanged()
    {
        UpdateNotificationBellVisualState();
    }

    private void OnAccountStateChanged()
    {
        if (_allowClose)
        {
            return;
        }
        if (!_accountStore.Snapshot.SignedIn && _router.CurrentRoute == MainWindowRoute.Account)
        {
            LeaveAccountRouteIfSignedOut();
        }
        UpdateAccountHeaderVisualState();
        _accountModalOverlay.Refresh();
    }

    private void LeaveAccountRouteIfSignedOut()
    {
        if (_router.CurrentRoute != MainWindowRoute.Account)
        {
            return;
        }
        if (_router.CanNavigateBack)
        {
            _router.NavigateBack();
        }
        else
        {
            _router.NavigateAndClearStack(MainWindowRoute.Devices);
        }
    }

    private void UpdateAccountHeaderVisualState()
    {
        var snapshot = _accountStore.Snapshot;
        var accountOpen = _router.CurrentRoute == MainWindowRoute.Account;
        var fontUri = _settingsStore.Snapshot.Font;

        if (snapshot.SignedIn)
        {
            AccountHeaderButton.IsEnabled = !accountOpen;
            AccountHeaderIcon.Visibility = Visibility.Collapsed;
            AccountAvatarBorder.Visibility = Visibility.Visible;
            AccountAvatarBorder.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer);
            AccountAvatarBorder.BorderBrush = accountOpen
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                : new SolidColorBrush(Colors.Transparent);
            AccountAvatarBorder.BorderThickness = new Thickness(accountOpen ? 1.5 : 0.0);

            if (!string.IsNullOrEmpty(snapshot.AvatarInitial))
            {
                AccountAvatarInitialText.Text = snapshot.AvatarInitial;
                AccountAvatarInitialText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer);
                ThemeBrushHelper.ApplyFontFamily(AccountAvatarInitialText, fontUri);
                AccountAvatarInitialText.Visibility = Visibility.Visible;
                AccountAvatarFallbackIcon.Visibility = Visibility.Collapsed;
            }
            else
            {
                AccountAvatarInitialText.Visibility = Visibility.Collapsed;
                AccountAvatarFallbackIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer);
                AccountAvatarFallbackIcon.Visibility = Visibility.Visible;
            }

            var baseTooltip = string.IsNullOrWhiteSpace(snapshot.Email)
                ? _localeStore.T("account")
                : snapshot.Email;
            var tooltip = snapshot.CloudSyncLinkStatus != CloudSyncLinkStatus.Inactive
                ? $"{baseTooltip} · {_localeStore.T(snapshot.CloudSyncLinkStatusI18nKey)}"
                : baseTooltip;
            ToolTipService.SetToolTip(AccountHeaderButton, tooltip);

            uint? dotArgb = snapshot.CloudSyncAlert is not null
                ? _palette.Scheme.Error
                : snapshot.CloudSyncLinkStatus switch
                {
                    CloudSyncLinkStatus.Connected => _palette.Success.Color,
                    CloudSyncLinkStatus.Reconnecting => _palette.Warning.Color,
                    CloudSyncLinkStatus.FallbackToLan => _palette.Info.Color,
                    _ => null,
                };
            if (dotArgb is uint statusColor)
            {
                AccountStatusDot.Fill = ThemeBrushHelper.BrushFromArgb(statusColor);
                AccountStatusDot.Stroke = ThemeBrushHelper.BrushFromArgb(_palette.Ui.ContentBackground);
                AccountStatusDot.Visibility = Visibility.Visible;
            }
            else
            {
                AccountStatusDot.Visibility = Visibility.Collapsed;
            }
        }
        else
        {
            AccountHeaderButton.IsEnabled = _accountStore.IsAttached;
            AccountAvatarBorder.Visibility = Visibility.Collapsed;
            AccountStatusDot.Visibility = Visibility.Collapsed;
            AccountHeaderIcon.Visibility = Visibility.Visible;
            AccountHeaderIcon.Foreground = _accountStore.IsAttached
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.45);
            ToolTipService.SetToolTip(AccountHeaderButton, _localeStore.T("account_sign_in"));
        }
    }

    private void UpdateNotificationBellVisualState()
    {
        var notificationCenterOpen = _router.CurrentRoute == MainWindowRoute.NotificationCenter;
        NotificationBellButton.IsEnabled = !notificationCenterOpen;
        NotificationBellIcon.Foreground = notificationCenterOpen
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.45)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        NotificationBadgeDot.Fill = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        NotificationBadgeDot.Visibility = (_notificationStore.HasSavedNotifications && !notificationCenterOpen)
            ? Visibility.Visible
            : Visibility.Collapsed;
        ToolTipService.SetToolTip(NotificationBellButton, _localeStore.T("notification_center"));
    }

    private void ApplyVisualsAndRebuild()
    {
        _lastAppliedSettings = _settingsStore.Snapshot;
        ApplyThemeAndChrome();
        RebuildSidebar();
        UpdateTopDecorationBar();
        UpdateErrorBanner();
        RebuildRouteContent();
    }

    private void ApplyThemeAndChrome()
    {
        _palette = ResolveCurrentPalette();
        var fontUri = _settingsStore.Snapshot.Font;

        // Always set an explicit resolved ElementTheme instead of ElementTheme.Default so switching
        // Light -> System immediately adopts Dark when Windows is in Dark mode (even if OS theme
        // changed after startup, when Application.Current.RequestedTheme is stale).
        RootGrid.RequestedTheme = _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light;
        RootGrid.FlowDirection = _localeStore.IsRightToLeft
            ? FlowDirection.RightToLeft
            : FlowDirection.LeftToRight;

        Win32Interop.ApplyWindowsRoundedCorners(_hwnd, _palette.IsDark);

        SidebarColumn.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SidebarBackground);
        ColumnDivider.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant);
        ContentColumn.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.ContentBackground);

        UpdateAccountHeaderVisualState();
        UpdateNotificationBellVisualState();

        PinTopIcon.Icon = _alwaysOnTop ? CrossPasteIcon.PushPinFilled : CrossPasteIcon.PushPin;
        PinTopIcon.Foreground = ThemeBrushHelper.BrushFromArgb(
            _alwaysOnTop ? _palette.Scheme.Primary : _palette.Scheme.OnSurface);
        PinTopButton.Background = _alwaysOnTop
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);
        ToolTipService.SetToolTip(PinTopButton, _localeStore.T("always_on_top"));

        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        ToolTipService.SetToolTip(CloseWindowButton, _localeStore.T("hide_window"));

        ThemeBrushHelper.ApplyFontFamily(HeaderTitleText, fontUri);
        ThemeBrushHelper.ApplyFontFamily(ErrorBannerText, fontUri);
        _toastOverlay.UpdateAppearance(_palette, fontUri);
        _devicesModalOverlay.UpdateAppearance(_palette, fontUri);
        _shortcutsModalOverlay.UpdateAppearance(_palette, fontUri);
        _storageModalOverlay.UpdateAppearance(_palette, fontUri);
        _networkWarningModalOverlay.UpdateAppearance(_palette, fontUri);
        _updateAndNotificationModalOverlay.UpdateAppearance(_palette, fontUri);
        _pluginsModalOverlay.UpdateAppearance(_palette, fontUri);
        _accountModalOverlay.UpdateAppearance(_palette, fontUri);
        _tokenPopupOverlay.UpdateAppearance(_palette, fontUri);
    }

    private void UpdateTopDecorationBar()
    {
        var canBack = _router.CanNavigateBack;
        HeaderBackIcon.Visibility = canBack ? Visibility.Visible : Visibility.Collapsed;
        HeaderBackIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        HeaderTitleText.Text = _localeStore.T(MainWindowRouteMetadata.TitleKey(_router.CurrentRoute));
        HeaderTitleText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        UpdateBackHeaderVisualState();
        UpdateAccountHeaderVisualState();
        UpdateNotificationBellVisualState();
    }

    private void UpdateBackHeaderVisualState()
    {
        var highlight = _isBackHeaderHovered && _router.CanNavigateBack;
        HeaderTitleBorder.Background = highlight
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.16)
            : new SolidColorBrush(Colors.Transparent);
        HeaderTitleStack.Padding = new Thickness(highlight ? 8 : 0, 6, 16, 6);
    }

    private void UpdateErrorBanner()
    {
        var message = _settingsStore.LastErrorMessage;
        if (string.IsNullOrWhiteSpace(message))
        {
            ErrorBannerBorder.Visibility = Visibility.Collapsed;
            return;
        }

        ErrorBannerBorder.Visibility = Visibility.Visible;
        ErrorBannerBorder.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.ErrorContainer);
        ErrorBannerIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
        ErrorBannerText.Text = message;
        ErrorBannerText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
        ErrorBannerCloseIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
    }

    private void RebuildSidebar()
    {
        PrimaryNavStack.Children.Clear();
        SecondaryNavStack.Children.Clear();

        // Top primary group (height 36, icon 18, font 14)
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Devices, CrossPasteIcon.Devices, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.PairingCode, CrossPasteIcon.VpnKey, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Settings, CrossPasteIcon.Settings, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Extension, CrossPasteIcon.Extension, compact: false));

        // Bottom secondary group (conditional network_warning + divider + optional TutorialButton + height 34, icon 16, font 13)
        if (_networkProfileStore.IsLikelyBlocking)
        {
            SecondaryNavStack.Children.Add(BuildSidebarActionRow(
                title: _localeStore.T("network_warning"),
                icon: CrossPasteIcon.Warning,
                selected: false,
                compact: false,
                tintArgb: _palette.Warning.Color,
                onClick: () => _networkProfileStore.ShowWarning()));
        }

        SecondaryNavStack.Children.Add(new Border
        {
            Height = 1,
            Margin = new Thickness(4, 0, 4, 4),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
        });

        if (FirstLaunchHandler.ShouldShowTutorialButton(_firstLaunchCompleted, _settingsStore.Snapshot.ShowTutorial))
        {
            var tutorialRow = new Grid
            {
                Padding = new Thickness(4, 2, 4, 4),
            };
            tutorialRow.Children.Add(new TutorialButtonControl(
                text: _localeStore.T("getting_started"),
                palette: _palette,
                onClick: _onOpenTutorial,
                fontFamilyUri: _settingsStore.Snapshot.Font)
            {
                HorizontalAlignment = HorizontalAlignment.Left,
            });
            SecondaryNavStack.Children.Add(tutorialRow);
        }

        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ImportData, CrossPasteIcon.Download, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ExportData, CrossPasteIcon.Upload, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ShortcutKeys, CrossPasteIcon.Keyboard, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Share, CrossPasteIcon.Share, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.About, CrossPasteIcon.Info, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(
            MainWindowRoute.ChangeLog,
            CrossPasteIcon.AutoAwesome,
            compact: true,
            showBadge: _settingsStore.Snapshot.ShowChangelogBadge));

        SecondaryNavStack.Children.Add(BuildSidebarActionRow(
            title: _localeStore.T("check_for_updates"),
            icon: CrossPasteIcon.Refresh,
            selected: false,
            compact: true,
            tintArgb: null,
            onClick: () => _updateStore.CheckForUpdates(
                _settingsStore.Snapshot,
                _localeStore,
                _notificationStore,
                userInitiated: true)));

        SecondaryNavStack.Children.Add(BuildSidebarActionRow(
            title: _localeStore.T("quit"),
            icon: CrossPasteIcon.ExitToApp,
            selected: false,
            compact: true,
            tintArgb: _palette.Scheme.Error,
            onClick: _onQuitApplication));
    }

    private UIElement BuildSidebarRouteRow(
        MainWindowRoute route,
        CrossPasteIcon icon,
        bool compact,
        bool showBadge = false)
    {
        var selected = _router.SidebarRoot == route;
        return BuildSidebarActionRow(
            title: _localeStore.T(MainWindowRouteMetadata.TitleKey(route)),
            icon: icon,
            selected: selected,
            compact: compact,
            tintArgb: null,
            onClick: () =>
            {
                _allowLocalPairingAcceptance = true;
                _router.NavigateAndClearStack(route);
                SyncPairingLifecycle();
            },
            showBadge: showBadge);
    }

    private Button BuildSidebarActionRow(
        string title,
        CrossPasteIcon icon,
        bool selected,
        bool compact,
        uint? tintArgb,
        Action onClick,
        bool showBadge = false)
    {
        var rowHeight = compact ? 34.0 : 36.0;
        var iconSize = compact ? 16.0 : 18.0;
        var fontSize = compact ? 13.0 : 14.0;
        var fgArgb = tintArgb ?? (selected ? _palette.Scheme.OnPrimaryContainer : _palette.Scheme.OnSurfaceVariant);

        var rowGrid = new Grid
        {
            ColumnSpacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var row = new Grid
        {
            ColumnSpacing = 10,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = iconSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(iconView, 0);
        row.Children.Add(iconView);

        var titleText = new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font),
            FontSize = fontSize,
            FontWeight = selected ? FontWeights.Medium : FontWeights.Normal,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(titleText, 1);
        row.Children.Add(titleText);
        Grid.SetColumn(row, 0);
        rowGrid.Children.Add(row);

        if (showBadge)
        {
            var badgeDot = new Ellipse
            {
                Width = 6,
                Height = 6,
                Fill = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(badgeDot, 1);
            rowGrid.Children.Add(badgeDot);
        }

        var baseBg = selected
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);

        var hoverBg = selected
            ? baseBg
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.06);

        var btn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Height = rowHeight,
            MinHeight = rowHeight,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = baseBg,
            Content = rowGrid,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        btn.Resources["ButtonBackgroundPressed"] = hoverBg;
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private void RebuildRouteContent()
    {
        if (!_isVisible)
        {
            return;
        }
        var currentRoute = _router.CurrentRoute;
        if (currentRoute == MainWindowRoute.Account && !_accountStore.Snapshot.SignedIn)
        {
            LeaveAccountRouteIfSignedOut();
            return;
        }
        var currentParameter = _router.CurrentParameter;
        var isSameRoute = _lastRenderedRoute == currentRoute
            && string.Equals(_lastRenderedParameter, currentParameter, StringComparison.Ordinal);

        // Reuse stateful views in-place on theme/locale/settings updates so timers & progress survive cleanly.
        if (currentRoute == MainWindowRoute.PairingCode
            && isSameRoute
            && _activePairingCodeView is not null
            && ReferenceEquals(RouteContentHost.Content, _activePairingCodeView))
        {
            _activePairingCodeView.UpdateVisuals(_palette);
            _activePairingCodeView.UpdateFromDevicesSnapshot(_devicesStore.Snapshot);
            return;
        }

        if (currentRoute == MainWindowRoute.StorageSettings
            && isSameRoute
            && _activeStorageSettingsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeStorageSettingsView))
        {
            _activeStorageSettingsView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.ExportData
            && isSameRoute
            && _activeExportRouteView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeExportRouteView))
        {
            _activeExportRouteView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.ImportData
            && isSameRoute
            && _activeImportRouteView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeImportRouteView))
        {
            _activeImportRouteView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.NotificationCenter
            && isSameRoute
            && _activeNotificationCenterView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeNotificationCenterView))
        {
            _activeNotificationCenterView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.ChangeLog
            && isSameRoute
            && _activeChangeLogView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeChangeLogView))
        {
            _activeChangeLogView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.Extension
            && isSameRoute
            && _activeExtensionHubView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeExtensionHubView))
        {
            _activeExtensionHubView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.McpSettings
            && isSameRoute
            && _activeMcpSettingsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeMcpSettingsView))
        {
            _activeMcpSettingsView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.OcrSettings
            && isSameRoute
            && _activeOcrSettingsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeOcrSettingsView))
        {
            _activeOcrSettingsView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.CliTool
            && isSameRoute
            && _activeCliToolView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeCliToolView))
        {
            _activeCliToolView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.Plugins
            && isSameRoute
            && _activePluginsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activePluginsView))
        {
            _activePluginsView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.Account
            && isSameRoute
            && _activeAccountView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeAccountView))
        {
            _activeAccountView.UpdateVisuals(_palette);
            return;
        }

        double? savedScrollOffset = null;
        string? savedFocusTag = null;
        string? savedPatternDraft = null;
        int? savedPatternSelectionStart = null;
        int? savedPatternSelectionLength = null;
        if (isSameRoute)
        {
            if (FindPrimaryScrollViewer(RouteContentHost.Content) is ScrollViewer existingScroll
                && existingScroll.VerticalOffset > 0)
            {
                savedScrollOffset = existingScroll.VerticalOffset;
            }

            if (RootGrid.XamlRoot is not null
                && FocusManager.GetFocusedElement(RootGrid.XamlRoot) is FrameworkElement focused
                && focused.Tag is string tag)
            {
                savedFocusTag = tag;
            }

            if (RouteContentHost.Content is DependencyObject existingRoot
                && FindControlByTag(existingRoot, SettingsPagesBuilder.SourceExclusionPatternInputTag) is TextBox existingPatternBox
                && !string.IsNullOrEmpty(existingPatternBox.Text))
            {
                savedPatternDraft = existingPatternBox.Text;
                savedPatternSelectionStart = existingPatternBox.SelectionStart;
                savedPatternSelectionLength = existingPatternBox.SelectionLength;
            }
        }

        if (savedPatternDraft is null && _hiddenSourceExclusionPatternDraft is not null)
        {
            if (_hiddenSourceExclusionPatternRoute == currentRoute)
            {
                savedPatternDraft = _hiddenSourceExclusionPatternDraft;
            }
            _hiddenSourceExclusionPatternRoute = null;
            _hiddenSourceExclusionPatternDraft = null;
        }

        RunActiveRouteCleanups();

        UIElement nextContent;
        if (currentRoute == MainWindowRoute.PairingCode)
        {
            var pairingView = new PairingCodePageView(_localeStore, _settingsStore, _devicesStore, _palette);
            _activePairingCodeView = pairingView;
            _activeRouteCleanups.Add(() =>
            {
                pairingView.Detach();
                if (ReferenceEquals(_activePairingCodeView, pairingView))
                {
                    _activePairingCodeView = null;
                }
            });
            nextContent = pairingView;
        }
        else if (currentRoute == MainWindowRoute.StorageSettings)
        {
            var storageView = new StorageSettingsPageView(
                _localeStore,
                _settingsStore,
                _storageStore,
                _notificationStore,
                _hwnd,
                _palette);
            _activeStorageSettingsView = storageView;
            _activeRouteCleanups.Add(() =>
            {
                storageView.Detach();
                if (ReferenceEquals(_activeStorageSettingsView, storageView))
                {
                    _activeStorageSettingsView = null;
                }
            });
            nextContent = storageView;
        }
        else if (currentRoute == MainWindowRoute.ExportData)
        {
            var exportView = new ExportRoutePageView(
                _localeStore,
                _settingsStore,
                _storageStore,
                _notificationStore,
                _hwnd,
                _palette);
            _activeExportRouteView = exportView;
            _activeRouteCleanups.Add(() =>
            {
                exportView.Detach();
                if (ReferenceEquals(_activeExportRouteView, exportView))
                {
                    _activeExportRouteView = null;
                }
            });
            nextContent = exportView;
        }
        else if (currentRoute == MainWindowRoute.ImportData)
        {
            var importView = new ImportRoutePageView(
                _localeStore,
                _settingsStore,
                _storageStore,
                _notificationStore,
                _hwnd,
                _palette);
            _activeImportRouteView = importView;
            _activeRouteCleanups.Add(() =>
            {
                importView.Detach();
                if (ReferenceEquals(_activeImportRouteView, importView))
                {
                    _activeImportRouteView = null;
                }
            });
            nextContent = importView;
        }
        else if (currentRoute == MainWindowRoute.NotificationCenter)
        {
            var notificationCenterView = new NotificationCenterPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                () => _updateAndNotificationModalOverlay.ShowClearNotificationsConfirm(),
                _palette);
            _activeNotificationCenterView = notificationCenterView;
            _activeRouteCleanups.Add(() =>
            {
                notificationCenterView.Detach();
                if (ReferenceEquals(_activeNotificationCenterView, notificationCenterView))
                {
                    _activeNotificationCenterView = null;
                }
            });
            nextContent = notificationCenterView;
        }
        else if (currentRoute == MainWindowRoute.ChangeLog)
        {
            var changeLogView = new ChangeLogPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _updateStore,
                _palette);
            _activeChangeLogView = changeLogView;
            _activeRouteCleanups.Add(() =>
            {
                changeLogView.Detach();
                if (ReferenceEquals(_activeChangeLogView, changeLogView))
                {
                    _activeChangeLogView = null;
                }
            });
            nextContent = changeLogView;
        }
        else if (currentRoute == MainWindowRoute.Extension)
        {
            var extensionHubView = new ExtensionHubPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _router,
                _palette);
            _activeExtensionHubView = extensionHubView;
            _activeRouteCleanups.Add(() =>
            {
                extensionHubView.Detach();
                if (ReferenceEquals(_activeExtensionHubView, extensionHubView))
                {
                    _activeExtensionHubView = null;
                }
            });
            nextContent = extensionHubView;
        }
        else if (currentRoute == MainWindowRoute.McpSettings)
        {
            var mcpView = new McpSettingsPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _palette);
            _activeMcpSettingsView = mcpView;
            _activeRouteCleanups.Add(() =>
            {
                mcpView.Detach();
                if (ReferenceEquals(_activeMcpSettingsView, mcpView))
                {
                    _activeMcpSettingsView = null;
                }
            });
            nextContent = mcpView;
        }
        else if (currentRoute == MainWindowRoute.OcrSettings)
        {
            var ocrView = new OcrSettingsPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _palette);
            _activeOcrSettingsView = ocrView;
            _activeRouteCleanups.Add(() =>
            {
                ocrView.Detach();
                if (ReferenceEquals(_activeOcrSettingsView, ocrView))
                {
                    _activeOcrSettingsView = null;
                }
            });
            nextContent = ocrView;
        }
        else if (currentRoute == MainWindowRoute.CliTool)
        {
            var cliToolView = new CliToolPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _palette);
            _activeCliToolView = cliToolView;
            _activeRouteCleanups.Add(() =>
            {
                cliToolView.Detach();
                if (ReferenceEquals(_activeCliToolView, cliToolView))
                {
                    _activeCliToolView = null;
                }
            });
            nextContent = cliToolView;
        }
        else if (currentRoute == MainWindowRoute.Plugins)
        {
            var pluginsView = new PluginsPageView(
                _localeStore,
                _settingsStore,
                _pluginsStore,
                _pluginsModalOverlay.ShowEnableConsent,
                _palette);
            _activePluginsView = pluginsView;
            _activeRouteCleanups.Add(() =>
            {
                pluginsView.Detach();
                if (ReferenceEquals(_activePluginsView, pluginsView))
                {
                    _activePluginsView = null;
                }
            });
            nextContent = pluginsView;
        }
        else if (currentRoute == MainWindowRoute.Account)
        {
            var accountView = new AccountPageView(
                _localeStore,
                _settingsStore,
                _accountStore,
                _router,
                _accountModalOverlay.ShowRemoveDeviceConfirm,
                _accountModalOverlay.ShowDeleteAccountConfirm,
                _palette);
            _activeAccountView = accountView;
            _activeRouteCleanups.Add(() =>
            {
                accountView.Detach();
                if (ReferenceEquals(_activeAccountView, accountView))
                {
                    _activeAccountView = null;
                }
            });
            nextContent = accountView;
        }
        else
        {
            var ctx = new SettingsPageContext(
                UiDispatcher: new DispatcherQueueUiDispatcher(DispatcherQueue),
                LocaleStore: _localeStore,
                SettingsStore: _settingsStore,
                DevicesStore: _devicesStore,
                ShortcutsStore: _shortcutsStore,
                StorageStore: _storageStore,
                NotificationStore: _notificationStore,
                Router: _router,
                Palette: _palette,
                OwnerHwnd: _hwnd,
                GetXamlRoot: () => RootGrid.XamlRoot,
                OnPreviewSearchWindowHeight: _onPreviewSearchWindowHeight,
                OnEndSearchWindowHeightPreview: _onEndSearchWindowHeightPreview,
                OnRebuildCurrentPage: RebuildRouteContent,
                RegisterCleanup: cleanup => _activeRouteCleanups.Add(cleanup),
                InitialSourceExclusionPatternDraft: savedPatternDraft,
                ShowAutoDownloadUpdateSetting: _updateStore.SupportsAutoDownloadSetting);

            nextContent = SettingsPagesBuilder.BuildRouteContent(currentRoute, ctx);
        }

        _lastRenderedRoute = currentRoute;
        _lastRenderedParameter = currentParameter;
        RouteContentHost.Content = nextContent;
        RouteContentHost.IsHitTestVisible = _settingsStore.IsAttached || _settingsStore.AllowOfflineMutations;
        RouteContentHost.Opacity = (_settingsStore.IsAttached || _settingsStore.AllowOfflineMutations) ? 1.0 : 0.6;

        // Mark changelog as seen only after the page is mounted and registered in _activeChangeLogView
        // so the synchronous SettingsChanged notification updates this instance in-place instead of
        // re-entrantly constructing a second ChangeLogPageView.
        if (nextContent is ChangeLogPageView mountedChangeLog)
        {
            mountedChangeLog.MarkChangelogSeenIfNeeded();
        }

        if (isSameRoute && (savedScrollOffset.HasValue || savedFocusTag is not null) && nextContent is FrameworkElement fe)
        {
            var restoreOffset = savedScrollOffset;
            var restoreTag = savedFocusTag;
            var restoreSelectionStart = savedPatternSelectionStart;
            var restoreSelectionLength = savedPatternSelectionLength;
            RoutedEventHandler? onLoaded = null;
            onLoaded = (_, _) =>
            {
                fe.Loaded -= onLoaded;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (!ReferenceEquals(RouteContentHost.Content, nextContent))
                    {
                        return;
                    }

                    if (restoreTag is not null
                        && FindControlByTag(nextContent, restoreTag) is Control targetControl
                        && targetControl.IsEnabled)
                    {
                        _ = targetControl.Focus(FocusState.Programmatic);
                        if (targetControl is TextBox restoredBox
                            && string.Equals(restoreTag, SettingsPagesBuilder.SourceExclusionPatternInputTag, StringComparison.Ordinal)
                            && restoreSelectionStart is int selStart
                            && restoreSelectionLength is int selLen)
                        {
                            var maxLen = restoredBox.Text.Length;
                            var clampedStart = Math.Clamp(selStart, 0, maxLen);
                            restoredBox.SelectionStart = clampedStart;
                            restoredBox.SelectionLength = Math.Clamp(selLen, 0, maxLen - clampedStart);
                        }
                    }

                    if (restoreOffset is double offset
                        && FindPrimaryScrollViewer(nextContent) is ScrollViewer nextScroll)
                    {
                        nextScroll.UpdateLayout();
                        nextScroll.ChangeView(null, offset, null, disableAnimation: true);
                    }
                });
            };
            fe.Loaded += onLoaded;
        }
    }

    private static ScrollViewer? FindPrimaryScrollViewer(object? content)
    {
        if (content is ScrollViewer scroll)
        {
            return scroll;
        }

        if (content is Panel panel && panel.Children.Count > 0 && panel.Children[0] is ScrollViewer childScroll)
        {
            return childScroll;
        }

        return null;
    }

    private static Control? FindControlByTag(DependencyObject root, string targetTag)
    {
        if (root is Control ctrl && ctrl.Tag is string tag && string.Equals(tag, targetTag, StringComparison.Ordinal))
        {
            return ctrl;
        }

        var count = VisualTreeHelper.GetChildrenCount(root);
        for (var i = 0; i < count; i++)
        {
            var found = FindControlByTag(VisualTreeHelper.GetChild(root, i), targetTag);
            if (found is not null)
            {
                return found;
            }
        }

        return null;
    }

    private void RunActiveRouteCleanups()
    {
        if (_activeRouteCleanups.Count == 0)
        {
            return;
        }

        var list = _activeRouteCleanups.ToArray();
        _activeRouteCleanups.Clear();
        foreach (var cleanup in list)
        {
            try
            {
                cleanup();
            }
            catch
            {
                // Ignore cleanup errors during navigation/teardown.
            }
        }
    }

    // =========================================================================
    // Window Chrome Event Handlers
    // =========================================================================

    private void DragStrip_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (!e.GetCurrentPoint(null).Properties.IsLeftButtonPressed)
        {
            return;
        }

        // Ignore clicks that originated inside interactive header buttons.
        if (e.OriginalSource is DependencyObject src
            && (IsDescendantOf(src, HeaderTitleBorder) && _router.CanNavigateBack
                || IsDescendantOf(src, AccountHeaderButton)
                || IsDescendantOf(src, NotificationBellButton)
                || IsDescendantOf(src, PinTopButton)
                || IsDescendantOf(src, CloseWindowButton)))
        {
            return;
        }

        e.Handled = true;
        Win32Interop.BeginWindowDrag(_hwnd);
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

    private void HeaderTitleBorder_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _isBackHeaderHovered = true;
        UpdateBackHeaderVisualState();
    }

    private void HeaderTitleBorder_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        _isBackHeaderHovered = false;
        UpdateBackHeaderVisualState();
    }

    private void HeaderTitleBorder_Tapped(object sender, TappedRoutedEventArgs e)
    {
        if (_router.CanNavigateBack)
        {
            e.Handled = true;
            _router.NavigateBack();
        }
    }

    private void AccountHeaderButton_Click(object sender, RoutedEventArgs e)
    {
        if (_accountStore.Snapshot.SignedIn)
        {
            if (_router.CurrentRoute == MainWindowRoute.Account)
            {
                return;
            }
            _allowLocalPairingAcceptance = true;
            _router.Navigate(MainWindowRoute.Account);
            SyncPairingLifecycle();
        }
        else
        {
            _accountStore.OpenSignInModal();
        }
    }

    private void NotificationBellButton_Click(object sender, RoutedEventArgs e)
    {
        if (_router.CurrentRoute == MainWindowRoute.NotificationCenter)
        {
            return;
        }

        _allowLocalPairingAcceptance = true;
        _router.Navigate(MainWindowRoute.NotificationCenter);
        SyncPairingLifecycle();
    }

    private void PinTopButton_Click(object sender, RoutedEventArgs e)
    {
        _alwaysOnTop = !_alwaysOnTop;
        ApplyAlwaysOnTop();
        ApplyThemeAndChrome();
    }

    private void CloseWindowButton_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        CloseWindowButton.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error);
        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnError);
    }

    private void CloseWindowButton_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        CloseWindowButton.Background = new SolidColorBrush(Colors.Transparent);
        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
    }

    private void CloseWindowButton_Tapped(object sender, TappedRoutedEventArgs e)
    {
        e.Handled = true;
        HideWindow();
    }

    private void ErrorBannerDismissButton_Click(object sender, RoutedEventArgs e)
    {
        _settingsStore.LastErrorMessage = null;
    }

    private void SidebarScrollViewer_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (e.NewSize.Height > 0)
        {
            SidebarInnerGrid.MinHeight = e.NewSize.Height;
        }
    }
}
