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

// =============================================================================
// Export Route (`PasteExportContentView.kt`)
// =============================================================================

internal sealed partial class ExportRoutePageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly StorageStore _storageStore;
    private readonly NotificationStore _notificationStore;
    private readonly nint _ownerHwnd;
    private readonly ScrollViewer _scrollViewer;
    private readonly ProgressBar _progressBar;
    private readonly Button _exportButton;
    private readonly TextBlock _exportButtonLabel;

    private ThemePalette _palette;
    private bool _detached;

    public ExportRoutePageView(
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

        _storageStore.SyncDefaultExportLimitIfUnset(
            SyncSettingsSpec.ClampExportLimitMib(_settingsStore.Snapshot.MaxSyncFileSizeMib));

        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Grid.SetRow(_scrollViewer, 0);
        Children.Add(_scrollViewer);

        // Bottom action bar (`InnerScaffold.bottomBar`)
        var bottomBar = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 12, 16, 14),
        };

        _progressBar = new ProgressBar
        {
            Minimum = 0,
            Maximum = 100,
            Height = 4,
            Margin = new Thickness(4, 0, 4, 0),
            Visibility = Visibility.Collapsed,
        };
        bottomBar.Children.Add(_progressBar);

        _exportButtonLabel = new TextBlock
        {
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _exportButton = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Height = 40,
            MinHeight = 40,
            CornerRadius = new CornerRadius(20),
            BorderThickness = new Thickness(0),
            Content = _exportButtonLabel,
        };
        _exportButton.Click += (_, _) =>
        {
            if (_storageStore.IsExporting || _storageStore.ExportSelectedKinds.Count == 0)
            {
                return;
            }

            var folder = Win32Interop.PickFolder(_ownerHwnd);
            if (!string.IsNullOrEmpty(folder))
            {
                _storageStore.StartExport(folder, _notificationStore);
            }
        };
        bottomBar.Children.Add(_exportButton);

        Grid.SetRow(bottomBar, 1);
        Children.Add(bottomBar);

        _storageStore.StateChanged += OnStorageStateChanged;
        _storageStore.ProgressChanged += OnStorageProgressChanged;

        RebuildBody();
        UpdateBottomBar();
    }

    public void UpdateVisuals(ThemePalette palette)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        RebuildBody();
        UpdateBottomBar();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _storageStore.StateChanged -= OnStorageStateChanged;
        _storageStore.ProgressChanged -= OnStorageProgressChanged;
    }

    private void OnStorageStateChanged()
    {
        if (_detached)
        {
            return;
        }

        RebuildBody();
        UpdateBottomBar();
    }

    private void OnStorageProgressChanged()
    {
        if (_detached)
        {
            return;
        }

        UpdateBottomBar();
    }

    private void RebuildBody()
    {
        var fontUri = _settingsStore.Snapshot.Font;
        var root = StorageViewPrimitives.CreatePageStack();

        root.Children.Add(StorageViewPrimitives.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("select_export_type"),
            topPadding: 0));

        var flowPanel = new FlowWrapPanel
        {
            HorizontalSpacing = 8,
            VerticalSpacing = 8,
            Margin = new Thickness(16, 12, 16, 12),
        };
        foreach (var kind in StorageStore.ExportableKinds)
        {
            var captured = kind;
            flowPanel.Children.Add(BuildExportTypeChip(
                kind: captured,
                label: _localeStore.T(StorageStore.LabelKeyForKind(captured)),
                isSelected: _storageStore.ExportSelectedKinds.Contains(captured),
                isEnabled: !_storageStore.IsExporting,
                fontUri: fontUri));
        }
        root.Children.Add(StorageViewPrimitives.CreateSectionCard(_palette, [flowPanel]));

        root.Children.Add(StorageViewPrimitives.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("advanced_filtering"),
            topPadding: 16));

        var filterRows = new List<UIElement>
        {
            StorageViewPrimitives.CreateSwitchRow(
                _palette,
                fontUri,
                title: _localeStore.T("export_tagged_only"),
                icon: CrossPasteIcon.Sell,
                iconColor: _palette.IconColors.Green,
                isOn: _storageStore.ExportTaggedOnly,
                enabled: !_storageStore.IsExporting,
                onChange: enabled => _storageStore.SetExportTaggedOnly(enabled)),
            StorageViewPrimitives.CreateRowDivider(_palette),
            StorageViewPrimitives.CreateSwitchRow(
                _palette,
                fontUri,
                title: _localeStore.T("max_back_up_file_size"),
                icon: CrossPasteIcon.Storage,
                iconColor: _palette.IconColors.Amber,
                isOn: _storageStore.ExportSizeFilterEnabled,
                enabled: !_storageStore.IsExporting,
                onChange: enabled => _storageStore.SetExportSizeFilterEnabled(enabled)),
        };

        if (_storageStore.ExportSizeFilterEnabled)
        {
            filterRows.Add(StorageViewPrimitives.CreateRowDivider(_palette));
            filterRows.Add(StorageViewPrimitives.CreateCounterRow(
                _palette,
                fontUri,
                title: _localeStore.T("max_back_up_file_size"),
                subtitle: null,
                icon: CrossPasteIcon.Storage,
                iconColor: _palette.IconColors.Amber,
                value: _storageStore.ExportMaxFileSizeMib,
                min: 0,
                max: SyncSettingsSpec.ExportMaxFileSizeLimitMib,
                step: 16,
                unit: "MB",
                enabled: !_storageStore.IsExporting,
                onCommit: next => _storageStore.SetExportMaxFileSizeMib(next)));
        }

        root.Children.Add(StorageViewPrimitives.CreateSectionCard(_palette, filterRows));
        _scrollViewer.Content = root;
    }

    private Button BuildExportTypeChip(
        PasteKind kind,
        string label,
        bool isSelected,
        bool isEnabled,
        string? fontUri)
    {
        var icon = ThemeBrushHelper.IconForKind(kind);
        var pair = ThemePaletteHelper.DefaultTypeIconColors(_palette, kind);
        var fg = ThemeBrushHelper.BrushFromArgb(isSelected ? pair.Color : _palette.Scheme.OnSurface);
        var iconFg = ThemeBrushHelper.BrushFromArgb(isSelected ? pair.Color : _palette.Scheme.OnSurfaceVariant);
        var bg = isSelected
            ? ThemeBrushHelper.BrushFromArgb(pair.BgColor)
            : new SolidColorBrush(Colors.Transparent);

        var content = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        content.Children.Add(new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 16,
            Foreground = iconFg,
        });
        content.Children.Add(new TextBlock
        {
            Text = label,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
            FontSize = 12.5,
            FontWeight = isSelected ? FontWeights.Medium : FontWeights.Normal,
            Foreground = fg,
            MaxLines = 1,
        });

        var btn = new Button
        {
            Height = 32,
            MinHeight = 32,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(16),
            Background = bg,
            BorderBrush = isSelected
                ? new SolidColorBrush(Colors.Transparent)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(isSelected ? 0 : 1),
            IsEnabled = isEnabled,
            Opacity = isEnabled ? 1.0 : 0.55,
            Content = content,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = isSelected
            ? ThemeBrushHelper.BrushFromArgb(pair.BgColor, 0.85)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.05);
        btn.Resources["ButtonBackgroundPressed"] = btn.Resources["ButtonBackgroundPointerOver"];
        btn.Click += (_, _) => _storageStore.ToggleExportKind(kind);
        return btn;
    }

    private void UpdateBottomBar()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var isExporting = _storageStore.IsExporting;
        var canExport = !isExporting && _storageStore.ExportSelectedKinds.Count > 0;

        _progressBar.Visibility = isExporting ? Visibility.Visible : Visibility.Collapsed;
        _progressBar.Value = Math.Clamp(_storageStore.ExportProgress * 100.0, 0.0, 100.0);
        _progressBar.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);

        _exportButtonLabel.FontFamily = fontFamily;
        _exportButtonLabel.Text = isExporting
            ? $"{(int)(_storageStore.ExportProgress * 100.0)}%"
            : _localeStore.T("export");
        _exportButtonLabel.Foreground = canExport
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.38);

        var bg = canExport
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12);
        _exportButton.IsEnabled = canExport;
        _exportButton.Background = bg;
        _exportButton.Resources["ButtonBackgroundPointerOver"] = canExport
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.90)
            : bg;
        _exportButton.Resources["ButtonBackgroundPressed"] = _exportButton.Resources["ButtonBackgroundPointerOver"];
        _exportButton.Resources["ButtonBackgroundDisabled"] = bg;
    }
}

