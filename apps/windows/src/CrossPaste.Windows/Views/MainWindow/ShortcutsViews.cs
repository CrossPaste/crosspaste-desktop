using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using Windows.UI.Core;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 WinUI 3 implementation of Kotlin <c>ShortcutKeysContentView.kt</c> and <c>KeyboardView.kt</c>
/// (NativeAOT-compatible programmatic UI matching <see cref="SettingsPagesBuilder"/>).
/// </summary>
internal static class ShortcutsPagesBuilder
{
    private const double SectionCardCornerRadius = 12.0;
    private const double SettingRowMinHeight = 56.0;
    private static readonly FontFamily KeycapMonoFont = new("Consolas, Cascadia Mono, Courier New");

    public static UIElement BuildShortcutKeysPage(SettingsPageContext ctx)
    {
        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("paste_action"), topPadding: 0));
        root.Children.Add(CreateActionGroupCard(ctx, ShortcutActionMetadata.PasteActions));

        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("toggle_window"), topPadding: 16));
        root.Children.Add(CreateActionGroupCard(ctx, ShortcutActionMetadata.ToggleWindowActions));

        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("quick_action"), topPadding: 16));
        root.Children.Add(CreateActionGroupCard(ctx, ShortcutActionMetadata.QuickActions));

        return new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = root,
        };
    }

    public static Border CreateKeyCapView(ThemePalette palette, string label, bool isError = false)
    {
        return new Border
        {
            CornerRadius = new CornerRadius(8),
            Padding = new Thickness(10, 6, 10, 6),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(isError ? palette.Scheme.Error : palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            Child = new TextBlock
            {
                Text = label,
                FontFamily = KeycapMonoFont,
                FontSize = 14,
                FontWeight = FontWeights.Bold,
                Foreground = ThemeBrushHelper.BrushFromArgb(isError ? palette.Scheme.Error : palette.Scheme.OnSurface),
                MaxLines = 1,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
    }

    public static StackPanel CreateKeyCapsRow(
        ThemePalette palette,
        IReadOnlyList<ShortcutKeyViewModel> keys,
        bool isError = false)
    {
        var row = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };

        foreach (var key in keys)
        {
            row.Children.Add(CreateKeyCapView(palette, key.Label, isError));
        }

        return row;
    }

    private static TextBlock CreateSectionHeader(SettingsPageContext ctx, string title, double topPadding)
    {
        return new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font),
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionTitleColor),
            Margin = new Thickness(8, topPadding, 8, 4),
        };
    }

    private static Border CreateActionGroupCard(SettingsPageContext ctx, ShortcutAction[] actions)
    {
        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };

        for (var i = 0; i < actions.Length; i++)
        {
            if (i > 0)
            {
                stack.Children.Add(new Border
                {
                    Height = 1,
                    Margin = new Thickness(16, 0, 0, 0),
                    Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OutlineVariant, 0.5),
                });
            }

            stack.Children.Add(CreateShortcutRow(ctx, actions[i]));
        }

        return new Border
        {
            CornerRadius = new CornerRadius(SectionCardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground),
            Child = stack,
        };
    }

    private static Button CreateShortcutRow(SettingsPageContext ctx, ShortcutAction action)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(ctx.SettingsStore.Snapshot.Font);
        var keys = ctx.ShortcutsStore.Keys(action);

        var grid = new Grid
        {
            ColumnSpacing = 12,
            MinHeight = SettingRowMinHeight,
            Padding = new Thickness(16, 10, 16, 10),
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var titleText = new TextBlock
        {
            Text = ctx.LocaleStore.T(ShortcutActionMetadata.LocalizationKey(action)),
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Normal,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(titleText, 0);
        grid.Children.Add(titleText);

        var registrationFailed = keys.Length > 0 && ctx.ShortcutsStore.IsRegistrationFailed(action);
        FrameworkElement trailing;
        if (keys.Length == 0)
        {
            trailing = new TextBlock
            {
                Text = ctx.LocaleStore.T("unassigned"),
                FontFamily = fontFamily,
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
        }
        else if (registrationFailed)
        {
            var warningRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8,
                VerticalAlignment = VerticalAlignment.Center,
            };
            warningRow.Children.Add(new CrossPasteIconView
            {
                Icon = CrossPasteIcon.WarningFilled,
                IconSize = 16,
                Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
            });
            warningRow.Children.Add(CreateKeyCapsRow(ctx.Palette, keys, isError: true));
            trailing = warningRow;
        }
        else
        {
            trailing = CreateKeyCapsRow(ctx.Palette, keys);
        }

        Grid.SetColumn(trailing, 1);
        grid.Children.Add(trailing);

        var hoverBg = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.04);
        var pressedBg = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.08);
        var btn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            MinHeight = SettingRowMinHeight,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(0),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = grid,
        };
        if (registrationFailed)
        {
            ToolTipService.SetToolTip(
                btn,
                ShortcutsStore.FormatOsRegistrationConflictMessage(keys, ctx.LocaleStore));
        }
        btn.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        btn.Resources["ButtonBackgroundPressed"] = pressedBg;
        btn.Click += (_, _) => ctx.ShortcutsStore.BeginEditing(action);
        return btn;
    }
}

