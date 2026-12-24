using CrossPaste.Core;
using CrossPaste.FFI;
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

    private ThemePalette _palette;
    private string? _fontUri;
    private PluginItemViewModel? _pendingEnablePlugin;
    private bool _wasOpen;
    private bool _detached;
    private Control? _primaryFocusTarget;

    public PluginsModalOverlay(
        LocaleStore localeStore,
        PluginsStore pluginsStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _pluginsStore = pluginsStore;
        _palette = palette;
        _fontUri = fontUri;

        Visibility = Visibility.Collapsed;
        IsHitTestVisible = false;
        PreviewKeyDown += OnOverlayPreviewKeyDown;

        _pluginsStore.PluginsChanged += OnPluginsChanged;
        Refresh();
    }

    public event Action<bool>? ModalOpenChanged;

    public bool IsModalOpen => _pendingEnablePlugin is not null;

    public void ShowEnableConsent(PluginItemViewModel plugin)
    {
        if (_detached || !plugin.Toggleable)
        {
            return;
        }

        _pendingEnablePlugin = plugin;
        Refresh();
    }

    public void Dismiss()
    {
        if (_pendingEnablePlugin is not null)
        {
            _pendingEnablePlugin = null;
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

        var isOpen = _pendingEnablePlugin is not null;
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
        _pluginsStore.PluginsChanged -= OnPluginsChanged;
        PreviewKeyDown -= OnOverlayPreviewKeyDown;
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
            Dismiss();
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
}
