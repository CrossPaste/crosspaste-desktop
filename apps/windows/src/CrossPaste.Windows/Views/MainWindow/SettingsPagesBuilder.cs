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

internal sealed record SettingsPageContext(
    IUiDispatcher UiDispatcher,
    LocaleStore LocaleStore,
    SettingsStore SettingsStore,
    DevicesStore DevicesStore,
    ShortcutsStore ShortcutsStore,
    StorageStore StorageStore,
    NotificationStore NotificationStore,
    MainWindowRouter Router,
    ThemePalette Palette,
    nint OwnerHwnd,
    Func<XamlRoot?> GetXamlRoot,
    Action<double> OnPreviewSearchWindowHeight,
    Action OnEndSearchWindowHeightPreview,
    Action OnRebuildCurrentPage,
    Action<Action> RegisterCleanup,
    string? InitialSourceExclusionPatternDraft = null,
    bool ShowAutoDownloadUpdateSetting = true);

/// <summary>
/// Builds NativeAOT-compatible WinUI 3 views for all Main Window routes, matching Kotlin
/// <c>SettingsContentView.kt</c>, <c>AppearanceSettingsContentView.kt</c>,
/// <c>DesktopPasteboardSettingsContentView.kt</c>, <c>SourceControlContentView.kt</c>,
/// <c>DesktopNetworkSettingsContentView.kt</c>, <c>StorageSettingsContentView.kt</c>,
/// and <c>AboutContentView.kt</c> 1:1.
/// </summary>
internal static partial class SettingsPagesBuilder
{
    internal const string SourceExclusionPatternInputTag = "source-exclusion-pattern-input";

    private const double SectionCardCornerRadius = 12.0;
    private const double SettingRowMinHeight = 56.0;
    private const double SmallSettingRowMinHeight = 44.0;
    private const double DividerLeadingInset = 56.0;

    private static List<CrossPasteFontOption>? _cachedFonts;
    private static double? _pendingThemeSlideFromX;
    private static ThemeMode? _pendingThemeSlideTargetMode;
    private static DateTime _pendingThemeSlideTimestampUtc;

    public static UIElement BuildRouteContent(MainWindowRoute route, SettingsPageContext ctx) => route switch
    {
        MainWindowRoute.Devices => DevicesPagesBuilder.BuildDevicesRootPage(ctx),
        MainWindowRoute.LocalDeviceDetail => DevicesPagesBuilder.BuildLocalDeviceDetailPage(ctx),
        MainWindowRoute.DeviceDetail => DevicesPagesBuilder.BuildDeviceDetailPage(ctx, ctx.Router.CurrentParameter),
        MainWindowRoute.NearbyDeviceDetail => DevicesPagesBuilder.BuildNearbyDeviceDetailPage(ctx, ctx.Router.CurrentParameter),
        MainWindowRoute.Settings => BuildSettingsRoot(ctx),
        MainWindowRoute.AppearanceSettings => BuildAppearanceSettings(ctx),
        MainWindowRoute.PasteboardSettings => BuildPasteboardSettings(ctx),
        MainWindowRoute.SourceControl => BuildSourceControl(ctx),
        MainWindowRoute.NetworkSettings => BuildNetworkSettings(ctx),
        MainWindowRoute.StorageSettings => BuildStorageSettingsView(ctx),
        MainWindowRoute.About => BuildAboutView(ctx),
        MainWindowRoute.Share => BuildShareView(ctx),
        MainWindowRoute.ShortcutKeys => ShortcutsPagesBuilder.BuildShortcutKeysPage(ctx),
        MainWindowRoute.ImportData => BuildImportDataView(ctx),
        MainWindowRoute.ExportData => BuildExportDataView(ctx),
        _ => BuildSettingsRoot(ctx),
    };

    // =========================================================================
    // Settings Root (General + Clipboard)
    // =========================================================================