/// <summary>
/// Centered in-window modal overlay for <c>SetShortcutKeysDialog.kt</c> (width <c>380 epx</c>,
/// corner radius <c>24 epx</c>, live keyboard capture via temporary <c>WH_KEYBOARD_LL</c> hook
/// with XAML <c>PreviewKeyDown</c> fallback, and an explicit leading <c>Clear</c> button for
/// assigned shortcuts).
/// </summary>
internal sealed partial class ShortcutsModalOverlay : Grid
{
    private const double DialogWidth = DialogComponents.StandardDialogWidth;

    private readonly LocaleStore _localeStore;
    private readonly ShortcutsStore _shortcutsStore;
    private readonly NotificationStore _notificationStore;
    private readonly nint _ownerHwnd;
    private readonly Border _scrim;
    private readonly Grid _cardHost;

    private ThemePalette _palette;
    private string? _fontUri;
    private ulong _appliedLocaleRevision;
    private ShortcutAction? _renderedAction;
    private ShortcutKeyViewModel[] _capturedKeys = Array.Empty<ShortcutKeyViewModel>();
    private ContentPresenter? _captureBoxContentHost;
    private DialogButtonHandle? _confirmBtn;
    private Control? _previouslyFocusedControl;
    private bool _isModalOpen;
    private bool _hookInstalled;
    private bool _detached;

    public ShortcutsModalOverlay(
        LocaleStore localeStore,
        ShortcutsStore shortcutsStore,
        NotificationStore notificationStore,
        nint ownerHwnd,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _shortcutsStore = shortcutsStore;
        _notificationStore = notificationStore;
        _ownerHwnd = ownerHwnd;
        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeStore.Snapshot.Revision;

        Visibility = Visibility.Collapsed;

        _scrim = new Border
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        _scrim.Tapped += (_, _) => DismissModal();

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

        if (changed && _renderedAction is ShortcutAction action)
        {
            BuildAndMountCard(action);
        }
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        var action = _shortcutsStore.ActiveEditingAction;
        if (action is null)
        {
            CloseModalVisuals();
            return;
        }

        if (_renderedAction == action && _isModalOpen)
        {
            return;
        }

        var wasOpen = _isModalOpen;
        if (!wasOpen && XamlRoot is not null && FocusManager.GetFocusedElement(XamlRoot) is Control focused)
        {
            _previouslyFocusedControl = focused;
        }

        _renderedAction = action;
        _capturedKeys = Array.Empty<ShortcutKeyViewModel>();
        BuildAndMountCard(action.Value);
        Visibility = Visibility.Visible;
        _isModalOpen = true;

        InstallCaptureHook();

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
        RemoveCaptureHook();
        _cardHost.PreviewKeyDown -= OnCardHostPreviewKeyDown;
        _cardHost.Children.Clear();
        _captureBoxContentHost = null;
        _confirmBtn = null;
        _renderedAction = null;
        _capturedKeys = Array.Empty<ShortcutKeyViewModel>();
        _previouslyFocusedControl = null;
        Visibility = Visibility.Collapsed;
        if (_isModalOpen)
        {
            _isModalOpen = false;
            ModalOpenChanged?.Invoke(false);
        }
    }

    private void DismissModal()
    {
        _shortcutsStore.EndEditing();
    }

