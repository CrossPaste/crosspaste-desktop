using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.System;

namespace CrossPaste.Windows;

// =============================================================================
// Plugins Sub-Page (`PluginsContentView.kt` / macOS `PluginsExtensionView`)
// =============================================================================

internal sealed partial class PluginsPageView : Grid
{
    private const double DisabledContentAlpha = 0.38;

    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly PluginsStore _pluginsStore;
    private readonly Action<PluginItemViewModel> _onRequestEnablePlugin;
    private readonly Action<OfficialPluginViewModel> _onRequestUninstallPlugin;
    private readonly ScrollViewer _scrollViewer;

    private ThemePalette _palette;
    private bool _detached;

    public PluginsPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        PluginsStore pluginsStore,
        Action<PluginItemViewModel> onRequestEnablePlugin,
        Action<OfficialPluginViewModel> onRequestUninstallPlugin,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _pluginsStore = pluginsStore;
        _onRequestEnablePlugin = onRequestEnablePlugin;
        _onRequestUninstallPlugin = onRequestUninstallPlugin;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _pluginsStore.PluginsChanged += OnPluginsChanged;
        _pluginsStore.CrossMousePromoChanged += OnPluginsChanged;
        _pluginsStore.OfficialPluginsChanged += OnPluginsChanged;
        RebuildLayout();

