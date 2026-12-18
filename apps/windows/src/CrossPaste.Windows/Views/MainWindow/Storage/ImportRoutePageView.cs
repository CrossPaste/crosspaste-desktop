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