// =============================================================================
// Import Route (`PasteImportContentView.kt`)
// =============================================================================

internal sealed partial class ImportRoutePageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly StorageStore _storageStore;
    private readonly NotificationStore _notificationStore;
    private readonly nint _ownerHwnd;
    private readonly ScrollViewer _scrollViewer;
    private readonly ProgressBar _progressBar;
    private readonly Button _importButton;
    private readonly TextBlock _importButtonLabel;

    private ThemePalette _palette;
    private bool _detached;

    public ImportRoutePageView(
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

        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Grid.SetRow(_scrollViewer, 0);
        Children.Add(_scrollViewer);

        // Bottom action bar (`ImportBottomBar`)
        var bottomBar = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 12, 16, 14),
        };

        _progressBar = new ProgressBar
        {
            Minimum = 0,
            Maximum = 100,
            Height = 4,
            Margin = new Thickness(4, 0, 4, 0),
            Visibility = Visibility.Collapsed,
        };
        bottomBar.Children.Add(_progressBar);

        _importButtonLabel = new TextBlock
        {
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        _importButton = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Height = 40,
            MinHeight = 40,
            CornerRadius = new CornerRadius(20),
            BorderThickness = new Thickness(0),
            Content = _importButtonLabel,
        };
        _importButton.Click += (_, _) => _storageStore.StartImport(_notificationStore);
        bottomBar.Children.Add(_importButton);

        Grid.SetRow(bottomBar, 1);
        Children.Add(bottomBar);

        _storageStore.StateChanged += OnStorageStateChanged;
        _storageStore.ProgressChanged += OnStorageProgressChanged;

        RebuildBody();
        UpdateBottomBar();
    }

    public void UpdateVisuals(ThemePalette palette)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        RebuildBody();
        UpdateBottomBar();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _storageStore.StateChanged -= OnStorageStateChanged;
        _storageStore.ProgressChanged -= OnStorageProgressChanged;
    }

    private void OnStorageStateChanged()
    {
        if (_detached)
        {
            return;
        }

        RebuildBody();
        UpdateBottomBar();
    }

    private void OnStorageProgressChanged()
    {
        if (_detached)
        {
            return;
        }

        UpdateBottomBar();
    }

    private void BrowseForImportArchive()
    {
        if (_storageStore.IsImporting)
        {
            return;
        }

        var path = Win32Interop.PickImportArchiveFile(_ownerHwnd);
        if (!string.IsNullOrEmpty(path))
        {
            _storageStore.SelectImportFile(path);
        }
    }

    private void RebuildBody()
    {
        var fontUri = _settingsStore.Snapshot.Font;
        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 14,
            Padding = new Thickness(16, 0, 16, 16),
        };

        var fileCardContent = _storageStore.SelectedImportPath is string selectedPath
            ? BuildSelectedFileRow(selectedPath, fontUri)
            : BuildEmptyFilePicker(fontUri);
        root.Children.Add(StorageViewPrimitives.CreateSectionCard(_palette, [fileCardContent]));

        if (_storageStore.ImportOutcome is ImportOutcomeModel outcome)
        {
            root.Children.Add(BuildImportOutcomeCard(outcome, fontUri));
        }

        root.Children.Add(BuildInlineAlertCard(
            title: _localeStore.T("import_data_merge_notice"),
            message: null,
            messageType: NotificationMessageType.Info,
            fontUri: fontUri,
            onDismiss: null));

        _scrollViewer.Content = root;
    }

    private UIElement BuildEmptyFilePicker(string? fontUri)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
            Padding = new Thickness(16, 24, 16, 24),
        };

        stack.Children.Add(new Border
        {
            Width = 64,
            Height = 64,
            CornerRadius = new CornerRadius(24),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.UploadFile,
                IconSize = 32,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        });

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("select_import_file"),
            FontFamily = fontFamily,
            FontSize = 16,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 16, 0, 0),
        });

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("import_file_hint"),
            FontFamily = fontFamily,
            FontSize = 12.5,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 6, 0, 0),
        });

        var browseBtn = new Button
        {
            Height = 36,
            MinHeight = 36,
            Padding = new Thickness(20, 0, 20, 0),
            CornerRadius = new CornerRadius(18),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 16, 0, 0),
            Content = new TextBlock
            {
                Text = _localeStore.T("browse_files"),
                FontFamily = fontFamily,
                FontSize = 13.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary),
            },
        };
        browseBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.90);
        browseBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.85);
        browseBtn.Click += (_, _) => BrowseForImportArchive();
        stack.Children.Add(browseBtn);

        return stack;
    }

    private UIElement BuildSelectedFileRow(string archivePath, string? fontUri)
    {
        var enabled = !_storageStore.IsImporting;
        var fileName = Path.GetFileName(archivePath);
        if (string.IsNullOrEmpty(fileName))
        {
            fileName = archivePath;
        }
        var sizeText = StorageStore.FormatFileSize(archivePath);
        var parentDir = Path.GetDirectoryName(archivePath) ?? string.Empty;
        var details = string.IsNullOrEmpty(parentDir) ? sizeText : $"{sizeText} · {parentDir}";

        var trailing = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var (changeBtn, _) = StorageViewPrimitives.CreateActionPillButton(
            _palette,
            fontUri,
            _localeStore.T("change"),
            StoragePillStyle.Text,
            enabled: enabled,
            onClick: BrowseForImportArchive);
        trailing.Children.Add(changeBtn);

        var removeBtn = new Button
        {
            Width = 28,
            Height = 28,
            MinWidth = 28,
            MinHeight = 28,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(14),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsEnabled = enabled,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 16,
                Foreground = enabled
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant)
                    : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.30),
            },
        };
        ToolTipService.SetToolTip(removeBtn, _localeStore.T("remove"));
        removeBtn.Click += (_, _) => _storageStore.ClearSelectedImportFile();
        trailing.Children.Add(removeBtn);

        return StorageViewPrimitives.CreateRowBody(
            _palette,
            fontUri,
            title: fileName,
            subtitle: details,
            icon: CrossPasteIcon.FolderZip,
            iconColor: _palette.IconColors.Amber,
            trailing: trailing,
            titleMaxLines: 1,
            subtitleMaxLines: 1,
            subtitleTooltip: details);
    }

    private UIElement BuildImportOutcomeCard(ImportOutcomeModel outcome, string? fontUri)
    {
        (string Title, NotificationMessageType Type) = outcome.Result switch
        {
            ImportResult.Failed => (_localeStore.T("import_fail"), NotificationMessageType.Error),
            ImportResult.Completed c when c.TotalCount == 0 => (_localeStore.T("nothing_to_import"), NotificationMessageType.Warning),
            ImportResult.Completed c when c.SuccessCount == 0 => (_localeStore.T("import_fail"), NotificationMessageType.Error),
            ImportResult.Completed c when c.SuccessCount < c.TotalCount => (
                _localeStore.T(
                    "import_result_partial",
                    ("imported", c.SuccessCount.ToString()),
                    ("total", c.TotalCount.ToString())),
                NotificationMessageType.Warning),
            ImportResult.Completed c => (
                _localeStore.T("import_result_all", ("count", c.SuccessCount.ToString())),
                NotificationMessageType.Success),
            _ => (_localeStore.T("import_fail"), NotificationMessageType.Error),
        };

        return BuildInlineAlertCard(
            title: Title,
            message: outcome.FileName,
            messageType: Type,
            fontUri: fontUri,
            onDismiss: () => _storageStore.DismissImportOutcome());
    }

    private Border BuildInlineAlertCard(
        string title,
        string? message,
        NotificationMessageType messageType,
        string? fontUri,
        Action? onDismiss)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var (icon, accent, containerBg, containerFg) = messageType switch
        {
            NotificationMessageType.Success => (
                CrossPasteIcon.CheckCircleFilled,
                _palette.Success.Color,
                _palette.Success.Container,
                _palette.Success.OnContainer),
            NotificationMessageType.Warning => (
                CrossPasteIcon.WarningFilled,
                _palette.Warning.Color,
                _palette.Warning.Container,
                _palette.Warning.OnContainer),
            NotificationMessageType.Error => (
                CrossPasteIcon.ErrorFilled,
                _palette.Scheme.Error,
                _palette.Scheme.ErrorContainer,
                _palette.Scheme.OnErrorContainer),
            _ => (
                CrossPasteIcon.InfoFilled,
                _palette.Info.Color,
                _palette.Info.Container,
                _palette.Info.OnContainer),
        };

        var hasMessage = !string.IsNullOrWhiteSpace(message);
        var grid = new Grid { ColumnSpacing = 10 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        if (onDismiss is not null)
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        }

        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = ThemeBrushHelper.BrushFromArgb(accent),
            VerticalAlignment = hasMessage ? VerticalAlignment.Top : VerticalAlignment.Center,
            Margin = hasMessage ? new Thickness(0, 2, 0, 0) : new Thickness(0),
        };
        Grid.SetColumn(iconView, 0);
        grid.Children.Add(iconView);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(containerFg),
            TextWrapping = TextWrapping.Wrap,
        });
        if (hasMessage)
        {
            textStack.Children.Add(new TextBlock
            {
                Text = message!,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(containerFg, 0.80),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
            });
        }
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        if (onDismiss is not null)
        {
            var dismissBtn = new Button
            {
                Width = 24,
                Height = 24,
                MinWidth = 24,
                MinHeight = 24,
                Padding = new Thickness(0),
                CornerRadius = new CornerRadius(12),
                BorderThickness = new Thickness(0),
                Background = new SolidColorBrush(Colors.Transparent),
                VerticalAlignment = VerticalAlignment.Top,
                Content = new CrossPasteIconView
                {
                    Icon = CrossPasteIcon.Close,
                    IconSize = 14,
                    Foreground = ThemeBrushHelper.BrushFromArgb(containerFg, 0.80),
                },
            };
            dismissBtn.Click += (_, _) => onDismiss();
            Grid.SetColumn(dismissBtn, 2);
            grid.Children.Add(dismissBtn);
        }

        return new Border
        {
            Padding = new Thickness(14, 12, 14, 12),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(containerBg),
            Child = grid,
        };
    }

    private void UpdateBottomBar()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var isImporting = _storageStore.IsImporting;
        var canImport = _storageStore.SelectedImportPath is not null && !isImporting;

        _progressBar.Visibility = isImporting ? Visibility.Visible : Visibility.Collapsed;
        _progressBar.Value = Math.Clamp(_storageStore.ImportProgress * 100.0, 0.0, 100.0);
        _progressBar.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);

        _importButtonLabel.FontFamily = fontFamily;
        _importButtonLabel.Text = isImporting
            ? _localeStore.T("importing_progress", ("percent", ((int)(_storageStore.ImportProgress * 100.0)).ToString()))
            : _localeStore.T("import");
        _importButtonLabel.Foreground = canImport
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.38);

        var bg = canImport
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12);
        _importButton.IsEnabled = canImport;
        _importButton.Background = bg;
        _importButton.Resources["ButtonBackgroundPointerOver"] = canImport
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.90)
            : bg;
        _importButton.Resources["ButtonBackgroundPressed"] = _importButton.Resources["ButtonBackgroundPointerOver"];
        _importButton.Resources["ButtonBackgroundDisabled"] = bg;
    }
}

