using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace CrossPaste.Windows;

// =============================================================================
// CLI Tool Sub-Page (`CliToolContentView.kt` + `CliToolSettingView.kt`)
// =============================================================================

internal sealed partial class CliToolPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private CliToolStatus _status = CliToolPresentation.DefaultProbingStatus();
    private bool _isProbingShells = true;
    private bool _isInstalling;
    private bool _detached;

    public CliToolPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        RebuildLayout();
        RefreshStatusAsync();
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
        _detached = true;
    }

    private void RefreshStatusAsync()
    {
        _isProbingShells = true;
        _ = Task.Run(() =>
        {
            CliToolStatus next;
            try
            {
                next = CrosspasteFfiMethods.InspectCliTool(probeShells: true);
            }
            catch
            {
                next = CliToolPresentation.DefaultProbingStatus() with { State = CliSymlinkState.BinaryMissing };
            }

            DispatcherQueue.TryEnqueue(() =>
            {
                if (_detached)
                {
                    return;
                }
                _status = next;
                _isProbingShells = false;
                RebuildLayout();
            });
        });
    }

    private void PerformInstallAsync()
    {
        if (_isInstalling)
        {
            return;
        }

        _isInstalling = true;
        RebuildLayout();

        _ = Task.Run(() =>
        {
            CliInstallResult result;
            CliToolStatus refreshed;
            try
            {
                result = CrosspasteFfiMethods.InstallCliTool();
                refreshed = CrosspasteFfiMethods.InspectCliTool(probeShells: true);
            }
            catch
            {
                result = CliInstallResult.Failure;
                refreshed = _status;
            }

            DispatcherQueue.TryEnqueue(() =>
            {
                if (_detached)
                {
                    return;
                }

                _isInstalling = false;
                _status = refreshed;
                _isProbingShells = false;
                RebuildLayout();

                switch (result)
                {
                    case CliInstallResult.Success:
                        _notificationStore.PushLocal(
                            title: _localeStore.T("cli_tool_installed"),
                            message: _localeStore.T("cli_tool_windows_path_added"),
                            messageType: NotificationMessageType.Success,
                            durationMs: 4_000);
                        break;
                    case CliInstallResult.Cancelled:
                        break;
                    default:
                        _notificationStore.PushLocal(
                            title: _localeStore.T("install_cli_tool_failed"),
                            messageType: NotificationMessageType.Error,
                            durationMs: 4_000);
                        break;
                }
            });
        });
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontUri = _settingsStore.Snapshot.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);

#if DEBUG
        const bool isDebugBuild = true;
#else
        const bool isDebugBuild = false;
#endif

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        // Status / Action Card
        var statusRow = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T(CliToolPresentation.TitleKey(_status.State)),
            subtitle: _localeStore.T(CliToolPresentation.SubtitleKey(_status.State, isDebugBuild)),
            icon: CrossPasteIcon.Terminal,
            iconColor: _palette.IconColors.Green,
            trailing: BuildTrailingStatusControl(fontFamily),
            subtitleMaxLines: 4);
        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, [statusRow]));

        // Executable path
        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("executable_path"),
            topPadding: 16));

        FrameworkElement pathElement;
        if (!string.IsNullOrEmpty(_status.BinaryPath))
        {
            pathElement = new TextBlock
            {
                Text = _status.BinaryPath,
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                IsTextSelectionEnabled = true,
            };
        }
        else if (_status.State == CliSymlinkState.Probing)
        {
            pathElement = new TextBlock
            {
                Text = "…",
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            };
        }
        else
        {
            pathElement = new TextBlock
            {
                Text = _localeStore.T("cli_binary_missing"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                TextWrapping = TextWrapping.Wrap,
            };
        }
        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [new Border { Padding = new Thickness(16), Child = pathElement }]));

        // Shell availability
        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("shell_availability"),
            topPadding: 16));

        var shellItems = new List<UIElement>();
        if (_isProbingShells && _status.Shells.Length == 0)
        {
            shellItems.Add(BuildShellRow("…", resolvedPath: null, available: false, statusText: string.Empty, fontFamily));
        }
        else
        {
            for (var i = 0; i < _status.Shells.Length; i++)
            {
                if (i > 0)
                {
                    shellItems.Add(ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 16));
                }

                var shell = _status.Shells[i];
                shellItems.Add(BuildShellRow(
                    shell.Shell,
                    shell.ResolvedPath,
                    shell.Available,
                    _localeStore.T(shell.Available ? "available" : "unavailable"),
                    fontFamily));
            }
        }
        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, shellItems));

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private FrameworkElement? BuildTrailingStatusControl(FontFamily fontFamily)
    {
        if (_status.State == CliSymlinkState.Installed)
        {
            return new TextBlock
            {
                Text = _localeStore.T("cli_tool_installed"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
        }

        if (CliToolPresentation.IsActionable(_status.State))
        {
            var actionKey = _isInstalling ? "installing" : CliToolPresentation.ActionKey(_status.State);
            var btn = new Button
            {
                IsEnabled = !_isInstalling,
                Padding = new Thickness(10, 4, 10, 4),
                MinHeight = 30,
                CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(0),
                Background = new SolidColorBrush(Colors.Transparent),
                VerticalAlignment = VerticalAlignment.Center,
                Content = new TextBlock
                {
                    Text = _localeStore.T(actionKey),
                    FontFamily = fontFamily,
                    FontSize = 13,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(
                        _isInstalling ? _palette.Scheme.OnSurfaceVariant : _palette.Scheme.Primary),
                },
            };
            btn.Resources["ButtonBackgroundPointerOver"] =
                ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08);
            btn.Resources["ButtonBackgroundPressed"] =
                ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.14);
            btn.Click += (_, _) => PerformInstallAsync();
            return btn;
        }

        if (_status.State == CliSymlinkState.BinaryMissing)
        {
            return new TextBlock
            {
                Text = _localeStore.T("cli_binary_missing"),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
            };
        }

        return null;
    }

    private UIElement BuildShellRow(
        string shell,
        string? resolvedPath,
        bool available,
        string statusText,
        FontFamily fontFamily)
    {
        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            MinHeight = 44,
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = shell,
            FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
        });
        if (!string.IsNullOrEmpty(resolvedPath))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = resolvedPath,
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 11,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
            });
        }
        Grid.SetColumn(textStack, 0);
        grid.Children.Add(textStack);

        if (!string.IsNullOrEmpty(statusText))
        {
            var statusLabel = new TextBlock
            {
                Text = statusText,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(
                    available ? _palette.Scheme.Primary : _palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(statusLabel, 1);
            grid.Children.Add(statusLabel);
        }

        return grid;
    }
}