        // Opening the page picks up plugins copied in since the last scan and uses cached official catalog.
        _pluginsStore.Reload(refreshCatalogForce: false);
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
        _pluginsStore.PluginsChanged -= OnPluginsChanged;
        _pluginsStore.CrossMousePromoChanged -= OnPluginsChanged;
        _pluginsStore.OfficialPluginsChanged -= OnPluginsChanged;
    }

    private void OnPluginsChanged()
    {
        if (_detached)
        {
            return;
        }

        RebuildLayout();
    }

    private string ResolvePluginsDirectory() =>
        !string.IsNullOrEmpty(_pluginsStore.PluginsDirectory)
            ? _pluginsStore.PluginsDirectory
            : (_settingsStore.PluginsDirectory() ?? string.Empty);

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontUri = _settingsStore.Snapshot.Font;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
        var pluginsDir = ResolvePluginsDirectory();

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        var folderRow = ExtensionUiHelpers.CreateNavRow(
            _palette,
            fontUri,
            title: _localeStore.T("plugin_directory"),
            subtitle: string.IsNullOrEmpty(pluginsDir) ? "—" : pluginsDir,
            icon: CrossPasteIcon.Folder,
            iconColor: _palette.IconColors.Amber,
            onClick: () =>
            {
                var dir = ResolvePluginsDirectory();
                if (!string.IsNullOrEmpty(dir))
                {
                    Win32Interop.OpenShellTarget(dir);
                }
            },
            subtitleMaxLines: 1);

        FrameworkElement? reloadTrailing = _pluginsStore.IsReloading
            ? new ProgressRing
            {
                IsActive = true,
                Width = 16,
                Height = 16,
                VerticalAlignment = VerticalAlignment.Center,
            }
            : null;
        var reloadRowBody = ExtensionUiHelpers.CreateRowBody(
            _palette,
            fontUri,
            title: _localeStore.T("plugin_reload"),
            subtitle: _localeStore.T("plugin_reload_desc"),
            icon: CrossPasteIcon.Refresh,
            iconColor: _palette.IconColors.Blue,
            trailing: reloadTrailing);
        var reloadBtn = ExtensionUiHelpers.CreateInteractiveRowButton(_palette, reloadRowBody);
        reloadBtn.Click += (_, _) => _pluginsStore.Reload(refreshCatalogForce: true);

        root.Children.Add(ExtensionUiHelpers.CreateSectionCard(
            _palette,
            [
                folderRow,
                ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56),
                reloadBtn,
            ]));

        root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
            _palette,
            fontUri,
            _localeStore.T("installed_plugins"),
            topPadding: 16));

        var plugins = _pluginsStore.Plugins;
        if (plugins.Count == 0)
        {
            root.Children.Add(ExtensionUiHelpers.CreateSectionCard(
                _palette,
                [
                    new Border
                    {
                        Padding = new Thickness(16),
                        Child = new TextBlock
                        {
                            Text = _localeStore.T("no_plugins_found"),
                            FontFamily = fontFamily,
                            FontSize = 13,
                            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                            TextWrapping = TextWrapping.Wrap,
                        },
                    },
                ]));
        }
        else
        {
            var rows = new List<UIElement>(plugins.Count * 2);
            for (var i = 0; i < plugins.Count; i++)
            {
                if (i > 0)
                {
                    rows.Add(ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56));
                }

                rows.Add(BuildPluginRow(plugins[i], fontFamily));
            }

            root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, rows));
        }

        var promoKind = _pluginsStore.CrossMousePromo.PluginsCardKind;
        var visibleOfficial = _pluginsStore.OfficialPlugins.Plugins
            .Where(item => !(string.Equals(item.PluginId, PluginsStore.CrossMousePluginId, StringComparison.Ordinal)
                && !item.Installed
                && item.InstallPhase == OfficialPluginInstallPhase.Idle
                && promoKind == CrossMousePromoKind.None))
            .ToList();
        if (visibleOfficial.Count > 0)
        {
            root.Children.Add(ExtensionUiHelpers.CreateSectionHeader(
                _palette,
                fontUri,
                _localeStore.T("crossmouse_official_plugins_section"),
                topPadding: 16));
            var officialRows = new List<UIElement>(visibleOfficial.Count * 2);
            for (var i = 0; i < visibleOfficial.Count; i++)
            {
                if (i > 0)
                {
                    officialRows.Add(ExtensionUiHelpers.CreateRowDivider(_palette, leadingInset: 56));
                }

                officialRows.Add(BuildOfficialPluginRow(visibleOfficial[i], promoKind, fontFamily));
            }
            root.Children.Add(ExtensionUiHelpers.CreateSectionCard(_palette, officialRows));
        }

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private UIElement BuildPluginRow(PluginItemViewModel plugin, FontFamily fontFamily)
    {
        var titleBrush = plugin.Toggleable
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, DisabledContentAlpha);

        Brush subtitleBrush;
        if (plugin.HasErrorStatus)
        {
            subtitleBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error);
        }
        else if (plugin.Toggleable)
        {
            subtitleBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant);
        }
        else
        {
            subtitleBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, DisabledContentAlpha);
        }

        var toggle = new ToggleSwitch
        {
            IsOn = plugin.Enabled,
            IsEnabled = plugin.Toggleable,
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
        };
        var suppressToggle = false;
        toggle.Toggled += (_, _) =>
        {
            if (suppressToggle)
            {
                return;
            }

            if (!plugin.Toggleable)
            {
                suppressToggle = true;
                toggle.IsOn = plugin.Enabled;
                suppressToggle = false;
                return;
            }

            if (toggle.IsOn)
            {
                // Keep visual state off until user explicitly approves the consent modal.
                suppressToggle = true;
                toggle.IsOn = false;
                suppressToggle = false;
                _onRequestEnablePlugin(plugin);
            }
            else
            {
                _pluginsStore.SetEnabled(plugin.DirectoryPath, enabled: false);
            }
        };

        var grid = new Grid
        {
            Padding = new Thickness(16, 10, 16, 10),
            MinHeight = 60,
            ColumnSpacing = 14,
            Background = new SolidColorBrush(Colors.Transparent),
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.BgColor),
            VerticalAlignment = VerticalAlignment.Center,
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Extension,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 3,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = plugin.DisplayName,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = titleBrush,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
        });
        if (!string.IsNullOrEmpty(plugin.StatusText))
        {
            textStack.Children.Add(new TextBlock
            {
                Text = plugin.StatusText,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = subtitleBrush,
                TextWrapping = TextWrapping.Wrap,
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 2,
            });
        }
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        var officialCandidate = _pluginsStore.OfficialPlugin(plugin.Id);
        var official = officialCandidate is not null
            && string.Equals(
                officialCandidate.InstalledDirectory,
                plugin.DirectoryPath,
                StringComparison.Ordinal)
            ? officialCandidate
            : null;
        var showUpdateBtn = official is not null
            && official.HasUpdate
            && official.Action == OfficialPluginAction.Update;
        var showUninstallBtn = official is not null && official.CanUninstall;

        if (showUpdateBtn || plugin.HasSettingsUi || plugin.CanRestart || showUninstallBtn)
        {
            var actionPanel = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 4,
                VerticalAlignment = VerticalAlignment.Center,
            };

            if (showUpdateBtn && official is not null)
            {
                var updateBtn = new Button
                {
                    Content = _localeStore.T("plugin_official_update"),
                    FontFamily = fontFamily,
                    FontSize = 11.5,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary),
                    Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                    BorderThickness = new Thickness(0),
                    CornerRadius = new CornerRadius(12),
                    Padding = new Thickness(10, 4, 10, 4),
                    MinHeight = 24,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                updateBtn.Click += (_, _) => _pluginsStore.InstallOrUpdateOfficialPlugin(official.PluginId);
                actionPanel.Children.Add(updateBtn);
            }

            if (plugin.HasSettingsUi)
            {
                var label = _localeStore.T("plugin_open_settings");
                var settingsBtn = CreateServiceActionButton(
                    CrossPasteIcon.Settings,
                    label,
                    () => _pluginsStore.OpenSettings(plugin.DirectoryPath));
                actionPanel.Children.Add(settingsBtn);
            }

            if (plugin.CanRestart)
            {
                var label = _localeStore.T("plugin_restart");
                var restartBtn = CreateServiceActionButton(
                    CrossPasteIcon.Refresh,
                    label,
                    () => _pluginsStore.RestartServicePlugin(plugin.DirectoryPath));
                actionPanel.Children.Add(restartBtn);
            }

            if (showUninstallBtn && official is not null)
            {
                var label = _localeStore.T("plugin_official_uninstall");
                var uninstallBtn = CreateServiceActionButton(
                    CrossPasteIcon.Delete,
                    label,
                    () => _onRequestUninstallPlugin(official));
                actionPanel.Children.Add(uninstallBtn);
            }

            Grid.SetColumn(actionPanel, 2);
            grid.Children.Add(actionPanel);
        }

        Grid.SetColumn(toggle, 3);
        grid.Children.Add(toggle);

        if (plugin.Toggleable)
        {
            textStack.Tapped += (_, _) =>
            {
                if (plugin.Enabled)
                {
                    _pluginsStore.SetEnabled(plugin.DirectoryPath, enabled: false);
                }
                else
                {
                    _onRequestEnablePlugin(plugin);
                }
            };
        }

        return grid;
    }

    private Button CreateServiceActionButton(CrossPasteIcon icon, string tooltip, Action onClick)
    {
        var button = new Button
        {
            Width = 28,
            Height = 28,
            MinWidth = 0,
            MinHeight = 0,
            Padding = new Thickness(0),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(6),
            Background = new SolidColorBrush(Colors.Transparent),
            VerticalAlignment = VerticalAlignment.Center,
            Content = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 16,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        ToolTipService.SetToolTip(button, tooltip);
        AutomationProperties.SetName(button, tooltip);
        button.Click += (_, _) => onClick();
        return button;
    }

    private UIElement BuildOfficialPluginRow(
        OfficialPluginViewModel item,
        CrossMousePromoKind promoKind,
        FontFamily fontFamily)
    {
        var isCrossMouseNotInstalled =
            string.Equals(item.PluginId, PluginsStore.CrossMousePluginId, StringComparison.Ordinal)
            && !item.Installed;
        var isOwned = promoKind == CrossMousePromoKind.OwnedInstall;

        var title = isCrossMouseNotInstalled
            ? _localeStore.T(isOwned ? "crossmouse_owned_banner_title" : "crossmouse_discovery_card_title")
            : item.DisplayName;
        var desc = isCrossMouseNotInstalled
            ? _localeStore.T(isOwned ? "crossmouse_owned_banner_desc" : "crossmouse_discovery_card_desc")
            : item.Description;
        var cta = isCrossMouseNotInstalled && item.Action == OfficialPluginAction.Install
            ? _localeStore.T(isOwned ? "crossmouse_owned_install_cta" : "crossmouse_discovery_install_cta")
            : item.PrimaryActionLabel;

        var isBusy = item.InstallPhase is OfficialPluginInstallPhase.Checking
            or OfficialPluginInstallPhase.Downloading
            or OfficialPluginInstallPhase.Verifying
            or OfficialPluginInstallPhase.Installing;
        var isFailed = item.InstallPhase == OfficialPluginInstallPhase.Failed;
        var isActionEnabled = item.Action is not OfficialPluginAction.Installed
            and not OfficialPluginAction.Starting
            and not OfficialPluginAction.Busy
            and not OfficialPluginAction.Incompatible;

        var rootStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 12, 16, 12),
            Background = new SolidColorBrush(Colors.Transparent),
        };

        var grid = new Grid
        {
            MinHeight = 40,
            ColumnSpacing = 14,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var badge = new Border
        {
            Width = 32,
            Height = 32,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.BgColor),
            VerticalAlignment = VerticalAlignment.Top,
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Extension,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        grid.Children.Add(badge);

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
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        textStack.Children.Add(new TextBlock
        {
            Text = desc,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        if (!string.IsNullOrEmpty(item.SecondaryStatusText))
        {
            Brush statusBrush = item.Action == OfficialPluginAction.Incompatible
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error)
                : item.HasUpdate
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                    : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant);
            textStack.Children.Add(new TextBlock
            {
                Text = item.SecondaryStatusText,
                FontFamily = fontFamily,
                FontSize = 11.5,
                Foreground = statusBrush,
                TextWrapping = TextWrapping.Wrap,
            });
        }
        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        if (!isBusy)
        {
            var actionBtn = new Button
            {
                Content = cta,
                FontFamily = fontFamily,
                FontSize = 12.5,
                FontWeight = FontWeights.SemiBold,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary),
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                BorderThickness = new Thickness(0),
                CornerRadius = new CornerRadius(14),
                Padding = new Thickness(12, 6, 12, 6),
                MinHeight = 28,
                VerticalAlignment = VerticalAlignment.Center,
                IsEnabled = isActionEnabled,
            };
            actionBtn.Click += (_, _) => _pluginsStore.PerformOfficialPluginPrimaryAction(item);
            Grid.SetColumn(actionBtn, 2);
            grid.Children.Add(actionBtn);
        }

        rootStack.Children.Add(grid);

        if (isBusy)
        {
            var progressBar = new ProgressBar
            {
                Maximum = 100,
                Value = item.ProgressPercent ?? 0,
                IsIndeterminate = item.ProgressPercent is null,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            };
            rootStack.Children.Add(progressBar);

            var progressFooter = new Grid { ColumnSpacing = 8 };
            progressFooter.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            progressFooter.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            if (!string.IsNullOrEmpty(item.ProgressText))
            {
                var progressLabel = new TextBlock
                {
                    Text = item.ProgressText,
                    FontFamily = fontFamily,
                    FontSize = 11.5,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                    VerticalAlignment = VerticalAlignment.Center,
                    TextWrapping = TextWrapping.Wrap,
                };
                Grid.SetColumn(progressLabel, 0);
                progressFooter.Children.Add(progressLabel);
            }

            if (item.CanCancel)
            {
                var cancelBtn = new Button
                {
                    Content = _localeStore.T("cancel"),
                    FontFamily = fontFamily,
                    FontSize = 12,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                    Background = new SolidColorBrush(Colors.Transparent),
                    BorderThickness = new Thickness(0),
                    Padding = new Thickness(8, 4, 8, 4),
                    MinHeight = 24,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                cancelBtn.Click += (_, _) => _pluginsStore.CancelOfficialPluginInstall(item.PluginId);
                Grid.SetColumn(cancelBtn, 1);
                progressFooter.Children.Add(cancelBtn);
            }

            rootStack.Children.Add(progressFooter);
        }
        else if (isFailed && !string.IsNullOrEmpty(item.ErrorMessage))
        {
            rootStack.Children.Add(new TextBlock
            {
                Text = item.ErrorMessage,
                FontFamily = fontFamily,
                FontSize = 11.5,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        return rootStack;
    }
}

