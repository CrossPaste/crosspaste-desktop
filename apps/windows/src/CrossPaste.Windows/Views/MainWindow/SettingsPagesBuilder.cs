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
internal static class SettingsPagesBuilder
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
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("launch_at_startup"),
                subtitle: null,
                icon: CrossPasteIcon.RocketLaunch,
                iconColor: ctx.Palette.IconColors.Rose,
                isSmall: false,
                isOn: s.EnableAutoStartUp,
                onChange: enabled => ctx.SettingsStore.Update(new SettingsPatch(EnableAutoStartUp: enabled))),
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

    // =========================================================================
    // Appearance Settings (Theme, Font, Search Window Height + Live Preview, Paste Panel)
    // =========================================================================

    private static UIElement BuildAppearanceSettings(SettingsPageContext ctx)
    {
        var s = ctx.SettingsStore.Snapshot;
        var root = CreatePageStack();
        var fontFamily = ResolveFont(ctx);

        // Card 1: Theme + Font
        var themeRow = CreateCustomRow(
            ctx,
            title: ctx.LocaleStore.T("theme"),
            subtitle: null,
            icon: CrossPasteIcon.Palette,
            iconColor: ctx.Palette.IconColors.Purple,
            isSmall: false,
            trailing: BuildThemeModeSlider(ctx, s.ThemeMode));

        var currentFontDisplay = FontUriHelper.DisplayNameForUri(s.Font);
        var fontValueText = new TextBlock
        {
            Text = currentFontDisplay,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            MaxWidth = 144,
            VerticalAlignment = VerticalAlignment.Center,
        };
        var fontTrailing = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
        };
        fontTrailing.Children.Add(fontValueText);
        fontTrailing.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ChevronRight,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
        });

        var fontButton = CreateInteractiveRowButton(ctx, isSmall: false, CreateRowBody(
            ctx,
            title: ctx.LocaleStore.T("font"),
            subtitle: null,
            icon: CrossPasteIcon.FontDownload,
            iconColor: ctx.Palette.IconColors.Amber,
            isSmall: false,
            trailing: fontTrailing));
        fontButton.Click += (_, _) => ShowFontFlyout(ctx, fontButton);

        root.Children.Add(CreateSectionCard(ctx,
        [
            themeRow,
            CreateRowDivider(ctx),
            fontButton,
        ]));

        // Section 2: Search Window Height + live non-activating preview
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("search_window"), topPadding: 16));

        var initialHeight = Math.Clamp(
            (double)s.SearchWindowHeight,
            SearchWindowMetrics.MinHeight,
            SearchWindowMetrics.MaxHeight);

        var heightReadout = new TextBlock
        {
            Text = ((int)Math.Round(initialHeight)).ToString(),
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            Width = 32,
            TextAlignment = TextAlignment.End,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var heightSlider = new Slider
        {
            Minimum = SearchWindowMetrics.MinHeight,
            Maximum = SearchWindowMetrics.MaxHeight,
            StepFrequency = 1,
            SmallChange = 1,
            LargeChange = 10,
            Value = initialHeight,
            Width = 144,
            VerticalAlignment = VerticalAlignment.Center,
            IsThumbToolTipEnabled = false,
        };

        var previewHideTimer = new DispatcherTimer
        {
            Interval = TimeSpan.FromSeconds(3),
        };
        var commitDebounceTimer = new DispatcherTimer
        {
            Interval = TimeSpan.FromMilliseconds(220),
        };
        var pendingCommitHeight = (uint)Math.Round(initialHeight);
        var hasUncommittedHeight = false;
        var isPointerDragging = false;

        void CommitPendingHeight()
        {
            commitDebounceTimer.Stop();
            if (!hasUncommittedHeight)
            {
                return;
            }
            hasUncommittedHeight = false;
            if (ctx.SettingsStore.Snapshot.SearchWindowHeight != pendingCommitHeight)
            {
                ctx.SettingsStore.Update(new SettingsPatch(SearchWindowHeight: pendingCommitHeight));
            }
        }

        previewHideTimer.Tick += (_, _) =>
        {
            previewHideTimer.Stop();
            ctx.OnEndSearchWindowHeightPreview();
        };
        commitDebounceTimer.Tick += (_, _) =>
        {
            if (!isPointerDragging)
            {
                CommitPendingHeight();
            }
        };

        ctx.RegisterCleanup(() =>
        {
            isPointerDragging = false;
            previewHideTimer.Stop();
            commitDebounceTimer.Stop();
            CommitPendingHeight();
            ctx.OnEndSearchWindowHeightPreview();
        });

        heightSlider.AddHandler(
            UIElement.PointerPressedEvent,
            new PointerEventHandler((_, _) => isPointerDragging = true),
            handledEventsToo: true);
        heightSlider.AddHandler(
            UIElement.PointerReleasedEvent,
            new PointerEventHandler((_, _) =>
            {
                isPointerDragging = false;
                CommitPendingHeight();
            }),
            handledEventsToo: true);
        heightSlider.PointerCaptureLost += (_, _) =>
        {
            isPointerDragging = false;
            CommitPendingHeight();
        };
        heightSlider.ValueChanged += (_, args) =>
        {
            var rounded = (uint)Math.Clamp(
                Math.Round(args.NewValue),
                SearchWindowMetrics.MinHeight,
                SearchWindowMetrics.MaxHeight);
            heightReadout.Text = rounded.ToString();
            pendingCommitHeight = rounded;
            hasUncommittedHeight = true;

            ctx.OnPreviewSearchWindowHeight(rounded);
            previewHideTimer.Stop();
            previewHideTimer.Start();

            if (!isPointerDragging)
            {
                commitDebounceTimer.Stop();
                commitDebounceTimer.Start();
            }
        };
        heightSlider.KeyUp += (_, _) => CommitPendingHeight();
        heightSlider.LostFocus += (_, _) =>
        {
            isPointerDragging = false;
            CommitPendingHeight();
        };

        var heightTrailing = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        heightTrailing.Children.Add(heightSlider);
        heightTrailing.Children.Add(heightReadout);

        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateCustomRow(
                ctx,
                title: ctx.LocaleStore.T("search_window_height"),
                subtitle: null,
                icon: CrossPasteIcon.Height,
                iconColor: ctx.Palette.IconColors.Blue,
                isSmall: false,
                trailing: heightTrailing),
            CreateRowDivider(ctx),
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("search_window_animation"),
                subtitle: ctx.LocaleStore.T("search_window_animation_description"),
                icon: CrossPasteIcon.Animation,
                iconColor: ctx.Palette.IconColors.Violet,
                isSmall: false,
                isOn: s.EnableSearchWindowAnimation,
                onChange: enabled => ctx.SettingsStore.Update(new SettingsPatch(EnableSearchWindowAnimation: enabled))),
            CreateRowDivider(ctx),
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("search_window_cover_taskbar"),
                subtitle: ctx.LocaleStore.T("search_window_cover_taskbar_desc"),
                icon: CrossPasteIcon.DesktopWindows,
                iconColor: ctx.Palette.IconColors.Indigo,
                isSmall: false,
                isOn: s.SearchWindowCoverTaskbar,
                onChange: cover => ctx.SettingsStore.Update(new SettingsPatch(SearchWindowCoverTaskbar: cover))),
        ]));

        // Section 3: Paste Panel (no macOS Dock section on Windows, matching Kotlin `if (platform.isMacos())`)
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("paste_panel"), topPadding: 16));

        var buttonSizeControl = BuildSegmentedControl(
            ctx,
            options:
            [
                (PastePanelButtonSize.Normal, ctx.LocaleStore.T("paste_panel_button_size_normal")),
                (PastePanelButtonSize.Small, ctx.LocaleStore.T("paste_panel_button_size_small")),
            ],
            selected: s.PastePanelButtonSize,
            onSelect: size => ctx.SettingsStore.Update(new SettingsPatch(PastePanelButtonSize: size)));

        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("show_paste_panel_button"),
                subtitle: ctx.LocaleStore.T("show_paste_panel_button_description"),
                icon: CrossPasteIcon.SmartButton,
                iconColor: ctx.Palette.IconColors.Indigo,
                isSmall: false,
                isOn: s.ShowPastePanelButton,
                onChange: shown => ctx.SettingsStore.Update(new SettingsPatch(ShowPastePanelButton: shown))),
            CreateRowDivider(ctx),
            CreateCustomRow(
                ctx,
                title: ctx.LocaleStore.T("paste_panel_button_size"),
                subtitle: null,
                icon: CrossPasteIcon.PhotoSizeSelectSmall,
                iconColor: ctx.Palette.IconColors.Amber,
                isSmall: false,
                trailing: buttonSizeControl),
        ]));

        return WrapInScrollViewer(root);
    }

    private static FrameworkElement BuildThemeModeSlider(SettingsPageContext ctx, ThemeMode selectedMode)
    {
        var modes = new (ThemeMode Mode, CrossPasteIcon Icon, string LabelKey)[]
        {
            (ThemeMode.Light, CrossPasteIcon.LightMode, "light"),
            (ThemeMode.System, CrossPasteIcon.Routine, "system"),
            (ThemeMode.Dark, CrossPasteIcon.DarkMode, "dark"),
        };

        var targetX = ThemeModeSliderMetrics.ThumbOffsetX(selectedMode);
        double? animateFromX = null;
        if (_pendingThemeSlideFromX is double pendingFrom
            && _pendingThemeSlideTargetMode == selectedMode
            && (DateTime.UtcNow - _pendingThemeSlideTimestampUtc) < TimeSpan.FromSeconds(1)
            && Math.Abs(pendingFrom - targetX) > 0.5)
        {
            animateFromX = pendingFrom;
        }
        _pendingThemeSlideFromX = null;
        _pendingThemeSlideTargetMode = null;

        var thumbTransform = new TranslateTransform
        {
            X = animateFromX ?? targetX,
        };

        var thumb = new Border
        {
            Width = ThemeModeSliderMetrics.CellWidth,
            Height = ThemeModeSliderMetrics.ThumbHeight,
            CornerRadius = new CornerRadius(ThemeModeSliderMetrics.ThumbCornerRadius),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Center,
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            IsHitTestVisible = false,
            RenderTransform = thumbTransform,
        };

        if (animateFromX is double startX)
        {
            Storyboard? activeStoryboard = null;
            RoutedEventHandler? onLoaded = null;
            onLoaded = (_, _) =>
            {
                thumb.Loaded -= onLoaded;
                var anim = new DoubleAnimation
                {
                    From = startX,
                    To = targetX,
                    Duration = new Duration(TimeSpan.FromMilliseconds(ThemeModeSliderMetrics.SlideDurationMs)),
                    EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut },
                    EnableDependentAnimation = true,
                };
                var storyboard = new Storyboard();
                storyboard.Children.Add(anim);
                Storyboard.SetTarget(anim, thumbTransform);
                Storyboard.SetTargetProperty(anim, "X");
                storyboard.Completed += (_, _) => thumbTransform.X = targetX;
                activeStoryboard = storyboard;
                storyboard.Begin();
            };
            thumb.Loaded += onLoaded;
            ctx.RegisterCleanup(() =>
            {
                thumb.Loaded -= onLoaded;
                activeStoryboard?.Stop();
            });
        }

        var plainButtonStyle = Application.Current.Resources["CrossPastePlainButtonStyle"] as Style;
        var cellsPanel = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 0,
        };

        foreach (var (mode, icon, labelKey) in modes)
        {
            var isSelected = mode == selectedMode;
            var iconBrush = ThemeBrushHelper.BrushFromArgb(
                isSelected ? ctx.Palette.Scheme.OnPrimary : ctx.Palette.Scheme.OnSurfaceVariant);
            var iconView = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 18,
                Foreground = iconBrush,
            };

            var capturedMode = mode;
            var cell = new Button
            {
                Style = plainButtonStyle,
                Width = ThemeModeSliderMetrics.CellWidth,
                Height = ThemeModeSliderMetrics.ThumbHeight,
                CornerRadius = new CornerRadius(ThemeModeSliderMetrics.ThumbCornerRadius),
                Content = iconView,
            };
            AutomationProperties.SetName(cell, ctx.LocaleStore.T(labelKey));
            cell.Click += (_, _) =>
            {
                if (capturedMode == selectedMode)
                {
                    return;
                }

                _pendingThemeSlideFromX = thumbTransform.X;
                _pendingThemeSlideTargetMode = capturedMode;
                _pendingThemeSlideTimestampUtc = DateTime.UtcNow;
                ctx.SettingsStore.Update(new SettingsPatch(ThemeMode: capturedMode));
            };
            cellsPanel.Children.Add(cell);
        }

        var trackContent = new Grid
        {
            Width = ThemeModeSliderMetrics.CellWidth * ThemeModeSliderMetrics.ModeCount,
            Height = ThemeModeSliderMetrics.ThumbHeight,
        };
        trackContent.Children.Add(thumb);
        trackContent.Children.Add(cellsPanel);

        return new Border
        {
            Width = ThemeModeSliderMetrics.TrackWidth,
            Height = ThemeModeSliderMetrics.TrackHeight,
            Padding = new Thickness(ThemeModeSliderMetrics.TrackPadding),
            CornerRadius = new CornerRadius(ThemeModeSliderMetrics.TrackCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SurfaceContainerHighest),
            Child = trackContent,
        };
    }

    private static FrameworkElement BuildSegmentedControl<T>(
        SettingsPageContext ctx,
        IReadOnlyList<(T Value, string Label)> options,
        T selected,
        Action<T> onSelect) where T : notnull
    {
        var fontFamily = ResolveFont(ctx);
        var grid = new Grid { Width = 144 };
        for (var i = 0; i < options.Count; i++)
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        }

        for (var i = 0; i < options.Count; i++)
        {
            var (value, label) = options[i];
            var isSelected = EqualityComparer<T>.Default.Equals(value, selected);
            var captured = value;
            var btn = new Button
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Height = 28,
                MinHeight = 28,
                Padding = new Thickness(6, 0, 6, 0),
                CornerRadius = new CornerRadius(14),
                BorderThickness = new Thickness(0),
                Background = isSelected
                    ? ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary)
                    : new SolidColorBrush(Colors.Transparent),
                Content = new TextBlock
                {
                    Text = label,
                    FontFamily = fontFamily,
                    FontSize = 12,
                    FontWeight = isSelected ? FontWeights.Medium : FontWeights.Normal,
                    Foreground = ThemeBrushHelper.BrushFromArgb(
                        isSelected ? ctx.Palette.Scheme.OnPrimary : ctx.Palette.Scheme.OnSurfaceVariant),
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    MaxLines = 1,
                },
            };
            btn.Click += (_, _) => onSelect(captured);
            Grid.SetColumn(btn, i);
            grid.Children.Add(btn);
        }

        return new Border
        {
            Padding = new Thickness(2),
            CornerRadius = new CornerRadius(16),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SurfaceContainerHighest),
            Child = grid,
        };
    }

    private static void ShowFontFlyout(SettingsPageContext ctx, FrameworkElement anchor)
    {
        _cachedFonts ??= FontUriHelper.BuildSelectableFonts(Win32Interop.EnumerateSystemFontFamilies());
        var currentOption = FontUriHelper.ResolveOption(ctx.SettingsStore.Snapshot.Font, _cachedFonts);

        var listStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
        };

        var flyout = new Flyout
        {
            Placement = FlyoutPlacementMode.BottomEdgeAlignedRight,
        };

        foreach (var option in _cachedFonts)
        {
            var isSelected = string.Equals(option.Id, currentOption.Id, StringComparison.Ordinal);
            var rowGrid = new Grid { ColumnSpacing = 8 };
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var nameBlock = new TextBlock
            {
                Text = option.Name,
                FontFamily = string.IsNullOrEmpty(option.FamilyName)
                    ? FontFamily.XamlAutoFontFamily
                    : new FontFamily(option.FamilyName),
                FontSize = 13,
                Foreground = ThemeBrushHelper.BrushFromArgb(
                    isSelected ? ctx.Palette.Scheme.OnSecondaryContainer : ctx.Palette.Scheme.OnSurface),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(nameBlock, 0);
            rowGrid.Children.Add(nameBlock);

            if (isSelected)
            {
                var check = new CrossPasteIconView
                {
                    Icon = CrossPasteIcon.Check,
                    IconSize = 14,
                    Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSecondaryContainer),
                    VerticalAlignment = VerticalAlignment.Center,
                };
                Grid.SetColumn(check, 1);
                rowGrid.Children.Add(check);
            }

            var capturedUri = option.Uri;
            var itemBtn = new Button
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Height = 32,
                Padding = new Thickness(10, 0, 10, 0),
                CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(0),
                Background = isSelected
                    ? ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SecondaryContainer)
                    : new SolidColorBrush(Colors.Transparent),
                Content = rowGrid,
            };
            itemBtn.Click += (_, _) =>
            {
                flyout.Hide();
                ctx.SettingsStore.Update(new SettingsPatch(Font: capturedUri));
            };
            listStack.Children.Add(itemBtn);
        }

        flyout.Content = new ScrollViewer
        {
            Width = 220,
            MaxHeight = 256,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = listStack,
        };
        flyout.ShowAt(anchor);
    }

    // =========================================================================
    // Pasteboard / Recording Settings
    // =========================================================================

    private static UIElement BuildPasteboardSettings(SettingsPageContext ctx)
    {
        var s = ctx.SettingsStore.Snapshot;
        var root = CreatePageStack();

        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("recording"), topPadding: 0));

        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("clipboard_monitoring"),
                subtitle: null,
                icon: CrossPasteIcon.ContentPaste,
                iconColor: ctx.Palette.IconColors.Blue,
                isSmall: false,
                isOn: s.EnablePasteboardListening,
                onChange: enabled =>
                {
                    if (ctx.SettingsStore.Update(new SettingsPatch(EnablePasteboardListening: enabled))
                        && ctx.SettingsStore.Snapshot.EnableSoundEffect)
                    {
                        Win32Interop.PlayToggleSound(enabled);
                    }
                }),
            CreateRowDivider(ctx),
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("url_preview"),
                subtitle: ctx.LocaleStore.T("url_preview_desc"),
                icon: CrossPasteIcon.Link,
                iconColor: ctx.Palette.IconColors.Indigo,
                isSmall: false,
                isOn: s.EnableUrlPreview,
                onChange: enabled => ctx.SettingsStore.Update(new SettingsPatch(EnableUrlPreview: enabled))),
            CreateRowDivider(ctx),
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("sound_effect"),
                subtitle: null,
                icon: CrossPasteIcon.MusicNote,
                iconColor: ctx.Palette.IconColors.Red,
                isSmall: false,
                isOn: s.EnableSoundEffect,
                onChange: enabled => ctx.SettingsStore.Update(new SettingsPatch(EnableSoundEffect: enabled))),
            CreateRowDivider(ctx),
            CreateNavRow(
                ctx,
                title: ctx.LocaleStore.T("source_control_settings"),
                subtitle: ctx.LocaleStore.T("source_control_settings_desc"),
                icon: CrossPasteIcon.Block,
                iconColor: ctx.Palette.IconColors.Red,
                onClick: () => ctx.Router.Navigate(MainWindowRoute.SourceControl)),
        ]));

        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("pasting"), topPadding: 16));

        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("paste_primary_type_only"),
                subtitle: ctx.LocaleStore.T("paste_primary_type_only_desc"),
                icon: CrossPasteIcon.Stacks,
                iconColor: ctx.Palette.IconColors.Amber,
                isSmall: false,
                isOn: s.PastePrimaryTypeOnly,
                onChange: enabled => ctx.SettingsStore.Update(new SettingsPatch(PastePrimaryTypeOnly: enabled))),
            CreateRowDivider(ctx),
            CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T("legacy_app_compatibility"),
                subtitle: null,
                icon: CrossPasteIcon.DesktopWindows,
                iconColor: ctx.Palette.IconColors.Indigo,
                isSmall: false,
                isOn: s.LegacySoftwareCompatibility,
                onChange: enabled => ctx.SettingsStore.Update(new SettingsPatch(LegacySoftwareCompatibility: enabled))),
        ]));

        return WrapInScrollViewer(root);
    }

    // =========================================================================
    // Source Control (Excluded Apps + Substring Match Rules)
    // =========================================================================

    private static UIElement BuildSourceControl(SettingsPageContext ctx)
    {
        var s = ctx.SettingsStore.Snapshot;
        var root = CreatePageStack();
        var fontFamily = ResolveFont(ctx);

        // Card 1: Add app to exclusion list
        var addAppBtn = CreateTonalPillButton(
            ctx,
            ctx.LocaleStore.T("add"),
            enabled: true,
            onClick: () => _ = ShowSourceExclusionPickerDialogAsync(ctx));
        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateCustomRow(
                ctx,
                title: ctx.LocaleStore.T("source_exclusion_add_app"),
                subtitle: ctx.LocaleStore.T("source_exclusion_add_app_desc"),
                icon: CrossPasteIcon.Add,
                iconColor: ctx.Palette.IconColors.Green,
                isSmall: false,
                trailing: addAppBtn),
        ]));

        // Card 2: Substring match rules
        var patternItems = new List<UIElement>
        {
            CreateCustomRow(
                ctx,
                title: ctx.LocaleStore.T("source_exclusion_patterns"),
                subtitle: ctx.LocaleStore.T("source_exclusion_patterns_desc"),
                icon: CrossPasteIcon.Search,
                iconColor: ctx.Palette.IconColors.Blue,
                isSmall: false,
                trailing: null),
        };

        var initialPatternDraft = ctx.InitialSourceExclusionPatternDraft ?? string.Empty;
        var patternInput = new TextBox
        {
            Tag = SourceExclusionPatternInputTag,
            Text = initialPatternDraft,
            PlaceholderText = ctx.LocaleStore.T("source_exclusion_pattern_hint"),
            FontFamily = fontFamily,
            FontSize = 13,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Button? addPatternBtn = null;

        void SubmitPattern()
        {
            var value = patternInput.Text?.Trim();
            if (string.IsNullOrEmpty(value))
            {
                return;
            }
            patternInput.Text = string.Empty;
            _ = ctx.SettingsStore.AddSourceExclusionPattern(value);
        }

        addPatternBtn = CreateTonalPillButton(
            ctx,
            ctx.LocaleStore.T("add"),
            enabled: !string.IsNullOrWhiteSpace(initialPatternDraft),
            onClick: SubmitPattern);
        patternInput.TextChanged += (_, _) =>
        {
            var canSubmit = !string.IsNullOrWhiteSpace(patternInput.Text);
            UpdateTonalPillEnabled(ctx, addPatternBtn, canSubmit);
        };
        patternInput.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                SubmitPattern();
            }
        };

        var inputGrid = new Grid
        {
            ColumnSpacing = 12,
            Padding = new Thickness(DividerLeadingInset, 0, 16, 16),
        };
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(patternInput, 0);
        Grid.SetColumn(addPatternBtn, 1);
        inputGrid.Children.Add(patternInput);
        inputGrid.Children.Add(addPatternBtn);
        patternItems.Add(inputGrid);

        foreach (var pattern in s.SourceExclusionPatterns)
        {
            var captured = pattern;
            patternItems.Add(CreateRowDivider(ctx));

            var rowGrid = new Grid
            {
                ColumnSpacing = 12,
                Padding = new Thickness(16, 8, 16, 8),
            };
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var icon = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Search,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
            var label = new TextBlock
            {
                Text = captured,
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var removeBtn = CreateRemovalCircleButton(
                ctx,
                ctx.LocaleStore.T("source_exclusion_remove"),
                () => ctx.SettingsStore.RemoveSourceExclusionPattern(captured));

            Grid.SetColumn(icon, 0);
            Grid.SetColumn(label, 1);
            Grid.SetColumn(removeBtn, 2);
            rowGrid.Children.Add(icon);
            rowGrid.Children.Add(label);
            rowGrid.Children.Add(removeBtn);
            patternItems.Add(rowGrid);
        }

        root.Children.Add(CreateSectionCard(ctx, patternItems));

        // Card 3: Excluded apps list
        if (s.SourceExclusions.Length == 0)
        {
            root.Children.Add(new TextBlock
            {
                Text = ctx.LocaleStore.T("source_exclusion_empty"),
                FontFamily = fontFamily,
                FontSize = 13,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
                TextAlignment = TextAlignment.Center,
                TextWrapping = TextWrapping.Wrap,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Margin = new Thickness(0, 16, 0, 16),
            });
        }
        else
        {
            var excludedItems = new List<UIElement>();
            for (var i = 0; i < s.SourceExclusions.Length; i++)
            {
                if (i > 0)
                {
                    excludedItems.Add(CreateRowDivider(ctx));
                }

                var source = s.SourceExclusions[i];
                var rowGrid = new Grid
                {
                    ColumnSpacing = 12,
                    Padding = new Thickness(16, 8, 16, 8),
                };
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                var appIcon = CreateSourceAppIcon(ctx, source, size: 28);
                var label = new TextBlock
                {
                    Text = source,
                    FontFamily = fontFamily,
                    FontSize = 14,
                    Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    MaxLines = 1,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                var removeBtn = CreateRemovalCircleButton(
                    ctx,
                    ctx.LocaleStore.T("source_exclusion_remove"),
                    () => ctx.SettingsStore.RemoveSourceExclusion(source));

                Grid.SetColumn(appIcon, 0);
                Grid.SetColumn(label, 1);
                Grid.SetColumn(removeBtn, 2);
                rowGrid.Children.Add(appIcon);
                rowGrid.Children.Add(label);
                rowGrid.Children.Add(removeBtn);
                excludedItems.Add(rowGrid);
            }

            root.Children.Add(CreateSectionCard(ctx, excludedItems));
        }

        return WrapInScrollViewer(root);
    }

    private static async Task ShowSourceExclusionPickerDialogAsync(SettingsPageContext ctx)
    {
        var xamlRoot = ctx.GetXamlRoot();
        if (xamlRoot is null)
        {
            return;
        }

        var fontFamily = ResolveFont(ctx);
        var exclusions = ctx.SettingsStore.Snapshot.SourceExclusions;
        var candidates = await Task.Run(() =>
        {
            var history = ctx.SettingsStore.DistinctPasteSources();
            var running = Win32Interop.EnumerateRunningAppNames();
            return SourceExclusionHelper.MergeCandidates(history, running, exclusions);
        });

        var hostElement = xamlRoot.Content as FrameworkElement;
        var initialIsDark = hostElement is not null
            ? hostElement.ActualTheme == ElementTheme.Dark
            : ctx.Palette.IsDark;
        var initialPalette = initialIsDark == ctx.Palette.IsDark
            ? ctx.Palette
            : ThemePaletteHelper.Resolve(initialIsDark ? ThemeMode.Dark : ThemeMode.Light, initialIsDark);

        var body = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 12,
            Width = 340,
        };

        var descBlock = new TextBlock
        {
            Text = ctx.LocaleStore.T("source_exclusion_pick_desc"),
            FontFamily = fontFamily,
            FontSize = 13,
            TextWrapping = TextWrapping.Wrap,
        };
        body.Children.Add(descBlock);

        ContentDialog? dialog = null;
        TextBlock? emptyBlock = null;
        Border? listBorder = null;
        var candidateLabels = new List<TextBlock>();
        var fallbackIconTiles = new List<(Border Tile, CrossPasteIconView Icon)>();

        if (candidates.Count == 0)
        {
            emptyBlock = new TextBlock
            {
                Text = ctx.LocaleStore.T("source_exclusion_no_candidates"),
                FontFamily = fontFamily,
                FontSize = 13,
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 6, 0, 6),
            };
            body.Children.Add(emptyBlock);
        }
        else
        {
            var listStack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 2 };
            foreach (var candidate in candidates)
            {
                var captured = candidate;
                var rowContent = new StackPanel
                {
                    Orientation = Orientation.Horizontal,
                    Spacing = 12,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                var appIcon = CreateSourceAppIcon(ctx, captured, size: 24);
                if (appIcon is Border tile && tile.Child is CrossPasteIconView fallbackIcon)
                {
                    fallbackIconTiles.Add((tile, fallbackIcon));
                }
                rowContent.Children.Add(appIcon);

                var candidateLabel = new TextBlock
                {
                    Text = captured,
                    FontFamily = fontFamily,
                    FontSize = 14,
                    TextTrimming = TextTrimming.CharacterEllipsis,
                    MaxLines = 1,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                candidateLabels.Add(candidateLabel);
                rowContent.Children.Add(candidateLabel);

                var btn = new Button
                {
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                    HorizontalContentAlignment = HorizontalAlignment.Left,
                    Padding = new Thickness(12, 8, 12, 8),
                    BorderThickness = new Thickness(0),
                    Background = new SolidColorBrush(Colors.Transparent),
                    CornerRadius = new CornerRadius(6),
                    Content = rowContent,
                };
                btn.Click += (_, _) =>
                {
                    dialog?.Hide();
                    ctx.SettingsStore.AddSourceExclusion(captured);
                };
                listStack.Children.Add(btn);
            }

            listBorder = new Border
            {
                CornerRadius = new CornerRadius(10),
                Padding = new Thickness(4),
                Child = new ScrollViewer
                {
                    MaxHeight = 240,
                    VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                    Content = listStack,
                },
            };
            body.Children.Add(listBorder);
        }

        void ApplyDialogTheme(ThemePalette palette)
        {
            var mutedBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant);
            var primaryTextBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface);
            descBlock.Foreground = mutedBrush;
            if (emptyBlock is not null)
            {
                emptyBlock.Foreground = mutedBrush;
            }
            if (listBorder is not null)
            {
                listBorder.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHigh);
            }
            foreach (var label in candidateLabels)
            {
                label.Foreground = primaryTextBrush;
            }
            if (fallbackIconTiles.Count > 0)
            {
                var tileBg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest);
                foreach (var (tile, icon) in fallbackIconTiles)
                {
                    tile.Background = tileBg;
                    icon.Foreground = mutedBrush;
                }
            }
        }

        ApplyDialogTheme(initialPalette);

        dialog = new ContentDialog
        {
            XamlRoot = xamlRoot,
            Title = ctx.LocaleStore.T("source_exclusion_pick_title"),
            Content = body,
            PrimaryButtonText = ctx.LocaleStore.T("source_exclusion_browse"),
            CloseButtonText = ctx.LocaleStore.T("cancel"),
            DefaultButton = ContentDialogButton.Close,
            RequestedTheme = initialIsDark ? ElementTheme.Dark : ElementTheme.Light,
        };

        TypedEventHandler<FrameworkElement, object>? onActualThemeChanged = null;
        if (hostElement is not null)
        {
            onActualThemeChanged = (sender, _) =>
            {
                var nextIsDark = sender.ActualTheme == ElementTheme.Dark;
                dialog.RequestedTheme = sender.ActualTheme;
                ApplyDialogTheme(ThemePaletteHelper.Resolve(nextIsDark ? ThemeMode.Dark : ThemeMode.Light, nextIsDark));
            };
            hostElement.ActualThemeChanged += onActualThemeChanged;
        }

        ContentDialogResult result;
        try
        {
            result = await dialog.ShowAsync();
        }
        finally
        {
            if (hostElement is not null && onActualThemeChanged is not null)
            {
                hostElement.ActualThemeChanged -= onActualThemeChanged;
            }
        }
        if (result == ContentDialogResult.Primary)
        {
            var picked = Win32Interop.PickExecutableFile(ctx.OwnerHwnd);
            if (!string.IsNullOrEmpty(picked))
            {
                var resolved = SourceExclusionHelper.ResolveExeSourceName(picked);
                if (!string.IsNullOrEmpty(resolved))
                {
                    ctx.SettingsStore.AddSourceExclusion(resolved);
                }
                else
                {
                    ctx.NotificationStore.PushLocal(
                        title: ctx.LocaleStore.T("source_exclusion_add_app_invalid"),
                        message: ctx.LocaleStore.T("source_exclusion_add_app_invalid_desc"),
                        messageType: NotificationMessageType.Error);
                }
            }
        }
    }

    private static FrameworkElement CreateSourceAppIcon(SettingsPageContext ctx, string source, double size)
    {
        var cachedPath = ctx.SettingsStore.ResolveSourceIconPath(source);
        if (!string.IsNullOrEmpty(cachedPath) && File.Exists(cachedPath))
        {
            try
            {
                return new Border
                {
                    Width = size,
                    Height = size,
                    CornerRadius = new CornerRadius(6),
                    Child = new Image
                    {
                        Width = size,
                        Height = size,
                        Stretch = Stretch.UniformToFill,
                        Source = new BitmapImage(new Uri(cachedPath)),
                    },
                };
            }
            catch
            {
                // Fall back to monochrome icon tile below.
            }
        }

        return new Border
        {
            Width = size,
            Height = size,
            CornerRadius = new CornerRadius(6),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.SurfaceContainerHighest),
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.DesktopWindows,
                IconSize = size * 0.6,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            },
        };
    }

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
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("sync_content_types"), topPadding: 16));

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
    // About Page
    // =========================================================================

    private static UIElement BuildAboutView(SettingsPageContext ctx)
    {
        var s = ctx.SettingsStore.Snapshot;
        var fontFamily = ResolveFont(ctx);

        // Mirror macOS `AboutSettingsView` (`VStack(spacing: 0)`) with compact Windows typography
        // spacing so all sections (brand, resources, support, footer) fit cleanly within the
        // 636 epx default content pane without vertical scrolling, while retaining an Auto
        // ScrollViewer fallback for clamped short screens.
        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
            Padding = new Thickness(16, 0, 16, 0),
        };

        // Brand section
        var brandStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 4, 0, 12),
        };

        var logoView = new AnimatedCrossPasteLogoView(
            ctx.Palette.BrandGradient,
            size: 60,
            onDebugToggle: () => ctx.SettingsStore.Update(
                new SettingsPatch(EnableDebugMode: !ctx.SettingsStore.Snapshot.EnableDebugMode)));
        ctx.RegisterCleanup(logoView.Detach);
        brandStack.Children.Add(logoView);

        brandStack.Children.Add(new TextBlock
        {
            Text = s.EnableDebugMode ? "CrossPaste [Debug]" : "CrossPaste",
            FontFamily = fontFamily,
            FontSize = 21,
            FontWeight = FontWeights.Bold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 8, 0, 0),
        });

        brandStack.Children.Add(new TextBlock
        {
            Text = $"Version {s.AppVersion}",
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 2, 0, 0),
        });

        var socialRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 14,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 10, 0, 0),
        };
        socialRow.Children.Add(CreateSocialCircleButton(ctx, CrossPasteIcon.BrandGithub, 18, "GitHub", "https://github.com/CrossPaste"));
        socialRow.Children.Add(CreateSocialCircleButton(ctx, CrossPasteIcon.BrandX, 14, "X", "https://x.com/CrossPaste"));
        socialRow.Children.Add(CreateSocialCircleButton(ctx, CrossPasteIcon.Language, 18, ctx.LocaleStore.T("official_website"), "https://crosspaste.com"));
        brandStack.Children.Add(socialRow);

        root.Children.Add(brandStack);

        // Resources section
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("resources"), topPadding: 0));
        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("official_website"),
                subtitle: ctx.LocaleStore.T("official_website_desc"),
                icon: CrossPasteIcon.Language,
                iconColor: ctx.Palette.IconColors.Blue,
                onClick: () => Win32Interop.OpenShellTarget("https://crosspaste.com")),
            CreateRowDivider(ctx),
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("getting_started"),
                subtitle: ctx.LocaleStore.T("getting_started_desc"),
                icon: CrossPasteIcon.School,
                iconColor: ctx.Palette.IconColors.Green,
                onClick: () => Win32Interop.OpenShellTarget(CrossPasteWebUrlBuilder.TutorialUrl(ctx.LocaleStore.Snapshot.Locale))),
            CreateRowDivider(ctx),
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("change_log"),
                subtitle: ctx.LocaleStore.T("change_log_desc"),
                icon: CrossPasteIcon.AutoAwesome,
                iconColor: ctx.Palette.IconColors.Purple,
                onClick: () => ctx.Router.NavigateAndClearStack(MainWindowRoute.ChangeLog)),
        ]));

        // Support section
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("support"), topPadding: 12));
        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("feedback"),
                subtitle: ctx.LocaleStore.T("feedback_desc"),
                icon: CrossPasteIcon.Feedback,
                iconColor: ctx.Palette.IconColors.Amber,
                onClick: () => Win32Interop.OpenShellTarget("https://github.com/CrossPaste/crosspaste-desktop/issues")),
            CreateRowDivider(ctx),
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("contact_us"),
                subtitle: ctx.LocaleStore.T("contact_us_desc"),
                icon: CrossPasteIcon.Mail,
                iconColor: ctx.Palette.IconColors.Cyan,
                onClick: () => Win32Interop.OpenShellTarget("mailto:support@crosspaste.com")),
        ]));

        // Footer
        var madeWithRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 5,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        madeWithRow.Children.Add(new TextBlock
        {
            Text = "Made with",
            FontFamily = fontFamily,
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
        });
        madeWithRow.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Favorite,
            IconSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Error),
            VerticalAlignment = VerticalAlignment.Center,
        });
        madeWithRow.Children.Add(new TextBlock
        {
            Text = "by CrossPaste Team",
            FontFamily = fontFamily,
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
        });

        var footerStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 4,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 12, 0, 10),
        };
        footerStack.Children.Add(madeWithRow);
        footerStack.Children.Add(new TextBlock
        {
            Text = "© 2024 Compile Future",
            FontFamily = fontFamily,
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            HorizontalAlignment = HorizontalAlignment.Center,
        });
        root.Children.Add(footerStack);

        return WrapInScrollViewer(root);
    }

    private static Button CreateCompactAboutNavRow(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        Action onClick)
    {
        var chevron = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ChevronRight,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };

        var body = CreateRowBody(
            ctx,
            title,
            subtitle,
            icon,
            iconColor,
            isSmall: false,
            trailing: chevron,
            verticalPaddingOverride: 8,
            minHeightOverride: 50,
            textSpacingOverride: 2);
        var btn = CreateInteractiveRowButton(ctx, isSmall: true, body);
        btn.MinHeight = 50;
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private static UIElement CreateSocialCircleButton(
        SettingsPageContext ctx,
        CrossPasteIcon icon,
        double iconSize,
        string tooltip,
        string url)
    {
        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = iconSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
        };

        var border = new Border
        {
            Width = 36,
            Height = 36,
            CornerRadius = new CornerRadius(18),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = iconView,
        };
        ToolTipService.SetToolTip(border, tooltip);

        border.PointerEntered += (_, _) =>
        {
            border.Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.PrimaryContainer);
            border.BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary, 0.35);
            iconView.Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary);
        };
        border.PointerExited += (_, _) =>
        {
            border.Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground);
            border.BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder);
            iconView.Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant);
        };
        border.Tapped += (_, _) => Win32Interop.OpenShellTarget(url);
        return border;
    }

    // =========================================================================
    // Share Route (`ShareContentView.kt` & `DesktopAppShareService.kt` 1:1)
    // =========================================================================

    private static UIElement BuildShareView(SettingsPageContext ctx)
    {
        var fontFamily = ResolveFont(ctx);
        var payload = ShareService.BuildPayload(ctx.LocaleStore);
        var rows = ShareService.PlatformRows();
        var coordinator = new ShareActionCoordinator(ctx.UiDispatcher);
        ctx.RegisterCleanup(coordinator.CancelPending);

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 32,
            Padding = new Thickness(32, 32, 32, 32),
        };

        // Card 1: Share text preview (`SettingSectionCard` + `Box(padding = 16)`)
        var previewGrid = new Grid
        {
            Padding = new Thickness(16),
        };
        previewGrid.Children.Add(new TextBlock
        {
            Text = payload.ShareText,
            FontFamily = fontFamily,
            FontSize = 14,
            LineHeight = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
            IsTextSelectionEnabled = true,
            Margin = new Thickness(0, 0, 32, 0),
        });
        previewGrid.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Share,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Top,
        });
        root.Children.Add(CreateSectionCard(ctx, [previewGrid]));

        // Card 2: 4-column × 2-row share platform grid (`SettingSectionCard`)
        var gridRowsStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 24,
            Padding = new Thickness(16),
        };

        foreach (var rowPlatforms in rows)
        {
            var rowGrid = new Grid
            {
                ColumnSpacing = 16,
            };
            for (var col = 0; col < ShareService.PlatformColumns; col++)
            {
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            }

            for (var col = 0; col < rowPlatforms.Count; col++)
            {
                var spec = rowPlatforms[col];
                var tile = BuildSharePlatformButton(ctx, spec, fontFamily, () =>
                {
                    _ = coordinator.StartAsync(
                        platform: spec.Platform,
                        payload: payload,
                        copySuccessfulTitle: ctx.LocaleStore.T("copy_successful"),
                        failedToOpenLinkTitle: ctx.LocaleStore.T("failed_to_open_link"),
                        failedToOpenEmailTitle: ctx.LocaleStore.T("failed_to_open_email_client"),
                        copyLocalOnlyText: text => Win32Interop.CopyPlainTextToClipboard(ctx.OwnerHwnd, text, localOnly: true),
                        notify: (title, message, type) => ctx.NotificationStore.PushLocal(
                            title: title,
                            message: message,
                            messageType: type),
                        openUrl: Win32Interop.TryOpenShellTarget);
                });
                Grid.SetColumn(tile, col);
                rowGrid.Children.Add(tile);
            }

            gridRowsStack.Children.Add(rowGrid);
        }

        root.Children.Add(CreateSectionCard(ctx, [gridRowsStack]));
        return WrapInScrollViewer(root);
    }

    private static Button BuildSharePlatformButton(
        SettingsPageContext ctx,
        SharePlatformSpec spec,
        FontFamily fontFamily,
        Action onClick)
    {
        var iconView = new CrossPasteIconView
        {
            Icon = SharePlatformIcon(spec.Platform),
            IconSize = 32,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        if (spec.IconTintArgb is uint tintArgb)
        {
            iconView.Foreground = ThemeBrushHelper.BrushFromArgb(tintArgb);
        }

        var badge = new Border
        {
            Width = 60,
            Height = 60,
            CornerRadius = new CornerRadius(16),
            Background = ThemeBrushHelper.BrushFromArgb(spec.BadgeBackgroundArgb),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = iconView,
        };

        var label = new TextBlock
        {
            Text = spec.PlatformName,
            FontFamily = fontFamily,
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionTitleColor),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            HorizontalAlignment = HorizontalAlignment.Center,
        };

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Center,
            Padding = new Thickness(0, 8, 0, 8),
        };
        stack.Children.Add(badge);
        stack.Children.Add(label);

        var button = new Button
        {
            Tag = $"share-platform:{spec.Platform}",
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Center,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(12),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = stack,
        };
        AutomationProperties.SetName(button, spec.PlatformName);
        var hoverBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.06);
        button.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
        button.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.10);
        button.PointerEntered += (_, _) => button.Background = hoverBrush;
        button.PointerExited += (_, _) => button.Background = new SolidColorBrush(Colors.Transparent);
        button.Click += (_, _) => onClick();
        return button;
    }

    private static CrossPasteIcon SharePlatformIcon(SharePlatform platform) => platform switch
    {
        SharePlatform.X => CrossPasteIcon.BrandX,
        SharePlatform.Weibo => CrossPasteIcon.BrandWeibo,
        SharePlatform.Facebook => CrossPasteIcon.BrandFacebook,
        SharePlatform.Reddit => CrossPasteIcon.BrandReddit,
        SharePlatform.LinkedIn => CrossPasteIcon.BrandLinkedin,
        SharePlatform.Telegram => CrossPasteIcon.BrandTelegram,
        SharePlatform.Mail => CrossPasteIcon.CustomMail,
        SharePlatform.Clipboard => CrossPasteIcon.ContentPaste,
        _ => CrossPasteIcon.Share,
    };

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

    private static TextBlock CreateSectionHeader(SettingsPageContext ctx, string title, double topPadding) => new()
    {
        Text = title,
        FontFamily = ResolveFont(ctx),
        FontSize = 14,
        FontWeight = FontWeights.SemiBold,
        Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionTitleColor),
        Margin = new Thickness(8, topPadding, 8, 4),
    };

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
            onChange(toggle.IsOn);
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
            suppress = true;
            toggle.IsOn = !toggle.IsOn;
            suppress = false;
            onChange(toggle.IsOn);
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
