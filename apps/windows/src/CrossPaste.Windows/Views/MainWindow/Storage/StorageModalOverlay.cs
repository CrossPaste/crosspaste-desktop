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