// =============================================================================
// Storage Modal Overlay (`ClearUntaggedConfirmDialog`, `CleaningProgressDialog`, `MigrationStorageDialog`)
// =============================================================================

internal sealed partial class StorageModalOverlay : Grid
{
    private const double ModalWidth = 360.0;

    private readonly LocaleStore _localeStore;
    private readonly StorageStore _storageStore;
    private readonly NotificationStore _notificationStore;
    private readonly Border _scrim;
    private readonly Grid _cardHost;

    private ThemePalette _palette;
    private string? _fontUri;
    private ulong _appliedLocaleRevision;
    private StorageDialogKind _renderedDialog = StorageDialogKind.None;
    private string? _renderedMigrationPath;
    private bool _renderedIsMigrating;
    private bool _isModalOpen;
    private bool _detached;
    private Control? _previouslyFocusedControl;

    private ProgressBar? _migrationProgressBar;
    private DialogButtonHandle? _migrationCancelButton;
    private DialogButtonHandle? _migrationConfirmButton;

    public StorageModalOverlay(
        LocaleStore localeStore,
        StorageStore storageStore,
        NotificationStore notificationStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _storageStore = storageStore;
        _notificationStore = notificationStore;
        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeStore.Snapshot.Revision;

        Visibility = Visibility.Collapsed;

        _scrim = new Border
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        _scrim.Tapped += (_, _) => TryDismissActiveDialog();

        _cardHost = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            TabFocusNavigation = KeyboardNavigationMode.Cycle,
            XYFocusKeyboardNavigation = XYFocusKeyboardNavigationMode.Enabled,
        };
        _cardHost.PreviewKeyDown += OnCardHostPreviewKeyDown;

