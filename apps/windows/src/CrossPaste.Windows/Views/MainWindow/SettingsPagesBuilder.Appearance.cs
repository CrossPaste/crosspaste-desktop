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
}