    private void CloseModalVisuals()
    {
        RemoveCaptureHook();
        _renderedAction = null;
        _capturedKeys = Array.Empty<ShortcutKeyViewModel>();
        _captureBoxContentHost = null;
        _confirmBtn = null;
        _cardHost.Children.Clear();
        Visibility = Visibility.Collapsed;

        var wasOpen = _isModalOpen;
        _isModalOpen = false;
        if (wasOpen)
        {
            ModalOpenChanged?.Invoke(false);
            var restore = _previouslyFocusedControl;
            _previouslyFocusedControl = null;
            if (restore is not null && restore.IsLoaded && restore.IsEnabled)
            {
                _ = restore.Focus(FocusState.Programmatic);
            }
        }
    }

    private void ApplyScrimBrush()
    {
        _scrim.Background = ThemeBrushHelper.BrushFromArgb(
            0xFF000000,
            _palette.IsDark ? 0.56 : 0.34);
    }

    private void BuildAndMountCard(ShortcutAction action)
    {
        _cardHost.Children.Clear();

        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        // Title row: Keyboard icon (24 epx) + 16 epx spacing + shortcut_setting_title
        var titleRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 16,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 4, 0, 0),
        };
        titleRow.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Keyboard,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            VerticalAlignment = VerticalAlignment.Center,
        });
        titleRow.Children.Add(new TextBlock
        {
            Text = _localeStore.T("shortcut_setting_title"),
            FontFamily = fontFamily,
            FontSize = 20,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            MaxLines = 1,
            TextTrimming = TextTrimming.CharacterEllipsis,
            VerticalAlignment = VerticalAlignment.Center,
        });

        // Description text
        var descText = new TextBlock
        {
            Text = _localeStore.T("shortcut_setting_desc"),
            FontFamily = fontFamily,
            FontSize = 13.5,
            LineHeight = 19,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        };

        // 44 epx bordered key capture box
        var captureGrid = new Grid
        {
            ColumnSpacing = 8,
            Padding = new Thickness(16, 0, 16, 0),
        };
        captureGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        captureGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var editIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Edit,
            IconSize = 16,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(editIcon, 0);
        captureGrid.Children.Add(editIcon);

        _captureBoxContentHost = new ContentPresenter
        {
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(_captureBoxContentHost, 1);
        captureGrid.Children.Add(_captureBoxContentHost);

        var captureBox = new Border
        {
            Height = 44,
            CornerRadius = new CornerRadius(8),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainer),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            BorderThickness = new Thickness(1.5),
            Child = captureGrid,
        };

        var bodyStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 24,
            Margin = new Thickness(0, 16, 0, 24),
        };
        bodyStack.Children.Add(descText);
        bodyStack.Children.Add(captureBox);

        // Actions: leading Clear (ErrorText, when assigned) + trailing Cancel (Text) & Confirm (Tonal)
        var actionsGrid = new Grid
        {
            ColumnSpacing = 8,
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };
        actionsGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        actionsGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var canClear = action != ShortcutAction.Paste && _shortcutsStore.Keys(action).Length > 0;
        if (canClear)
        {
            var clearBtn = DialogComponents.CreateDialogButton(
                palette: _palette,
                fontUri: _fontUri,
                title: _localeStore.T("shortcut_clear"),
                type: CrossPasteDialogButtonType.ErrorText,
                onClick: () => ClearSelection(action));
            clearBtn.Button.HorizontalAlignment = HorizontalAlignment.Left;
            Grid.SetColumn(clearBtn.Button, 0);
            actionsGrid.Children.Add(clearBtn.Button);
        }

        var cancelBtn = DialogComponents.CreateDialogButton(
            palette: _palette,
            fontUri: _fontUri,
            title: _localeStore.T("cancel"),
            type: CrossPasteDialogButtonType.Text,
            onClick: DismissModal);

        _confirmBtn = DialogComponents.CreateDialogButton(
            palette: _palette,
            fontUri: _fontUri,
            title: _localeStore.T("confirm"),
            type: CrossPasteDialogButtonType.Tonal,
            onClick: () => ConfirmSelection(action),
            isEnabled: _capturedKeys.Length > 0);

        var trailingActions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        trailingActions.Children.Add(cancelBtn.Button);
        trailingActions.Children.Add(_confirmBtn.Button);
        Grid.SetColumn(trailingActions, 1);
        actionsGrid.Children.Add(trailingActions);

        var content = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };
        content.Children.Add(titleRow);
        content.Children.Add(bodyStack);
        content.Children.Add(actionsGrid);

        var card = DialogComponents.CreateModalCard(_palette, content, width: DialogWidth);
        card.Padding = new Thickness(24);
        card.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHigh);
        _cardHost.Children.Add(card);

        UpdateCaptureBoxContent();
    }

    private void UpdateCaptureBoxContent()
    {
        if (_captureBoxContentHost is null)
        {
            return;
        }

        if (_capturedKeys.Length == 0)
        {
            _captureBoxContentHost.Content = new TextBlock
            {
                Text = _localeStore.T("press_shortcut_keys"),
                FontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri),
                FontSize = 12.5,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
            };
        }
        else
        {
            _captureBoxContentHost.Content = ShortcutsPagesBuilder.CreateKeyCapsRow(_palette, _capturedKeys);
        }
        if (_confirmBtn is not null)
        {
            _confirmBtn.IsEnabled = _capturedKeys.Length > 0;
        }
    }

    private void ConfirmSelection(ShortcutAction action)
    {
        if (_capturedKeys.Length == 0)
        {
            return;
        }

        var saved = _shortcutsStore.SubmitCapturedKeys(
            action: action,
            capturedKeys: _capturedKeys,
            localeStore: _localeStore,
            notificationStore: _notificationStore);

        if (saved)
        {
            _capturedKeys = Array.Empty<ShortcutKeyViewModel>();
            _shortcutsStore.EndEditing();
        }
    }

    private void ClearSelection(ShortcutAction action)
    {
        if (action == ShortcutAction.Paste || _shortcutsStore.Keys(action).Length == 0)
        {
            return;
        }

        var saved = _shortcutsStore.SubmitCapturedKeys(
            action: action,
            capturedKeys: Array.Empty<ShortcutKeyViewModel>(),
            localeStore: _localeStore,
            notificationStore: _notificationStore);

        if (saved)
        {
            _capturedKeys = Array.Empty<ShortcutKeyViewModel>();
            _shortcutsStore.EndEditing();
        }
    }

    private void InstallCaptureHook()
    {
        RemoveCaptureHook();
        _hookInstalled = Win32Interop.InstallShortcutCaptureHook(_ownerHwnd, OnHookKeyDown);
    }

    private void RemoveCaptureHook()
    {
        if (_hookInstalled)
        {
            _hookInstalled = false;
            Win32Interop.RemoveShortcutCaptureHook();
        }
    }

    private void OnHookKeyDown(uint vk, bool ctrl, bool alt, bool shift, bool win)
    {
        DispatcherQueue?.TryEnqueue(() =>
        {
            if (_detached || !_isModalOpen || _renderedAction is null)
            {
                return;
            }

            ApplyCapturedKeyDown(vk, ctrl, alt, shift, win);
        });
    }

    private void OnCardHostPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (!_isModalOpen || _renderedAction is null)
        {
            return;
        }

        // Always swallow keyboard events while capturing so Esc/Enter/Tab/Space never trigger
        // background navigation or confirm/cancel buttons accidentally.
        e.Handled = true;
        if (_hookInstalled)
        {
            return;
        }

        var vk = (uint)e.Key;
        var ctrl = IsVirtualKeyPressed(VirtualKey.Control);
        var alt = IsVirtualKeyPressed(VirtualKey.Menu);
        var shift = IsVirtualKeyPressed(VirtualKey.Shift);
        var win = IsVirtualKeyPressed(VirtualKey.LeftWindows) || IsVirtualKeyPressed(VirtualKey.RightWindows);
        ApplyCapturedKeyDown(vk, ctrl, alt, shift, win);
    }

    private void ApplyCapturedKeyDown(uint vk, bool ctrl, bool alt, bool shift, bool win)
    {
        var captured = WindowsShortcutKeyMapper.CaptureOnKeyDown(
            virtualKey: vk,
            ctrl: ctrl,
            alt: alt,
            shift: shift,
            win: win,
            catalog: _shortcutsStore.KeyCatalog);

        if (captured is not null && captured.Length > 0)
        {
            _capturedKeys = captured;
            UpdateCaptureBoxContent();
        }
    }

    private static bool IsVirtualKeyPressed(VirtualKey key)
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(key);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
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
