using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.System;

namespace CrossPaste.Windows;

// =============================================================================
// Storage Settings Page (`StorageSettingsContentView.kt` + `StorageStatisticsView.kt` + `DesktopStoragePathManager.kt`)
// =============================================================================

internal sealed partial class StorageSettingsPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly StorageStore _storageStore;
    private readonly NotificationStore _notificationStore;
    private readonly nint _ownerHwnd;
    private readonly ScrollViewer _scrollViewer;
    private readonly DispatcherTimer _refreshTimer;

    private ThemePalette _palette;
    private bool _detached;

    // Live references updated in-place on 5-second statistics ticks without tearing down the page
    private readonly List<StatsRowRefs> _statsRows = new();
    private AnimatedSegmentedControl? _statisticsSegmentedControl;
    private Button? _clearNowButton;
    private TextBlock? _clearNowLabel;
    private Button? _changeStorageButton;
    private TextBlock? _changeStorageLabel;

    private const string AllStatisticsKey = "all";
    private const string TaggedStatisticsKey = "tagged";

    private sealed record StatsRowRefs(
        TextBlock CountText,
        ProgressRing CountSpinner,
        TextBlock SizeText,
        ProgressRing SizeSpinner,
        Func<StorageStatisticsViewModel, long> GetCount,
        Func<StorageStatisticsViewModel, string> GetSize);

    public StorageSettingsPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        StorageStore storageStore,
        NotificationStore notificationStore,
        nint ownerHwnd,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _storageStore = storageStore;
        _notificationStore = notificationStore;
        _ownerHwnd = ownerHwnd;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _storageStore.StateChanged += OnStorageStateChanged;

        _refreshTimer = new DispatcherTimer
        {
            Interval = TimeSpan.FromSeconds(5),
        };
        _refreshTimer.Tick += (_, _) =>
        {
            if (!_storageStore.IsMigrating)
            {
                _storageStore.RefreshStatistics();
            }
        };

        RebuildLayout();
        if (!_storageStore.IsMigrating)
        {
            _storageStore.RefreshStatistics();
            _refreshTimer.Start();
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
        _refreshTimer.Stop();
        _storageStore.StateChanged -= OnStorageStateChanged;
        _statisticsSegmentedControl?.Detach();
        _statisticsSegmentedControl = null;
        _statsRows.Clear();
    }

    private void OnStorageStateChanged()
    {
        if (_detached)
        {
            return;
        }

        if (_storageStore.IsMigrating)
        {
            _refreshTimer.Stop();
        }
        else if (!_refreshTimer.IsEnabled)
        {
            _refreshTimer.Start();
        }

        UpdateStatisticsInPlace();
        UpdateDynamicButtonsInPlace();
    }

    private void RebuildLayout()
    {
        var savedOffset = _scrollViewer.VerticalOffset;
        _statisticsSegmentedControl?.Detach();
        _statisticsSegmentedControl = null;
        _statsRows.Clear();

        var s = _settingsStore.Snapshot;
        var root = StorageViewPrimitives.CreatePageStack();

        // 1. Storage Statistics
        root.Children.Add(BuildStorageStatisticsHeader());
        root.Children.Add(BuildStorageStatisticsCard());

        // 2. Storage Directory (`DesktopStoragePathManager.kt`)
        root.Children.Add(StorageViewPrimitives.CreateSectionHeader(
            _palette,
            s.Font,
            _localeStore.T("storage_directory"),
            topPadding: 16));
        root.Children.Add(BuildStorageDirectoryCard(s));

        // 3. Size Limits (`SizeLimitsCard`)
        root.Children.Add(StorageViewPrimitives.CreateSectionHeader(
            _palette,
            s.Font,
            _localeStore.T("size_limits"),
            topPadding: 16));
        root.Children.Add(BuildSizeLimitsCard(s));

        // 4. Automatic Cleanup (`StorageSettingsContentView.kt`)
        root.Children.Add(StorageViewPrimitives.CreateSectionHeader(
            _palette,
            s.Font,
            _localeStore.T("auto_cleanup_settings"),
            topPadding: 16));
        root.Children.Add(BuildAutoCleanupCard(s));

        _scrollViewer.Content = root;
        UpdateStatisticsInPlace();
        UpdateDynamicButtonsInPlace();

        if (savedOffset > 0)
        {
            DispatcherQueue?.TryEnqueue(() =>
            {
                if (!_detached)
                {
                    _scrollViewer.UpdateLayout();
                    _scrollViewer.ChangeView(null, savedOffset, null, disableAnimation: true);
                }
            });
        }
    }

    private UIElement BuildStorageStatisticsHeader()
    {
        var fontUri = _settingsStore.Snapshot.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var grid = new Grid
        {
            Margin = new Thickness(8, 0, 8, 4),
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var title = new TextBlock
        {
            Text = _localeStore.T("storage_statistics"),
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionTitleColor),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(title, 0);
        grid.Children.Add(title);

        var segmentedControl = new AnimatedSegmentedControl(
            options:
            [
                new AnimatedSegmentedOption(AllStatisticsKey, _localeStore.T("all")),
                new AnimatedSegmentedOption(TaggedStatisticsKey, _localeStore.T("tagged")),
            ],
            selectedKey: _storageStore.TaggedOnlyStatistics ? TaggedStatisticsKey : AllStatisticsKey,
            palette: _palette,
            fontUri: fontUri,
            onSelected: key => _storageStore.SetTaggedOnlyStatistics(
                string.Equals(key, TaggedStatisticsKey, StringComparison.Ordinal)));
        segmentedControl.HorizontalAlignment = HorizontalAlignment.Right;
        _statisticsSegmentedControl = segmentedControl;

        Grid.SetColumn(segmentedControl, 1);
        grid.Children.Add(segmentedControl);

        return grid;
    }

    private UIElement BuildStorageStatisticsCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var monoFont = new FontFamily("Consolas, Cascadia Mono, Courier New");
        var children = new List<UIElement>();

        // Header row (48 epx)
        var headerGrid = new Grid
        {
            Height = 48,
            Padding = new Thickness(16, 0, 16, 0),
        };
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(72) });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(96) });

        var typeHdr = new TextBlock
        {
            Text = _localeStore.T("type"),
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(typeHdr, 0);
        headerGrid.Children.Add(typeHdr);

        var countHdr = new TextBlock
        {
            Text = _localeStore.T("count"),
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(countHdr, 1);
        headerGrid.Children.Add(countHdr);

        var sizeHdr = new TextBlock
        {
            Text = _localeStore.T("size"),
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(sizeHdr, 2);
        headerGrid.Children.Add(sizeHdr);

        children.Add(headerGrid);
        children.Add(StorageViewPrimitives.CreateRowDivider(_palette, leadingInset: 0));

        (string Key, CrossPasteIcon Icon, uint Color, Func<StorageStatisticsViewModel, long> GetCount, Func<StorageStatisticsViewModel, string> GetSize)[] rowSpecs =
        [
            ("pasteboard", CrossPasteIcon.Tag, _palette.IconColors.Blue.Color, s => s.PasteCount, s => s.PasteSizeFormatted),
            ("text", CrossPasteIcon.Article, _palette.PasteTypeIcons.Text.Color, s => s.TextCount, s => s.TextSizeFormatted),
            ("color", CrossPasteIcon.Palette, _palette.PasteTypeIcons.Color.Color, s => s.ColorCount, s => s.ColorSizeFormatted),
            ("link", CrossPasteIcon.Link, _palette.PasteTypeIcons.Url.Color, s => s.UrlCount, s => s.UrlSizeFormatted),
            ("html", CrossPasteIcon.Code, _palette.PasteTypeIcons.Html.Color, s => s.HtmlCount, s => s.HtmlSizeFormatted),
            ("rtf", CrossPasteIcon.Docs, _palette.PasteTypeIcons.Rtf.Color, s => s.RtfCount, s => s.RtfSizeFormatted),
            ("image", CrossPasteIcon.Image, _palette.PasteTypeIcons.Image.Color, s => s.ImageCount, s => s.ImageSizeFormatted),
            ("file", CrossPasteIcon.Folder, _palette.PasteTypeIcons.File.Color, s => s.FileCount, s => s.FileSizeFormatted),
        ];

        for (var i = 0; i < rowSpecs.Length; i++)
        {
            var spec = rowSpecs[i];
            var rowGrid = new Grid
            {
                Height = 48,
                Padding = new Thickness(16, 0, 16, 0),
            };
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(72) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(96) });

            var leading = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 18,
                VerticalAlignment = VerticalAlignment.Center,
            };
            leading.Children.Add(new CrossPasteIconView
            {
                Icon = spec.Icon,
                IconSize = 20,
                Foreground = ThemeBrushHelper.BrushFromArgb(spec.Color),
                VerticalAlignment = VerticalAlignment.Center,
            });
            leading.Children.Add(new TextBlock
            {
                Text = _localeStore.T(spec.Key),
                FontFamily = fontFamily,
                FontSize = 14,
                FontWeight = FontWeights.Medium,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
                VerticalAlignment = VerticalAlignment.Center,
            });
            Grid.SetColumn(leading, 0);
            rowGrid.Children.Add(leading);

            var countText = new TextBlock
            {
                FontFamily = monoFont,
                FontSize = 13,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var countSpinner = new ProgressRing
            {
                Width = 14,
                Height = 14,
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var countCell = new Grid();
            countCell.Children.Add(countText);
            countCell.Children.Add(countSpinner);
            Grid.SetColumn(countCell, 1);
            rowGrid.Children.Add(countCell);

            var sizeText = new TextBlock
            {
                FontFamily = monoFont,
                FontSize = 13,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var sizeSpinner = new ProgressRing
            {
                Width = 14,
                Height = 14,
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var sizeCell = new Grid();
            sizeCell.Children.Add(sizeText);
            sizeCell.Children.Add(sizeSpinner);
            Grid.SetColumn(sizeCell, 2);
            rowGrid.Children.Add(sizeCell);

            _statsRows.Add(new StatsRowRefs(countText, countSpinner, sizeText, sizeSpinner, spec.GetCount, spec.GetSize));
            children.Add(rowGrid);

            if (i < rowSpecs.Length - 1)
            {
                children.Add(StorageViewPrimitives.CreateRowDivider(_palette, leadingInset: 48));
            }
        }

        children.Add(StorageViewPrimitives.CreateRowDivider(_palette, leadingInset: 0));

        // Clear all untagged items row
        (_clearNowButton, _clearNowLabel) = StorageViewPrimitives.CreateActionPillButton(
            _palette,
            _settingsStore.Snapshot.Font,
            _localeStore.T("clear_now"),
            StoragePillStyle.Destructive,
            enabled: !_storageStore.IsClearingUntagged,
            onClick: () => _storageStore.OpenClearConfirmDialog());

        children.Add(StorageViewPrimitives.CreateRowBody(
            _palette,
            _settingsStore.Snapshot.Font,
            title: _localeStore.T("clear_untagged_pasteboards"),
            subtitle: null,
            icon: CrossPasteIcon.Delete,
            iconColor: _palette.IconColors.Red,
            trailing: _clearNowButton,
            titleMaxLines: 2));

        return StorageViewPrimitives.CreateSectionCard(_palette, children);
    }

    private UIElement BuildStorageDirectoryCard(SettingsSnapshot s)
    {
        var displayPath = string.IsNullOrWhiteSpace(s.EffectiveStoragePath)
            ? "Default"
            : s.EffectiveStoragePath;
        var subtitleKey = s.UseDefaultStoragePath ? "storage_path_default" : "storage_path_custom";

        (_changeStorageButton, _changeStorageLabel) = StorageViewPrimitives.CreateActionPillButton(
            _palette,
            s.Font,
            _localeStore.T("change"),
            StoragePillStyle.Tonal,
            enabled: !_storageStore.IsMigrating,
            onClick: () =>
            {
                var picked = Win32Interop.PickFolder(_ownerHwnd, s.EffectiveStoragePath);
                if (!string.IsNullOrEmpty(picked))
                {
                    _storageStore.ValidateAndStageMigrationPath(picked, _localeStore, _notificationStore);
                }
            });

        var row = StorageViewPrimitives.CreateRowBody(
            _palette,
            s.Font,
            title: displayPath,
            subtitle: _localeStore.T(subtitleKey),
            icon: CrossPasteIcon.Folder,
            iconColor: _palette.IconColors.Amber,
            trailing: _changeStorageButton,
            titleMaxLines: 2,
            titleFontSize: 13.5,
            titleTooltip: displayPath);

        return StorageViewPrimitives.CreateSectionCard(_palette, [row]);
    }

    private UIElement BuildSizeLimitsCard(SettingsSnapshot s)
    {
        var resolvedDest = string.IsNullOrWhiteSpace(s.ResolvedLargeFileDestinationPath)
            ? s.LargeFileDestinationPath
            : s.ResolvedLargeFileDestinationPath;
        var hasCustomDest = !string.IsNullOrWhiteSpace(s.LargeFileDestinationPath);

        var maxNonFileRow = StorageViewPrimitives.CreateCounterRow(
            _palette,
            s.Font,
            title: _localeStore.T("max_non_file_paste_size"),
            subtitle: _localeStore.T("max_non_file_paste_size_desc"),
            icon: CrossPasteIcon.Title,
            iconColor: _palette.IconColors.Cyan,
            value: (int)s.MaxNonFilePasteSizeMib,
            min: 1,
            max: 64,
            step: 1,
            unit: "MB",
            enabled: true,
            onCommit: next => _settingsStore.Update(new SettingsPatch(MaxNonFilePasteSizeMib: next)));

        var maxBackupRow = StorageViewPrimitives.CreateCounterRow(
            _palette,
            s.Font,
            title: _localeStore.T("file_storage_limit"),
            subtitle: _localeStore.T("file_storage_limit_desc"),
            icon: CrossPasteIcon.Archive,
            iconColor: _palette.IconColors.Green,
            value: (int)s.MaxBackupFileSizeMib,
            min: 0,
            max: 100_000,
            step: 1,
            unit: "MB",
            enabled: true,
            onCommit: next => _settingsStore.Update(new SettingsPatch(MaxBackupFileSizeMib: next)));

        var destActions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        if (hasCustomDest)
        {
            var (resetBtn, _) = StorageViewPrimitives.CreateActionPillButton(
                _palette,
                s.Font,
                _localeStore.T("use_default_folder"),
                StoragePillStyle.Text,
                enabled: true,
                onClick: () => _storageStore.ResetLargeFileDestination(_settingsStore));
            destActions.Children.Add(resetBtn);
        }

        var (changeDestBtn, _) = StorageViewPrimitives.CreateActionPillButton(
            _palette,
            s.Font,
            _localeStore.T("change"),
            StoragePillStyle.Tonal,
            enabled: true,
            onClick: () =>
            {
                var picked = Win32Interop.PickFolder(_ownerHwnd, resolvedDest);
                if (!string.IsNullOrEmpty(picked))
                {
                    _storageStore.ValidateAndApplyLargeFileDestination(
                        picked,
                        _settingsStore,
                        _localeStore,
                        _notificationStore);
                }
            });
        destActions.Children.Add(changeDestBtn);

        var largeFileRow = StorageViewPrimitives.CreateRowBody(
            _palette,
            s.Font,
            title: _localeStore.T("large_file_destination"),
            subtitle: resolvedDest,
            icon: CrossPasteIcon.Download,
            iconColor: _palette.IconColors.Amber,
            trailing: destActions,
            subtitleTooltip: resolvedDest);

        return StorageViewPrimitives.CreateSectionCard(_palette,
        [
            maxNonFileRow,
            StorageViewPrimitives.CreateRowDivider(_palette),
            maxBackupRow,
            StorageViewPrimitives.CreateRowDivider(_palette),
            largeFileRow,
        ]);
    }

    private UIElement BuildAutoCleanupCard(SettingsSnapshot s)
    {
        var retentionOptions = _storageStore.CleanTimeOptions
            .Select(o => (o.Index, $"{o.Quantity} {_localeStore.T(o.UnitKey)}"))
            .ToArray();

        var items = new List<UIElement>
        {
            StorageViewPrimitives.CreateSwitchRow(
                _palette,
                s.Font,
                title: _localeStore.T("expiration_cleanup"),
                icon: CrossPasteIcon.HourglassEmpty,
                iconColor: _palette.IconColors.Amber,
                isOn: s.EnableExpirationCleanup,
                enabled: true,
                onChange: enabled => _settingsStore.Update(new SettingsPatch(EnableExpirationCleanup: enabled))),
        };

        if (s.EnableExpirationCleanup)
        {
            var textRetentionOptions = StorageStore.LoadTextRetentionOptionsForSelection(s.TextRetentionMinutes)
                .Select(o => (
                    o.Minutes,
                    o.Quantity == 0 ? _localeStore.T(o.UnitKey) : $"{o.Quantity} {_localeStore.T(o.UnitKey)}"))
                .ToArray();

            items.Add(StorageViewPrimitives.CreateRowDivider(_palette));
            items.Add(StorageViewPrimitives.CreateDropdownRow(
                _palette,
                s.Font,
                title: _localeStore.T("text_retention_period"),
                icon: CrossPasteIcon.Article,
                iconColor: _palette.IconColors.Blue,
                selectedIndex: s.TextRetentionMinutes,
                options: textRetentionOptions,
                onSelect: minutes => _settingsStore.Update(new SettingsPatch(TextRetentionMinutes: minutes)),
                subtitle: _localeStore.T("text_retention_period_desc")));

            if (s.TextRetentionMinutes > 0)
            {
                items.Add(StorageViewPrimitives.CreateRowDivider(_palette));
                items.Add(StorageViewPrimitives.CreateSwitchRow(
                    _palette,
                    s.Font,
                    title: _localeStore.T("clear_clipboard_on_text_expire"),
                    icon: CrossPasteIcon.ContentPaste,
                    iconColor: _palette.IconColors.Cyan,
                    isOn: s.ClearSystemClipboardOnExpire,
                    enabled: true,
                    onChange: enabled => _settingsStore.Update(new SettingsPatch(ClearSystemClipboardOnExpire: enabled)),
                    subtitle: _localeStore.T("clear_clipboard_on_text_expire_desc")));
            }

            items.Add(StorageViewPrimitives.CreateRowDivider(_palette));
            items.Add(StorageViewPrimitives.CreateDropdownRow(
                _palette,
                s.Font,
                title: _localeStore.T("image_retention_period"),
                icon: CrossPasteIcon.Image,
                iconColor: _palette.IconColors.Green,
                selectedIndex: s.ImageCleanTimeIndex,
                options: retentionOptions,
                onSelect: idx => _settingsStore.Update(new SettingsPatch(ImageCleanTimeIndex: idx))));

            items.Add(StorageViewPrimitives.CreateRowDivider(_palette));
            items.Add(StorageViewPrimitives.CreateDropdownRow(
                _palette,
                s.Font,
                title: _localeStore.T("file_retention_period"),
                icon: CrossPasteIcon.Docs,
                iconColor: _palette.IconColors.Purple,
                selectedIndex: s.FileCleanTimeIndex,
                options: retentionOptions,
                onSelect: idx => _settingsStore.Update(new SettingsPatch(FileCleanTimeIndex: idx))));
        }

        items.Add(StorageViewPrimitives.CreateRowDivider(_palette));
        items.Add(StorageViewPrimitives.CreateSwitchRow(
            _palette,
            s.Font,
            title: _localeStore.T("threshold_cleanup"),
            icon: CrossPasteIcon.AutoDelete,
            iconColor: _palette.IconColors.Red,
            isOn: s.EnableThresholdCleanup,
            enabled: true,
            onChange: enabled => _settingsStore.Update(new SettingsPatch(EnableThresholdCleanup: enabled))));

        if (s.EnableThresholdCleanup)
        {
            items.Add(StorageViewPrimitives.CreateRowDivider(_palette));
            items.Add(StorageViewPrimitives.CreateCounterRow(
                _palette,
                s.Font,
                title: _localeStore.T("maximum_storage"),
                subtitle: null,
                icon: CrossPasteIcon.Storage,
                iconColor: _palette.IconColors.Blue,
                value: (int)s.MaxStorageMib,
                min: 256,
                max: 1_000_000,
                step: 128,
                unit: "MB",
                enabled: true,
                onCommit: next => _settingsStore.Update(new SettingsPatch(MaxStorageMib: next))));

            items.Add(StorageViewPrimitives.CreateRowDivider(_palette));
            items.Add(StorageViewPrimitives.CreateCounterRow(
                _palette,
                s.Font,
                title: _localeStore.T("cleanup_percentage"),
                subtitle: null,
                icon: CrossPasteIcon.Percent,
                iconColor: _palette.IconColors.Amber,
                value: s.CleanupPercentage,
                min: 10,
                max: 50,
                step: 5,
                unit: "%",
                enabled: true,
                onCommit: next => _settingsStore.Update(new SettingsPatch(CleanupPercentage: next))));
        }

        return StorageViewPrimitives.CreateSectionCard(_palette, items);
    }

    private void UpdateStatisticsInPlace()
    {
        var taggedOnly = _storageStore.TaggedOnlyStatistics;
        _statisticsSegmentedControl?.SetSelectedKey(
            taggedOnly ? TaggedStatisticsKey : AllStatisticsKey,
            animate: true);

        var stats = _storageStore.Statistics;
        foreach (var row in _statsRows)
        {
            if (stats is not null)
            {
                row.CountText.Text = row.GetCount(stats).ToString();
                row.CountText.Visibility = Visibility.Visible;
                row.CountSpinner.IsActive = false;
                row.CountSpinner.Visibility = Visibility.Collapsed;

                row.SizeText.Text = row.GetSize(stats);
                row.SizeText.Visibility = Visibility.Visible;
                row.SizeSpinner.IsActive = false;
                row.SizeSpinner.Visibility = Visibility.Collapsed;
            }
            else
            {
                row.CountText.Visibility = Visibility.Collapsed;
                row.CountSpinner.IsActive = true;
                row.CountSpinner.Visibility = Visibility.Visible;

                row.SizeText.Visibility = Visibility.Collapsed;
                row.SizeSpinner.IsActive = true;
                row.SizeSpinner.Visibility = Visibility.Visible;
            }
        }
    }

    private void UpdateDynamicButtonsInPlace()
    {
        if (_clearNowButton is not null && _clearNowLabel is not null)
        {
            StorageViewPrimitives.UpdateActionPillEnabled(
                _palette,
                _clearNowButton,
                _clearNowLabel,
                StoragePillStyle.Destructive,
                enabled: !_storageStore.IsClearingUntagged);
        }

        if (_changeStorageButton is not null && _changeStorageLabel is not null)
        {
            StorageViewPrimitives.UpdateActionPillEnabled(
                _palette,
                _changeStorageButton,
                _changeStorageLabel,
                StoragePillStyle.Tonal,
                enabled: !_storageStore.IsMigrating);
        }
    }
}