        Children.Add(_scrim);
        Children.Add(_cardHost);

        _storageStore.DialogStateChanged += OnDialogStateChanged;
        _storageStore.ProgressChanged += OnProgressChanged;

        ApplyScrimBrush();
        Refresh();
    }

    public bool IsModalOpen => _isModalOpen;
    public event Action<bool>? ModalOpenChanged;

    public void FocusActiveModal()
    {
        if (_detached || !_isModalOpen)
        {
            return;
        }

        DispatcherQueue?.TryEnqueue(() =>
        {
            if (_detached || !_isModalOpen)
            {
                return;
            }

            if (XamlRoot is not null
                && FocusManager.GetFocusedElement(XamlRoot) is DependencyObject current
                && IsDescendantOf(current, _cardHost))
            {
                return;
            }

            if (FocusManager.FindFirstFocusableElement(_cardHost) is Control target && target.IsEnabled)
            {
                _ = target.Focus(FocusState.Programmatic);
            }
        });
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        if (_detached)
        {
            return;
        }

        var localeRevision = _localeStore.Snapshot.Revision;
        var changed = _palette != palette
            || !string.Equals(_fontUri, fontUri, StringComparison.Ordinal)
            || _appliedLocaleRevision != localeRevision;
        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeRevision;
        ApplyScrimBrush();

        if (changed && _renderedDialog != StorageDialogKind.None)
        {
            BuildAndMountCard(_renderedDialog);
        }
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        var dialog = _storageStore.ActiveDialog;
        if (dialog == StorageDialogKind.None)
        {
            CloseModalVisuals();
            return;
        }

        var migrationPath = _storageStore.PendingMigrationPath;
        var isMigrating = _storageStore.IsMigrating;

        if (_isModalOpen
            && _renderedDialog == dialog
            && string.Equals(_renderedMigrationPath, migrationPath, StringComparison.Ordinal))
        {
            if (dialog == StorageDialogKind.MigrationConfirm && _renderedIsMigrating != isMigrating)
            {
                _renderedIsMigrating = isMigrating;
                UpdateMigrationDialogInPlace();
            }
            return;
        }

        var wasOpen = _isModalOpen;
        if (!wasOpen && XamlRoot is not null && FocusManager.GetFocusedElement(XamlRoot) is Control focused)
        {
            _previouslyFocusedControl = focused;
        }

        _renderedDialog = dialog;
        _renderedMigrationPath = migrationPath;
        _renderedIsMigrating = isMigrating;

        BuildAndMountCard(dialog);
        Visibility = Visibility.Visible;
        _isModalOpen = true;

        if (!wasOpen)
        {
            ModalOpenChanged?.Invoke(true);
        }

        FocusActiveModal();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _storageStore.DialogStateChanged -= OnDialogStateChanged;
        _storageStore.ProgressChanged -= OnProgressChanged;
        _cardHost.PreviewKeyDown -= OnCardHostPreviewKeyDown;
        _cardHost.Children.Clear();
        _migrationProgressBar = null;
        _migrationCancelButton = null;
        _migrationConfirmButton = null;
        _previouslyFocusedControl = null;
        _renderedDialog = StorageDialogKind.None;
        Visibility = Visibility.Collapsed;

        if (_isModalOpen)
        {
            _isModalOpen = false;
            ModalOpenChanged?.Invoke(false);
        }
    }

    private void OnDialogStateChanged() => Refresh();

    private void OnProgressChanged()
    {
        if (_detached || _renderedDialog != StorageDialogKind.MigrationConfirm)
        {
            return;
        }

        UpdateMigrationDialogInPlace();
    }

    private void ApplyScrimBrush()
    {
        _scrim.Background = ThemeBrushHelper.BrushFromArgb(0xFF00_0000u, _palette.IsDark ? 0.56 : 0.34);
    }

    private void CloseModalVisuals()
    {
        _cardHost.Children.Clear();
        _migrationProgressBar = null;
        _migrationCancelButton = null;
        _migrationConfirmButton = null;
        _renderedDialog = StorageDialogKind.None;
        _renderedMigrationPath = null;
        _renderedIsMigrating = false;
        Visibility = Visibility.Collapsed;

        if (_isModalOpen)
        {
            _isModalOpen = false;
            ModalOpenChanged?.Invoke(false);
            if (_previouslyFocusedControl is Control prev && prev.IsEnabled && prev.XamlRoot is not null)
            {
                _ = prev.Focus(FocusState.Programmatic);
            }
            _previouslyFocusedControl = null;
        }
    }

    private void TryDismissActiveDialog()
    {
        switch (_renderedDialog)
        {
            case StorageDialogKind.ClearUntaggedConfirm:
                _storageStore.CancelClearConfirmDialog();
                break;

            case StorageDialogKind.MigrationConfirm when !_storageStore.IsMigrating:
                _storageStore.CancelMigrationDialog();
                break;
        }
    }

    private void OnCardHostPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            TryDismissActiveDialog();
        }
    }

    private void BuildAndMountCard(StorageDialogKind dialog)
    {
        _cardHost.Children.Clear();
        _migrationProgressBar = null;
        _migrationCancelButton = null;
        _migrationConfirmButton = null;

        UIElement body = dialog switch
        {
            StorageDialogKind.ClearUntaggedConfirm => BuildClearConfirmBody(),
            StorageDialogKind.CleaningProgress => BuildCleaningProgressBody(),
            StorageDialogKind.MigrationConfirm => BuildMigrationBody(_storageStore.PendingMigrationPath ?? string.Empty),
            _ => new Grid(),
        };

        var card = DialogComponents.CreateModalCard(_palette, body, ModalWidth);
        card.Padding = new Thickness(24);
        card.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHigh);
        _cardHost.Children.Add(card);
    }

    private UIElement BuildClearConfirmBody()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var root = new StackPanel { Orientation = Orientation.Vertical };

        root.Children.Add(BuildModalHeader(
            CrossPasteIcon.Delete,
            _palette.Scheme.Error,
            _localeStore.T("clear_untagged_pasteboards"),
            fontFamily));

        root.Children.Add(new TextBlock
        {
            Text = _localeStore.T("clear_untagged_pasteboards_confirm_desc"),
            FontFamily = fontFamily,
            FontSize = 13.5,
            LineHeight = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 14, 0, 22),
        });

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            () => _storageStore.CancelClearConfirmDialog()).Button);
        actions.Children.Add(DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("delete"),
            CrossPasteDialogButtonType.Error,
            () => _storageStore.ClearUntaggedPastes(_localeStore, _notificationStore)).Button);
        root.Children.Add(actions);

        return root;
    }

    private UIElement BuildCleaningProgressBody()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var root = new StackPanel { Orientation = Orientation.Vertical };

        root.Children.Add(BuildModalHeader(
            CrossPasteIcon.Delete,
            _palette.Scheme.Error,
            _localeStore.T("cleaning_in_progress"),
            fontFamily));

        root.Children.Add(new TextBlock
        {
            Text = _localeStore.T("cleaning_untagged_in_progress_desc"),
            FontFamily = fontFamily,
            FontSize = 13.5,
            LineHeight = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 14, 0, 20),
        });

        root.Children.Add(new ProgressRing
        {
            Width = 32,
            Height = 32,
            IsActive = true,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 0, 0, 8),
        });

        return root;
    }

    private UIElement BuildMigrationBody(string targetPath)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var root = new StackPanel { Orientation = Orientation.Vertical };

        root.Children.Add(BuildModalHeader(
            CrossPasteIcon.Storage,
            _palette.Scheme.Primary,
            _localeStore.T("storage_migration_title"),
            fontFamily));

        var content = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 14,
            Margin = new Thickness(0, 14, 0, 22),
        };

        content.Children.Add(new TextBlock
        {
            Text = _localeStore.T("storage_migration_desc"),
            FontFamily = fontFamily,
            FontSize = 13.5,
            LineHeight = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        var pathSection = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 4,
        };
        pathSection.Children.Add(new TextBlock
        {
            Text = _localeStore.T("storage_migration_path"),
            FontFamily = fontFamily,
            FontSize = 11.5,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
        });
        pathSection.Children.Add(new Border
        {
            Padding = new Thickness(10),
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerLow),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            Child = new TextBlock
            {
                Text = targetPath,
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
                IsTextSelectionEnabled = true,
                TextWrapping = TextWrapping.Wrap,
            },
        });
        content.Children.Add(pathSection);

        _migrationProgressBar = new ProgressBar
        {
            Minimum = 0,
            Maximum = 100,
            Height = 4,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            Visibility = _storageStore.IsMigrating ? Visibility.Visible : Visibility.Collapsed,
            Value = Math.Clamp(_storageStore.MigrationProgress * 100.0, 0.0, 100.0),
        };
        content.Children.Add(_migrationProgressBar);
        root.Children.Add(content);

        _migrationCancelButton = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            () => _storageStore.CancelMigrationDialog(),
            isEnabled: !_storageStore.IsMigrating);
        _migrationConfirmButton = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("confirm"),
            CrossPasteDialogButtonType.Tonal,
            () => _storageStore.ConfirmMigration(_localeStore, _notificationStore),
            isEnabled: !_storageStore.IsMigrating,
            isLoading: _storageStore.IsMigrating);

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(_migrationCancelButton.Button);
        actions.Children.Add(_migrationConfirmButton.Button);
        root.Children.Add(actions);

        return root;
    }

    private void UpdateMigrationDialogInPlace()
    {
        var isMigrating = _storageStore.IsMigrating;
        if (_migrationProgressBar is not null)
        {
            _migrationProgressBar.Visibility = isMigrating ? Visibility.Visible : Visibility.Collapsed;
            _migrationProgressBar.Value = Math.Clamp(_storageStore.MigrationProgress * 100.0, 0.0, 100.0);
        }

        if (_migrationCancelButton is not null)
        {
            _migrationCancelButton.IsEnabled = !isMigrating;
        }

        if (_migrationConfirmButton is not null)
        {
            _migrationConfirmButton.IsEnabled = !isMigrating;
            _migrationConfirmButton.IsLoading = isMigrating;
        }
    }

    private StackPanel BuildModalHeader(
        CrossPasteIcon icon,
        uint iconArgb,
        string title,
        FontFamily fontFamily)
    {
        var header = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 4, 0, 0),
        };
        header.Children.Add(new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 22,
            Foreground = ThemeBrushHelper.BrushFromArgb(iconArgb),
            VerticalAlignment = VerticalAlignment.Center,
        });
        header.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 19,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
            VerticalAlignment = VerticalAlignment.Center,
        });
        return header;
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
}

