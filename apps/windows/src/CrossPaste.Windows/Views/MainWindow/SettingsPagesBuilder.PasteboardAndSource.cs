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
using Windows.Foundation;
using Windows.System;

namespace CrossPaste.Windows;

internal static partial class SettingsPagesBuilder
{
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

        root.Children.Add(CreateSectionHeader(
            ctx,
            ctx.LocaleStore.T("record_content_types"),
            topPadding: 16,
            infoTooltip: ctx.LocaleStore.T("record_content_types_desc")));

        var recordTypeRows = new List<UIElement>();
        for (var i = 0; i < SyncSettingsSpec.ContentTypeItems.Count; i++)
        {
            if (i > 0)
            {
                recordTypeRows.Add(CreateRowDivider(ctx, leadingInset: 48));
            }

            var item = SyncSettingsSpec.ContentTypeItems[i];
            recordTypeRows.Add(CreateSwitchRow(
                ctx,
                title: ctx.LocaleStore.T(item.LocalizationKey),
                subtitle: null,
                icon: SyncContentTypeIcon(item.Kind),
                iconColor: SyncContentTypeIconColor(item.Kind, ctx.Palette.PasteTypeIcons),
                isSmall: true,
                isOn: SyncSettingsSpec.IsRecordEnabled(item.Kind, s),
                onChange: enabled => ctx.SettingsStore.Update(SyncSettingsSpec.CreateRecordPatch(item.Kind, enabled))));
        }

        root.Children.Add(CreateSectionCard(ctx, recordTypeRows));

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
                        Source = CardMediaServices.LoadLocalBitmapImage(cachedPath),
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
}
