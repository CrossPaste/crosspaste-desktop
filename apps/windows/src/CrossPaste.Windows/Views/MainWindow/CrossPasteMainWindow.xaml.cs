using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;
using Windows.UI.Core;
using WinRT.Interop;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 Windows WinUI 3 implementation of Kotlin's centered <c>600 × 700</c> Main Window
/// (<c>MainWindow.kt</c>, <c>CrossPasteMainWindowContent.kt</c>, <c>MainMenuView.kt</c>,
/// <c>WindowDecoration.kt</c>).
/// </summary>
public sealed partial class CrossPasteMainWindow : Window
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly DevicesStore _devicesStore;
    private readonly NetworkProfileStore _networkProfileStore;
    private readonly ShortcutsStore _shortcutsStore;
    private readonly StorageStore _storageStore;
    private readonly NotificationStore _notificationStore;
    private readonly UpdateCheckStore _updateStore;
    private readonly PluginsStore _pluginsStore;
    private readonly AccountStore _accountStore;
    private readonly WindowsSystemThemeMonitor _systemThemeMonitor;
    private readonly MainWindowRouter _router;
    private readonly Action<double> _onPreviewSearchWindowHeight;
    private readonly Action _onEndSearchWindowHeightPreview;
    private readonly Action _onQuitApplication;
    private readonly Action<DroppedPastePayload> _onDropPastePayload;
    private bool _isDragTargetOverlayVisible;
    private const ulong MaxDroppedImageBytes = 64UL * 1024 * 1024;

    private readonly nint _hwnd;
    private readonly NotificationToastOverlay _toastOverlay;
    private readonly DevicesModalOverlay _devicesModalOverlay;
    private readonly ShortcutsModalOverlay _shortcutsModalOverlay;
    private readonly StorageModalOverlay _storageModalOverlay;
    private readonly NetworkWarningModalOverlay _networkWarningModalOverlay;
    private readonly UpdateAndNotificationModalOverlay _updateAndNotificationModalOverlay;
    private readonly PluginsModalOverlay _pluginsModalOverlay;
    private readonly AccountModalOverlay _accountModalOverlay;
    private readonly TokenPopupOverlay _tokenPopupOverlay;
    private readonly List<Action> _activeRouteCleanups = new();

    private ThemePalette _palette;
    private SettingsSnapshot? _lastAppliedSettings;
    private MainWindowRoute? _lastRenderedRoute;
    private string? _lastRenderedParameter;
    private MainWindowRoute? _hiddenSourceExclusionPatternRoute;
    private string? _hiddenSourceExclusionPatternDraft;
    private PairingCodePageView? _activePairingCodeView;
    private StorageSettingsPageView? _activeStorageSettingsView;
    private ExportRoutePageView? _activeExportRouteView;
    private ImportRoutePageView? _activeImportRouteView;
    private NotificationCenterPageView? _activeNotificationCenterView;
    private ChangeLogPageView? _activeChangeLogView;
    private ExtensionHubPageView? _activeExtensionHubView;
    private McpSettingsPageView? _activeMcpSettingsView;
    private OcrSettingsPageView? _activeOcrSettingsView;
    private CliToolPageView? _activeCliToolView;
    private PluginsPageView? _activePluginsView;
    private AccountPageView? _activeAccountView;
    private bool _hasShownOnce;
    private PixelRect? _lastPixelRect;
    private bool _alwaysOnTop;
    private bool _isVisible;
    private bool _isMinimized;
    private bool _allowLocalPairingAcceptance;
    private bool _inProgrammaticShowRoute;
    private bool _allowClose;
    private bool _isBackHeaderHovered;
    private bool _firstLaunchCompleted;
    private readonly Action _onOpenTutorial;
    private readonly Action? _onReclaimMemory;

    internal CrossPasteMainWindow(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        DevicesStore devicesStore,
        NetworkProfileStore networkProfileStore,
        ShortcutsStore shortcutsStore,
        StorageStore storageStore,
        NotificationStore notificationStore,
        UpdateCheckStore updateStore,
        PluginsStore pluginsStore,
        AccountStore accountStore,
        WindowsSystemThemeMonitor systemThemeMonitor,
        Action<double> onPreviewSearchWindowHeight,
        Action onEndSearchWindowHeightPreview,
        Action onQuitApplication,
        Action onOpenTutorial,
        Action<DroppedPastePayload> onDropPastePayload,
        Action? onReclaimMemory = null,
        bool firstLaunchCompleted = false,
        MainWindowRoute initialRoute = MainWindowRoute.Devices)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _devicesStore = devicesStore;
        _networkProfileStore = networkProfileStore;
        _shortcutsStore = shortcutsStore;
        _storageStore = storageStore;
        _notificationStore = notificationStore;
        _updateStore = updateStore;
        _pluginsStore = pluginsStore;
        _accountStore = accountStore;
        _systemThemeMonitor = systemThemeMonitor;
        _router = new MainWindowRouter(initialRoute);
        _onPreviewSearchWindowHeight = onPreviewSearchWindowHeight;
        _onEndSearchWindowHeightPreview = onEndSearchWindowHeightPreview;
        _onQuitApplication = onQuitApplication;
        _onOpenTutorial = onOpenTutorial;
        _onDropPastePayload = onDropPastePayload;
        _onReclaimMemory = onReclaimMemory;
        _firstLaunchCompleted = firstLaunchCompleted;

        InitializeComponent();

        _hwnd = WindowNative.GetWindowHandle(this);
        _palette = ResolveCurrentPalette();

        var initialFontUri = _settingsStore.Snapshot.Font;
        _devicesModalOverlay = new DevicesModalOverlay(
            _localeStore,
            _devicesStore,
            _networkProfileStore,
            _palette,
            initialFontUri);
        _devicesModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        DevicesModalOverlayHost.Children.Add(_devicesModalOverlay);

        _shortcutsModalOverlay = new ShortcutsModalOverlay(
            _localeStore,
            _shortcutsStore,
            _notificationStore,
            _hwnd,
            _palette,
            initialFontUri);
        _shortcutsModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        ShortcutsModalOverlayHost.Children.Add(_shortcutsModalOverlay);

        _storageModalOverlay = new StorageModalOverlay(
            _localeStore,
            _storageStore,
            _notificationStore,
            _palette,
            initialFontUri);
        _storageModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        StorageModalOverlayHost.Children.Add(_storageModalOverlay);

        _networkWarningModalOverlay = new NetworkWarningModalOverlay(
            _localeStore,
            _networkProfileStore,
            _palette,
            initialFontUri,
            isTopmostModal: () =>
                _accountModalOverlay?.IsModalOpen != true
                && _pluginsModalOverlay?.IsEnableConsentOpen != true
                && _updateAndNotificationModalOverlay?.IsModalOpen != true,
            onObscuredFocusRequested: () =>
            {
                if (!_allowClose && HasActiveModal)
                {
                    _ = TryFocusTopmostActiveModal();
                }
            });
        _networkWarningModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        NetworkWarningModalOverlayHost.Children.Add(_networkWarningModalOverlay);

        _updateAndNotificationModalOverlay = new UpdateAndNotificationModalOverlay(
            _localeStore,
            _settingsStore,
            _notificationStore,
            _updateStore,
            _palette,
            initialFontUri);
        _updateAndNotificationModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        UpdateModalOverlayHost.Children.Add(_updateAndNotificationModalOverlay);

        _pluginsModalOverlay = new PluginsModalOverlay(
            _localeStore,
            _pluginsStore,
            _palette,
            initialFontUri,
            isCrossMouseModalBlocked: () =>
                !_isVisible
                || _isMinimized
                || _devicesModalOverlay.IsModalOpen
                || _shortcutsModalOverlay.IsModalOpen
                || _storageModalOverlay.IsModalOpen
                || _networkWarningModalOverlay.IsModalOpen
                || _updateAndNotificationModalOverlay.IsModalOpen
                || _accountModalOverlay?.IsModalOpen == true,
            onNavigateToPlugins: () => _router.Navigate(MainWindowRoute.Plugins));
        _pluginsModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        PluginsModalOverlayHost.Children.Add(_pluginsModalOverlay);

        _accountModalOverlay = new AccountModalOverlay(
            _localeStore,
            _accountStore,
            _palette,
            initialFontUri);
        _accountModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        AccountModalOverlayHost.Children.Add(_accountModalOverlay);

        SplitGrid.GettingFocus += OnSplitGridGettingFocus;

        _toastOverlay = new NotificationToastOverlay(_notificationStore, _palette, topPadding: 68.0);
        NotificationOverlayHost.Children.Add(_toastOverlay);

        _tokenPopupOverlay = new TokenPopupOverlay(_localeStore, _devicesStore, _palette, initialFontUri);
        TokenPopupOverlayHost.Children.Add(_tokenPopupOverlay);

        _router.RouteChanged += OnRouteChanged;
        _settingsStore.SettingsChanged += OnSettingsChanged;
        _settingsStore.NetworkInterfacesChanged += OnNetworkInterfacesChanged;
        _settingsStore.ErrorChanged += OnSettingsErrorChanged;
        _devicesStore.DevicesChanged += OnDevicesChanged;
        _devicesStore.ActiveDialogChanged += OnActiveDialogChanged;
        _networkProfileStore.StateChanged += OnNetworkProfileStateChanged;
        _shortcutsStore.ShortcutsChanged += OnShortcutsChanged;
        _shortcutsStore.RegistrationStateChanged += OnShortcutsRegistrationStateChanged;
        _shortcutsStore.ActiveEditingActionChanged += OnShortcutEditingActionChanged;
        _localeStore.LocaleChanged += OnLocaleChanged;
        _notificationStore.StateChanged += OnNotificationStateChanged;
        _pluginsStore.CrossMousePromoChanged += OnCrossMousePromoChanged;
        _pluginsStore.OfficialPluginsChanged += OnOfficialPluginsChanged;
        _pluginsStore.EnableConsentRequested += _pluginsModalOverlay.ShowEnableConsent;
        _accountStore.StateChanged += OnAccountStateChanged;
        _systemThemeMonitor.SystemThemeChanged += OnSystemThemeChanged;

        ConfigureWindow();
        ApplyVisualsAndRebuild();
    }

    public nint Hwnd => _hwnd;
    public bool IsWindowVisible => _isVisible;
    public bool IsMinimized => _isMinimized;
    public bool IsAlwaysOnTop => _alwaysOnTop;

    public void SetFirstLaunchCompleted(bool completed)
    {
        if (_firstLaunchCompleted == completed)
        {
            return;
        }
        _firstLaunchCompleted = completed;
        RebuildSidebar();
    }
    public bool HasActiveModal =>
        _devicesModalOverlay.IsModalOpen
        || _shortcutsModalOverlay.IsModalOpen
        || _storageModalOverlay.IsModalOpen
        || _networkWarningModalOverlay.IsModalOpen
        || _updateAndNotificationModalOverlay.IsModalOpen
        || _pluginsModalOverlay.IsModalOpen
        || _accountModalOverlay.IsModalOpen;
    public MainWindowRoute CurrentRoute => _router.CurrentRoute;

    public void ShowRoute(
        MainWindowRoute? route = null,
        string? parameter = null,
        MainWindowTrigger trigger = MainWindowTrigger.User)
    {
        var previousRoute = _router.CurrentRoute;
        var previousParam = _router.CurrentParameter;
        if (trigger == MainWindowTrigger.User)
        {
            _allowLocalPairingAcceptance = true;
        }

        _isVisible = true;
        _isMinimized = false;

        _inProgrammaticShowRoute = true;
        try
        {
            if (route is MainWindowRoute target)
            {
                _router.NavigateAndClearStack(target, parameter);
            }
        }
        finally
        {
            _inProgrammaticShowRoute = false;
        }

        var routeChanged = _router.CurrentRoute != previousRoute
            || !string.Equals(_router.CurrentParameter, previousParam, StringComparison.Ordinal);

        PositionAndClampWindow();
        ApplyAlwaysOnTop();
        ApplyThemeAndChrome();
        if (!routeChanged)
        {
            RebuildRouteContent();
        }
        _devicesModalOverlay.Refresh();
        _shortcutsModalOverlay.Refresh();
        _storageModalOverlay.Refresh();
        _networkWarningModalOverlay.Refresh();
        _updateAndNotificationModalOverlay.Refresh();
        _accountModalOverlay.Refresh();
        _pluginsModalOverlay.Refresh();
        _accountStore.CheckSessionIfDue();
        _tokenPopupOverlay.Refresh();
        SyncPairingLifecycle();
        SyncAttentionState();

        if (!routeChanged && _router.CurrentRoute == MainWindowRoute.Devices)
        {
            _devicesStore.RefreshAllDevices();
        }

        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwShow);
        Activate();
        Win32Interop.SetForegroundWindow(_hwnd);
    }

    public void HideWindow()
    {
        var wasVisible = _isVisible;
        if (Win32Interop.GetWindowPixelRect(_hwnd) is PixelRect rect)
        {
            _lastPixelRect = rect;
        }

        var wasShowingCrossMouseModal = _pluginsModalOverlay.IsShowingCrossMouseModal;
        _isVisible = false;
        _isMinimized = false;
        _allowLocalPairingAcceptance = false;
        SetDragTargetOverlayVisible(false);
        _shortcutsStore.EndEditing();
        _pluginsModalOverlay.Dismiss();
        _pluginsModalOverlay.Refresh();
        if (wasShowingCrossMouseModal)
        {
            _pluginsStore.DismissCrossMousePromo(dontShowAgain: false);
        }
        _accountModalOverlay.DismissLocalConfirms();
        SyncPairingLifecycle();
        SyncAttentionState();
        if (RouteContentHost.Content is DependencyObject existingRoot)
        {
            if (FindControlByTag(existingRoot, SettingsPagesBuilder.SourceExclusionPatternInputTag) is TextBox existingPatternBox
                && !string.IsNullOrEmpty(existingPatternBox.Text))
            {
                _hiddenSourceExclusionPatternRoute = _lastRenderedRoute;
                _hiddenSourceExclusionPatternDraft = existingPatternBox.Text;
            }
            else
            {
                _hiddenSourceExclusionPatternRoute = null;
                _hiddenSourceExclusionPatternDraft = null;
            }
        }
        RunActiveRouteCleanups();
        RouteContentHost.Content = null;
        _lastRenderedRoute = null;
        _lastRenderedParameter = null;
        _onEndSearchWindowHeightPreview();
        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
        if (wasVisible)
        {
            _onReclaimMemory?.Invoke();
        }
    }

    public void CloseForShutdown()
    {
        _allowClose = true;
        _isVisible = false;
        _isMinimized = false;
        _allowLocalPairingAcceptance = false;
        SetDragTargetOverlayVisible(false);
        _shortcutsStore.EndEditing();
        _pluginsModalOverlay.Dismiss();
        _pluginsModalOverlay.Refresh();
        _accountModalOverlay.DismissLocalConfirms();
        SyncPairingLifecycle();
        SyncAttentionState();
        RunActiveRouteCleanups();
        _devicesModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _shortcutsModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _storageModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _networkWarningModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _updateAndNotificationModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _pluginsModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _accountModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        SplitGrid.GettingFocus -= OnSplitGridGettingFocus;
        _devicesModalOverlay.Detach();
        _shortcutsModalOverlay.Detach();
        _storageModalOverlay.Detach();
        _networkWarningModalOverlay.Detach();
        _updateAndNotificationModalOverlay.Detach();
        _pluginsModalOverlay.Detach();
        _accountModalOverlay.Detach();
        _tokenPopupOverlay.Detach();
        _toastOverlay.Detach();

        _router.RouteChanged -= OnRouteChanged;
        _settingsStore.SettingsChanged -= OnSettingsChanged;
        _settingsStore.NetworkInterfacesChanged -= OnNetworkInterfacesChanged;
        _settingsStore.ErrorChanged -= OnSettingsErrorChanged;
        _devicesStore.DevicesChanged -= OnDevicesChanged;
        _devicesStore.ActiveDialogChanged -= OnActiveDialogChanged;
        _networkProfileStore.StateChanged -= OnNetworkProfileStateChanged;
        _shortcutsStore.ShortcutsChanged -= OnShortcutsChanged;
        _shortcutsStore.RegistrationStateChanged -= OnShortcutsRegistrationStateChanged;
        _shortcutsStore.ActiveEditingActionChanged -= OnShortcutEditingActionChanged;
        _localeStore.LocaleChanged -= OnLocaleChanged;
        _notificationStore.StateChanged -= OnNotificationStateChanged;
        _pluginsStore.CrossMousePromoChanged -= OnCrossMousePromoChanged;
        _pluginsStore.OfficialPluginsChanged -= OnOfficialPluginsChanged;
        _pluginsStore.EnableConsentRequested -= _pluginsModalOverlay.ShowEnableConsent;
        _accountStore.StateChanged -= OnAccountStateChanged;
        _systemThemeMonitor.SystemThemeChanged -= OnSystemThemeChanged;

        try
        {
            Close();
        }
        catch
        {
            // Ignore shutdown close races.
        }
    }

    private void ConfigureWindow()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        if (Win32Interop.ResolveTrayIconPath() is { } iconPath)
        {
            appWindow.SetIcon(iconPath);
        }

        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsResizable = false;
            presenter.IsMinimizable = false;
            presenter.IsMaximizable = false;
            presenter.SetBorderAndTitleBar(hasBorder: true, hasTitleBar: false);
        }

        appWindow.Closing += (_, args) =>
        {
            if (!_allowClose)
            {
                args.Cancel = true;
                HideWindow();
            }
        };

        appWindow.Changed += (_, args) =>
        {
            if (args.DidPositionChange && _isVisible && Win32Interop.GetWindowPixelRect(_hwnd) is PixelRect rect)
            {
                _lastPixelRect = rect;
            }

            if (args.DidPresenterChange && appWindow.Presenter is OverlappedPresenter p)
            {
                var nextMinimized = p.State == OverlappedPresenterState.Minimized;
                if (nextMinimized != _isMinimized)
                {
                    _isMinimized = nextMinimized;
                    _pluginsModalOverlay.Refresh();
                    SyncPairingLifecycle();
                    SyncAttentionState();
                }
            }
        };

        PositionAndClampWindow();
    }

    private void PositionAndClampWindow()
    {
        PixelRect targetRect;
        if (_hasShownOnce && _lastPixelRect is PixelRect prev)
        {
            var (workArea, dpiScale) = Win32Interop.GetWorkAreaMetricsForWindow(_hwnd);
            targetRect = MainWindowMetrics.ReclampedPixelRect(prev, workArea, dpiScale);
        }
        else
        {
            var (workArea, dpiScale) = Win32Interop.GetPrimaryWorkAreaMetrics(_hwnd);
            targetRect = MainWindowMetrics.CenteredPixelRect(workArea, dpiScale);
            _hasShownOnce = true;
        }

        _lastPixelRect = targetRect;
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        appWindow.MoveAndResize(new RectInt32(targetRect.X, targetRect.Y, targetRect.Width, targetRect.Height));
    }

    private void ApplyAlwaysOnTop()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = _alwaysOnTop;
        }
    }

    private ThemePalette ResolveCurrentPalette()
    {
        var isSystemDark = _systemThemeMonitor.QueryIsSystemDark();
        return ThemePaletteHelper.Resolve(_settingsStore.Snapshot.ThemeMode, isSystemDark);
    }

    private void OnSystemThemeChanged(bool _)
    {
        if (!_allowClose && _settingsStore.Snapshot.ThemeMode == ThemeMode.System)
        {
            ApplyVisualsAndRebuild();
        }
    }

    private void SyncPairingLifecycle()
    {
        var isPairingCode = _router.CurrentRoute == MainWindowRoute.PairingCode;
        _devicesStore.SetLocalPairingAcceptanceActive(_isVisible && _allowLocalPairingAcceptance && isPairingCode);
        _devicesStore.SetPairingQrActive(_isVisible && !_isMinimized && isPairingCode);
    }

    private void SyncAttentionState()
    {
        _networkProfileStore.SetMainWindowVisible(_isVisible && !_isMinimized);
    }

    private void OnNetworkProfileStateChanged(NetworkProfileSnapshot _)
    {
        if (_allowClose)
        {
            return;
        }

        RebuildSidebar();
        _networkWarningModalOverlay.Refresh();
        _devicesModalOverlay.RefreshNetworkWarningState();
    }

    private void OnRouteChanged()
    {
        if (!_inProgrammaticShowRoute && _isVisible && !_allowLocalPairingAcceptance)
        {
            _allowLocalPairingAcceptance = true;
        }

        if (_router.CurrentRoute == MainWindowRoute.Account && !_accountStore.Snapshot.SignedIn)
        {
            LeaveAccountRouteIfSignedOut();
            return;
        }

        UpdateTopDecorationBar();
        RebuildSidebar();
        RebuildRouteContent();
        SyncPairingLifecycle();

        if (_isVisible && _router.CurrentRoute == MainWindowRoute.Devices)
        {
            _devicesStore.RefreshAllDevices();
        }
    }

    private void OnNetworkInterfacesChanged()
    {
        if (_isVisible && _router.CurrentRoute == MainWindowRoute.NetworkSettings)
        {
            RebuildRouteContent();
        }
    }

    private void OnDevicesChanged(DevicesSnapshot next)
    {
        _tokenPopupOverlay.Refresh();
        _devicesModalOverlay.Refresh();

        if (!_isVisible)
        {
            return;
        }

        switch (_router.CurrentRoute)
        {
            case MainWindowRoute.PairingCode:
                _activePairingCodeView?.UpdateFromDevicesSnapshot(next);
                break;

            case MainWindowRoute.DeviceDetail:
                if (string.IsNullOrEmpty(_router.CurrentParameter)
                    || _devicesStore.PairedDevice(_router.CurrentParameter) is null)
                {
                    _router.NavigateAndClearStack(MainWindowRoute.Devices);
                }
                else
                {
                    RebuildRouteContent();
                }
                break;

            case MainWindowRoute.NearbyDeviceDetail:
                if (string.IsNullOrEmpty(_router.CurrentParameter)
                    || _devicesStore.NearbyDevice(_router.CurrentParameter) is null)
                {
                    _router.NavigateAndClearStack(MainWindowRoute.Devices);
                }
                else
                {
                    RebuildRouteContent();
                }
                break;

            case MainWindowRoute.Devices:
            case MainWindowRoute.NetworkSettings:
                RebuildRouteContent();
                break;
        }
    }

    private void OnActiveDialogChanged(DevicesDialog? _)
    {
        _devicesModalOverlay.Refresh();
    }

    private void OnShortcutsChanged(ShortcutsSnapshot _)
    {
        if (_isVisible && _router.CurrentRoute == MainWindowRoute.ShortcutKeys)
        {
            RebuildRouteContent();
        }
    }

    private void OnShortcutsRegistrationStateChanged()
    {
        if (_isVisible && _router.CurrentRoute == MainWindowRoute.ShortcutKeys)
        {
            RebuildRouteContent();
        }
    }

    private void OnShortcutEditingActionChanged(ShortcutAction? _)
    {
        _shortcutsModalOverlay.Refresh();
    }

    private bool _refreshingCrossMouseModalGuard;

    private void OnCrossMousePromoChanged()
    {
        if (_allowClose)
        {
            return;
        }

        _pluginsModalOverlay.Refresh();
        if (_isVisible && _router.CurrentRoute == MainWindowRoute.Devices)
        {
            RebuildRouteContent();
        }
    }

    private void OnOfficialPluginsChanged()
    {
        if (_allowClose)
        {
            return;
        }

        if (_isVisible
            && _router.CurrentRoute == MainWindowRoute.Devices
            && _pluginsStore.CrossMousePromo.DevicesBannerKind != CrossMousePromoKind.None)
        {
            RebuildRouteContent();
        }
    }

    private void OnAnyModalOpenChanged(bool _)
    {
        if (!_allowClose && !_refreshingCrossMouseModalGuard && !_pluginsModalOverlay.IsBlockingPluginModalOpen)
        {
            _refreshingCrossMouseModalGuard = true;
            try
            {
                _pluginsModalOverlay.Refresh();
            }
            finally
            {
                _refreshingCrossMouseModalGuard = false;
            }
        }

        SplitGrid.IsHitTestVisible = !HasActiveModal;
        if (HasActiveModal)
        {
            ScheduleFocusTopmostActiveModal();
        }
    }

    private void ScheduleFocusTopmostActiveModal()
    {
        DispatcherQueue?.TryEnqueue(() =>
        {
            if (!_allowClose && HasActiveModal)
            {
                _ = TryFocusTopmostActiveModal();
            }
        });
    }

    private bool TryFocusTopmostActiveModal()
    {
        if (_accountModalOverlay.IsModalOpen)
        {
            _accountModalOverlay.FocusActiveModal();
            return true;
        }
        if (_pluginsModalOverlay.IsModalOpen)
        {
            _pluginsModalOverlay.FocusActiveModal();
            return true;
        }
        if (_updateAndNotificationModalOverlay.IsModalOpen)
        {
            _updateAndNotificationModalOverlay.FocusActiveModal();
            return true;
        }
        if (_networkWarningModalOverlay.IsModalOpen)
        {
            _networkWarningModalOverlay.FocusActiveModal();
            return true;
        }
        if (_storageModalOverlay.IsModalOpen)
        {
            _storageModalOverlay.FocusActiveModal();
            return true;
        }
        if (_shortcutsModalOverlay.IsModalOpen)
        {
            _shortcutsModalOverlay.FocusActiveModal();
            return true;
        }
        if (_devicesModalOverlay.IsModalOpen)
        {
            _devicesModalOverlay.FocusActiveModal();
            return true;
        }

        return false;
    }

    private void OnSplitGridGettingFocus(UIElement sender, GettingFocusEventArgs args)
    {
        if (HasActiveModal)
        {
            args.TryCancel();
            ScheduleFocusTopmostActiveModal();
        }
    }
}
