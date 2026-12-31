using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Centered in-window modal overlay with scrim backdrop matching Kotlin Compose <c>Dialog</c> /
/// <c>AlertDialog</c> and macOS <c>DevicesModalOverlay</c>.
/// Preserves active modal state across background <see cref="DevicesSnapshot"/> updates.
/// </summary>
internal sealed partial class DevicesModalOverlay : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly DevicesStore _devicesStore;
    private readonly NetworkProfileStore _networkProfileStore;
    private readonly Border _scrim;
    private readonly Grid _cardHost;

    private ThemePalette _palette;
    private string? _fontUri;
    private ulong _appliedLocaleRevision;
    private string? _activePairingDeviceId;
    private PairingV3DialogController? _activePairingController;
    private DevicesDialog? _renderedActiveDialog;
    private DevicesDialog? _busyAddDeviceDialog;
    private Border? _addDeviceCard;
    private Border? _addDeviceBlockedBanner;
    private Control? _previouslyFocusedControl;
    private bool _isModalOpen;
    private bool _detached;

    private bool IsNonPairingDialogBusy =>
        _busyAddDeviceDialog is not null
        && ReferenceEquals(_devicesStore.ActiveDialog, _busyAddDeviceDialog);

    public DevicesModalOverlay(
        LocaleStore localeStore,
        DevicesStore devicesStore,
        NetworkProfileStore networkProfileStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _devicesStore = devicesStore;
        _networkProfileStore = networkProfileStore;
        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeStore.Snapshot.Revision;

        Visibility = Visibility.Collapsed;

        _scrim = new Border
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        _scrim.Tapped += (_, _) => HandleBackdropClick();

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
        SizeChanged += OnOverlaySizeChanged;

        ApplyScrimBrush();
        Refresh();
    }

    private void OnOverlaySizeChanged(object sender, SizeChangedEventArgs e)
    {
        UpdateAddDeviceCardMaxHeight();
    }

    private void UpdateAddDeviceCardMaxHeight()
    {
        if (_addDeviceCard is not null && ActualHeight > 0)
        {
            _addDeviceCard.MaxHeight = Math.Max(200.0, ActualHeight - 32.0);
        }
    }

    public bool IsModalOpen => _isModalOpen;
    public event Action<bool>? ModalOpenChanged;

    /// <summary>
    /// Live-updates the inline <c>NetworkDiscoveryBlockedNotice</c> banner inside an open
    /// Add Device dialog without resetting typed IP/port inputs.
    /// </summary>
    public void RefreshNetworkWarningState()
    {
        if (_detached || _addDeviceBlockedBanner is null)
        {
            return;
        }

        _addDeviceBlockedBanner.Visibility = _networkProfileStore.IsLikelyBlocking
            ? Visibility.Visible
            : Visibility.Collapsed;
    }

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

            if (_activePairingController is not null && _activePairingController.CanFocusPinInput)
            {
                _activePairingController.FocusPinInput();
                return;
            }

            if (FocusManager.FindFirstFocusableElement(_cardHost) is Control target && target.IsEnabled)
            {
                _ = target.Focus(FocusState.Programmatic);
            }
        });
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

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        if (_detached)
        {
            return;
        }

        var localeRevision = _localeStore.Snapshot.Revision;
        if (Equals(_palette, palette)
            && string.Equals(_fontUri, fontUri, StringComparison.Ordinal)
            && _appliedLocaleRevision == localeRevision)
        {
            return;
        }

        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeRevision;
        ApplyScrimBrush();
        RebuildForAppearanceChange();
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        var unverified = _devicesStore.Snapshot.UnverifiedDevice;
        if (unverified is not null)
        {
            // Keep `_devicesStore.ActiveDialog` and `_busyAddDeviceDialog` intact while the
            // Pairing v3 verification dialog overlays the card so an in-flight AddDevice request
            // that triggered this unverified device can still clear its own logical dialog on
            // returning `Added`.
            _renderedActiveDialog = null;
            _addDeviceCard = null;
            _addDeviceBlockedBanner = null;

            if (string.Equals(_activePairingDeviceId, unverified.AppInstanceId, StringComparison.Ordinal)
                && _activePairingController is not null)
            {
                // Update active Pairing v3 dialog in-place so focus & PIN input survive snapshots.
                _activePairingController.UpdateFromSnapshot(_devicesStore.Snapshot, unverified);
            }
            else
            {
                TeardownPairingController(cancelActiveSession: true);
                _activePairingDeviceId = unverified.AppInstanceId;
                _activePairingController = new PairingV3DialogController(
                    _localeStore,
                    _devicesStore,
                    unverified,
                    _palette,
                    _fontUri);
                _cardHost.Children.Clear();
                _cardHost.Children.Add(_activePairingController.Root);
            }

            SetModalOpen(true);
            return;
        }

        // Unverified device cleared: tear down pairing controller without cancelling if already trusted.
        if (_activePairingController is not null)
        {
            TeardownPairingController(cancelActiveSession: true);
        }

        var dialog = _devicesStore.ActiveDialog;
        if (dialog is null)
        {
            _renderedActiveDialog = null;
            _busyAddDeviceDialog = null;
            _addDeviceCard = null;
            _addDeviceBlockedBanner = null;
            _cardHost.Children.Clear();
            SetModalOpen(false);
            return;
        }

        if (ReferenceEquals(_renderedActiveDialog, dialog) && _cardHost.Children.Count > 0)
        {
            RefreshNetworkWarningState();
            UpdateAddDeviceCardMaxHeight();
            SetModalOpen(true);
            return;
        }

        _renderedActiveDialog = dialog;
        _addDeviceCard = null;
        _addDeviceBlockedBanner = null;
        _cardHost.Children.Clear();
        _cardHost.Children.Add(BuildDialogCard(dialog));
        UpdateAddDeviceCardMaxHeight();
        SetModalOpen(true);
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        SizeChanged -= OnOverlaySizeChanged;
        _cardHost.PreviewKeyDown -= OnCardHostPreviewKeyDown;
        TeardownPairingController(cancelActiveSession: true);
        _renderedActiveDialog = null;
        _busyAddDeviceDialog = null;
        _addDeviceCard = null;
        _addDeviceBlockedBanner = null;
        _cardHost.Children.Clear();
        _previouslyFocusedControl = null;
        SetModalOpen(false);
    }

    private void SetModalOpen(bool isOpen)
    {
        if (_isModalOpen == isOpen)
        {
            Visibility = isOpen ? Visibility.Visible : Visibility.Collapsed;
            return;
        }

        if (isOpen)
        {
            if (XamlRoot is not null && FocusManager.GetFocusedElement(XamlRoot) is Control focused)
            {
                _previouslyFocusedControl = focused;
            }
            _isModalOpen = true;
            Visibility = Visibility.Visible;
            ModalOpenChanged?.Invoke(true);
            FocusActiveModal();
        }
        else
        {
            _isModalOpen = false;
            Visibility = Visibility.Collapsed;
            ModalOpenChanged?.Invoke(false);

            var toRestore = _previouslyFocusedControl;
            _previouslyFocusedControl = null;
            if (toRestore is not null && toRestore.IsLoaded && toRestore.IsEnabled)
            {
                DispatcherQueue?.TryEnqueue(() =>
                {
                    if (!_detached && !_isModalOpen && toRestore.IsLoaded && toRestore.IsEnabled)
                    {
                        _ = toRestore.Focus(FocusState.Programmatic);
                    }
                });
            }
        }
    }

    private void OnCardHostPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (_detached || !_isModalOpen)
        {
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            if (_activePairingController is not null)
            {
                _activePairingController.CancelPairing();
            }
            else if (!IsNonPairingDialogBusy)
            {
                _devicesStore.ActiveDialog = null;
            }
        }
    }

    private void ApplyScrimBrush()
    {
        _scrim.Background = ThemeBrushHelper.BrushFromArgb(0xFF00_0000u, _palette.IsDark ? 0.55 : 0.32);
    }

    private void RebuildForAppearanceChange()
    {
        if (_activePairingController is not null)
        {
            _activePairingController.UpdateAppearance(_palette, _fontUri);
            return;
        }

        // Never tear down an actively submitting AddDevice form on theme/font change.
        if (IsNonPairingDialogBusy)
        {
            return;
        }

        if (_renderedActiveDialog is not null)
        {
            var current = _renderedActiveDialog;
            _renderedActiveDialog = null;
            _addDeviceCard = null;
            _addDeviceBlockedBanner = null;
            _cardHost.Children.Clear();
            _cardHost.Children.Add(BuildDialogCard(current));
            _renderedActiveDialog = current;
            FocusActiveModal();
        }
    }

    private void HandleBackdropClick()
    {
        if (_activePairingController is not null)
        {
            _activePairingController.CancelPairing();
            return;
        }

        if (IsNonPairingDialogBusy)
        {
            return;
        }

        if (_devicesStore.ActiveDialog is not null)
        {
            _devicesStore.ActiveDialog = null;
        }
    }

    private void TeardownPairingController(bool cancelActiveSession)
    {
        if (_activePairingController is null)
        {
            return;
        }

        _activePairingController.Dispose(cancelActiveSession);
        _activePairingController = null;
        _activePairingDeviceId = null;
    }

    private UIElement BuildDialogCard(DevicesDialog dialog) => dialog switch
    {
        DevicesDialog.CurrentDevice => BuildCurrentDeviceCard(),
        DevicesDialog.AddDevice add => BuildAddDeviceCard(add),
        DevicesDialog.EditNote edit => BuildEditNoteCard(edit.Device),
        DevicesDialog.RemoveDevice remove => BuildRemoveDeviceCard(remove.Device),
        _ => new Grid(),
    };
}
