using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 native WinUI 3 implementation of Kotlin <c>ChangeLogContentView.kt</c> and
/// macOS <c>ChangeLogView.swift</c>.
/// </summary>
internal sealed partial class ChangeLogPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly UpdateCheckStore _updateStore;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private bool _showAll;
    private bool _detached;

    public ChangeLogPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        UpdateCheckStore updateStore,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _updateStore = updateStore;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _updateStore.StateChanged += OnUpdateStateChanged;

        RebuildLayout();
    }

    public void UpdateVisuals(ThemePalette palette)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        MarkChangelogSeenIfNeeded();
        RebuildLayout();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _updateStore.StateChanged -= OnUpdateStateChanged;
    }

    private void OnUpdateStateChanged()
    {
        if (_detached)
        {
            return;
        }

        RebuildLayout();
    }

    public void MarkChangelogSeenIfNeeded()
    {
        var current = _settingsStore.Snapshot.AppVersion;
        if (!string.IsNullOrEmpty(current)
            && !string.Equals(_settingsStore.Snapshot.LastSeenChangelogVersion, current, StringComparison.Ordinal))
        {
            _settingsStore.Update(new SettingsPatch(LastSeenChangelogVersion: current));
        }
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var entries = _settingsStore.LoadChangelogEntries(_localeStore.Snapshot.Locale);
        var (primaryEntry, restEntries) = ChangelogEntrySelector.Select(
            entries,
            _settingsStore.Snapshot.AppVersion);

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
            Padding = new Thickness(16, 0, 16, 24),
        };

        if (_updateStore.LatestEvaluation is { HasUpdate: true } eval)
        {
            root.Children.Add(BuildUpdateAvailableBanner(eval, fontFamily));
        }

        if (primaryEntry is not null)
        {
            root.Children.Add(BuildChangelogEntryView(primaryEntry, fontFamily));

            if (_showAll)
            {
                foreach (var entry in restEntries)
                {
                    root.Children.Add(new Border
                    {
                        Height = 1,
                        Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
                    });
                    root.Children.Add(BuildChangelogEntryView(entry, fontFamily));
                }
            }

            if (restEntries.Count > 0)
            {
                var toggleLabel = new TextBlock
                {
                    Text = _localeStore.T(_showAll ? "changelog_show_less" : "changelog_view_full"),
                    FontFamily = fontFamily,
                    FontSize = 13,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                };
                var toggleBtn = new Button
                {
                    Padding = new Thickness(4, 4, 8, 4),
                    MinHeight = 28,
                    CornerRadius = new CornerRadius(6),
                    BorderThickness = new Thickness(0),
                    Background = new SolidColorBrush(Colors.Transparent),
                    HorizontalAlignment = HorizontalAlignment.Left,
                    Content = toggleLabel,
                };
                toggleBtn.Resources["ButtonBackgroundPointerOver"] =
                    ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08);
                toggleBtn.Resources["ButtonBackgroundPressed"] =
                    ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.14);
                toggleBtn.Click += (_, _) =>
                {
                    _showAll = !_showAll;
                    RebuildLayout();
                };
                root.Children.Add(toggleBtn);
            }
        }
        else
        {
            root.Children.Add(new TextBlock
            {
                Text = _localeStore.T("change_log_desc"),
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Center,
                Margin = new Thickness(0, 48, 0, 48),
            });
        }

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private Border BuildUpdateAvailableBanner(UpdateCheckEvaluation eval, FontFamily fontFamily)
    {
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 12,
        };

        var phase = _updateStore.InstallPhase;
        var headline = phase switch
        {
            UpdateInstallPhase.ReadyToInstall => _localeStore.T("update_ready"),
            UpdateInstallPhase.Downloading => $"{_localeStore.T("update_downloading")} ({_updateStore.DownloadProgressPercent}%)",
            UpdateInstallPhase.Verifying => _localeStore.T("update_verifying"),
            UpdateInstallPhase.Installing => _localeStore.T("update_restarting"),
            _ => $"{_localeStore.T("update_available")} v{eval.LatestVersion}",
        };

        stack.Children.Add(new TextBlock
        {
            Text = headline,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer),
            TextWrapping = TextWrapping.Wrap,
        });

        if (phase is UpdateInstallPhase.Downloading or UpdateInstallPhase.Verifying)
        {
            stack.Children.Add(new ProgressBar
            {
                Minimum = 0,
                Maximum = 100,
                Value = _updateStore.DownloadProgressPercent,
                IsIndeterminate = phase == UpdateInstallPhase.Verifying || _updateStore.DownloadProgressPercent <= 0,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            });

            var cancelBtn = DialogComponents.CreateDialogButton(
                _palette,
                _settingsStore.Snapshot.Font,
                _localeStore.T("cancel"),
                CrossPasteDialogButtonType.Text,
                () => _updateStore.CancelActiveDownload());
            cancelBtn.Button.HorizontalAlignment = HorizontalAlignment.Left;
            stack.Children.Add(cancelBtn.Button);
        }
        else if (phase == UpdateInstallPhase.Installing)
        {
            var restartingBtn = DialogComponents.CreateDialogButton(
                _palette,
                _settingsStore.Snapshot.Font,
                _localeStore.T("update_restarting"),
                CrossPasteDialogButtonType.Filled,
                () => { });
            restartingBtn.Button.IsEnabled = false;
            restartingBtn.Button.HorizontalAlignment = HorizontalAlignment.Left;
            stack.Children.Add(restartingBtn.Button);
        }
        else
        {
            if (phase == UpdateInstallPhase.Failed && !string.IsNullOrWhiteSpace(_updateStore.FailureReasonKey))
            {
                stack.Children.Add(new TextBlock
                {
                    Text = _localeStore.T(_updateStore.FailureReasonKey!),
                    FontFamily = fontFamily,
                    FontSize = 12,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                    TextWrapping = TextWrapping.Wrap,
                });
            }

            var buttonKey = phase == UpdateInstallPhase.ReadyToInstall
                ? "update_restart_now"
                : (_updateStore.Channel == WindowsUpdateChannel.Store ? "update_now" : "update_download");

            var actionBtn = DialogComponents.CreateDialogButton(
                _palette,
                _settingsStore.Snapshot.Font,
                _localeStore.T(buttonKey),
                CrossPasteDialogButtonType.Filled,
                () => _updateStore.TriggerPrimaryUpdateAction(
                    _settingsStore.Snapshot,
                    _localeStore,
                    _notificationStore));
            actionBtn.Button.HorizontalAlignment = HorizontalAlignment.Left;
            stack.Children.Add(actionBtn.Button);
        }

        return new Border
        {
            Padding = new Thickness(16),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer),
            Child = stack,
        };
    }

    private StackPanel BuildChangelogEntryView(ChangelogEntry entry, FontFamily fontFamily)
    {
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 10,
        };

        var headerRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
        };
        headerRow.Children.Add(new TextBlock
        {
            Text = $"v{entry.Version}",
            FontFamily = fontFamily,
            FontSize = 20,
            FontWeight = FontWeights.Bold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            VerticalAlignment = VerticalAlignment.Bottom,
        });
        if (!string.IsNullOrWhiteSpace(entry.Date))
        {
            headerRow.Children.Add(new TextBlock
            {
                Text = entry.Date,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Bottom,
                Margin = new Thickness(0, 0, 0, 2),
            });
        }
        stack.Children.Add(headerRow);

        foreach (var line in entry.Body)
        {
            stack.Children.Add(BuildChangelogLine(line, fontFamily));
        }

        return stack;
    }

    private UIElement BuildChangelogLine(string line, FontFamily fontFamily)
    {
        switch (CrosspasteFfiMethods.ParseChangelogLine(line))
        {
            case UiChangelogLineKind.Blank:
                return new Border { Height = 8 };

            case UiChangelogLineKind.Heading heading:
                return BuildInlineTextBlock(
                    heading.Text,
                    fontFamily,
                    fontSize: 14,
                    fontWeight: FontWeights.SemiBold,
                    baseArgb: _palette.Scheme.OnSurface);

            case UiChangelogLineKind.Bullet bullet:
                var row = new Grid
                {
                    ColumnSpacing = 8,
                };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

                var bulletDot = new TextBlock
                {
                    Text = "•",
                    FontFamily = fontFamily,
                    FontSize = 13,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                };
                Grid.SetColumn(bulletDot, 0);
                row.Children.Add(bulletDot);

                var body = BuildInlineTextBlock(
                    bullet.Text,
                    fontFamily,
                    fontSize: 13,
                    fontWeight: FontWeights.Normal,
                    baseArgb: _palette.Scheme.OnSurfaceVariant);
                Grid.SetColumn(body, 1);
                row.Children.Add(body);
                return row;

            case UiChangelogLineKind.Body bodyText:
                var paragraph = BuildInlineTextBlock(
                    bodyText.Text,
                    fontFamily,
                    fontSize: 13,
                    fontWeight: FontWeights.Normal,
                    baseArgb: _palette.Scheme.OnSurfaceVariant);
                paragraph.Margin = new Thickness(10, 0, 0, 0);
                return paragraph;

            default:
                return new Border { Height = 8 };
        }
    }

    private TextBlock BuildInlineTextBlock(
        string text,
        FontFamily fontFamily,
        double fontSize,
        global::Windows.UI.Text.FontWeight fontWeight,
        uint baseArgb)
    {
        var tb = new TextBlock
        {
            FontFamily = fontFamily,
            FontSize = fontSize,
            FontWeight = fontWeight,
            Foreground = ThemeBrushHelper.BrushFromArgb(baseArgb),
            TextWrapping = TextWrapping.Wrap,
            IsTextSelectionEnabled = true,
        };

        var baseBrush = ThemeBrushHelper.BrushFromArgb(baseArgb);
        var linkBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);

        foreach (var segment in ChangelogInlineParser.Parse(text))
        {
            switch (segment)
            {
                case ChangelogInlineSegment.Text t:
                    tb.Inlines.Add(new Run
                    {
                        Text = t.Value,
                        Foreground = baseBrush,
                    });
                    break;

                case ChangelogInlineSegment.Bold b:
                    tb.Inlines.Add(new Run
                    {
                        Text = b.Value,
                        FontWeight = FontWeights.Bold,
                        Foreground = baseBrush,
                    });
                    break;

                case ChangelogInlineSegment.Link l:
                    var link = new Hyperlink
                    {
                        Foreground = linkBrush,
                        UnderlineStyle = UnderlineStyle.Single,
                    };
                    var targetUrl = l.Url;
                    link.Click += (_, _) => Win32Interop.OpenShellTarget(targetUrl);
                    link.Inlines.Add(new Run { Text = l.Display });
                    tb.Inlines.Add(link);
                    break;
            }
        }

        return tb;
    }
}
