using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Full-window modal scrim mounted inside <see cref="CrossPasteMainWindow"/> for the plugin
/// first-enable consent dialog, matching Kotlin <c>EnablePluginDialog</c> (<c>PluginsContentView.kt</c>)
/// and macOS <c>PluginsExtensionView.enablePluginDialog</c>.
/// </summary>
internal sealed partial class PluginsModalOverlay : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly PluginsStore _pluginsStore;
    private readonly Func<bool>? _isCrossMouseModalBlocked;
    private readonly Action? _onNavigateToPlugins;

    private ThemePalette _palette;
    private string? _fontUri;
    private PluginItemViewModel? _pendingEnablePlugin;
    private OfficialPluginViewModel? _pendingUninstallPlugin;
    private bool _showingCrossMouseModal;
    private bool _wasOpen;
    private bool _detached;
    private Control? _primaryFocusTarget;

    public PluginsModalOverlay(
        LocaleStore localeStore,
        PluginsStore pluginsStore,
        ThemePalette palette,
        string? fontUri,
        Func<bool>? isCrossMouseModalBlocked = null,
        Action? onNavigateToPlugins = null)
    {
        _localeStore = localeStore;
        _pluginsStore = pluginsStore;
        _palette = palette;
        _fontUri = fontUri;
        _isCrossMouseModalBlocked = isCrossMouseModalBlocked;
        _onNavigateToPlugins = onNavigateToPlugins;

        Visibility = Visibility.Collapsed;
        IsHitTestVisible = false;
        PreviewKeyDown += OnOverlayPreviewKeyDown;

        _pluginsStore.PluginsChanged += OnPluginsChanged;
        _pluginsStore.CrossMousePromoChanged += OnCrossMousePromoChanged;
        _pluginsStore.OfficialPluginsChanged += OnOfficialPluginsChanged;
        Refresh();
    }

    public event Action<bool>? ModalOpenChanged;

    public bool IsEnableConsentOpen => _pendingEnablePlugin is not null;
    public bool IsBlockingPluginModalOpen =>
        _pendingEnablePlugin is not null || _pendingUninstallPlugin is not null;
    public bool IsShowingCrossMouseModal => _showingCrossMouseModal;

    private bool ShouldShowCrossMouseModal =>
        !IsBlockingPluginModalOpen
        && _pluginsStore.CrossMousePromo.ShowContextualModal
        && _isCrossMouseModalBlocked?.Invoke() != true;

    public bool IsModalOpen => IsBlockingPluginModalOpen || ShouldShowCrossMouseModal;

    public void ShowEnableConsent(PluginItemViewModel plugin)
    {
        if (_detached || !plugin.Toggleable)
        {
            return;
        }

        _pendingUninstallPlugin = null;
        _pendingEnablePlugin = plugin;
        Refresh();
    }

    public void ShowUninstallConfirm(OfficialPluginViewModel plugin)
    {
        if (_detached || !plugin.CanUninstall)
        {
            return;
        }

        _pendingEnablePlugin = null;
        _pendingUninstallPlugin = plugin;
        Refresh();
    }

    public void Dismiss()
    {
        if (_pendingEnablePlugin is not null || _pendingUninstallPlugin is not null)
        {
            _pendingEnablePlugin = null;
            _pendingUninstallPlugin = null;
            Refresh();
        }
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        _palette = palette;
        _fontUri = fontUri;
        if (IsModalOpen)
        {
            Refresh();
        }
    }

    public void FocusActiveModal()
    {
        if (_primaryFocusTarget is not null && _primaryFocusTarget.IsEnabled)
        {
            _ = _primaryFocusTarget.Focus(FocusState.Programmatic);
        }
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        Children.Clear();
        _primaryFocusTarget = null;

        var wasShowingCrossMouseModal = _showingCrossMouseModal;
        var showCrossMouseModal = ShouldShowCrossMouseModal;
        _showingCrossMouseModal = !IsBlockingPluginModalOpen && showCrossMouseModal;
        var isOpen = IsBlockingPluginModalOpen || showCrossMouseModal;
        Visibility = isOpen ? Visibility.Visible : Visibility.Collapsed;
        IsHitTestVisible = isOpen;

        if (_pendingEnablePlugin is PluginItemViewModel plugin)
        {
            var scrim = new Border
            {
                Background = new SolidColorBrush(Colors.Black)
                {
                    Opacity = _palette.IsDark ? 0.45 : 0.25,
                },
            };
            scrim.Tapped += (_, _) => Dismiss();
            Children.Add(scrim);

            Children.Add(BuildEnablePluginCard(plugin));
        }
        else if (_pendingUninstallPlugin is OfficialPluginViewModel uninstallPlugin)
        {
            var scrim = new Border
            {
                Background = new SolidColorBrush(Colors.Black)
                {
                    Opacity = _palette.IsDark ? 0.45 : 0.25,
                },
            };
            scrim.Tapped += (_, _) => Dismiss();
            Children.Add(scrim);

            Children.Add(BuildUninstallPluginCard(uninstallPlugin));
        }
        else if (showCrossMouseModal)
        {
            var scrim = new Border
            {
                Background = new SolidColorBrush(Colors.Black)
                {
                    Opacity = _palette.IsDark ? 0.56 : 0.34,
                },
            };
            scrim.Tapped += (_, _) => _pluginsStore.DismissCrossMousePromo(dontShowAgain: false);
            Children.Add(scrim);

            Children.Add(BuildCrossMousePromoCard());
            if (!wasShowingCrossMouseModal)
            {
                _pluginsStore.MarkCrossMousePromoShown();
            }
        }

        if (isOpen != _wasOpen)
        {
            _wasOpen = isOpen;
            ModalOpenChanged?.Invoke(isOpen);
        }

        if (isOpen)
        {
            DispatcherQueue.TryEnqueue(FocusActiveModal);
        }
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _showingCrossMouseModal = false;
        _pluginsStore.PluginsChanged -= OnPluginsChanged;
        _pluginsStore.CrossMousePromoChanged -= OnCrossMousePromoChanged;
        _pluginsStore.OfficialPluginsChanged -= OnOfficialPluginsChanged;
        PreviewKeyDown -= OnOverlayPreviewKeyDown;
    }

    private void OnCrossMousePromoChanged()
    {
        if (_detached || IsBlockingPluginModalOpen)
        {
            return;
        }

        Refresh();
    }

    private void OnOfficialPluginsChanged()
    {
        if (_detached || _pendingUninstallPlugin is null)
        {
            return;
        }

        var latest = _pluginsStore.OfficialPlugin(_pendingUninstallPlugin.PluginId);
        if (latest is null
            || !latest.CanUninstall
            || !string.Equals(
                latest.InstalledDirectory,
                _pendingUninstallPlugin.InstalledDirectory,
                StringComparison.Ordinal))
        {
            Dismiss();
        }
    }

    private void OnPluginsChanged()
    {
        if (_detached || _pendingEnablePlugin is null)
        {
            return;
        }

        var latest = _pluginsStore.Plugins.FirstOrDefault(p =>
            string.Equals(p.DirectoryPath, _pendingEnablePlugin.DirectoryPath, StringComparison.Ordinal));
        if (!PluginApprovalMatcher.StillValid(_pendingEnablePlugin, latest))
        {
            Dismiss();
        }
    }

    private void OnOverlayPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape && IsModalOpen)
        {
            e.Handled = true;
            if (IsBlockingPluginModalOpen)
            {
                Dismiss();
            }
            else
            {
                _pluginsStore.DismissCrossMousePromo(dontShowAgain: false);
            }
        }
    }

    private Border BuildEnablePluginCard(PluginItemViewModel plugin)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var hostsText = plugin.Hosts.Length == 0
            ? _localeStore.T("plugin_no_declared_hosts")
            : _localeStore.T("plugin_declared_hosts", ("hosts", string.Join(", ", plugin.Hosts)));

        var titleText = _localeStore.T("enable_plugin_title", ("name", plugin.DisplayName));

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
        };

        stack.Children.Add(new TextBlock
        {
            Text = titleText,
            FontFamily = fontFamily,
            FontSize = 17,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });

        var bodyStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 12,
        };
        bodyStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(plugin.IsService ? "enable_service_plugin_warning" : "enable_plugin_warning"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        bodyStack.Children.Add(new TextBlock
        {
            Text = PluginApprovalMatcher.FormatMetadataLine(plugin),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        if (plugin.IsService)
        {
            if (plugin.CapabilityLabels.Length == 0)
            {
                bodyStack.Children.Add(new TextBlock
                {
                    Text = _localeStore.T("plugin_no_declared_capabilities"),
                    FontFamily = fontFamily,
                    FontSize = 12,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
                    TextWrapping = TextWrapping.Wrap,
                });
            }
            else
            {
                var capsStack = new StackPanel
                {
                    Orientation = Orientation.Vertical,
                    Spacing = 4,
                };
                capsStack.Children.Add(new TextBlock
                {
                    Text = _localeStore.T("plugin_declared_capabilities"),
                    FontFamily = fontFamily,
                    FontSize = 12,
                    FontWeight = FontWeights.SemiBold,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
                    TextWrapping = TextWrapping.Wrap,
                });
                foreach (var label in plugin.CapabilityLabels)
                {
                    capsStack.Children.Add(new TextBlock
                    {
                        Text = $"• {label}",
                        FontFamily = fontFamily,
                        FontSize = 12,
                        Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
                        TextWrapping = TextWrapping.Wrap,
                    });
                }
                bodyStack.Children.Add(capsStack);
            }
        }
        bodyStack.Children.Add(new TextBlock
        {
            Text = hostsText,
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        if (!string.IsNullOrEmpty(plugin.LicenseNotice))
        {
            bodyStack.Children.Add(new TextBlock
            {
                Text = plugin.LicenseNotice,
                FontFamily = fontFamily,
                FontSize = 11.5,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        stack.Children.Add(new ScrollViewer
        {
            MaxHeight = 220,
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = bodyStack,
        });

        var cancelBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            Dismiss);

        var enableBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("enable"),
            CrossPasteDialogButtonType.Filled,
            () =>
            {
                var dir = plugin.DirectoryPath;
                var approval = PluginApprovalMatcher.CreateApproval(plugin);
                Dismiss();
                _pluginsStore.SetEnabled(dir, enabled: true, approval: approval);
            });

        _primaryFocusTarget = cancelBtn.Button;

        var buttonRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            HorizontalAlignment = HorizontalAlignment.Right,
            Spacing = 8,
        };
        buttonRow.Children.Add(cancelBtn.Button);
        buttonRow.Children.Add(enableBtn.Button);
        stack.Children.Add(buttonRow);

        var card = new Border
        {
            Width = 360,
            Padding = new Thickness(24),
            CornerRadius = new CornerRadius(16),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Child = stack,
        };
        card.Tapped += (_, e) => e.Handled = true;
        return card;
    }

    private Border BuildCrossMousePromoCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };

        var header = new Grid { ColumnSpacing = 14 };
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var badge = new Border
        {
            Width = 36,
            Height = 36,
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.BgColor),
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 2, 0, 0),
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Extension,
                IconSize = 20,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.IconColors.Purple.Color),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        Grid.SetColumn(badge, 0);
        header.Children.Add(badge);

        var titleText = new TextBlock
        {
            Text = _localeStore.T("crossmouse_promo_modal_title"),
            FontFamily = fontFamily,
            FontSize = 18,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        };
        Grid.SetColumn(titleText, 1);
        header.Children.Add(titleText);
        stack.Children.Add(header);

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("crossmouse_promo_modal_desc"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 16, 0, 20),
        });

        var primaryBtn = new Button
        {
            Content = _localeStore.T(
                _pluginsStore.CrossMousePromo.CrossmouseBundled
                    ? "crossmouse_promo_enable_trial_cta"
                    : "crossmouse_promo_install_trial_cta"),
            FontFamily = fontFamily,
            FontSize = 13.5,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            BorderThickness = new Thickness(0),
            CornerRadius = new CornerRadius(12),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Padding = new Thickness(16, 10, 16, 10),
        };
        primaryBtn.Click += (_, _) =>
        {
            _pluginsStore.DismissCrossMousePromo(dontShowAgain: false);
            _onNavigateToPlugins?.Invoke();
            _pluginsStore.ActivateOrInstallCrossMouse();
        };
        stack.Children.Add(primaryBtn);

        var dontShowBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("crossmouse_promo_dont_show_again"),
            CrossPasteDialogButtonType.Text,
            () => _pluginsStore.DismissCrossMousePromo(dontShowAgain: true));

        var laterBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("later"),
            CrossPasteDialogButtonType.Text,
            () => _pluginsStore.DismissCrossMousePromo(dontShowAgain: false));

        _primaryFocusTarget = laterBtn.Button;

        var secondaryRow = new Grid { Margin = new Thickness(0, 10, 0, 0) };
        secondaryRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        secondaryRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        secondaryRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(dontShowBtn.Button, 0);
        Grid.SetColumn(laterBtn.Button, 2);
        secondaryRow.Children.Add(dontShowBtn.Button);
        secondaryRow.Children.Add(laterBtn.Button);
        stack.Children.Add(secondaryRow);

        var card = new Border
        {
            Width = 368,
            Padding = new Thickness(24),
            CornerRadius = new CornerRadius(24),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHigh),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Child = stack,
        };
        card.Tapped += (_, e) => e.Handled = true;
        return card;
    }

    private Border BuildUninstallPluginCard(OfficialPluginViewModel plugin)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 16,
        };

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("plugin_official_uninstall_confirm_title", ("name", plugin.DisplayName)),
            FontFamily = fontFamily,
            FontSize = 17,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });

        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("plugin_official_uninstall_confirm_desc", ("name", plugin.DisplayName)),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });

        var cancelBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            Dismiss);

        var uninstallBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("plugin_official_uninstall"),
            CrossPasteDialogButtonType.Error,
            () =>
            {
                var pluginId = plugin.PluginId;
                var expectedDirectory = plugin.InstalledDirectory;
                Dismiss();
                _pluginsStore.UninstallOfficialPlugin(pluginId, expectedDirectory);
            });

        _primaryFocusTarget = cancelBtn.Button;

        var buttonRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            HorizontalAlignment = HorizontalAlignment.Right,
            Spacing = 8,
        };
        buttonRow.Children.Add(cancelBtn.Button);
        buttonRow.Children.Add(uninstallBtn.Button);
        stack.Children.Add(buttonRow);

        var card = new Border
        {
            Width = 360,
            Padding = new Thickness(24),
            CornerRadius = new CornerRadius(16),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Child = stack,
        };
        card.Tapped += (_, e) => e.Handled = true;
        return card;
    }
}