// =============================================================================
// Shared Storage / Transfer Primitives & Wrapping Flow Panel
// =============================================================================

internal enum StoragePillStyle
{
    Tonal,
    Text,
    Destructive,
}

internal static class StorageViewPrimitives
{
    private const double SectionCardCornerRadius = 12.0;
    private const double SettingRowMinHeight = 56.0;
    private const double DividerLeadingInset = 56.0;

    public static StackPanel CreatePageStack() => new()
    {
        Orientation = Orientation.Vertical,
        Spacing = 8,
        Padding = new Thickness(16, 0, 16, 16),
    };

    public static TextBlock CreateSectionHeader(ThemePalette palette, string? fontUri, string title, double topPadding) => new()
    {
        Text = title,
        FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
        FontSize = 14,
        FontWeight = FontWeights.SemiBold,
        Foreground = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionTitleColor),
        Margin = new Thickness(8, topPadding, 8, 4),
    };

    public static Border CreateSectionCard(ThemePalette palette, IReadOnlyList<UIElement> children)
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
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = stack,
        };
    }

    public static Border CreateRowDivider(ThemePalette palette, double leadingInset = DividerLeadingInset) => new()
    {
        Height = 1,
        Margin = new Thickness(leadingInset, 0, 0, 0),
        Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
    };

    public static Border CreateIconBadge(CrossPasteIcon icon, IconColorPair iconColor) => new()
    {
        Width = 32,
        Height = 32,
        CornerRadius = new CornerRadius(8),
        Background = ThemeBrushHelper.BrushFromArgb(iconColor.BgColor),
        VerticalAlignment = VerticalAlignment.Center,
        Child = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = ThemeBrushHelper.BrushFromArgb(iconColor.Color),
        },
    };

    public static Grid CreateRowBody(
        ThemePalette palette,
        string? fontUri,
        string title,
        string? subtitle,
        CrossPasteIcon? icon,
        IconColorPair? iconColor,
        FrameworkElement? trailing,
        int titleMaxLines = 1,
        int subtitleMaxLines = 2,
        double titleFontSize = 14.0,
        string? titleTooltip = null,
        string? subtitleTooltip = null)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var grid = new Grid
        {
            ColumnSpacing = 12,
            MinHeight = SettingRowMinHeight,
            Padding = new Thickness(16, 12, 16, 12),
        };

        var col = 0;
        if (icon is CrossPasteIcon ic && iconColor is IconColorPair pair)
        {
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var badge = CreateIconBadge(ic, pair);
            Grid.SetColumn(badge, col++);
            grid.Children.Add(badge);
        }

        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var titleBlock = new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = titleFontSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
            TextWrapping = titleMaxLines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = titleMaxLines,
        };
        if (!string.IsNullOrWhiteSpace(titleTooltip))
        {
            ToolTipService.SetToolTip(titleBlock, titleTooltip);
        }
        textStack.Children.Add(titleBlock);

        if (!string.IsNullOrWhiteSpace(subtitle))
        {
            var subtitleBlock = new TextBlock
            {
                Text = subtitle,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextWrapping = subtitleMaxLines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
                MaxLines = subtitleMaxLines,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            if (!string.IsNullOrWhiteSpace(subtitleTooltip))
            {
                ToolTipService.SetToolTip(subtitleBlock, subtitleTooltip);
            }
            textStack.Children.Add(subtitleBlock);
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

    public static UIElement CreateSwitchRow(
        ThemePalette palette,
        string? fontUri,
        string title,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        bool isOn,
        bool enabled,
        Action<bool> onChange)
    {
        var suppress = false;
        var toggle = new ToggleSwitch
        {
            Tag = $"storage-switch:{title}",
            IsOn = isOn,
            IsEnabled = enabled,
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        toggle.Toggled += (_, _) =>
        {
            if (suppress || !enabled)
            {
                return;
            }
            onChange(toggle.IsOn);
        };

        var body = CreateRowBody(palette, fontUri, title, null, icon, iconColor, toggle);
        var host = new Border
        {
            Background = new SolidColorBrush(Colors.Transparent),
            Opacity = enabled ? 1.0 : 0.60,
            Child = body,
        };
        if (enabled)
        {
            host.PointerEntered += (_, _) =>
                host.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.04);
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
        }
        return host;
    }

    public static UIElement CreateDropdownRow(
        ThemePalette palette,
        string? fontUri,
        string title,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        int selectedIndex,
        IReadOnlyList<(int Index, string Label)> options,
        Action<int> onSelect)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var selectedLabel = options.FirstOrDefault(o => o.Index == selectedIndex).Label
            ?? options.FirstOrDefault().Label
            ?? string.Empty;

        var content = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
        };
        content.Children.Add(new TextBlock
        {
            Text = selectedLabel,
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
        });
        content.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ExpandMore,
            IconSize = 16,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
        });

        var triggerBtn = new Button
        {
            Height = 32,
            MinHeight = 32,
            Padding = new Thickness(12, 0, 10, 0),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
            VerticalAlignment = VerticalAlignment.Center,
            Content = content,
        };
        triggerBtn.Click += (_, _) =>
        {
            var menu = new MenuFlyout
            {
                Placement = FlyoutPlacementMode.BottomEdgeAlignedRight,
            };
            foreach (var (index, label) in options)
            {
                var captured = index;
                var item = new ToggleMenuFlyoutItem
                {
                    Text = label,
                    IsChecked = captured == selectedIndex,
                };
                item.Click += (_, _) => onSelect(captured);
                menu.Items.Add(item);
            }
            menu.ShowAt(triggerBtn);
        };

        return CreateRowBody(palette, fontUri, title, null, icon, iconColor, triggerBtn);
    }

    /// <summary>
    /// Editable numeric counter matching Kotlin <c>Counter(defaultValue, unit, rule)</c> and macOS
    /// <c>StorageCounterRow</c>: decrement button + editable monospaced numeric input + unit + increment button.
    /// </summary>
    public static UIElement CreateCounterRow(
        ThemePalette palette,
        string? fontUri,
        string title,
        string? subtitle,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        int value,
        int min,
        int max,
        int step,
        string unit,
        bool enabled,
        Action<int> onCommit)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var currentValue = value;

        var counterTextBoxStyle = Application.Current.Resources["CrossPasteCounterTextBoxStyle"] as Style;
        var input = new TextBox
        {
            Style = counterTextBoxStyle,
            Text = currentValue.ToString(),
            FontFamily = fontFamily,
            FontSize = 12.5,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
            Background = new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(0),
            Width = 46,
            MinWidth = 46,
            Height = 28,
            MinHeight = 28,
            TextAlignment = TextAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
            IsEnabled = enabled,
        };

        void Commit(int next)
        {
            var clamped = Math.Clamp(next, min, max);
            input.Text = clamped.ToString();
            if (clamped != currentValue)
            {
                currentValue = clamped;
                onCommit(clamped);
            }
        }

        void CommitDraft()
        {
            var trimmed = input.Text?.Trim() ?? string.Empty;
            if (!int.TryParse(trimmed, out var parsed) || parsed < min || parsed > max)
            {
                input.Text = currentValue.ToString();
                return;
            }
            Commit(parsed);
        }

        input.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                CommitDraft();
            }
        };
        input.LostFocus += (_, _) => CommitDraft();

        var minusBtn = CreateStepCircleButton(
            palette,
            CrossPasteIcon.Remove,
            enabled: enabled && (long)currentValue - step >= min,
            onClick: () => Commit((int)Math.Clamp((long)currentValue - step, min, max)));

        var plusBtn = CreateStepCircleButton(
            palette,
            CrossPasteIcon.Add,
            enabled: enabled && (long)currentValue + step <= max,
            onClick: () => Commit((int)Math.Clamp((long)currentValue + step, min, max)));

        var pillContent = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        pillContent.Children.Add(input);
        pillContent.Children.Add(new TextBlock
        {
            Text = unit,
            FontFamily = fontFamily,
            FontSize = 11.5,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        });

        var valuePill = new Border
        {
            Height = 28,
            Padding = new Thickness(8, 0, 8, 0),
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
            VerticalAlignment = VerticalAlignment.Center,
            Child = pillContent,
        };

        var controls = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
            Opacity = enabled ? 1.0 : 0.55,
        };
        controls.Children.Add(minusBtn);
        controls.Children.Add(valuePill);
        controls.Children.Add(plusBtn);

        return CreateRowBody(palette, fontUri, title, subtitle, icon, iconColor, controls, subtitleMaxLines: 3);
    }

    private static Button CreateStepCircleButton(
        ThemePalette palette,
        CrossPasteIcon icon,
        bool enabled,
        Action onClick)
    {
        var btn = new Button
        {
            Width = 26,
            Height = 26,
            MinWidth = 26,
            MinHeight = 26,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(13),
            BorderThickness = new Thickness(0),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
            IsEnabled = enabled,
            Content = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 14,
                Foreground = enabled
                    ? ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface)
                    : ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.30),
            },
        };
        btn.Click += (_, _) => onClick();
        return btn;
    }

    public static (Button Button, TextBlock Label) CreateActionPillButton(
        ThemePalette palette,
        string? fontUri,
        string title,
        StoragePillStyle style,
        bool enabled,
        Action onClick)
    {
        var label = new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            MaxLines = 1,
        };
        var button = new Button
        {
            Height = 32,
            MinHeight = 32,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
            Content = label,
        };
        UpdateActionPillEnabled(palette, button, label, style, enabled);
        button.Click += (_, _) => onClick();
        return (button, label);
    }

    public static void UpdateActionPillEnabled(
        ThemePalette palette,
        Button button,
        TextBlock label,
        StoragePillStyle style,
        bool enabled)
    {
        button.IsEnabled = enabled;
        Brush bg;
        Brush hoverBg;
        Brush fg;

        if (!enabled)
        {
            bg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.10);
            hoverBg = bg;
            fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.38);
        }
        else
        {
            switch (style)
            {
                case StoragePillStyle.Tonal:
                    bg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SecondaryContainer);
                    hoverBg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SecondaryContainer, 0.85);
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSecondaryContainer);
                    break;

                case StoragePillStyle.Text:
                    bg = new SolidColorBrush(Colors.Transparent);
                    hoverBg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary, 0.08);
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
                    break;

                case StoragePillStyle.Destructive:
                    bg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error);
                    hoverBg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error, 0.88);
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnError);
                    break;

                default:
                    bg = new SolidColorBrush(Colors.Transparent);
                    hoverBg = bg;
                    fg = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
                    break;
            }
        }

        button.Background = bg;
        button.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        button.Resources["ButtonBackgroundPressed"] = hoverBg;
        button.Resources["ButtonBackgroundDisabled"] = bg;
        label.Foreground = fg;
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
}