    private static UIElement BuildSettingsRoot(SettingsPageContext ctx)
    {
        var s = ctx.SettingsStore.Snapshot;
        var root = CreatePageStack();

        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("general"), topPadding: 0));

        var currentLocale = ctx.LocaleStore.Snapshot.Locale;
        var currentLanguageName = ctx.LocaleStore.SupportedLocales
            .FirstOrDefault(l => string.Equals(l.Code, currentLocale, StringComparison.OrdinalIgnoreCase))
            ?.DisplayName ?? ctx.LocaleStore.T("current_language");

        var languageRow = CreateNavRow(
            ctx,
            title: ctx.LocaleStore.T("language"),
            subtitle: currentLanguageName,
            icon: CrossPasteIcon.Language,
            iconColor: ctx.Palette.IconColors.Indigo,
            onClick: null);
        languageRow.Click += (_, _) => ShowLanguageFlyout(ctx, languageRow);

        var generalRows = new List<UIElement>
        {
            languageRow,
            CreateRowDivider(ctx),
            CreateNavRow(
                ctx,
                title: ctx.LocaleStore.T("appearance_settings"),
                subtitle: ctx.LocaleStore.T("appearance_settings_desc"),
                icon: CrossPasteIcon.Palette,
                iconColor: ctx.Palette.IconColors.Purple,
                onClick: () => ctx.Router.Navigate(MainWindowRoute.AppearanceSettings)),
            CreateRowDivider(ctx),
            CreateAsyncSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("launch_at_startup"),
                subtitle: null,
                icon: CrossPasteIcon.RocketLaunch,
                iconColor: ctx.Palette.IconColors.Rose,
                isSmall: false,
                getValue: () => ctx.SettingsStore.EffectiveAutoStartUp,
                isUpdating: () => ctx.SettingsStore.IsUpdatingAutoStartUp,
                onChangeAsync: (enabled, completion) =>
                    ctx.SettingsStore.UpdateAsync(new SettingsPatch(EnableAutoStartUp: enabled), completion)),
        };
        if (ctx.ShowAutoDownloadUpdateSetting)
        {
            generalRows.Add(CreateRowDivider(ctx));
            generalRows.Add(CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("auto_download_update"),
                subtitle: null,
                icon: CrossPasteIcon.Download,
                iconColor: ctx.Palette.IconColors.Green,
                isSmall: false,
                isOn: s.AutoDownloadUpdate,
                onChange: enabled => ctx.SettingsStore.Update(new SettingsPatch(AutoDownloadUpdate: enabled))));
        }
        generalRows.Add(CreateRowDivider(ctx));
        generalRows.Add(CreateNavRow(
            ctx,
            title: ctx.LocaleStore.T("about"),
            subtitle: $"v{s.AppVersion}",
            icon: CrossPasteIcon.Info,
            iconColor: ctx.Palette.IconColors.Blue,
            onClick: () => ctx.Router.Navigate(MainWindowRoute.About)));

        var generalCard = CreateSectionCard(ctx, generalRows);
        root.Children.Add(generalCard);

        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("pasteboard"), topPadding: 16));

        var pasteboardCard = CreateSectionCard(ctx,
        [
            CreateNavRow(
                ctx,
                title: ctx.LocaleStore.T("pasteboard_settings"),
                subtitle: ctx.LocaleStore.T("pasteboard_settings_desc"),
                icon: CrossPasteIcon.ContentPaste,
                iconColor: ctx.Palette.IconColors.Indigo,
                onClick: () => ctx.Router.Navigate(MainWindowRoute.PasteboardSettings)),
            CreateRowDivider(ctx),
            CreateNavRow(
                ctx,
                title: ctx.LocaleStore.T("network_settings"),
                subtitle: ctx.LocaleStore.T("network_settings_desc"),
                icon: CrossPasteIcon.Sync,
                iconColor: ctx.Palette.IconColors.Green,
                onClick: () => ctx.Router.Navigate(MainWindowRoute.NetworkSettings)),
            CreateRowDivider(ctx),
            CreateNavRow(
                ctx,
                title: ctx.LocaleStore.T("storage_settings"),
                subtitle: ctx.LocaleStore.T("storage_settings_desc"),
                icon: CrossPasteIcon.Storage,
                iconColor: ctx.Palette.IconColors.Amber,
                onClick: () => ctx.Router.Navigate(MainWindowRoute.StorageSettings)),
        ]);
        root.Children.Add(pasteboardCard);

        return WrapInScrollViewer(root);
    }

    private static void ShowLanguageFlyout(SettingsPageContext ctx, FrameworkElement anchor)
    {
        var menu = new MenuFlyout
        {
            Placement = FlyoutPlacementMode.BottomEdgeAlignedRight,
        };
        var currentCode = ctx.LocaleStore.Snapshot.Locale;
        foreach (var locale in ctx.LocaleStore.SupportedLocales)
        {
            var code = locale.Code;
            var item = new ToggleMenuFlyoutItem
            {
                Text = locale.DisplayName,
                IsChecked = string.Equals(code, currentCode, StringComparison.OrdinalIgnoreCase),
            };
            item.Click += (_, _) =>
            {
                try
                {
                    _ = ctx.LocaleStore.SetLocale(code);
                }
                catch (Exception ex)
                {
                    ctx.SettingsStore.LastErrorMessage = ex.Message;
                }
            };
            menu.Items.Add(item);
        }

        menu.ShowAt(anchor);
    }


    private static UIElement CreateCounterRow(
        SettingsPageContext ctx,
        string title,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        long value,
        long min,
        long? max,
        long step,
        string unit,
        Action<long> onChange)
    {
        var fontFamily = ResolveFont(ctx);
        var formattedValue = value.ToString(System.Globalization.CultureInfo.InvariantCulture);

        var counterTextBoxStyle = Application.Current.Resources["CrossPasteCounterTextBoxStyle"] as Style;
        var inputBox = new TextBox
        {
            Tag = $"counter-input:{title}",
            Style = counterTextBoxStyle,
            Text = formattedValue,
            FontFamily = fontFamily,
            FontSize = 13,
            MinWidth = 44,
            MaxWidth = 84,
            Height = 28,
            MinHeight = 28,
            Padding = new Thickness(6, 0, 2, 0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            TextAlignment = TextAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
        };

        void CommitDraft()
        {
            if (SyncSettingsSpec.TryParseCounterValue(inputBox.Text, min, max, out var parsed))
            {
                if (parsed != value)
                {
                    onChange(parsed);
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

        var minusBtn = new Button
        {
            Tag = $"counter-minus:{title}",
            Width = 28,
            Height = 28,
            MinWidth = 28,
            MinHeight = 28,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(6, 0, 0, 6),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsEnabled = SyncSettingsSpec.CanDecrement(value, min),
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Remove,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(
                    ctx.Palette.Scheme.OnSurface,
                    SyncSettingsSpec.CanDecrement(value, min) ? 1.0 : 0.38),
            },
        };
        minusBtn.Click += (_, _) =>
        {
            var next = SyncSettingsSpec.StepCounterValue(value, -step, min, max);
            if (next != value)
            {
                onChange(next);
            }
        };

        var plusBtn = new Button
        {
            Tag = $"counter-plus:{title}",
            Width = 28,
            Height = 28,
            MinWidth = 28,
            MinHeight = 28,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(0, 6, 6, 0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsEnabled = SyncSettingsSpec.CanIncrement(value, max),
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Add,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(
                    ctx.Palette.Scheme.OnSurface,
                    SyncSettingsSpec.CanIncrement(value, max) ? 1.0 : 0.38),
            },
        };
        plusBtn.Click += (_, _) =>
        {
            var next = SyncSettingsSpec.StepCounterValue(value, step, min, max);
            if (next != value)
            {
                onChange(next);
            }
        };

        var unitText = new TextBlock
        {
            Text = unit,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(2, 0, 6, 0),
        };

        var inner = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            VerticalAlignment = VerticalAlignment.Center,
        };
        inner.Children.Add(minusBtn);
        inner.Children.Add(new Border
        {
            Width = 1,
            Height = 20,
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OutlineVariant),
            VerticalAlignment = VerticalAlignment.Center,
        });
        inner.Children.Add(inputBox);
        inner.Children.Add(unitText);
        inner.Children.Add(new Border
        {
            Width = 1,
            Height = 20,
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OutlineVariant),
            VerticalAlignment = VerticalAlignment.Center,
        });
        inner.Children.Add(plusBtn);

        var pill = new Border
        {
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(1),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OutlineVariant),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Surface),
            VerticalAlignment = VerticalAlignment.Center,
            Child = inner,
        };

        return CreateRowBody(ctx, title, null, icon, iconColor, isSmall: true, pill);
    }


    // =========================================================================
    // Storage Settings, Import & Export
    // =========================================================================

    private static UIElement BuildStorageSettingsView(SettingsPageContext ctx)
    {
        var view = new StorageSettingsPageView(
            ctx.LocaleStore,
            ctx.SettingsStore,
            ctx.StorageStore,
            ctx.NotificationStore,
            ctx.OwnerHwnd,
            ctx.Palette);
        ctx.RegisterCleanup(view.Detach);
        return view;
    }

    private static UIElement BuildExportDataView(SettingsPageContext ctx)
    {
        var view = new ExportRoutePageView(
            ctx.LocaleStore,
            ctx.SettingsStore,
            ctx.StorageStore,
            ctx.NotificationStore,
            ctx.OwnerHwnd,
            ctx.Palette);
        ctx.RegisterCleanup(view.Detach);
        return view;
    }

    private static UIElement BuildImportDataView(SettingsPageContext ctx)
    {
        var view = new ImportRoutePageView(
            ctx.LocaleStore,
            ctx.SettingsStore,
            ctx.StorageStore,
            ctx.NotificationStore,
            ctx.OwnerHwnd,
            ctx.Palette);
        ctx.RegisterCleanup(view.Detach);
        return view;
    }


    // =========================================================================
    // Shared Setting Building Blocks
    // =========================================================================

    private static FontFamily ResolveFont(SettingsPageContext ctx) =>
        ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);

    private static StackPanel CreatePageStack() => new()
    {
        Orientation = Orientation.Vertical,
        Spacing = 8,
        Padding = new Thickness(16, 0, 16, 16),
    };

    private static ScrollViewer WrapInScrollViewer(UIElement content) => new()
    {
        HorizontalScrollMode = ScrollMode.Disabled,
        HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
        VerticalScrollMode = ScrollMode.Auto,
        VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        Content = content,
    };

    private static UIElement CreateSectionHeader(
        SettingsPageContext ctx,
        string title,
        double topPadding,
        string? infoTooltip = null)
    {
        var fontFamily = ResolveFont(ctx);
        var titleBlock = new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionTitleColor),
            VerticalAlignment = VerticalAlignment.Center,
        };

        if (string.IsNullOrWhiteSpace(infoTooltip))
        {
            titleBlock.Margin = new Thickness(8, topPadding, 8, 4);
            return titleBlock;
        }

        var row = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            Margin = new Thickness(8, topPadding, 8, 4),
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.Children.Add(titleBlock);

        var hoverBackground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.06);
        var transparentBackground = new SolidColorBrush(Colors.Transparent);
        var infoIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Info,
            IconSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionTitleColor),
            Opacity = 0.75,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var infoBadge = new Border
        {
            Width = 20,
            Height = 20,
            CornerRadius = new CornerRadius(10),
            Background = transparentBackground,
            Child = infoIcon,
            VerticalAlignment = VerticalAlignment.Center,
        };
        infoBadge.PointerEntered += (_, _) =>
        {
            infoBadge.Background = hoverBackground;
            infoIcon.Opacity = 1.0;
        };
        infoBadge.PointerExited += (_, _) =>
        {
            infoBadge.Background = transparentBackground;
            infoIcon.Opacity = 0.75;
        };
        infoBadge.PointerCanceled += (_, _) =>
        {
            infoBadge.Background = transparentBackground;
            infoIcon.Opacity = 0.75;
        };

        ToolTipService.SetToolTip(infoBadge, new ToolTip
        {
            Placement = PlacementMode.Bottom,
            Content = new TextBlock
            {
                Text = infoTooltip,
                FontFamily = fontFamily,
                FontSize = 12,
                TextWrapping = TextWrapping.Wrap,
                MaxWidth = 260,
            },
        });
        AutomationProperties.SetName(infoBadge, infoTooltip);

        row.Children.Add(infoBadge);
        return row;
    }

    private static Border CreateSectionCard(SettingsPageContext ctx, IReadOnlyList<UIElement> children)
    {
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };
        foreach (var child in children)
        {
            stack.Children.Add(child);
        }

        return new Border
        {
            CornerRadius = new CornerRadius(SectionCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = stack,
        };
    }

    private static Border CreateRowDivider(SettingsPageContext ctx, double leadingInset = DividerLeadingInset) => new()
    {
        Height = 1,
        Margin = new Thickness(leadingInset, 0, 0, 0),
        Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OutlineVariant),
    };

    private static Border CreateIconBadge(CrossPasteIcon icon, IconColorPair iconColor, bool isSmall)
    {
        var badgeSize = isSmall ? 28.0 : 32.0;
        var glyphSize = isSmall ? 16.0 : 18.0;
        var radius = isSmall ? 6.0 : 8.0;

        return new Border
        {
            Width = badgeSize,
            Height = badgeSize,
            CornerRadius = new CornerRadius(radius),
            Background = ThemeBrushHelper.BrushFromArgb(iconColor.BgColor),
            VerticalAlignment = VerticalAlignment.Center,
            Child = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = glyphSize,
                Foreground = ThemeBrushHelper.BrushFromArgb(iconColor.Color),
            },
        };
    }

    private static Grid CreateRowBody(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        bool isSmall,
        FrameworkElement? trailing,
        double? verticalPaddingOverride = null,
        double? minHeightOverride = null,
        double? textSpacingOverride = null)
    {
        var fontFamily = ResolveFont(ctx);
        var verticalPadding = verticalPaddingOverride ?? (isSmall ? 8.0 : 12.0);
        var grid = new Grid
        {
            ColumnSpacing = 12,
            MinHeight = minHeightOverride ?? (isSmall ? SmallSettingRowMinHeight : SettingRowMinHeight),
            Padding = new Thickness(16, verticalPadding, 16, verticalPadding),
        };

        var col = 0;
        if (icon is CrossPasteIcon ic && iconColor is IconColorPair pair)
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var badge = CreateIconBadge(ic, pair, isSmall);
            Grid.SetColumn(badge, col++);
            grid.Children.Add(badge);
        }

        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = textSpacingOverride ?? 3,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        if (!string.IsNullOrWhiteSpace(subtitle))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = subtitle,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                MaxLines = 2,
                TextTrimming = TextTrimming.CharacterEllipsis,
            });
        }
        Grid.SetColumn(textStack, col++);
        grid.Children.Add(textStack);

        if (trailing is not null)
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            Grid.SetColumn(trailing, col);
            grid.Children.Add(trailing);
        }

        return grid;
    }

    private static UIElement CreateCustomRow(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        bool isSmall,
        FrameworkElement? trailing)
    {
        return CreateRowBody(ctx, title, subtitle, icon, iconColor, isSmall, trailing);
    }

    private static Button CreateInteractiveRowButton(SettingsPageContext ctx, bool isSmall, UIElement content)
    {
        var btn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            VerticalContentAlignment = VerticalAlignment.Stretch,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            CornerRadius = new CornerRadius(0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            MinHeight = isSmall ? SmallSettingRowMinHeight : SettingRowMinHeight,
            Content = content,
        };
        btn.PointerEntered += (_, _) =>
            btn.Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.04);
        btn.PointerExited += (_, _) =>
            btn.Background = new SolidColorBrush(Colors.Transparent);
        return btn;
    }

    private static Button CreateNavRow(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        Action? onClick,
        bool isSmall = false)
    {
        var chevron = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ChevronRight,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };

        var body = CreateRowBody(ctx, title, subtitle, icon, iconColor, isSmall, chevron);
        var btn = CreateInteractiveRowButton(ctx, isSmall, body);
        if (onClick is not null)
        {
            btn.Click += (_, _) => onClick();
        }
        return btn;
    }

    private static UIElement CreateSwitchRow(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        bool isSmall,
        bool isOn,
        Action<bool> onChange)
    {
        return CreateSwitchRowWithResult(
            ctx,
            title,
            subtitle,
            icon,
            iconColor,
            isSmall,
            isOn,
            next =>
            {
                onChange(next);
                return true;
            });
    }

    private static UIElement CreateSwitchRowWithResult(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        bool isSmall,
        bool isOn,
        Func<bool, bool> onChange)
    {
        var suppress = false;
        var toggle = new ToggleSwitch
        {
            Tag = $"switch:{title}",
            IsOn = isOn,
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        toggle.Toggled += (_, _) =>
        {
            if (suppress)
            {
                return;
            }
            var next = toggle.IsOn;
            if (!onChange(next))
            {
                suppress = true;
                toggle.IsOn = !next;
                suppress = false;
            }
        };

        var body = CreateRowBody(ctx, title, subtitle, icon, iconColor, isSmall, toggle);
        var host = new Border
        {
            Background = new SolidColorBrush(Colors.Transparent),
            Child = body,
        };
        host.PointerEntered += (_, _) =>
            host.Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.04);
        host.PointerExited += (_, _) =>
            host.Background = new SolidColorBrush(Colors.Transparent);
        host.Tapped += (_, e) =>
        {
            if (e.OriginalSource is DependencyObject src && IsDescendantOf(src, toggle))
            {
                return;
            }
            var next = !toggle.IsOn;
            suppress = true;
            toggle.IsOn = next;
            suppress = false;
            if (!onChange(next))
            {
                suppress = true;
                toggle.IsOn = !next;
                suppress = false;
            }
        };
        return host;
    }

    /// <summary>
    /// Creates a switch row whose state update runs asynchronously off the WinUI STA thread
    /// (for example MSIX <c>StartupTask</c> broker RPCs). Pending value and busy state are sourced
    /// from <see cref="SettingsStore"/> so rebuilding or re-entering the Settings page preserves
    /// the pending toggle value and disabled state until completion.
    /// </summary>
    private static UIElement CreateAsyncSwitchRow(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        bool isSmall,
        Func<bool> getValue,
        Func<bool> isUpdating,
        Func<bool, Action<bool>, Task<bool>> onChangeAsync)
    {
        var suppress = false;
        var disposed = false;

        var toggle = new ToggleSwitch
        {
            Tag = $"switch:{title}",
            IsOn = getValue(),
            IsEnabled = !isUpdating(),
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
        };

        void SyncFromStore()
        {
            if (disposed)
            {
                return;
            }

            toggle.IsEnabled = !isUpdating();
            var targetValue = getValue();
            if (toggle.IsOn != targetValue)
            {
                suppress = true;
                toggle.IsOn = targetValue;
                suppress = false;
            }
        }

        ctx.SettingsStore.PendingUpdatesChanged += SyncFromStore;
        ctx.RegisterCleanup(() =>
        {
            disposed = true;
            ctx.SettingsStore.PendingUpdatesChanged -= SyncFromStore;
        });

        void CommitToggle(bool next)
        {
            if (isUpdating() || disposed)
            {
                SyncFromStore();
                return;
            }

            _ = onChangeAsync(next, _ => SyncFromStore());
        }

        toggle.Toggled += (_, _) =>
        {
            if (suppress)
            {
                return;
            }
            CommitToggle(toggle.IsOn);
        };

        var body = CreateRowBody(ctx, title, subtitle, icon, iconColor, isSmall, toggle);
        var host = new Border
        {
            Background = new SolidColorBrush(Colors.Transparent),
            Child = body,
        };
        host.PointerEntered += (_, _) =>
            host.Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.04);
        host.PointerExited += (_, _) =>
            host.Background = new SolidColorBrush(Colors.Transparent);
        host.Tapped += (_, e) =>
        {
            if (isUpdating() || disposed)
            {
                return;
            }
            if (e.OriginalSource is DependencyObject src && IsDescendantOf(src, toggle))
            {
                return;
            }
            var next = !toggle.IsOn;
            suppress = true;
            toggle.IsOn = next;
            suppress = false;
            CommitToggle(next);
        };
        return host;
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

    private static Button CreateTonalPillButton(
        SettingsPageContext ctx,
        string text,
        bool enabled,
        Action onClick)
    {
        var label = new TextBlock
        {
            Text = text,
            FontFamily = ResolveFont(ctx),
            FontSize = 12,
            FontWeight = FontWeights.Medium,
        };

        var btn = new Button
        {
            Height = 28,
            MinHeight = 28,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(14),
            BorderThickness = new Thickness(0),
            Content = label,
            VerticalAlignment = VerticalAlignment.Center,
        };
        UpdateTonalPillEnabled(ctx, btn, enabled);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private static void UpdateTonalPillEnabled(SettingsPageContext ctx, Button btn, bool enabled)
    {
        btn.IsEnabled = enabled;
        btn.Background = enabled
            ? ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SecondaryContainer)
            : ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.08);
        if (btn.Content is TextBlock tb)
        {
            tb.Foreground = enabled
                ? ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSecondaryContainer)
                : ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.38);
        }
    }

    private static Button CreateRemovalCircleButton(SettingsPageContext ctx, string tooltip, Action onClick)
    {
        var btn = new Button
        {
            Width = 28,
            Height = 28,
            MinWidth = 28,
            MinHeight = 28,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(14),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.ErrorContainer),
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Remove,
                IconSize = 16,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnErrorContainer),
            },
            VerticalAlignment = VerticalAlignment.Center,
        };
        ToolTipService.SetToolTip(btn, tooltip);
        btn.Click += (_, _) => onClick();
        return btn;
    }
}
