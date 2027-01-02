using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;

namespace CrossPaste.Windows;

/// <summary>
/// Builds NativeAOT-compatible WinUI 3 views for the Devices root page, Paired Device Detail page,
/// and Nearby Device Detail page, matching Kotlin <c>DevicesContentView.kt</c>,
/// <c>DeviceDetailContentView.kt</c>, and <c>NearbyDeviceDetailContentView.kt</c> 1:1.
/// </summary>
internal static class DevicesPagesBuilder
{
    private const double CardCornerRadius = 16.0;
    private const double LargeCardCornerRadius = 24.0;
    private const string ReleasesUrl = "https://github.com/CrossPaste/crosspaste-desktop/releases";

    private sealed record SyncStateTagStyle(
        string LabelKey,
        uint ContainerArgb,
        uint ContentArgb,
        CrossPasteIcon Icon);

    private sealed record SyncStateVisual(uint IconArgb, SyncStateTagStyle Tag);

    // =========================================================================
    // Devices Root Page (`DevicesContentView.kt`)
    // =========================================================================

    public static UIElement BuildDevicesRootPage(SettingsPageContext ctx)
    {
        var snapshot = ctx.DevicesStore.Snapshot;
        var fontUri = ctx.SettingsStore.Snapshot.Font;

        var contentStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 80),
        };

        // My Devices section header + optional offline toggle
        FrameworkElement? offlineTrailing = null;
        if (snapshot.OfflineDevices.Length > 0)
        {
            offlineTrailing = BuildOfflineDevicesToggle(ctx, snapshot.OfflineDevices.Length);
        }

        contentStack.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("my_devices"), topPadding: 0, trailing: offlineTrailing));

        // Local device leading row
        contentStack.Children.Add(BuildLocalDeviceRowCard(ctx, snapshot.LocalDevice));

        // Online paired devices
        foreach (var device in snapshot.OnlineDevices)
        {
            contentStack.Children.Add(BuildPairedDeviceRowCard(
                ctx,
                device,
                isClickable: true,
                onClick: () => ctx.Router.Navigate(MainWindowRoute.DeviceDetail, device.AppInstanceId)));
        }

        // Offline paired devices (when expanded)
        if (ctx.DevicesStore.OfflineExpanded)
        {
            foreach (var device in snapshot.OfflineDevices)
            {
                contentStack.Children.Add(BuildPairedDeviceRowCard(
                    ctx,
                    device,
                    isClickable: true,
                    onClick: () => ctx.Router.Navigate(MainWindowRoute.DeviceDetail, device.AppInstanceId)));
            }
        }

        if (BuildCrossMouseDevicesBannerCard(ctx) is UIElement promoBanner)
        {
            contentStack.Children.Add(promoBanner);
        }

        // Nearby Devices section header + refresh button
        var nearbyRefreshBtn = BuildNearbyRefreshButton(ctx, snapshot.SearchingNearby);
        contentStack.Children.Add(CreateSectionHeader(
            ctx,
            ctx.LocaleStore.T("nearby_devices"),
            topPadding: 16,
            trailing: nearbyRefreshBtn));

        if (snapshot.NearbyDevices.Length > 0)
        {
            foreach (var device in snapshot.NearbyDevices)
            {
                contentStack.Children.Add(BuildNearbyDeviceRowCard(
                    ctx,
                    device,
                    isClickable: true,
                    onClick: () => ctx.Router.Navigate(MainWindowRoute.NearbyDeviceDetail, device.AppInstanceId)));
            }
        }
        else if (snapshot.SearchingNearby)
        {
            contentStack.Children.Add(BuildSearchingNearbyCard(ctx));
        }
        else
        {
            contentStack.Children.Add(BuildNotFoundNearbyCard(ctx));
        }

        var scroll = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = contentStack,
        };

        // Floating Action Button (`+ Add Device Manually`) pinned bottom-right
        var fab = BuildAddDeviceFab(ctx, fontUri);

        var root = new Grid();
        root.Children.Add(scroll);
        root.Children.Add(fab);
        return root;
    }

    // =========================================================================
    // Paired Device Detail Page (`DeviceDetailContentView.kt`)
    // =========================================================================

    public static UIElement BuildDeviceDetailPage(SettingsPageContext ctx, string? appInstanceId)
    {
        var device = string.IsNullOrEmpty(appInstanceId)
            ? null
            : ctx.DevicesStore.PairedDevice(appInstanceId);

        if (device is null)
        {
            return new Grid();
        }

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 24,
            Padding = new Thickness(16, 0, 16, 16),
        };

        stack.Children.Add(BuildPairedDeviceRowCard(ctx, device, isClickable: false, onClick: null));

        if (device.Lan is { } lan && lan.VersionRelation != DeviceVersionRelation.EqualTo)
        {
            stack.Children.Add(BuildIncompatibleSection(ctx, lan.VersionRelation));
        }

        stack.Children.Add(BuildSyncControlSection(ctx, device));

        var unknown = ctx.LocaleStore.T("unknown");
        (string Label, string Value)[] rows = device.Lan is { } lanInfo
            ? new (string Label, string Value)[]
            {
                (ctx.LocaleStore.T("app_version"), lanInfo.AppVersion),
                (ctx.LocaleStore.T("user_name"), lanInfo.UserName),
                (ctx.LocaleStore.T("device_id"), device.DeviceId),
                (ctx.LocaleStore.T("arch"), device.Arch),
                (ctx.LocaleStore.T("connect_host"), string.IsNullOrEmpty(lanInfo.ConnectHostAddress) ? unknown : lanInfo.ConnectHostAddress),
                (ctx.LocaleStore.T("port"), lanInfo.Port == 0 ? unknown : lanInfo.Port.ToString()),
            }
            : new (string Label, string Value)[]
            {
                (ctx.LocaleStore.T("device_id"), device.DeviceId),
                (ctx.LocaleStore.T("arch"), device.Arch),
            };
        stack.Children.Add(BuildDeviceInfoSection(ctx, rows));

        return new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = stack,
        };
    }

    // =========================================================================
    // Nearby Device Detail Page (`NearbyDeviceDetailContentView.kt`)
    // =========================================================================

    public static UIElement BuildNearbyDeviceDetailPage(SettingsPageContext ctx, string? appInstanceId)
    {
        var device = string.IsNullOrEmpty(appInstanceId)
            ? null
            : ctx.DevicesStore.NearbyDevice(appInstanceId);

        if (device is null)
        {
            return new Grid();
        }

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 24,
            Padding = new Thickness(16, 0, 16, 16),
        };

        stack.Children.Add(BuildNearbyDeviceRowCard(ctx, device, isClickable: false, onClick: null));

        var rows = new List<(string Label, string Value)>
        {
            (ctx.LocaleStore.T("app_version"), device.AppVersion),
            (ctx.LocaleStore.T("user_name"), device.UserName),
            (ctx.LocaleStore.T("device_id"), device.DeviceId),
            (ctx.LocaleStore.T("arch"), device.Arch),
        };

        if (device.HostAddresses.Length == 1)
        {
            rows.Add(("IP", device.HostAddresses[0]));
        }
        else if (device.HostAddresses.Length > 1)
        {
            for (var i = 0; i < device.HostAddresses.Length; i++)
            {
                rows.Add(($"IP {i}", device.HostAddresses[i]));
            }
        }

        rows.Add((ctx.LocaleStore.T("port"), device.Port.ToString()));
        stack.Children.Add(BuildDeviceInfoSection(ctx, rows));

        return new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = stack,
        };
    }

    // =========================================================================
    // Shared Reusable Cards & Helpers (also used by DevicesModalOverlay)
    // =========================================================================

    public static Border CreateDevicePlatformBadge(ThemePalette palette, DevicePlatformKind kind, uint tintArgb)
    {
        return new Border
        {
            Width = 48,
            Height = 48,
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.ContentBackground),
            VerticalAlignment = VerticalAlignment.Center,
            Child = new CrossPasteIconView
            {
                Icon = ThemeBrushHelper.IconForPlatform(kind),
                IconSize = 24,
                Foreground = ThemeBrushHelper.BrushFromArgb(tintArgb),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
    }

    public static Border BuildDeviceInfoCard(
        ThemePalette palette,
        string? fontUri,
        IReadOnlyList<(string Label, string Value)> rows,
        uint? backgroundArgb = null,
        bool showBorder = true)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var stack = new StackPanel { Orientation = Orientation.Vertical };

        for (var i = 0; i < rows.Count; i++)
        {
            var (label, value) = rows[i];
            var rowGrid = new Grid
            {
                ColumnSpacing = 16,
                Padding = new Thickness(0, 12, 0, 12),
            };
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var labelText = new TextBlock
            {
                Text = label,
                FontFamily = fontFamily,
                FontSize = 14,
                FontWeight = FontWeights.Medium,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(labelText, 0);
            rowGrid.Children.Add(labelText);

            var valueText = new TextBlock
            {
                Text = value,
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                IsTextSelectionEnabled = true,
                TextAlignment = TextAlignment.Right,
                TextWrapping = TextWrapping.Wrap,
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(valueText, 1);
            rowGrid.Children.Add(valueText);

            stack.Children.Add(rowGrid);

            if (i < rows.Count - 1)
            {
                stack.Children.Add(new Border
                {
                    Height = 1,
                    Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, 0.5),
                });
            }
        }

        return new Border
        {
            Padding = new Thickness(20, 8, 20, 8),
            CornerRadius = new CornerRadius(LargeCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(backgroundArgb ?? palette.Ui.SectionCardBackground),
            BorderBrush = showBorder
                ? ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBorder)
                : new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(showBorder ? 1 : 0),
            Child = stack,
        };
    }

    // =========================================================================
    // Private Builders
    // =========================================================================

    private static Grid CreateSectionHeader(
        SettingsPageContext ctx,
        string title,
        double topPadding,
        FrameworkElement? trailing = null)
    {
        var grid = new Grid
        {
            Margin = new Thickness(8, topPadding, 8, 4),
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var titleText = new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font),
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionTitleColor),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(titleText, 0);
        grid.Children.Add(titleText);

        if (trailing is not null)
        {
            Grid.SetColumn(trailing, 1);
            grid.Children.Add(trailing);
        }

        return grid;
    }

    private static StackPanel BuildOfflineDevicesToggle(SettingsPageContext ctx, int count)
    {
        var isExpanded = ctx.DevicesStore.OfflineExpanded;
        var toggle = new ToggleSwitch
        {
            IsOn = isExpanded,
            OnContent = null,
            OffContent = null,
            MinWidth = 0,
            Margin = new Thickness(0, 0, -4, 0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        toggle.Toggled += (_, _) =>
        {
            if (ctx.DevicesStore.OfflineExpanded != toggle.IsOn)
            {
                ctx.DevicesStore.OfflineExpanded = toggle.IsOn;
                ctx.OnRebuildCurrentPage();
            }
        };

        var label = new TextBlock
        {
            Text = $"{ctx.LocaleStore.T(isExpanded ? "hide_offline" : "show_offline")} ({count})",
            FontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font),
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };

        var panel = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        panel.Children.Add(toggle);
        panel.Children.Add(label);
        return panel;
    }

    private static Button BuildNearbyRefreshButton(SettingsPageContext ctx, bool searching)
    {
        var iconView = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Refresh,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        if (searching)
        {
            AttachSpinAnimation(iconView, ctx.RegisterCleanup);
        }

        var btn = new Button
        {
            Width = 32,
            Height = 32,
            MinWidth = 32,
            MinHeight = 32,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsEnabled = !searching,
            Content = iconView,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.06);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.12);
        btn.Resources["ButtonBackgroundDisabled"] = new SolidColorBrush(Colors.Transparent);
        ToolTipService.SetToolTip(btn, ctx.LocaleStore.T("refresh"));
        btn.Click += (_, _) => ctx.DevicesStore.RefreshNearbyDevices();
        return btn;
    }

    private static Border CreateDeviceCardContainer(
        SettingsPageContext ctx,
        UIElement child,
        bool isClickable,
        Action? onClick)
    {
        var normalBg = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground);
        var hoverBg = ctx.Palette.IsDark
            ? ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SurfaceContainerHighest)
            : ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SurfaceContainerLow);

        var card = new Border
        {
            Padding = new Thickness(16),
            CornerRadius = new CornerRadius(CardCornerRadius),
            Background = normalBg,
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = child,
        };

        if (isClickable && onClick is not null)
        {
            card.PointerEntered += (_, _) => card.Background = hoverBg;
            card.PointerExited += (_, _) => card.Background = normalBg;
            card.Tapped += (_, e) =>
            {
                if (e.Handled)
                {
                    return;
                }

                // Ignore taps originating from interactive child buttons inside the row.
                if (e.OriginalSource is DependencyObject src && IsInsideButton(src, card))
                {
                    return;
                }

                e.Handled = true;
                onClick();
            };
        }

        return card;
    }

    private static bool IsInsideButton(DependencyObject source, DependencyObject stopAt)
    {
        var current = source;
        while (current is not null && !ReferenceEquals(current, stopAt))
        {
            if (current is ButtonBase)
            {
                return true;
            }

            current = VisualTreeHelper.GetParent(current);
        }

        return false;
    }

    private static Border BuildLocalDeviceRowCard(SettingsPageContext ctx, LocalDeviceViewModel localDevice)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var grid = new Grid { ColumnSpacing = 16 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var badge = CreateDevicePlatformBadge(ctx.Palette, localDevice.PlatformKind, ctx.Palette.Scheme.Primary);
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var titleRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        titleRow.Children.Add(new TextBlock
        {
            Text = localDevice.DeviceName,
            FontFamily = fontFamily,
            FontSize = 15,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnBackground),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        titleRow.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("this_device"),
            FontFamily = fontFamily,
            FontSize = 12,
            FontWeight = FontWeights.Bold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            VerticalAlignment = VerticalAlignment.Center,
            MaxLines = 1,
        });

        var infoStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        infoStack.Children.Add(titleRow);
        infoStack.Children.Add(new TextBlock
        {
            Text = $"{localDevice.PlatformDisplayName} {localDevice.PlatformVersion}",
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        Grid.SetColumn(infoStack, 1);
        grid.Children.Add(infoStack);

        return CreateDeviceCardContainer(
            ctx,
            grid,
            isClickable: true,
            onClick: () => ctx.DevicesStore.ActiveDialog = new DevicesDialog.CurrentDevice());
    }

    private static Border BuildPairedDeviceRowCard(
        SettingsPageContext ctx,
        DeviceUiModel device,
        bool isClickable,
        Action? onClick)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var isConnecting = device.Lan?.ConnectState == DeviceConnectState.Connecting;
        var visual = ResolveSyncStateVisual(device, isConnecting, ctx.Palette);

        var grid = new Grid { ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = CreateDevicePlatformBadge(ctx.Palette, device.PlatformKind, visual.IconArgb);
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var infoStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        infoStack.Children.Add(new TextBlock
        {
            Text = device.DisplayName,
            FontFamily = fontFamily,
            FontSize = 15,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnBackground),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        infoStack.Children.Add(new TextBlock
        {
            Text = $"{device.PlatformDisplayName} {device.PlatformVersion}",
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        if (device.Lan?.IsLegacyTransport == true)
        {
            var hintText = ctx.LocaleStore.T("legacy_transport_upgrade_hint");
            var warningBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Warning.Color);
            var hintRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 4,
                Margin = new Thickness(0, 2, 0, 0),
            };
            hintRow.Children.Add(new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Warning,
                IconSize = 12,
                Foreground = warningBrush,
                VerticalAlignment = VerticalAlignment.Center,
            });
            hintRow.Children.Add(new TextBlock
            {
                Text = hintText,
                FontFamily = fontFamily,
                FontSize = 11,
                FontWeight = FontWeights.Medium,
                Foreground = warningBrush,
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
                VerticalAlignment = VerticalAlignment.Center,
            });
            ToolTipService.SetToolTip(hintRow, hintText);
            infoStack.Children.Add(hintRow);
        }
        Grid.SetColumn(infoStack, 1);
        grid.Children.Add(infoStack);

        var trailingStack = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        trailingStack.Children.Add(BuildSyncStateTag(ctx, visual.Tag));

        if (BuildDeviceActionButton(ctx, device, isConnecting, visual.Tag) is { } actionBtn)
        {
            trailingStack.Children.Add(actionBtn);
        }

        trailingStack.Children.Add(BuildPairedDeviceOverflowButton(ctx, device));

        Grid.SetColumn(trailingStack, 2);
        grid.Children.Add(trailingStack);

        var card = CreateDeviceCardContainer(ctx, grid, isClickable, onClick);
        // Right-click context menu anywhere on the paired device row (macOS #91 parity).
        card.ContextFlyout = BuildPairedDeviceMenuFlyout(ctx, device);
        return card;
    }

    private static MenuFlyout BuildPairedDeviceMenuFlyout(SettingsPageContext ctx, DeviceUiModel device)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var flyout = new MenuFlyout
        {
            Placement = FlyoutPlacementMode.BottomEdgeAlignedRight,
        };

        var editItem = new MenuFlyoutItem
        {
            Text = ctx.LocaleStore.T("add_nickname"),
            FontFamily = fontFamily,
            Icon = new FontIcon
            {
                Glyph = "\uE70F",
                FontFamily = new FontFamily("Segoe Fluent Icons, Segoe MDL2 Assets"),
            },
        };
        editItem.Click += (_, _) => ctx.DevicesStore.ActiveDialog = new DevicesDialog.EditNote(device);
        flyout.Items.Add(editItem);

        flyout.Items.Add(new MenuFlyoutSeparator());

        var errorBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Error);
        var removeItem = new MenuFlyoutItem
        {
            Text = ctx.LocaleStore.T("remove_device"),
            FontFamily = fontFamily,
            Foreground = errorBrush,
            Icon = new FontIcon
            {
                Glyph = "\uE74D",
                FontFamily = new FontFamily("Segoe Fluent Icons, Segoe MDL2 Assets"),
                Foreground = errorBrush,
            },
        };
        removeItem.Click += (_, _) => ctx.DevicesStore.ActiveDialog = new DevicesDialog.RemoveDevice(device);
        flyout.Items.Add(removeItem);

        return flyout;
    }

    private static Button BuildPairedDeviceOverflowButton(SettingsPageContext ctx, DeviceUiModel device)
    {
        var normalBg = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, ctx.Palette.IsDark ? 0.08 : 0.05);
        var hoverBg = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, ctx.Palette.IsDark ? 0.16 : 0.10);

        var btn = new Button
        {
            Width = 32,
            Height = 32,
            MinWidth = 32,
            MinHeight = 32,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            Background = normalBg,
            Flyout = BuildPairedDeviceMenuFlyout(ctx, device),
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.MoreVert,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            },
        };
        btn.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        btn.Resources["ButtonBackgroundPressed"] = hoverBg;
        return btn;
    }

    private static Border BuildSyncStateTag(SettingsPageContext ctx, SyncStateTagStyle style)
    {
        var contentBrush = ThemeBrushHelper.BrushFromArgb(style.ContentArgb);
        var row = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.Children.Add(new CrossPasteIconView
        {
            Icon = style.Icon,
            IconSize = 14,
            Foreground = contentBrush,
        });
        row.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T(style.LabelKey).ToUpperInvariant(),
            FontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font),
            FontSize = 11,
            FontWeight = FontWeights.Bold,
            Foreground = contentBrush,
            MaxLines = 1,
            VerticalAlignment = VerticalAlignment.Center,
        });

        return new Border
        {
            Height = 24,
            Padding = new Thickness(10, 0, 10, 0),
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(style.ContainerArgb),
            Child = row,
        };
    }

    private static Button? BuildDeviceActionButton(
        SettingsPageContext ctx,
        DeviceUiModel device,
        bool isConnecting,
        SyncStateTagStyle tagStyle)
    {
        if (device.Lan is not { } lan)
        {
            return null;
        }

        switch (lan.ConnectState)
        {
            case DeviceConnectState.Connecting:
            case DeviceConnectState.Disconnected:
            {
                var iconView = new CrossPasteIconView
                {
                    Icon = CrossPasteIcon.Refresh,
                    IconSize = 18,
                    Foreground = ThemeBrushHelper.BrushFromArgb(tagStyle.ContentArgb),
                };

                Storyboard? spinStory = null;
                if (isConnecting)
                {
                    spinStory = AttachSpinAnimation(iconView, ctx.RegisterCleanup);
                }

                var isManuallyRefreshing = false;
                return CreateCircleActionButton(
                    containerArgb: tagStyle.ContainerArgb,
                    content: iconView,
                    tooltip: ctx.LocaleStore.T("refresh"),
                    onClick: async () =>
                    {
                        if (isManuallyRefreshing)
                        {
                            return;
                        }

                        isManuallyRefreshing = true;
                        var startedAt = System.Diagnostics.Stopwatch.StartNew();
                        spinStory ??= AttachSpinAnimation(iconView, ctx.RegisterCleanup);
                        try
                        {
                            await ctx.DevicesStore.RefreshDeviceAsync(device.AppInstanceId);
                            var remaining = TimeSpan.FromSeconds(1) - startedAt.Elapsed;
                            if (remaining > TimeSpan.Zero)
                            {
                                await Task.Delay(remaining);
                            }
                        }
                        finally
                        {
                            isManuallyRefreshing = false;
                            if (!isConnecting)
                            {
                                spinStory?.Stop();
                            }
                        }
                    });
            }

            case DeviceConnectState.Unverified:
                return CreateCircleActionButton(
                    containerArgb: ctx.Palette.Scheme.PrimaryContainer,
                    content: new CrossPasteIconView
                    {
                        Icon = CrossPasteIcon.Link,
                        IconSize = 18,
                        Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnPrimaryContainer),
                    },
                    tooltip: ctx.LocaleStore.T("pair"),
                    onClick: () => ctx.DevicesStore.ToVerifyDevice(device.AppInstanceId));

            case DeviceConnectState.Incompatible when lan.VersionRelation == DeviceVersionRelation.LowerThan:
                return CreateCircleActionButton(
                    containerArgb: ctx.Palette.Scheme.TertiaryContainer,
                    content: new CrossPasteIconView
                    {
                        Icon = CrossPasteIcon.Upgrade,
                        IconSize = 18,
                        Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnTertiaryContainer),
                    },
                    tooltip: ctx.LocaleStore.T("upgrade"),
                    onClick: () => Win32Interop.OpenShellTarget(ReleasesUrl));

            default:
                return null;
        }
    }

    private static Border BuildNearbyDeviceRowCard(
        SettingsPageContext ctx,
        NearbyDeviceViewModel device,
        bool isClickable,
        Action? onClick)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var grid = new Grid { ColumnSpacing = 12 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = CreateDevicePlatformBadge(ctx.Palette, device.PlatformKind, ctx.Palette.Info.Color);
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var infoStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        infoStack.Children.Add(new TextBlock
        {
            Text = device.DeviceName,
            FontFamily = fontFamily,
            FontSize = 15,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnBackground),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        infoStack.Children.Add(new TextBlock
        {
            Text = $"{device.PlatformDisplayName} {device.PlatformVersion}",
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        Grid.SetColumn(infoStack, 1);
        grid.Children.Add(infoStack);

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        actions.Children.Add(CreateCircleActionButton(
            containerArgb: ctx.Palette.Scheme.ErrorContainer,
            content: new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Block,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnErrorContainer),
            },
            tooltip: ctx.LocaleStore.T("block"),
            onClick: () => ctx.DevicesStore.BlockNearbyDevice(device.AppInstanceId)));

        actions.Children.Add(CreateCircleActionButton(
            containerArgb: ctx.Palette.Scheme.PrimaryContainer,
            content: new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Link,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnPrimaryContainer),
            },
            tooltip: ctx.LocaleStore.T("pair"),
            onClick: () => ctx.DevicesStore.PairNearbyDevice(device.AppInstanceId)));

        Grid.SetColumn(actions, 2);
        grid.Children.Add(actions);

        return CreateDeviceCardContainer(ctx, grid, isClickable, onClick);
    }

    private static Button CreateCircleActionButton(
        uint containerArgb,
        UIElement content,
        string tooltip,
        Action onClick)
    {
        var bg = ThemeBrushHelper.BrushFromArgb(containerArgb);
        var hoverBg = ThemeBrushHelper.BrushFromArgb(containerArgb, 0.85);
        var btn = new Button
        {
            Width = 32,
            Height = 32,
            MinWidth = 32,
            MinHeight = 32,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            Background = bg,
            Content = content,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        btn.Resources["ButtonBackgroundPressed"] = hoverBg;
        ToolTipService.SetToolTip(btn, tooltip);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private static Border BuildSearchingNearbyCard(SettingsPageContext ctx)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);

        // Smooth native rotating ring + soft primary halo + WifiFind icon (absorbs macOS #92 fix).
        var radarGrid = new Grid
        {
            Width = 80,
            Height = 80,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        radarGrid.Children.Add(new Border
        {
            Width = 56,
            Height = 56,
            CornerRadius = new CornerRadius(28),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary, 0.12),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        });
        radarGrid.Children.Add(new ProgressRing
        {
            Width = 72,
            Height = 72,
            IsActive = true,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        });
        radarGrid.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.WifiFind,
            IconSize = 30,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        });

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        stack.Children.Add(radarGrid);
        stack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("searching_for_nearby_devices"),
            FontFamily = fontFamily,
            FontSize = 16,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            Margin = new Thickness(0, 24, 0, 0),
        });
        stack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("searching_for_nearby_devices_desc"),
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 8, 0, 0),
        });

        return new Border
        {
            Padding = new Thickness(24),
            CornerRadius = new CornerRadius(LargeCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = stack,
        };
    }

    private static Border BuildNotFoundNearbyCard(SettingsPageContext ctx)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };

        stack.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.WifiFind,
            IconSize = 64,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Info.Color),
            HorizontalAlignment = HorizontalAlignment.Center,
        });
        stack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("nearby_devices_not_found"),
            FontFamily = fontFamily,
            FontSize = 16,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            Margin = new Thickness(0, 16, 0, 0),
        });
        stack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("nearby_devices_not_found_desc"),
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 8, 0, 0),
        });

        // DesktopPromoteGuide divider + download CTA
        stack.Children.Add(new Border
        {
            Height = 1,
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OutlineVariant),
            Margin = new Thickness(0, 16, 0, 16),
        });
        stack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("get_other_platform_crosspaste"),
            FontFamily = fontFamily,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
        });

        var downloadContent = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        downloadContent.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Download,
            IconSize = 16,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Surface),
        });
        var downloadTextStack = new StackPanel { Orientation = Orientation.Vertical };
        downloadTextStack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("download"),
            FontFamily = fontFamily,
            FontSize = 9,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Surface),
        });
        downloadTextStack.Children.Add(new TextBlock
        {
            Text = "CrossPaste",
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Surface),
        });
        downloadContent.Children.Add(downloadTextStack);

        var downloadBg = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface);
        var downloadHoverBg = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.88);
        var downloadBtn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 12, 0, 0),
            Padding = new Thickness(12, 8, 12, 8),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = downloadBg,
            Content = downloadContent,
        };
        downloadBtn.Resources["ButtonBackgroundPointerOver"] = downloadHoverBg;
        downloadBtn.Resources["ButtonBackgroundPressed"] = downloadHoverBg;
        downloadBtn.Click += (_, _) => Win32Interop.OpenShellTarget(CrossPasteWebUrlBuilder.DownloadUrl(ctx.LocaleStore.Snapshot.Locale));
        stack.Children.Add(downloadBtn);

        return new Border
        {
            Padding = new Thickness(24),
            CornerRadius = new CornerRadius(LargeCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = stack,
        };
    }

    private static Button BuildAddDeviceFab(SettingsPageContext ctx, string? fontUri)
    {
        var fgBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Success.OnContainer);
        var bgBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Success.Surface);
        var hoverBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Success.Container);

        var row = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Add,
            IconSize = 16,
            Foreground = fgBrush,
        });
        row.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("add_device_manually"),
            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = fgBrush,
        });

        var fab = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(0, 0, 16, 16),
            Padding = new Thickness(16, 10, 16, 10),
            CornerRadius = new CornerRadius(20),
            BorderThickness = new Thickness(1),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Success.Color, 0.25),
            Background = bgBrush,
            Content = row,
        };
        fab.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
        fab.Resources["ButtonBackgroundPressed"] = hoverBrush;
        fab.Click += (_, _) => ctx.DevicesStore.ActiveDialog = new DevicesDialog.AddDevice();
        return fab;
    }

    private static Border BuildIncompatibleSection(SettingsPageContext ctx, DeviceVersionRelation relation)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var detailKey = relation == DeviceVersionRelation.LowerThan
            ? "local_version_low_desc"
            : "remote_version_low_desc";

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        stack.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Warning,
            IconSize = 64,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Error, 0.8),
            HorizontalAlignment = HorizontalAlignment.Center,
        });
        stack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T("incompatible_with_device"),
            FontFamily = fontFamily,
            FontSize = 16,
            FontWeight = FontWeights.Bold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnErrorContainer),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            Margin = new Thickness(0, 16, 0, 0),
        });
        stack.Children.Add(new TextBlock
        {
            Text = ctx.LocaleStore.T(detailKey),
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnErrorContainer, 0.8),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 8, 0, 0),
        });

        return new Border
        {
            Padding = new Thickness(24),
            CornerRadius = new CornerRadius(LargeCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.ErrorContainer),
            Child = stack,
        };
    }

    private static StackPanel BuildSyncControlSection(SettingsPageContext ctx, DeviceUiModel device)
    {
        var section = new StackPanel { Orientation = Orientation.Vertical, Spacing = 8 };
        section.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("sync_control"), topPadding: 0));

        var rowsStack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 12 };
        if (device.Lan is not null)
        {
            rowsStack.Children.Add(BuildSyncControlRow(
                ctx,
                title: ctx.LocaleStore.T("allow_send_to"),
                subtitle: device.DisplayName,
                icon: CrossPasteIcon.ArrowForward,
                isOn: device.AllowSend,
                onToggled: next => ctx.DevicesStore.UpdateAllowSend(device.AppInstanceId, next)));
        }
        rowsStack.Children.Add(BuildSyncControlRow(
            ctx,
            title: ctx.LocaleStore.T("allow_receive_from"),
            subtitle: device.DisplayName,
            icon: CrossPasteIcon.ArrowBack,
            isOn: device.AllowReceive,
            onToggled: next => ctx.DevicesStore.UpdateAllowReceive(device.AppInstanceId, next)));

        section.Children.Add(new Border
        {
            Padding = new Thickness(16, 12, 16, 12),
            CornerRadius = new CornerRadius(LargeCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = rowsStack,
        });
        return section;
    }

    private static Grid BuildSyncControlRow(
        SettingsPageContext ctx,
        string title,
        string subtitle,
        CrossPasteIcon icon,
        bool isOn,
        Action<bool> onToggled)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var grid = new Grid { ColumnSpacing = 16 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var iconTile = new Border
        {
            Width = 48,
            Height = 48,
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SecondaryContainer),
            Child = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 22,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSecondaryContainer),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(iconTile, 0);
        grid.Children.Add(iconTile);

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
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
        });
        textStack.Children.Add(new TextBlock
        {
            Text = subtitle,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var lastSubmitted = isOn;
        var toggle = new ToggleSwitch
        {
            IsOn = isOn,
            OnContent = null,
            OffContent = null,
            MinWidth = 0,
            VerticalAlignment = VerticalAlignment.Center,
        };
        toggle.Toggled += (_, _) =>
        {
            var next = toggle.IsOn;
            if (next != lastSubmitted)
            {
                lastSubmitted = next;
                onToggled(next);
            }
        };
        Grid.SetColumn(toggle, 2);
        grid.Children.Add(toggle);
        return grid;
    }

    private static StackPanel BuildDeviceInfoSection(
        SettingsPageContext ctx,
        IReadOnlyList<(string Label, string Value)> rows)
    {
        var section = new StackPanel { Orientation = Orientation.Vertical, Spacing = 8 };
        section.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("device_info"), topPadding: 0));
        section.Children.Add(BuildDeviceInfoCard(ctx.Palette, ctx.SettingsStore.Snapshot.Font, rows));
        return section;
    }

    private static SyncStateVisual ResolveSyncStateVisual(
        DeviceUiModel device,
        bool connecting,
        ThemePalette palette)
    {
        if (connecting)
        {
            return new SyncStateVisual(
                palette.Scheme.Primary,
                new SyncStateTagStyle(
                    "sync_status_connecting",
                    palette.Scheme.Primary,
                    palette.Scheme.OnPrimary,
                    CrossPasteIcon.Autorenew));
        }

        if (device.Online)
        {
            if (device.AllowSend && device.AllowReceive)
            {
                return new SyncStateVisual(
                    palette.Success.Color,
                    new SyncStateTagStyle(
                        "sync_status_synced",
                        palette.Success.Container,
                        palette.Success.OnContainer,
                        CrossPasteIcon.SyncAlt));
            }

            if (device.AllowSend)
            {
                return new SyncStateVisual(
                    palette.Info.Color,
                    new SyncStateTagStyle(
                        "sync_status_outgoing_only",
                        palette.Info.Container,
                        palette.Info.OnContainer,
                        CrossPasteIcon.ArrowForward));
            }

            if (device.AllowReceive)
            {
                return new SyncStateVisual(
                    palette.Info.Color,
                    new SyncStateTagStyle(
                        "sync_status_incoming_only",
                        palette.Info.Container,
                        palette.Info.OnContainer,
                        CrossPasteIcon.ArrowBack));
            }

            return new SyncStateVisual(
                palette.Neutral.Color,
                new SyncStateTagStyle(
                    "sync_status_paused",
                    palette.Neutral.Container,
                    palette.Neutral.OnContainer,
                    CrossPasteIcon.Pause));
        }

        return device.Lan?.ConnectState switch
        {
            DeviceConnectState.Unmatched => new SyncStateVisual(
                palette.Warning.Color,
                new SyncStateTagStyle(
                    "sync_status_unmatched",
                    palette.Warning.Container,
                    palette.Warning.OnContainer,
                    CrossPasteIcon.Warning)),
            DeviceConnectState.Unverified => new SyncStateVisual(
                palette.Info.Color,
                new SyncStateTagStyle(
                    "sync_status_unverified",
                    palette.Warning.Container,
                    palette.Warning.OnContainer,
                    CrossPasteIcon.Shield)),
            DeviceConnectState.Incompatible => new SyncStateVisual(
                palette.Scheme.Error,
                new SyncStateTagStyle(
                    "sync_status_incompatible",
                    palette.Scheme.Error,
                    palette.Scheme.OnError,
                    CrossPasteIcon.Close)),
            DeviceConnectState.Connecting => new SyncStateVisual(
                palette.Scheme.Primary,
                new SyncStateTagStyle(
                    "sync_status_connecting",
                    palette.Scheme.Primary,
                    palette.Scheme.OnPrimary,
                    CrossPasteIcon.Autorenew)),
            _ => new SyncStateVisual(
                palette.Scheme.Error,
                new SyncStateTagStyle(
                    "sync_status_disconnected",
                    palette.Scheme.ErrorContainer,
                    palette.Scheme.OnErrorContainer,
                    CrossPasteIcon.LinkOff)),
        };
    }

    internal static Storyboard AttachSpinAnimation(UIElement target, Action<Action>? registerCleanup = null)
    {
        var transform = new RotateTransform();
        target.RenderTransformOrigin = new global::Windows.Foundation.Point(0.5, 0.5);
        target.RenderTransform = transform;

        var anim = new DoubleAnimation
        {
            From = 0,
            To = 360,
            Duration = new Duration(TimeSpan.FromSeconds(1)),
            RepeatBehavior = RepeatBehavior.Forever,
            EnableDependentAnimation = true,
        };

        var storyboard = new Storyboard();
        storyboard.Children.Add(anim);
        Storyboard.SetTarget(anim, transform);
        Storyboard.SetTargetProperty(anim, "Angle");
        storyboard.Begin();
        registerCleanup?.Invoke(() => storyboard.Stop());
        return storyboard;
    }

    private static UIElement? BuildCrossMouseDevicesBannerCard(SettingsPageContext ctx)
    {
        var promo = ctx.PluginsStore.CrossMousePromo;
        var kind = promo.DevicesBannerKind;
        if (kind == CrossMousePromoKind.None)
        {
            return null;
        }

        var isOwned = kind == CrossMousePromoKind.OwnedInstall;
        var isBundled = promo.CrossmouseBundled;
        var official = ctx.PluginsStore.CrossMouseOfficialPlugin;
        var isBusy = official is not null && official.Action == OfficialPluginAction.Busy;
        var isFailed = official is not null && official.InstallPhase == OfficialPluginInstallPhase.Failed;
        var palette = ctx.Palette;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var title = ctx.LocaleStore.T(isOwned ? "crossmouse_owned_banner_title" : "crossmouse_discovery_card_title");
        var desc = ctx.LocaleStore.T(
            isOwned
                ? (isBundled ? "crossmouse_owned_bundled_desc" : "crossmouse_owned_banner_desc")
                : "crossmouse_discovery_card_desc");
        var cta = official is not null && official.Action == OfficialPluginAction.Retry
            ? official.PrimaryActionLabel
            : isBundled
                ? ctx.LocaleStore.T(isOwned ? "crossmouse_owned_enable_cta" : "crossmouse_bundled_enable_trial_cta")
                : official is not null && official.Action != OfficialPluginAction.Install
                    ? official.PrimaryActionLabel
                    : ctx.LocaleStore.T(isOwned ? "crossmouse_owned_install_cta" : "crossmouse_discovery_install_cta");

        var rootStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 10,
        };

        var topGrid = new Grid { ColumnSpacing = 12 };
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        topGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(palette.IconColors.Purple.BgColor),
            VerticalAlignment = VerticalAlignment.Top,
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Extension,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.IconColors.Purple.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        topGrid.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(
                isOwned ? palette.Scheme.OnPrimaryContainer : palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = desc,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = isOwned
                ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimaryContainer, 0.85)
                : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        Grid.SetColumn(textStack, 1);
        topGrid.Children.Add(textStack);

        var closeBtn = new Button
        {
            Width = 24,
            Height = 24,
            MinWidth = 0,
            MinHeight = 0,
            Padding = new Thickness(0),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(6),
            Background = new SolidColorBrush(Colors.Transparent),
            VerticalAlignment = VerticalAlignment.Top,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 15,
                Foreground = isOwned
                    ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimaryContainer, 0.75)
                    : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        ToolTipService.SetToolTip(closeBtn, ctx.LocaleStore.T("close"));
        closeBtn.Click += (_, _) =>
        {
            if (isOwned)
            {
                ctx.PluginsStore.DismissCrossMouseOwnedPrompt();
            }
            else
            {
                ctx.PluginsStore.DismissCrossMouseNotice();
            }
        };
        Grid.SetColumn(closeBtn, 2);
        topGrid.Children.Add(closeBtn);
        rootStack.Children.Add(topGrid);

        if (isBusy && official is not null)
        {
            var progressBar = new ProgressBar
            {
                Maximum = 100,
                Value = official.ProgressPercent ?? 0,
                IsIndeterminate = official.ProgressPercent is null,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
            };
            rootStack.Children.Add(progressBar);

            var progressFooter = new Grid { ColumnSpacing = 8 };
            progressFooter.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            progressFooter.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            if (!string.IsNullOrEmpty(official.ProgressText))
            {
                var progressLabel = new TextBlock
                {
                    Text = official.ProgressText,
                    FontFamily = fontFamily,
                    FontSize = 11.5,
                    Foreground = isOwned
                        ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimaryContainer, 0.85)
                        : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                    VerticalAlignment = VerticalAlignment.Center,
                    TextWrapping = TextWrapping.Wrap,
                };
                Grid.SetColumn(progressLabel, 0);
                progressFooter.Children.Add(progressLabel);
            }

            if (official.CanCancel)
            {
                var cancelBtn = new Button
                {
                    Content = ctx.LocaleStore.T("cancel"),
                    FontFamily = fontFamily,
                    FontSize = 12,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                    Background = new SolidColorBrush(Colors.Transparent),
                    BorderThickness = new Thickness(0),
                    Padding = new Thickness(8, 4, 8, 4),
                    MinHeight = 24,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                cancelBtn.Click += (_, _) => ctx.PluginsStore.CancelOfficialPluginInstall(official.PluginId);
                Grid.SetColumn(cancelBtn, 1);
                progressFooter.Children.Add(cancelBtn);
            }

            rootStack.Children.Add(progressFooter);
        }
        else
        {
            if (isFailed && !string.IsNullOrEmpty(official?.ErrorMessage))
            {
                rootStack.Children.Add(new TextBlock
                {
                    Text = official.ErrorMessage,
                    FontFamily = fontFamily,
                    FontSize = 11.5,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error),
                    TextWrapping = TextWrapping.Wrap,
                });
            }

            var isCtaEnabled = official is null
                || (official.Action != OfficialPluginAction.Installed
                    && official.Action != OfficialPluginAction.Starting
                    && official.Action != OfficialPluginAction.Busy
                    && official.Action != OfficialPluginAction.Incompatible);

            var ctaBtn = new Button
            {
                Content = cta,
                FontFamily = fontFamily,
                FontSize = 12.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnPrimary),
                Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                BorderThickness = new Thickness(0),
                CornerRadius = new CornerRadius(14),
                Padding = new Thickness(14, 6, 14, 6),
                MinHeight = 28,
                HorizontalAlignment = HorizontalAlignment.Right,
                IsEnabled = isCtaEnabled,
            };
            ctaBtn.Click += (_, _) =>
            {
                ctx.PluginsStore.CompleteCrossMouseNoticeAction();
                ctx.Router.Navigate(MainWindowRoute.Plugins);
                ctx.PluginsStore.ActivateOrInstallCrossMouse();
            };
            rootStack.Children.Add(ctaBtn);
        }

        return new Border
        {
            Margin = new Thickness(0, 8, 0, 0),
            Padding = new Thickness(16),
            CornerRadius = new CornerRadius(CardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(
                isOwned ? palette.Scheme.PrimaryContainer : palette.Ui.SectionCardBackground),
            BorderBrush = isOwned
                ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.28)
                : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            Child = rootStack,
        };
    }
}
