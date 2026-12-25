using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Foundation;
using Windows.System;

namespace CrossPaste.Windows;

internal static partial class SettingsPagesBuilder
{
    // =========================================================================
    // Network / Sync Settings
    // =========================================================================

    private static UIElement BuildNetworkSettings(SettingsPageContext ctx)
    {
        var s = ctx.SettingsStore.Snapshot;
        var root = CreatePageStack();
        var fontFamily = ResolveFont(ctx);
        var portText = SyncSettingsSpec.FormatPort(s.Port, ctx.LocaleStore.T("unknown"));

        // Section 1: Local devices (`NetworkSettingsContentView.kt`)
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("local_devices"), topPadding: 0));

        var localDeviceRows = new List<UIElement>
        {
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("allow_discovery_by_new_devices"),
                subtitle: null,
                icon: CrossPasteIcon.Visibility,
                iconColor: ctx.Palette.IconColors.Blue,
                isSmall: true,
                isOn: s.EnableDiscovery,
                onChange: enabled => ctx.SettingsStore.SetDiscoveryEnabled(enabled)),
            CreateRowDivider(ctx, leadingInset: 48),
        };

        if (s.UnresolvedLegacyNetworkInterfaces.Length > 0)
        {
            var warningNotice = new Grid
            {
                ColumnSpacing = 10,
                Padding = new Thickness(12, 10, 12, 10),
                Margin = new Thickness(16, 8, 16, 4),
                CornerRadius = new CornerRadius(8),
                Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.ErrorContainer),
            };
            warningNotice.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            warningNotice.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var warningIcon = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Warning,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnErrorContainer),
                VerticalAlignment = VerticalAlignment.Top,
                Margin = new Thickness(0, 1, 0, 0),
            };
            var warningText = new TextBlock
            {
                Text = ctx.LocaleStore.T(
                    "legacy_network_interface_reselect_message",
                    ("interfaces", string.Join(", ", s.UnresolvedLegacyNetworkInterfaces))),
                FontFamily = fontFamily,
                FontSize = 12,
                TextWrapping = TextWrapping.Wrap,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnErrorContainer),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(warningIcon, 0);
            Grid.SetColumn(warningText, 1);
            warningNotice.Children.Add(warningIcon);
            warningNotice.Children.Add(warningText);
            localDeviceRows.Add(warningNotice);
        }

        if (ctx.SettingsStore.IsLoadingNetworkInterfaces)
        {
            var loadingRow = new Grid
            {
                MinHeight = SmallSettingRowMinHeight,
                Padding = new Thickness(16, 8, 16, 8),
            };
            loadingRow.Children.Add(new ProgressRing
            {
                IsActive = true,
                Width = 16,
                Height = 16,
                HorizontalAlignment = HorizontalAlignment.Left,
                VerticalAlignment = VerticalAlignment.Center,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            });
            localDeviceRows.Add(loadingRow);
        }
        else if (ctx.SettingsStore.NetworkInterfaces.Count == 0)
        {
            var emptyInterfacesRow = new Grid
            {
                MinHeight = SmallSettingRowMinHeight,
                Padding = new Thickness(16, 8, 16, 8),
            };
            emptyInterfacesRow.Children.Add(new TextBlock
            {
                Text = ctx.LocaleStore.T("no_network_interface_available"),
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
                VerticalAlignment = VerticalAlignment.Center,
            });
            localDeviceRows.Add(emptyInterfacesRow);
        }
        else
        {
            var virtualLabel = ctx.LocaleStore.T("virtual");
            foreach (var info in ctx.SettingsStore.NetworkInterfaces)
            {
                var isChecked = s.UseNetworkInterfaces.Contains(info.Name, StringComparer.Ordinal);
                localDeviceRows.Add(BuildNetworkInterfaceCheckboxRow(ctx, info, virtualLabel, isChecked));
            }
        }

        localDeviceRows.Add(CreateRowDivider(ctx, leadingInset: 48));

        var portValue = new TextBlock
        {
            Text = portText,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };
        localDeviceRows.Add(CreateCustomRow(
            ctx,
            title: ctx.LocaleStore.T("port"),
            subtitle: null,
            icon: CrossPasteIcon.Power,
            iconColor: ctx.Palette.IconColors.Purple,
            isSmall: true,
            trailing: portValue));

        root.Children.Add(CreateSectionCard(ctx, localDeviceRows));

        // Section 2: Sync options (`NetworkSettingsContentView.kt` + `DesktopNetworkSettingsContentView.kt`)
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("sync_settings"), topPadding: 16));

        var syncOptionRows = new List<UIElement>
        {
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("encrypted_sync"),
                subtitle: null,
                icon: CrossPasteIcon.Shield,
                iconColor: ctx.Palette.IconColors.Green,
                isSmall: true,
                isOn: s.EnableEncryptSync,
                onChange: v => ctx.SettingsStore.Update(new SettingsPatch(EnableEncryptSync: v))),
            CreateRowDivider(ctx, leadingInset: 48),
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("sync_file_size_limit"),
                subtitle: null,
                icon: CrossPasteIcon.SyncAlt,
                iconColor: ctx.Palette.IconColors.Indigo,
                isSmall: true,
                isOn: s.EnabledSyncFileSizeLimit,
                onChange: v => ctx.SettingsStore.Update(new SettingsPatch(EnabledSyncFileSizeLimit: v))),
        };

        if (s.EnabledSyncFileSizeLimit)
        {
            syncOptionRows.Add(CreateRowDivider(ctx, leadingInset: 48));
            syncOptionRows.Add(CreateCounterRow(
                ctx,
                title: ctx.LocaleStore.T("max_sync_file_size"),
                icon: CrossPasteIcon.Docs,
                iconColor: ctx.Palette.IconColors.Red,
                value: s.MaxSyncFileSizeMib,
                min: SyncSettingsSpec.MinSyncFileSizeMib,
                max: SyncSettingsSpec.MaxSyncFileSizeMib,
                step: 1,
                unit: "MB",
                onChange: next => ctx.SettingsStore.Update(new SettingsPatch(MaxSyncFileSizeMib: next))));
        }

        syncOptionRows.Add(CreateRowDivider(ctx, leadingInset: 48));
        syncOptionRows.Add(CreateSwitchRow(
            ctx,
            title: ctx.LocaleStore.T("auto_pull_missed_pastes"),
            subtitle: null,
            icon: CrossPasteIcon.Sync,
            iconColor: ctx.Palette.IconColors.Blue,
            isSmall: true,
            isOn: s.EnableAutoPastePull,
            onChange: v => ctx.SettingsStore.Update(new SettingsPatch(EnableAutoPastePull: v))));

        if (s.EnableAutoPastePull)
        {
            syncOptionRows.Add(CreateRowDivider(ctx, leadingInset: 48));
            syncOptionRows.Add(CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("auto_pull_write_clipboard"),
                subtitle: null,
                icon: CrossPasteIcon.ContentPaste,
                iconColor: ctx.Palette.IconColors.Purple,
                isSmall: true,
                isOn: s.EnableAutoPullWriteClipboard,
                onChange: v => ctx.SettingsStore.Update(new SettingsPatch(EnableAutoPullWriteClipboard: v))));
        }

        syncOptionRows.Add(CreateRowDivider(ctx, leadingInset: 48));
        syncOptionRows.Add(CreateSwitchRow(
            ctx,
            title: ctx.LocaleStore.T("enable_clipboard_relay"),
            subtitle: null,
            icon: CrossPasteIcon.Share,
            iconColor: ctx.Palette.IconColors.Yellow,
            isSmall: true,
            isOn: s.EnableClipboardRelay,
            onChange: v => ctx.SettingsStore.Update(new SettingsPatch(EnableClipboardRelay: v))));

        root.Children.Add(CreateSectionCard(ctx, syncOptionRows));

        // Section 3: Sync content types (`NetworkSettingsContentView.kt` + `PasteTypeExt.kt`)
        root.Children.Add(CreateSectionHeader(
            ctx,
            ctx.LocaleStore.T("sync_content_types"),
            topPadding: 16,
            infoTooltip: ctx.LocaleStore.T("sync_content_types_desc")));

        var syncTypeRows = new List<UIElement>();
        for (var i = 0; i < SyncSettingsSpec.ContentTypeItems.Count; i++)
        {
            if (i > 0)
            {
                syncTypeRows.Add(CreateRowDivider(ctx, leadingInset: 48));
            }

            var item = SyncSettingsSpec.ContentTypeItems[i];
            syncTypeRows.Add(CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T(item.LocalizationKey),
                subtitle: null,
                icon: SyncContentTypeIcon(item.Kind),
                iconColor: SyncContentTypeIconColor(item.Kind, ctx.Palette.PasteTypeIcons),
                isSmall: true,
                isOn: SyncSettingsSpec.IsEnabled(item.Kind, s),
                onChange: enabled => ctx.SettingsStore.Update(SyncSettingsSpec.CreatePatch(item.Kind, enabled))));
        }

        root.Children.Add(CreateSectionCard(ctx, syncTypeRows));

        // Section 4: Blocked devices (`blacklist`)
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("blacklist"), topPadding: 16));
        var blocked = ctx.DevicesStore.IsAttached
            ? ctx.DevicesStore.Snapshot.BlockedDevices
            : ctx.SettingsStore.LoadBlockedDevices();
        if (blocked.Length == 0)
        {
            var emptyRow = new Grid
            {
                MinHeight = SmallSettingRowMinHeight,
                Padding = new Thickness(16, 8, 16, 8),
            };
            emptyRow.Children.Add(new TextBlock
            {
                Text = ctx.LocaleStore.T("no_blocked_devices"),
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
                VerticalAlignment = VerticalAlignment.Center,
            });
            root.Children.Add(CreateSectionCard(ctx, [emptyRow]));
        }
        else
        {
            var rows = new List<UIElement>();
            for (var i = 0; i < blocked.Length; i++)
            {
                if (i > 0)
                {
                    rows.Add(CreateRowDivider(ctx, leadingInset: 48));
                }

                var device = blocked[i];
                var unblockBtn = CreateTonalPillButton(
                    ctx,
                    ctx.LocaleStore.T("remove_blacklist"),
                    enabled: true,
                    onClick: () =>
                    {
                        if (ctx.DevicesStore.IsAttached)
                        {
                            ctx.DevicesStore.UnblockDevice(device.AppInstanceId);
                        }
                        else if (ctx.SettingsStore.UnblockDevice(device.AppInstanceId))
                        {
                            ctx.OnRebuildCurrentPage();
                        }
                    });
                rows.Add(CreateCustomRow(
                    ctx,
                    title: string.IsNullOrWhiteSpace(device.DeviceName) ? device.AppInstanceId : device.DeviceName,
                    subtitle: device.HostAddresses.FirstOrDefault() ?? device.PlatformDisplayName,
                    icon: CrossPasteIcon.Block,
                    iconColor: ctx.Palette.IconColors.Red,
                    isSmall: true,
                    trailing: unblockBtn));
            }
            root.Children.Add(CreateSectionCard(ctx, rows));
        }

        return WrapInScrollViewer(root);
    }

    private static CrossPasteIcon SyncContentTypeIcon(SyncContentTypeKind kind) => kind switch
    {
        SyncContentTypeKind.Text => CrossPasteIcon.Title,
        SyncContentTypeKind.Url => CrossPasteIcon.Link,
        SyncContentTypeKind.Html => CrossPasteIcon.Code,
        SyncContentTypeKind.Rtf => CrossPasteIcon.Article,
        SyncContentTypeKind.Image => CrossPasteIcon.Image,
        SyncContentTypeKind.File => CrossPasteIcon.Docs,
        SyncContentTypeKind.Color => CrossPasteIcon.Palette,
        _ => CrossPasteIcon.Title,
    };

    private static IconColorPair SyncContentTypeIconColor(
        SyncContentTypeKind kind,
        PasteTypeIconColorSet icons) => kind switch
    {
        SyncContentTypeKind.Text => icons.Text,
        SyncContentTypeKind.Url => icons.Url,
        SyncContentTypeKind.Html => icons.Html,
        SyncContentTypeKind.Rtf => icons.Rtf,
        SyncContentTypeKind.Image => icons.Image,
        SyncContentTypeKind.File => icons.File,
        SyncContentTypeKind.Color => icons.Color,
        _ => icons.Text,
    };

    /// <summary>
    /// 1:1 compact checkbox row matching Kotlin <c>SettingCheckboxView.kt</c> (<c>16×16</c> rounded
    /// checkbox, interface name + optional <c>VirtualBadge</c>, trailing CIDR, no per-item divider).
    /// </summary>
    private static UIElement BuildNetworkInterfaceCheckboxRow(
        SettingsPageContext ctx,
        NetworkInterfaceViewModel info,
        string virtualLabel,
        bool isChecked)
    {
        var fontFamily = ResolveFont(ctx);
        var cidr = SyncSettingsSpec.FormatCidr(info);

        var checkbox = new Border
        {
            Width = 16,
            Height = 16,
            CornerRadius = new CornerRadius(4),
            Background = isChecked
                ? ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary)
                : new SolidColorBrush(Colors.Transparent),
            BorderBrush = isChecked
                ? ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary)
                : ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Outline),
            BorderThickness = new Thickness(isChecked ? 0 : 1),
            VerticalAlignment = VerticalAlignment.Center,
            Child = isChecked
                ? new CrossPasteIconView
                {
                    Icon = CrossPasteIcon.Check,
                    IconSize = 12,
                    Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnPrimary),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                }
                : null,
        };

        var leftCluster = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        leftCluster.Children.Add(checkbox);
        leftCluster.Children.Add(new TextBlock
        {
            Text = info.Name,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            VerticalAlignment = VerticalAlignment.Center,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });

        if (info.IsLikelyVirtual)
        {
            leftCluster.Children.Add(new Border
            {
                Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SecondaryContainer),
                BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OutlineVariant),
                BorderThickness = new Thickness(1),
                CornerRadius = new CornerRadius(12),
                Padding = new Thickness(8, 2, 8, 2),
                VerticalAlignment = VerticalAlignment.Center,
                Child = new TextBlock
                {
                    Text = virtualLabel,
                    FontFamily = fontFamily,
                    FontSize = 11,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSecondaryContainer),
                },
            });
        }

        var cidrText = new TextBlock
        {
            Text = cidr,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
            HorizontalAlignment = HorizontalAlignment.Right,
        };

        var rowGrid = new Grid
        {
            MinHeight = SmallSettingRowMinHeight,
            Padding = new Thickness(16, 8, 16, 8),
            ColumnSpacing = 12,
        };
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(leftCluster, 0);
        Grid.SetColumn(cidrText, 1);
        rowGrid.Children.Add(leftCluster);
        rowGrid.Children.Add(cidrText);

        var rowButton = CreateInteractiveRowButton(ctx, isSmall: true, rowGrid);
        rowButton.Tag = $"iface:{info.Name}";
        AutomationProperties.SetName(rowButton, info.IsLikelyVirtual ? $"{info.Name} ({virtualLabel}) {cidr}" : $"{info.Name} {cidr}");
        rowButton.Click += (_, _) => ctx.SettingsStore.ToggleNetworkInterface(info.Name, !isChecked);
        return rowButton;
    }

    /// <summary>
    /// Unified bordered <c>[- | value unit | +]</c> editable counter row matching Kotlin <c>Counter.kt</c>
    /// and macOS <c>CrossPasteCounterControl</c>, supporting <see cref="long"/> values, whole-string
    /// validation, and overflow-safe ±step changes.
    /// </summary>
}
