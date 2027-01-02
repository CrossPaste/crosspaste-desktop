using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;

namespace CrossPaste.Windows;

// =============================================================================
// Native Windows OCR Settings Sub-Page (`Windows.Media.Ocr` / macOS `OCRSettingsView`)
// =============================================================================

internal sealed partial class OcrSettingsPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly DispatcherQueue _dispatcherQueue;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private IReadOnlyList<WindowsOcrLanguageInfo> _availableLanguages = Array.Empty<WindowsOcrLanguageInfo>();
    private WindowsOcrLanguageInfo? _fallbackLanguage;
    private WindowsOcrLanguageMode _mode = WindowsOcrLanguageMode.Auto;
    private string? _selectedLanguageTag;
    private string? _missingLanguageTag;
    private bool _isLoadingLanguages = true;
    private long _loadGeneration;
    private bool _detached;

    public OcrSettingsPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _dispatcherQueue = DispatcherQueue.GetForCurrentThread();
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _settingsStore.SettingsChanged += OnSettingsChanged;
        RebuildLayout();
        BeginReloadSystemLanguagesAsync();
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
        _loadGeneration++;
        _settingsStore.SettingsChanged -= OnSettingsChanged;
    }

    private void OnSettingsChanged(SettingsSnapshot _)
    {
        if (_detached)
        {
            return;
        }

        if (!_isLoadingLanguages && !WindowsOcrPreferencesStore.Default.HasExplicitPreference())
        {
            LoadPreferencesForCurrentLanguages();
        }
        RebuildLayout();
    }

    private void BeginReloadSystemLanguagesAsync()
    {
        var generation = ++_loadGeneration;
        if (!_isLoadingLanguages)
        {
            _isLoadingLanguages = true;
            RebuildLayout();
        }

        _ = Task.Run(() =>
        {
            IReadOnlyList<WindowsOcrLanguageInfo> available = Array.Empty<WindowsOcrLanguageInfo>();
            WindowsOcrLanguageInfo? fallback = null;
            try
            {
                available = WindowsOcrService.GetAvailableLanguages();
                fallback = WindowsOcrService.GetEffectiveFallbackLanguageInfo();
            }
            catch (Exception ex)
            {
                ShellLogger.Warn("OcrSettingsPageView", $"Failed to enumerate Windows OCR languages: {ex.Message}");
            }

            _dispatcherQueue.TryEnqueue(() =>
            {
                if (_detached || generation != _loadGeneration)
                {
                    return;
                }

                _availableLanguages = available;
                _fallbackLanguage = fallback;
                _isLoadingLanguages = false;
                LoadPreferencesForCurrentLanguages();
                RebuildLayout();
            });
        });
    }

    private void LoadPreferencesForCurrentLanguages()
    {
        var installedTags = _availableLanguages.Select(static l => l.LanguageTag).ToArray();
        var config = WindowsOcrPreferencesStore.Default.Load(
            _settingsStore.Snapshot.OcrLanguage,
            installedTags);
        _mode = config.Mode;
        _selectedLanguageTag = config.SelectedLanguageTag;
        _missingLanguageTag = config.MissingLanguageTag;
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontUri = _settingsStore.Snapshot.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("ocr_recognition_language"),
            topPadding: 0));

        var modeContent = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 12,
            Padding = new Thickness(16),
        };
        modeContent.Children.Add(BuildModeSegmentedControl(fontFamily));

        var modeDesc = _localeStore.T(
            _mode == WindowsOcrLanguageMode.Auto
                ? "ocr_windows_auto_desc"
                : "ocr_windows_custom_desc");
        modeContent.Children.Add(new TextBlock
        {
            Text = modeDesc,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        if (_mode == WindowsOcrLanguageMode.Auto && _fallbackLanguage is not null)
        {
            modeContent.Children.Add(new TextBlock
            {
                Text = $"{_fallbackLanguage.DisplayName} ({_fallbackLanguage.LanguageTag})",
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 11,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, [modeContent]));

        if (_availableLanguages.Count == 0 && !_isLoadingLanguages)
        {
            root.Children.Add(BuildWarningBanner(
                _localeStore.T("ocr_windows_no_languages"),
                fontFamily));
        }
        else if (_availableLanguages.Count > 0 && _mode == WindowsOcrLanguageMode.Custom)
        {
            if (!string.IsNullOrWhiteSpace(_missingLanguageTag))
            {
                var fallbackInfo = _fallbackLanguage ?? _availableLanguages[0];
                var fallbackDisplay = $"{fallbackInfo.DisplayName} ({fallbackInfo.LanguageTag})";
                root.Children.Add(BuildWarningBanner(
                    _localeStore.T(
                        "ocr_windows_selected_language_missing",
                        ("language", _missingLanguageTag),
                        ("fallback", fallbackDisplay)),
                    fontFamily));
            }

            root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
                _palette,
                fontUri,
                _localeStore.T("ocr_available_languages"),
                topPadding: 16));

            var langRows = new List<UIElement>(_availableLanguages.Count * 2);
            for (var i = 0; i < _availableLanguages.Count; i++)
            {
                if (i > 0)
                {
                    langRows.Add(ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 16));
                }

                var lang = _availableLanguages[i];
                var isSelected = !string.IsNullOrEmpty(_selectedLanguageTag)
                    && string.Equals(lang.LanguageTag, _selectedLanguageTag, StringComparison.OrdinalIgnoreCase);
                langRows.Add(BuildLanguageOptionRow(lang, isSelected, fontFamily));
            }

            root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, langRows));
        }

        // System Windows Language Settings + Refresh card
        var manageRow = ExtensionUiHelpers.CreateNavRow(
            _palette,
            fontUri,
            title: _localeStore.T("ocr_windows_manage_languages"),
            subtitle: _localeStore.T("ocr_windows_manage_languages_desc"),
            icon: CrossPasteIcon.Language,
            iconColor: _palette.IconColors.Blue,
            onClick: () => Win32Interop.OpenShellTarget("ms-settings:regionlanguage"),
            subtitleMaxLines: 2);

        var refreshBody = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T("refresh"),
            subtitle: null,
            icon: CrossPasteIcon.Refresh,
            iconColor: _palette.IconColors.Violet,
            trailing: null);
        var refreshBtn = ExtensionUiHelpers.CreateInteractiveRowButton(_palette, refreshBody);
        refreshBtn.IsEnabled = !_isLoadingLanguages;
        refreshBtn.Click += (_, _) =>
        {
            if (!_isLoadingLanguages)
            {
                BeginReloadSystemLanguagesAsync();
            }
        };

        var manageCard = ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [
                manageRow,
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                refreshBtn,
            ]);
        manageCard.Margin = new Thickness(0, 12, 0, 0);
        root.Children.Add(manageCard);

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private Border BuildModeSegmentedControl(FontFamily fontFamily)
    {
        var grid = new Grid { ColumnSpacing = 4 };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var modes = new[]
        {
            (Mode: WindowsOcrLanguageMode.Auto, Label: _localeStore.T("ocr_language_auto")),
            (Mode: WindowsOcrLanguageMode.Custom, Label: _localeStore.T("ocr_language_custom")),
        };

        for (var i = 0; i < modes.Length; i++)
        {
            var entry = modes[i];
            var isSelected = _mode == entry.Mode;
            var btn = new Button
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Height = 32,
                MinHeight = 32,
                Padding = new Thickness(8, 0, 8, 0),
                CornerRadius = new CornerRadius(8),
                BorderThickness = new Thickness(0),
                IsEnabled = !_isLoadingLanguages,
                Background = isSelected
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
                    : new SolidColorBrush(Colors.Transparent),
                Content = new TextBlock
                {
                    Text = entry.Label,
                    FontFamily = fontFamily,
                    FontSize = 13,
                    FontWeight = isSelected ? FontWeights.SemiBold : FontWeights.Normal,
                    Foreground = ThemeBrushHelper.BrushFromArgb(
                        isSelected ? _palette.Scheme.OnPrimaryContainer : _palette.Scheme.OnSurfaceVariant),
                },
            };
            btn.Click += (_, _) =>
            {
                if (_mode == entry.Mode)
                {
                    return;
                }

                if (entry.Mode == WindowsOcrLanguageMode.Auto)
                {
                    var preserved = _selectedLanguageTag ?? _missingLanguageTag;
                    if (!WindowsOcrPreferencesStore.Default.TrySaveAuto(preserved, out var saveError))
                    {
                        ReportPreferenceSaveError(saveError);
                        return;
                    }
                    _mode = WindowsOcrLanguageMode.Auto;
                    _missingLanguageTag = null;
                }
                else
                {
                    var chosen = _selectedLanguageTag
                        ?? _fallbackLanguage?.LanguageTag
                        ?? (_availableLanguages.Count > 0 ? _availableLanguages[0].LanguageTag : null);
                    if (!WindowsOcrPreferencesStore.Default.TrySaveCustomLanguage(chosen, out var saveError))
                    {
                        ReportPreferenceSaveError(saveError);
                        return;
                    }
                    _mode = WindowsOcrLanguageMode.Custom;
                    _selectedLanguageTag = chosen;
                    _missingLanguageTag = null;
                }
                RebuildLayout();
            };
            Grid.SetColumn(btn, i);
            grid.Children.Add(btn);
        }

        return new Border
        {
            Padding = new Thickness(3),
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest),
            Child = grid,
        };
    }

    private Button BuildLanguageOptionRow(
        WindowsOcrLanguageInfo lang,
        bool isSelected,
        FontFamily fontFamily)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            MinHeight = 48,
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var indicator = new Grid
        {
            Width = 18,
            Height = 18,
            VerticalAlignment = VerticalAlignment.Center,
        };
        indicator.Children.Add(new Ellipse
        {
            Width = 18,
            Height = 18,
            Stroke = ThemeBrushHelper.BrushFromArgb(
                isSelected ? _palette.Scheme.Primary : _palette.Scheme.OnSurfaceVariant),
            StrokeThickness = 2,
        });
        if (isSelected)
        {
            indicator.Children.Add(new Ellipse
            {
                Width = 10,
                Height = 10,
                Fill = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            });
        }
        Grid.SetColumn(indicator, 0);
        grid.Children.Add(indicator);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = lang.DisplayName,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = isSelected ? FontWeights.Medium : FontWeights.Normal,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = lang.LanguageTag,
            FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            MaxLines = 1,
        });
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var btn = ExtensionUiHelpers.CreateInteractiveRowButton(_palette, grid);
        btn.MinHeight = 48;
        btn.IsEnabled = !_isLoadingLanguages;
        btn.Click += (_, _) =>
        {
            if (_isLoadingLanguages)
            {
                return;
            }
            if (!WindowsOcrPreferencesStore.Default.TrySaveCustomLanguage(lang.LanguageTag, out var saveError))
            {
                ReportPreferenceSaveError(saveError);
                return;
            }
            _mode = WindowsOcrLanguageMode.Custom;
            _selectedLanguageTag = lang.LanguageTag;
            _missingLanguageTag = null;
            RebuildLayout();
        };
        return btn;
    }

    private Border BuildWarningBanner(string message, FontFamily fontFamily)
    {
        var warningGrid = new Grid
        {
            ColumnSpacing = 10,
            Padding = new Thickness(12),
        };
        warningGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        warningGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var warnIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.InfoFilled,
            IconSize = 16,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 1, 0, 0),
        };
        Grid.SetColumn(warnIcon, 0);
        warningGrid.Children.Add(warnIcon);

        var warnText = new TextBlock
        {
            Text = message,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        };
        Grid.SetColumn(warnText, 1);
        warningGrid.Children.Add(warnText);

        return new Border
        {
            Margin = new Thickness(0, 4, 0, 0),
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error, 0.12),
            Child = warningGrid,
        };
    }

    private void ReportPreferenceSaveError(string? detail)
    {
        _notificationStore.PushLocal(
            title: _localeStore.T("save_failed"),
            message: detail,
            messageType: NotificationMessageType.Error,
            durationMs: 3_500);
    }
}

