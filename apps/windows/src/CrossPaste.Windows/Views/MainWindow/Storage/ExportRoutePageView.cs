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

