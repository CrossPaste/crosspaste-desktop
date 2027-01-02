using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Native WinUI 3 Account management page (<see cref="MainWindowRoute.Account"/>),
/// strictly isomorphic with macOS <c>AccountView.swift</c> and Linux <c>account.rs</c>.
/// </summary>
internal sealed partial class AccountPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly AccountStore _accountStore;
    private readonly MainWindowRouter _router;
    private readonly Action<AccountDeviceViewModel> _onRequestConfirmRemoveDevice;
    private readonly Action _onRequestConfirmDeleteAccount;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private bool _detached;

    public AccountPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        AccountStore accountStore,
        MainWindowRouter router,
        Action<AccountDeviceViewModel> onRequestConfirmRemoveDevice,
        Action onRequestConfirmDeleteAccount,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _accountStore = accountStore;
        _router = router;
        _onRequestConfirmRemoveDevice = onRequestConfirmRemoveDevice;
        _onRequestConfirmDeleteAccount = onRequestConfirmDeleteAccount;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _accountStore.StateChanged += OnAccountStateChanged;
        _settingsStore.SettingsChanged += OnSettingsChanged;

        if (_accountStore.Snapshot.SignedIn)
        {
            RebuildLayout();
            _accountStore.OnAccountPageAppear();
        }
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
        _accountStore.StateChanged -= OnAccountStateChanged;
        _settingsStore.SettingsChanged -= OnSettingsChanged;
        _accountStore.OnAccountPageDisappear();
    }

    private void OnSettingsChanged(SettingsSnapshot _)
    {
        if (_detached || !_accountStore.Snapshot.SignedIn)
        {
            return;
        }
        RebuildLayout();
    }

    private void OnAccountStateChanged()
    {
        if (_detached)
        {
            return;
        }
        if (!_accountStore.Snapshot.SignedIn)
        {
            LeaveAccountPageIfSignedOut();
            return;
        }
        RebuildLayout();
    }

    private void LeaveAccountPageIfSignedOut()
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

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var snapshot = _accountStore.Snapshot;

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 6,
            Padding = new Thickness(16, 0, 16, 16),
        };

        // 0. Non-intrusive inline cloud sync alert (413 quota exceeded / 402 subscription required)
        if (snapshot.CloudSyncAlert is { } alert)
        {
            root.Children.Add(BuildCloudSyncAlertBanner(snapshot, alert, fontFamily));
        }

        // 1. Sign-in methods
        root.Children.Add(BuildSectionHeader(_localeStore.T("account_sign_in_methods"), fontFamily, topMargin: 8));

        var identitiesPanel = new StackPanel { Orientation = Orientation.Vertical };
        for (var i = 0; i < snapshot.Identities.Length; i++)
        {
            if (i > 0)
            {
                identitiesPanel.Children.Add(BuildRowDivider());
            }
            identitiesPanel.Children.Add(BuildIdentityRow(snapshot.Identities[i], fontFamily));
        }
        root.Children.Add(BuildSectionCard(identitiesPanel));

        // 2. Cloud plan, real-time sync link & storage dashboard
        root.Children.Add(BuildSectionHeader(_localeStore.T("account_cloud_plan"), fontFamily, topMargin: 16));
        root.Children.Add(BuildSectionCard(BuildCloudPlanContent(snapshot, fontFamily)));

        // 2b. Cloud sync settings
        root.Children.Add(BuildSectionHeader(_localeStore.T("cloud_sync_settings"), fontFamily, topMargin: 16));
        root.Children.Add(BuildSectionCard(BuildCloudSyncSettingsContent(snapshot, _settingsStore.Snapshot, fontFamily)));
        if (!snapshot.HasCloudEntitlement)
        {
            root.Children.Add(new TextBlock
            {
                Text = _localeStore.T("cloud_sync_requires_subscription"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(6, 4, 6, 0),
            });
        }

        // 3. Active devices
        var devicesHeaderTitle = snapshot.Devices.Length == 0
            ? _localeStore.T("devices")
            : $"{_localeStore.T("devices")} ({snapshot.Devices.Length}/{snapshot.MaxDevices})";
        root.Children.Add(BuildSectionHeader(devicesHeaderTitle, fontFamily, topMargin: 16));

        if (snapshot.Refreshing && snapshot.Devices.Length == 0)
        {
            var loadingRow = new Grid { Padding = new Thickness(16) };
            loadingRow.Children.Add(new ProgressRing
            {
                Width = 20,
                Height = 20,
                IsActive = true,
                HorizontalAlignment = HorizontalAlignment.Center,
            });
            root.Children.Add(BuildSectionCard(loadingRow));
        }
        else if (snapshot.Devices.Length > 0)
        {
            var devicesPanel = new StackPanel { Orientation = Orientation.Vertical };
            for (var i = 0; i < snapshot.Devices.Length; i++)
            {
                if (i > 0)
                {
                    devicesPanel.Children.Add(BuildRowDivider());
                }
                devicesPanel.Children.Add(BuildDeviceRow(snapshot.Devices[i], snapshot.Refreshing, fontFamily));
            }
            root.Children.Add(BuildSectionCard(devicesPanel));
        }

        var hintsPanel = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 4,
            Margin = new Thickness(6, 4, 6, 0),
        };
        hintsPanel.Children.Add(new TextBlock
        {
            Text = _localeStore.T("account_devices_limit_hint"),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        if (snapshot.Devices.Length > 0 && !snapshot.CanManageDevices)
        {
            hintsPanel.Children.Add(new TextBlock
            {
                Text = _localeStore.T("account_device_manage_owner_only"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
            });
        }
        if (!string.IsNullOrWhiteSpace(_accountStore.RemoveDeviceError))
        {
            hintsPanel.Children.Add(new TextBlock
            {
                Text = _accountStore.RemoveDeviceError,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                TextWrapping = TextWrapping.Wrap,
            });
        }
        root.Children.Add(hintsPanel);

        // 4. Refresh failure retry banner
        if (snapshot.RefreshFailed)
        {
            var retryGrid = new Grid
            {
                Padding = new Thickness(16, 12, 16, 12),
                ColumnSpacing = 10,
            };
            retryGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            retryGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var retryMsg = new TextBlock
            {
                Text = _localeStore.T("account_network_error"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(retryMsg, 0);
            retryGrid.Children.Add(retryMsg);

            var retryDisabled = snapshot.Refreshing
                || _accountStore.DeletingAccount
                || _accountStore.RemovingDeviceId is not null;
            var retryBtn = new Button
            {
                IsEnabled = !retryDisabled,
                Padding = new Thickness(8, 4, 8, 4),
                MinHeight = 28,
                CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(0),
                Background = new SolidColorBrush(Colors.Transparent),
                Content = new TextBlock
                {
                    Text = _localeStore.T("retry"),
                    FontFamily = fontFamily,
                    FontSize = 13,
                    FontWeight = FontWeights.Medium,
                    Foreground = retryDisabled
                        ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.45)
                        : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                },
            };
            retryBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08);
            retryBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.14);
            retryBtn.Click += (_, _) => _accountStore.RefreshAccountPage();
            Grid.SetColumn(retryBtn, 1);
            retryGrid.Children.Add(retryBtn);

            var retryCard = BuildSectionCard(retryGrid);
            retryCard.Margin = new Thickness(0, 8, 0, 0);
            root.Children.Add(retryCard);
        }

        // 5. Sign out & Delete account actions
        var actionsPanel = new StackPanel { Orientation = Orientation.Vertical };
        actionsPanel.Children.Add(BuildActionRow(
            icon: CrossPasteIcon.Logout,
            title: _localeStore.T("account_sign_out"),
            tintArgb: _palette.Scheme.OnSurface,
            isEnabled: !_accountStore.DeletingAccount,
            isLoading: false,
            fontFamily: fontFamily,
            onClick: () => _accountStore.SignOut()));

        if (snapshot.CanDeleteAccount)
        {
            actionsPanel.Children.Add(BuildRowDivider());
            actionsPanel.Children.Add(BuildActionRow(
                icon: CrossPasteIcon.Delete,
                title: _localeStore.T("account_delete"),
                tintArgb: _palette.Scheme.Error,
                isEnabled: !_accountStore.DeletingAccount,
                isLoading: _accountStore.DeletingAccount,
                fontFamily: fontFamily,
                onClick: () =>
                {
                    _accountStore.DeleteAccountError = null;
                    _onRequestConfirmDeleteAccount();
                }));
        }

        var actionsCard = BuildSectionCard(actionsPanel);
        actionsCard.Margin = new Thickness(0, 14, 0, 0);
        root.Children.Add(actionsCard);

        if (!string.IsNullOrWhiteSpace(_accountStore.DeleteAccountError))
        {
            root.Children.Add(new TextBlock
            {
                Text = _accountStore.DeleteAccountError,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(6, 4, 6, 0),
            });
        }

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private TextBlock BuildSectionHeader(string title, FontFamily fontFamily, double topMargin) =>
        new()
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionTitleColor),
            Margin = new Thickness(6, topMargin, 6, 4),
        };

    private Border BuildSectionCard(UIElement child) =>
        new()
        {
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = child,
        };

    private Border BuildRowDivider() =>
        new()
        {
            Height = 1,
            Margin = new Thickness(16, 0, 16, 0),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.55),
        };

    private Grid BuildIdentityRow(AccountIdentityViewModel identity, FontFamily fontFamily)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 12, 16, 12),
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Indigo.BgColor),
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Mail,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Indigo.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = LocalizedProviderName(identity.Provider),
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
        });
        if (!string.IsNullOrEmpty(identity.Email))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = identity.Email,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                IsTextSelectionEnabled = true,
                TextWrapping = TextWrapping.Wrap,
            });
        }
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);
        return grid;
    }

    private Border BuildCloudSyncAlertBanner(
        AccountSnapshot snapshot,
        CloudSyncAlertViewModel alert,
        FontFamily fontFamily)
    {
        var (bgArgb, fgArgb) = alert.Kind == CloudSyncAlertKind.QuotaExceeded
            ? (_palette.Scheme.ErrorContainer, _palette.Scheme.OnErrorContainer)
            : (_palette.Warning.Container, _palette.Warning.OnContainer);
        var fgBrush = ThemeBrushHelper.BrushFromArgb(fgArgb);

        var grid = new Grid
        {
            ColumnSpacing = 10,
            Padding = new Thickness(14, 12, 10, 12),
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var icon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.WarningFilled,
            IconSize = 18,
            Foreground = fgBrush,
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 2, 0, 0),
        };
        Grid.SetColumn(icon, 0);
        grid.Children.Add(icon);

        var textStack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 4 };
        textStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(alert.I18nKey),
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = fgBrush,
            TextWrapping = TextWrapping.Wrap,
        });
        if (!string.IsNullOrWhiteSpace(alert.DetailMessage))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = alert.DetailMessage,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb, 0.80),
                TextWrapping = TextWrapping.Wrap,
            });
        }
        if (!string.IsNullOrEmpty(snapshot.SubscriptionActionI18nKey)
            && _accountStore.SubscriptionUrl() is { Length: > 0 } alertSubscriptionUrl)
        {
            var actionBtn = new Button
            {
                Padding = new Thickness(10, 4, 10, 4),
                MinHeight = 26,
                Margin = new Thickness(0, 4, 0, 0),
                CornerRadius = new CornerRadius(13),
                BorderThickness = new Thickness(0),
                Background = ThemeBrushHelper.BrushFromArgb(fgArgb, 0.14),
                Content = new TextBlock
                {
                    Text = _localeStore.T(snapshot.SubscriptionActionI18nKey),
                    FontFamily = fontFamily,
                    FontSize = 12,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = fgBrush,
                },
            };
            actionBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(fgArgb, 0.22);
            actionBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(fgArgb, 0.28);
            actionBtn.Click += (_, _) => Win32Interop.OpenShellTarget(alertSubscriptionUrl);
            textStack.Children.Add(actionBtn);
        }
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var dismissBtn = new Button
        {
            Width = 26,
            Height = 26,
            MinWidth = 26,
            MinHeight = 26,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(13),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            VerticalAlignment = VerticalAlignment.Top,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb, 0.72),
            },
        };
        dismissBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(fgArgb, 0.12);
        dismissBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(fgArgb, 0.18);
        ToolTipService.SetToolTip(dismissBtn, _localeStore.T("close"));
        dismissBtn.Click += (_, _) => _accountStore.DismissCloudSyncAlert();
        Grid.SetColumn(dismissBtn, 2);
        grid.Children.Add(dismissBtn);

        return new Border
        {
            Margin = new Thickness(0, 6, 0, 0),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(bgArgb),
            Child = grid,
        };
    }

    private StackPanel BuildCloudPlanContent(AccountSnapshot snapshot, FontFamily fontFamily)
    {
        var outer = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 10,
            Padding = new Thickness(16, 12, 16, 12),
        };

        // Plan header + CTA button
        var topRow = new Grid { ColumnSpacing = 12 };
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        topRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Blue.BgColor),
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Cloud,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Blue.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        topRow.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(snapshot.PlanI18nKey),
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
        });
        var subtitle = BuildCloudPlanSubtitle(snapshot);
        if (!string.IsNullOrEmpty(subtitle))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = subtitle,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
            });
        }
        Grid.SetColumn(textStack, 1);
        topRow.Children.Add(textStack);

        if (!string.IsNullOrEmpty(snapshot.SubscriptionActionI18nKey)
            && _accountStore.SubscriptionUrl() is { Length: > 0 } planSubscriptionUrl)
        {
            var isPrimary = !snapshot.HasCloudEntitlement;
            var btnBg = isPrimary ? _palette.Scheme.Primary : _palette.Scheme.SecondaryContainer;
            var btnFg = isPrimary ? _palette.Scheme.OnPrimary : _palette.Scheme.OnSecondaryContainer;
            var ctaBtn = new Button
            {
                Padding = new Thickness(12, 5, 12, 5),
                MinHeight = 30,
                CornerRadius = new CornerRadius(15),
                BorderThickness = new Thickness(0),
                VerticalAlignment = VerticalAlignment.Center,
                Background = ThemeBrushHelper.BrushFromArgb(btnBg),
                Content = new TextBlock
                {
                    Text = _localeStore.T(snapshot.SubscriptionActionI18nKey),
                    FontFamily = fontFamily,
                    FontSize = 12,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(btnFg),
                },
            };
            ctaBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(btnBg, 0.88);
            ctaBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(btnBg, 0.80);
            ctaBtn.Click += (_, _) => Win32Interop.OpenShellTarget(planSubscriptionUrl);
            Grid.SetColumn(ctaBtn, 2);
            topRow.Children.Add(ctaBtn);
        }

        outer.Children.Add(topRow);

        // Real-time Sync Link status row
        outer.Children.Add(new Border
        {
            Height = 1,
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.45),
        });

        var linkRow = new Grid { ColumnSpacing = 8 };
        linkRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        linkRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var linkLabel = new TextBlock
        {
            Text = _localeStore.T("cloud_sync_link_status"),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(linkLabel, 0);
        linkRow.Children.Add(linkLabel);

        var (pillBg, pillFg, dotColor) = snapshot.CloudSyncLinkStatus switch
        {
            CloudSyncLinkStatus.Connected => (_palette.Success.Container, _palette.Success.OnContainer, _palette.Success.Color),
            CloudSyncLinkStatus.Reconnecting => (_palette.Warning.Container, _palette.Warning.OnContainer, _palette.Warning.Color),
            CloudSyncLinkStatus.FallbackToLan => (_palette.Info.Container, _palette.Info.OnContainer, _palette.Info.Color),
            _ => (_palette.Scheme.SurfaceContainerHigh, _palette.Scheme.OnSurfaceVariant, _palette.Scheme.OnSurfaceVariant),
        };
        var pillStack = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        pillStack.Children.Add(new Ellipse
        {
            Width = 7,
            Height = 7,
            Fill = ThemeBrushHelper.BrushFromArgb(dotColor),
            VerticalAlignment = VerticalAlignment.Center,
        });
        pillStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(snapshot.CloudSyncLinkStatusI18nKey),
            FontFamily = fontFamily,
            FontSize = 11,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(pillFg),
            VerticalAlignment = VerticalAlignment.Center,
        });
        var linkPill = new Border
        {
            Padding = new Thickness(10, 3, 10, 3),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(pillBg),
            Child = pillStack,
        };
        Grid.SetColumn(linkPill, 1);
        linkRow.Children.Add(linkPill);
        outer.Children.Add(linkRow);

        // Cloud storage usage dashboard & history retention
        if (snapshot.QuotaStorageBytes > 0)
        {
            outer.Children.Add(new Border
            {
                Height = 1,
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.45),
            });

            var storageHeader = new Grid { ColumnSpacing = 8 };
            storageHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            storageHeader.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var storageTitle = new TextBlock
            {
                Text = _localeStore.T("account_cloud_storage"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(storageTitle, 0);
            storageHeader.Children.Add(storageTitle);

            if (!string.IsNullOrEmpty(snapshot.StorageUsageLabel))
            {
                var usageText = new TextBlock
                {
                    Text = snapshot.StorageUsageLabel,
                    FontFamily = fontFamily,
                    FontSize = 12,
                    FontWeight = FontWeights.Medium,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                    VerticalAlignment = VerticalAlignment.Center,
                };
                Grid.SetColumn(usageText, 1);
                storageHeader.Children.Add(usageText);
            }
            outer.Children.Add(storageHeader);

            var ratio = Math.Clamp(snapshot.StorageUsageRatio, 0.0, 1.0);
            var barColor = ratio >= 0.95
                ? _palette.Scheme.Error
                : ratio >= 0.80
                    ? _palette.Warning.Color
                    : _palette.Scheme.Primary;
            var bar = new ProgressBar
            {
                Minimum = 0.0,
                Maximum = 1.0,
                Value = ratio,
                Height = 6,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Foreground = ThemeBrushHelper.BrushFromArgb(barColor),
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.45),
            };
            outer.Children.Add(bar);

            if (snapshot.QuotaRetentionDays > 0)
            {
                outer.Children.Add(new TextBlock
                {
                    Text = _localeStore.T(
                        "account_cloud_retention_days",
                        ("days", snapshot.QuotaRetentionDays.ToString(System.Globalization.CultureInfo.InvariantCulture))),
                    FontFamily = fontFamily,
                    FontSize = 11,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                });
            }
        }

        return outer;
    }

    private string BuildCloudPlanSubtitle(AccountSnapshot snapshot)
    {
        if (!snapshot.HasCloudEntitlement)
        {
            return _localeStore.T("account_cloud_free_desc");
        }
        if (snapshot.Plan == AccountCloudPlan.CloudLifetime)
        {
            return _localeStore.T("account_cloud_lifetime_active");
        }
        var parts = new List<string>(2);
        if (snapshot.EntitlementRemainingDays is int days)
        {
            parts.Add(_localeStore.T(
                "account_cloud_days_remaining",
                ("days", days.ToString(System.Globalization.CultureInfo.InvariantCulture))));
        }
        if (!string.IsNullOrEmpty(snapshot.EntitlementEndsAtDate))
        {
            parts.Add(_localeStore.T("account_cloud_active_until", ("date", snapshot.EntitlementEndsAtDate)));
        }
        return string.Join(" · ", parts);
    }

    private StackPanel BuildCloudSyncSettingsContent(
        AccountSnapshot snapshot,
        SettingsSnapshot settings,
        FontFamily fontFamily)
    {
        var entitled = snapshot.HasCloudEntitlement;
        var cloudActive = entitled && settings.EnableCloudSync;
        var cloudSendActive = cloudActive && settings.CloudAllowSend;
        var cloudReceiveActive = cloudActive && settings.CloudAllowReceive;

        var panel = new StackPanel { Orientation = Orientation.Vertical };

        panel.Children.Add(BuildCloudSwitchRow(
            icon: CrossPasteIcon.Cloud,
            iconColor: _palette.IconColors.Blue,
            title: _localeStore.T("cloud_sync_enable"),
            subtitle: _localeStore.T("cloud_sync_enable_desc"),
            isOn: settings.EnableCloudSync,
            isEnabled: entitled,
            fontFamily: fontFamily,
            onToggled: v => _settingsStore.Update(new SettingsPatch(EnableCloudSync: v))));

        panel.Children.Add(BuildRowDivider());
        panel.Children.Add(BuildCloudSwitchRow(
            icon: CrossPasteIcon.ArrowForward,
            iconColor: _palette.IconColors.Blue,
            title: _localeStore.T("cloud_allow_send"),
            subtitle: _localeStore.T("cloud_allow_send_desc"),
            isOn: settings.CloudAllowSend,
            isEnabled: cloudActive,
            fontFamily: fontFamily,
            onToggled: v => _settingsStore.Update(new SettingsPatch(CloudAllowSend: v))));

        panel.Children.Add(BuildRowDivider());
        panel.Children.Add(BuildCloudSwitchRow(
            icon: CrossPasteIcon.ArrowBack,
            iconColor: _palette.IconColors.Green,
            title: _localeStore.T("cloud_allow_receive"),
            subtitle: _localeStore.T("cloud_allow_receive_desc"),
            isOn: settings.CloudAllowReceive,
            isEnabled: cloudActive,
            fontFamily: fontFamily,
            onToggled: v => _settingsStore.Update(new SettingsPatch(CloudAllowReceive: v))));

        panel.Children.Add(BuildRowDivider());
        panel.Children.Add(BuildCloudSwitchRow(
            icon: CrossPasteIcon.Archive,
            iconColor: _palette.IconColors.Indigo,
            title: _localeStore.T("cloud_sync_always_backup"),
            subtitle: _localeStore.T("cloud_sync_always_backup_desc"),
            isOn: settings.EnableCloudHistoryBackup,
            isEnabled: cloudSendActive,
            fontFamily: fontFamily,
            onToggled: v => _settingsStore.Update(new SettingsPatch(EnableCloudHistoryBackup: v))));

        panel.Children.Add(BuildRowDivider());
        panel.Children.Add(BuildCloudSwitchRow(
            icon: CrossPasteIcon.Image,
            iconColor: _palette.IconColors.Green,
            title: _localeStore.T("cloud_sync_auto_download_original"),
            subtitle: _localeStore.T("cloud_sync_auto_download_original_desc"),
            isOn: settings.AutoDownloadCloudOriginalImage,
            isEnabled: cloudReceiveActive,
            fontFamily: fontFamily,
            onToggled: v => _settingsStore.Update(new SettingsPatch(AutoDownloadCloudOriginalImage: v))));

        panel.Children.Add(BuildRowDivider());
        panel.Children.Add(BuildCloudThresholdCounterRow(
            value: Math.Clamp(
                settings.CloudAutoUploadMaxSizeMib,
                SyncSettingsSpec.MinCloudAutoUploadMaxSizeMib,
                SyncSettingsSpec.MaxCloudAutoUploadMaxSizeMib),
            isEnabled: cloudSendActive,
            fontFamily: fontFamily,
            onChanged: next => _settingsStore.Update(new SettingsPatch(CloudAutoUploadMaxSizeMib: next))));

        return panel;
    }

    private Grid BuildCloudSwitchRow(
        CrossPasteIcon icon,
        IconColorPair iconColor,
        string title,
        string subtitle,
        bool isOn,
        bool isEnabled,
        FontFamily fontFamily,
        Action<bool> onToggled)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            ColumnSpacing = 12,
            Opacity = isEnabled ? 1.0 : 0.55,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            VerticalAlignment = VerticalAlignment.Center,
            Background = ThemeBrushHelper.BrushFromArgb(iconColor.BgColor),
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
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = subtitle,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var toggle = new ToggleSwitch
        {
            IsOn = isOn,
            IsEnabled = isEnabled,
            OnContent = null,
            OffContent = null,
            MinWidth = 0,
            VerticalAlignment = VerticalAlignment.Center,
        };
        toggle.Toggled += (_, _) =>
        {
            if (toggle.IsOn != isOn)
            {
                onToggled(toggle.IsOn);
            }
        };
        Grid.SetColumn(toggle, 2);
        grid.Children.Add(toggle);

        return grid;
    }

    private Grid BuildCloudThresholdCounterRow(
        long value,
        bool isEnabled,
        FontFamily fontFamily,
        Action<long> onChanged)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            ColumnSpacing = 12,
            Opacity = isEnabled ? 1.0 : 0.55,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            VerticalAlignment = VerticalAlignment.Center,
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Amber.BgColor),
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Upload,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Amber.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("cloud_sync_auto_upload_max_size"),
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("cloud_sync_auto_upload_max_size_desc"),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var formattedValue = value.ToString(System.Globalization.CultureInfo.InvariantCulture);
        var counterTextBoxStyle = Application.Current.Resources["CrossPasteCounterTextBoxStyle"] as Style;
        var inputBox = new TextBox
        {
            Style = counterTextBoxStyle,
            Text = formattedValue,
            IsEnabled = isEnabled,
            FontFamily = fontFamily,
            FontSize = 13,
            MinWidth = 40,
            MaxWidth = 64,
            Height = 28,
            MinHeight = 28,
            Padding = new Thickness(6, 0, 2, 0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextAlignment = TextAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
        };

        void CommitDraft()
        {
            if (SyncSettingsSpec.TryParseCounterValue(
                inputBox.Text,
                SyncSettingsSpec.MinCloudAutoUploadMaxSizeMib,
                SyncSettingsSpec.MaxCloudAutoUploadMaxSizeMib,
                out var parsed))
            {
                if (parsed != value)
                {
                    onChanged(parsed);
                }
                else
                {
                    inputBox.Text = formattedValue;
                }
            }
            else
            {
                inputBox.Text = formattedValue;
            }
        }

        inputBox.LostFocus += (_, _) => CommitDraft();
        inputBox.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                CommitDraft();
            }
            else if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                inputBox.Text = formattedValue;
            }
        };

        var canDec = isEnabled && SyncSettingsSpec.CanDecrement(value, SyncSettingsSpec.MinCloudAutoUploadMaxSizeMib);
        var minusBtn = new Button
        {
            Width = 28,
            Height = 28,
            MinWidth = 28,
            MinHeight = 28,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(6, 0, 0, 6),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsEnabled = canDec,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Remove,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, canDec ? 1.0 : 0.38),
            },
        };
        minusBtn.Click += (_, _) =>
        {
            var next = SyncSettingsSpec.StepCounterValue(
                value,
                -1,
                SyncSettingsSpec.MinCloudAutoUploadMaxSizeMib,
                SyncSettingsSpec.MaxCloudAutoUploadMaxSizeMib);
            if (next != value)
            {
                onChanged(next);
            }
        };

        var canInc = isEnabled && SyncSettingsSpec.CanIncrement(value, SyncSettingsSpec.MaxCloudAutoUploadMaxSizeMib);
        var plusBtn = new Button
        {
            Width = 28,
            Height = 28,
            MinWidth = 28,
            MinHeight = 28,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(0, 6, 6, 0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsEnabled = canInc,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Add,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, canInc ? 1.0 : 0.38),
            },
        };
        plusBtn.Click += (_, _) =>
        {
            var next = SyncSettingsSpec.StepCounterValue(
                value,
                1,
                SyncSettingsSpec.MinCloudAutoUploadMaxSizeMib,
                SyncSettingsSpec.MaxCloudAutoUploadMaxSizeMib);
            if (next != value)
            {
                onChanged(next);
            }
        };

        var unitText = new TextBlock
        {
            Text = "MB",
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(2, 0, 6, 0),
        };

        var counterStack = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            VerticalAlignment = VerticalAlignment.Center,
        };
        counterStack.Children.Add(minusBtn);
        counterStack.Children.Add(inputBox);
        counterStack.Children.Add(unitText);
        counterStack.Children.Add(plusBtn);

        var counterBorder = new Border
        {
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(1),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Surface),
            VerticalAlignment = VerticalAlignment.Center,
            Child = counterStack,
        };
        Grid.SetColumn(counterBorder, 2);
        grid.Children.Add(counterBorder);

        return grid;
    }

    private Grid BuildDeviceRow(AccountDeviceViewModel device, bool refreshing, FontFamily fontFamily)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainer),
            Child = new CrossPasteIconView
            {
                Icon = ThemeBrushHelper.IconForPlatform(device.PlatformKind),
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = device.Name,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = DeviceSubtitle(device),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        if (device.CanRemove && !device.IsCurrent)
        {
            if (string.Equals(_accountStore.RemovingDeviceId, device.DeviceId, StringComparison.Ordinal))
            {
                var ring = new ProgressRing
                {
                    Width = 16,
                    Height = 16,
                    IsActive = true,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                Grid.SetColumn(ring, 2);
                grid.Children.Add(ring);
            }
            else
            {
                var disabled = _accountStore.RemovingDeviceId is not null
                    || _accountStore.DeletingAccount
                    || refreshing;
                var removeBtn = new Button
                {
                    IsEnabled = !disabled,
                    Padding = new Thickness(8, 4, 8, 4),
                    MinWidth = 0,
                    MinHeight = 28,
                    CornerRadius = new CornerRadius(6),
                    BorderThickness = new Thickness(0),
                    Background = new SolidColorBrush(Colors.Transparent),
                    VerticalAlignment = VerticalAlignment.Center,
                    Content = new TextBlock
                    {
                        Text = _localeStore.T("remove"),
                        FontFamily = fontFamily,
                        FontSize = 12,
                        FontWeight = FontWeights.Medium,
                        Foreground = disabled
                            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.45)
                            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                    },
                };
                removeBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error, 0.08);
                removeBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error, 0.14);
                removeBtn.Click += (_, _) =>
                {
                    _accountStore.RemoveDeviceError = null;
                    _onRequestConfirmRemoveDevice(device);
                };
                Grid.SetColumn(removeBtn, 2);
                grid.Children.Add(removeBtn);
            }
        }

        return grid;
    }

    private Button BuildActionRow(
        CrossPasteIcon icon,
        string title,
        uint tintArgb,
        bool isEnabled,
        bool isLoading,
        FontFamily fontFamily,
        Action onClick)
    {
        var row = new Grid
        {
            ColumnSpacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var fgBrush = isEnabled
            ? ThemeBrushHelper.BrushFromArgb(tintArgb)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.45);

        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = fgBrush,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(iconView, 0);
        row.Children.Add(iconView);

        var titleText = new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = fgBrush,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(titleText, 1);
        row.Children.Add(titleText);

        if (isLoading)
        {
            var ring = new ProgressRing
            {
                Width = 16,
                Height = 16,
                IsActive = true,
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(ring, 2);
            row.Children.Add(ring);
        }

        var btn = new Button
        {
            IsEnabled = isEnabled,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Padding = new Thickness(16, 12, 16, 12),
            MinHeight = 44,
            CornerRadius = new CornerRadius(0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = row,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(tintArgb, 0.06);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(tintArgb, 0.12);
        btn.Resources["ButtonBackgroundDisabled"] = new SolidColorBrush(Colors.Transparent);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private string DeviceSubtitle(AccountDeviceViewModel device)
    {
        var parts = new List<string> { device.PlatformDisplayName };
        if (device.IsCurrent)
        {
            parts.Add(_localeStore.T("this_device"));
        }
        if (device.IsOwner)
        {
            parts.Add(_localeStore.T("account_device_owner"));
        }
        return string.Join(" · ", parts);
    }

    private string LocalizedProviderName(string provider) =>
        provider.ToLowerInvariant() switch
        {
            "apple" => "Apple",
            "google" => "Google",
            "email" => _localeStore.T("account_provider_email"),
            _ => provider,
        };
}
