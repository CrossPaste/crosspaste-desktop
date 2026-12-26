using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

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

        if (_accountStore.Snapshot.SignedIn)
        {
            RebuildLayout();
            _accountStore.OnAccountPageAppear();
        }
        else
        {
            LeaveAccountPageIfSignedOut();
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
        _accountStore.OnAccountPageDisappear();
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

        // 2. Cloud plan & storage usage
        root.Children.Add(BuildSectionHeader(_localeStore.T("account_cloud_plan"), fontFamily, topMargin: 16));
        root.Children.Add(BuildSectionCard(BuildCloudPlanContent(snapshot, fontFamily)));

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

    private StackPanel BuildCloudPlanContent(AccountSnapshot snapshot, FontFamily fontFamily)
    {
        var outer = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 12, 16, 12),
        };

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
        if (!string.IsNullOrEmpty(snapshot.EntitlementEndsAtDate))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = _localeStore.T("account_cloud_active_until", ("date", snapshot.EntitlementEndsAtDate)),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            });
        }
        Grid.SetColumn(textStack, 1);
        topRow.Children.Add(textStack);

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
            Grid.SetColumn(usageText, 2);
            topRow.Children.Add(usageText);
        }

        outer.Children.Add(topRow);

        if (snapshot.QuotaStorageBytes > 0)
        {
            var ratio = Math.Clamp(snapshot.StorageUsageRatio, 0.0, 1.0);
            var bar = new ProgressBar
            {
                Minimum = 0.0,
                Maximum = 1.0,
                Value = ratio,
                Height = 6,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.45),
            };
            outer.Children.Add(bar);
        }

        return outer;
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