/// <summary>
/// Minimal NativeAOT-safe wrapping horizontal panel matching Compose <c>FlowRow</c>.
/// </summary>
internal sealed partial class FlowWrapPanel : Panel
{
    public double HorizontalSpacing { get; set; } = 8.0;
    public double VerticalSpacing { get; set; } = 8.0;

    protected override Size MeasureOverride(Size availableSize)
    {
        var maxWidth = double.IsInfinity(availableSize.Width) ? double.MaxValue : availableSize.Width;
        var unconstrained = new Size(maxWidth, double.PositiveInfinity);

        double x = 0;
        double y = 0;
        double lineHeight = 0;
        double usedWidth = 0;

        foreach (var child in Children)
        {
            child.Measure(unconstrained);
            var desired = child.DesiredSize;
            if (x > 0 && x + desired.Width > maxWidth)
            {
                x = 0;
                y += lineHeight + VerticalSpacing;
                lineHeight = 0;
            }

            lineHeight = Math.Max(lineHeight, desired.Height);
            x += desired.Width + HorizontalSpacing;
            usedWidth = Math.Max(usedWidth, Math.Min(x - HorizontalSpacing, maxWidth));
        }

        return new Size(usedWidth, y + lineHeight);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        double x = 0;
        double y = 0;
        double lineHeight = 0;

        foreach (var child in Children)
        {
            var desired = child.DesiredSize;
            if (x > 0 && x + desired.Width > finalSize.Width)
            {
                x = 0;
                y += lineHeight + VerticalSpacing;
                lineHeight = 0;
            }

            child.Arrange(new Rect(x, y, desired.Width, desired.Height));
            lineHeight = Math.Max(lineHeight, desired.Height);
            x += desired.Width + HorizontalSpacing;
        }

        return finalSize;
    }
}
