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
    private readonly Func<ICrossPasteHost?>? _getActiveHost;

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
        WindowsSystemThemeMonitor systemThemeMonitor,
        Action<double> onPreviewSearchWindowHeight,
        Action onEndSearchWindowHeightPreview,
        Action onQuitApplication,
        Action onOpenTutorial,
        Action<DroppedPastePayload> onDropPastePayload,
        Func<ICrossPasteHost?>? getActiveHost = null,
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
        _systemThemeMonitor = systemThemeMonitor;
        _router = new MainWindowRouter(initialRoute);
        _onPreviewSearchWindowHeight = onPreviewSearchWindowHeight;
        _onEndSearchWindowHeightPreview = onEndSearchWindowHeightPreview;
        _onQuitApplication = onQuitApplication;
        _onOpenTutorial = onOpenTutorial;
        _onDropPastePayload = onDropPastePayload;
        _getActiveHost = getActiveHost;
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
                _pluginsModalOverlay?.IsModalOpen != true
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
            initialFontUri);
        _pluginsModalOverlay.ModalOpenChanged += OnAnyModalOpenChanged;
        PluginsModalOverlayHost.Children.Add(_pluginsModalOverlay);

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
        || _pluginsModalOverlay.IsModalOpen;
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
        _pluginsModalOverlay.Refresh();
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

        _isVisible = false;
        _isMinimized = false;
        _allowLocalPairingAcceptance = false;
        SetDragTargetOverlayVisible(false);
        _shortcutsStore.EndEditing();
        _pluginsModalOverlay.Dismiss();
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
            MemoryPressureReleaser.TryReclaimOnHide(_getActiveHost?.Invoke(), MemoryReclaimScope.SecondaryWindow);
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
        SyncPairingLifecycle();
        SyncAttentionState();
        RunActiveRouteCleanups();
        _devicesModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _shortcutsModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _storageModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _networkWarningModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _updateAndNotificationModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        _pluginsModalOverlay.ModalOpenChanged -= OnAnyModalOpenChanged;
        SplitGrid.GettingFocus -= OnSplitGridGettingFocus;
        _devicesModalOverlay.Detach();
        _shortcutsModalOverlay.Detach();
        _storageModalOverlay.Detach();
        _networkWarningModalOverlay.Detach();
        _updateAndNotificationModalOverlay.Detach();
        _pluginsModalOverlay.Detach();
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

    private void OnAnyModalOpenChanged(bool _)
    {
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

    private static bool SupportsAnyDropFormat(DataPackageView dataView) =>
        dataView.Contains(StandardDataFormats.StorageItems)
        || dataView.Contains(StandardDataFormats.Bitmap)
        || dataView.Contains(StandardDataFormats.Html)
        || dataView.Contains(StandardDataFormats.Rtf)
        || dataView.Contains(StandardDataFormats.WebLink)
        || dataView.Contains(StandardDataFormats.Text);

    private void RootGrid_DragEnter(object sender, DragEventArgs e)
    {
        UpdateDragFeedback(e);
    }

    private void RootGrid_DragOver(object sender, DragEventArgs e)
    {
        UpdateDragFeedback(e);
    }

    private void RootGrid_DragLeave(object sender, DragEventArgs e)
    {
        SetDragTargetOverlayVisible(false);
    }

    private void UpdateDragFeedback(DragEventArgs e)
    {
        var onImportPage = _router.CurrentRoute == MainWindowRoute.ImportData;
        var supported = onImportPage
            ? e.DataView.Contains(StandardDataFormats.StorageItems)
            : SupportsAnyDropFormat(e.DataView);
        if (_storageStore.IsImporting || HasActiveModal || !supported)
        {
            e.AcceptedOperation = DataPackageOperation.None;
            SetDragTargetOverlayVisible(false);
            return;
        }

        e.AcceptedOperation = DataPackageOperation.Copy;
        e.DragUIOverride.IsCaptionVisible = true;
        e.DragUIOverride.Caption = _localeStore.T(onImportPage ? "import" : "copy");
        SetDragTargetOverlayVisible(true);
    }

    private void SetDragTargetOverlayVisible(bool visible)
    {
        if (!visible)
        {
            if (_isDragTargetOverlayVisible)
            {
                _isDragTargetOverlayVisible = false;
                DragTargetOverlayHost.Visibility = Visibility.Collapsed;
                DragTargetOverlayHost.Children.Clear();
            }
            return;
        }

        if (_isDragTargetOverlayVisible && DragTargetOverlayHost.Children.Count > 0)
        {
            return;
        }

        _isDragTargetOverlayVisible = true;
        DragTargetOverlayHost.Children.Clear();
        DragTargetOverlayHost.Children.Add(BuildDragTargetOverlay(_router.CurrentRoute == MainWindowRoute.ImportData));
        DragTargetOverlayHost.Visibility = Visibility.Visible;
    }

    /// <summary>
    /// 1:1 Windows WinUI 3 visual port of Kotlin <c>DragTargetContentView.kt</c> and macOS
    /// <c>DragTargetOverlayView</c>.
    /// </summary>
    private UIElement BuildDragTargetOverlay(bool onImportPage)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var overlayRoot = new Grid
        {
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Surface, 0.85),
            IsHitTestVisible = false,
        };

        var cardGrid = new Grid
        {
            Margin = new Thickness(24, 0, 24, 0),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var cardBackground = new Border
        {
            CornerRadius = new CornerRadius(24),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHigh),
        };
        cardGrid.Children.Add(cardBackground);

        // Dashed 2 epx primary border (10 epx dash / 10 epx gap, corner radius 24) matching Kotlin.
        var dashedBorder = new Rectangle
        {
            RadiusX = 24,
            RadiusY = 24,
            Stroke = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.80),
            StrokeThickness = 2,
            StrokeDashArray = new DoubleCollection { 5.0, 5.0 },
            IsHitTestVisible = false,
        };
        cardGrid.Children.Add(dashedBorder);

        var contentStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Padding = new Thickness(16, 32, 16, 32),
        };

        contentStack.Children.Add(new Border
        {
            Width = 64,
            Height = 64,
            CornerRadius = new CornerRadius(32),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = new CrossPasteIconView
            {
                Icon = onImportPage ? CrossPasteIcon.UploadFile : CrossPasteIcon.ContentPaste,
                IconSize = 32,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        });

        contentStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(onImportPage ? "drop_to_import" : "drop_to_clipboard_and_sync"),
            FontFamily = fontFamily,
            FontSize = 16,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 16, 0, 0),
        });

        contentStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(onImportPage ? "drop_import_hint" : "drop_hint"),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 8, 0, 0),
        });

        cardGrid.Children.Add(contentStack);
        overlayRoot.Children.Add(cardGrid);
        return overlayRoot;
    }

    private async void RootGrid_Drop(object sender, DragEventArgs e)
    {
        SetDragTargetOverlayVisible(false);

        if (_storageStore.IsImporting || HasActiveModal || !SupportsAnyDropFormat(e.DataView))
        {
            return;
        }

        var onImportPage = _router.CurrentRoute == MainWindowRoute.ImportData;
        var sourceAppName = ResolveDropSourceAppName();
        var dataView = e.DataView;
        var deferral = e.GetDeferral();
        try
        {
            var filePaths = new List<string>();
            if (dataView.Contains(StandardDataFormats.StorageItems))
            {
                try
                {
                    var items = await dataView.GetStorageItemsAsync();
                    foreach (var item in items)
                    {
                        if (!string.IsNullOrWhiteSpace(item.Path))
                        {
                            filePaths.Add(item.Path);
                        }
                    }
                }
                catch
                {
                    // Ignore inaccessible dropped storage items.
                }
            }

            byte[]? imageBytes = null;
            if (filePaths.Count == 0 && dataView.Contains(StandardDataFormats.Bitmap))
            {
                try
                {
                    var streamRef = await dataView.GetBitmapAsync();
                    if (streamRef is not null)
                    {
                        using var stream = await streamRef.OpenReadAsync();
                        if (stream.Size > 0 && stream.Size <= MaxDroppedImageBytes)
                        {
                            var expectedBytes = (uint)stream.Size;
                            using var reader = new DataReader(stream.GetInputStreamAt(0));
                            using var ms = new MemoryStream((int)expectedBytes);
                            ulong totalRead = 0;
                            while (totalRead < expectedBytes)
                            {
                                var remaining = (uint)Math.Min(expectedBytes - totalRead, 65536UL);
                                var chunkLoaded = await reader.LoadAsync(remaining);
                                if (chunkLoaded == 0)
                                {
                                    break;
                                }

                                var chunk = new byte[chunkLoaded];
                                reader.ReadBytes(chunk);
                                ms.Write(chunk, 0, chunk.Length);
                                totalRead += chunkLoaded;
                            }

                            if (ms.Length > 0)
                            {
                                imageBytes = ms.ToArray();
                            }
                        }
                    }
                }
                catch
                {
                    // Ignore unreadable bitmap streams.
                }
            }

            string? html = null;
            if (dataView.Contains(StandardDataFormats.Html))
            {
                try
                {
                    html = MainWindowDropHelper.UnwrapCfHtml(await dataView.GetHtmlFormatAsync());
                }
                catch
                {
                    // Ignore malformed HTML payloads.
                }
            }

            string? rtf = null;
            if (dataView.Contains(StandardDataFormats.Rtf))
            {
                try
                {
                    var rawRtf = await dataView.GetRtfAsync();
                    if (!string.IsNullOrEmpty(rawRtf))
                    {
                        rtf = rawRtf;
                    }
                }
                catch
                {
                    // Ignore malformed RTF payloads.
                }
            }

            string? url = null;
            if (dataView.Contains(StandardDataFormats.WebLink))
            {
                try
                {
                    url = MainWindowDropHelper.NormalizeDroppedUrl(await dataView.GetWebLinkAsync());
                }
                catch
                {
                    // Ignore invalid web links.
                }
            }

            string? text = null;
            if (dataView.Contains(StandardDataFormats.Text))
            {
                try
                {
                    var rawText = await dataView.GetTextAsync();
                    if (!string.IsNullOrEmpty(rawText))
                    {
                        text = rawText;
                    }
                }
                catch
                {
                    // Ignore unreadable plain text.
                }
            }

            var payload = new DroppedPastePayload(
                Source: sourceAppName,
                FilePaths: filePaths.ToArray(),
                Text: text,
                Html: html,
                Rtf: rtf,
                Url: url,
                ImageBytes: imageBytes);

            var action = MainWindowDropHelper.DecideDropAction(payload, onImportPage);
            switch (action.Kind)
            {
                case MainWindowDropActionKind.SelectImportArchive when action.ImportArchivePath is not null:
                    _storageStore.SelectImportFile(action.ImportArchivePath);
                    break;

                case MainWindowDropActionKind.RejectImportDrop:
                    _notificationStore.PushLocal(
                        title: _localeStore.T("drop_import_hint"),
                        messageType: NotificationMessageType.Warning);
                    break;

                case MainWindowDropActionKind.ConsumePaste when action.PastePayload is not null:
                    _onDropPastePayload(action.PastePayload);
                    break;
            }
        }
        catch
        {
            // Ignore malformed or inaccessible drop payloads.
        }
        finally
        {
            deferral.Complete();
        }
    }

    private string? ResolveDropSourceAppName()
    {
        var fg = Win32Interop.GetForegroundWindow();
        if (fg == 0 || fg == _hwnd)
        {
            return null;
        }

        var inspected = Win32Interop.InspectForegroundWindow(fg);
        if (inspected.IsOwnedByCurrentProcess)
        {
            return null;
        }

        return Win32Interop.GetWindowAppName(fg);
    }

    private void RootGrid_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (!_isVisible || HasActiveModal || _shortcutsStore.ActiveEditingAction is not null)
        {
            return;
        }

        var hideBinding = _shortcutsStore.Binding(ShortcutAction.HideWindow);
        if (hideBinding is null)
        {
            return;
        }

        var ctrl = IsVirtualKeyDown(VirtualKey.Control);
        var alt = IsVirtualKeyDown(VirtualKey.Menu);
        var shift = IsVirtualKeyDown(VirtualKey.Shift);
        var win = IsVirtualKeyDown(VirtualKey.LeftWindows) || IsVirtualKeyDown(VirtualKey.RightWindows);

        if (WindowsShortcutKeyMapper.MatchesKeyDown(
            hideBinding,
            (uint)e.Key,
            ctrl,
            alt,
            shift,
            win,
            _shortcutsStore.KeyCatalog))
        {
            e.Handled = true;
            HideWindow();
        }
    }

    private static bool IsVirtualKeyDown(VirtualKey key)
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(key);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }

    private void OnSettingsChanged(SettingsSnapshot next)
    {
        var previous = _lastAppliedSettings;
        _lastAppliedSettings = next;

        // Avoid tearing down the Appearance page (and cancelling its 3-second Search Window height
        // preview timer or slider pointer capture) when only SearchWindowHeight changed.
        if (previous is not null
            && _router.CurrentRoute == MainWindowRoute.AppearanceSettings
            && previous.ThemeMode == next.ThemeMode
            && string.Equals(previous.Font, next.Font, StringComparison.Ordinal)
            && previous.ShowPastePanelButton == next.ShowPastePanelButton
            && previous.PastePanelButtonSize == next.PastePanelButtonSize
            && previous.EnableSearchWindowAnimation == next.EnableSearchWindowAnimation
            && previous.SearchWindowCoverTaskbar == next.SearchWindowCoverTaskbar
            && previous.ShowTutorial == next.ShowTutorial
            && previous.SearchWindowHeight != next.SearchWindowHeight)
        {
            return;
        }

        ApplyVisualsAndRebuild();
    }

    private void OnSettingsErrorChanged(string? _)
    {
        UpdateErrorBanner();
    }

    private void OnLocaleChanged(LocaleSnapshot _)
    {
        ApplyVisualsAndRebuild();
    }

    private void OnNotificationStateChanged()
    {
        UpdateNotificationBellVisualState();
    }

    private void UpdateNotificationBellVisualState()
    {
        var notificationCenterOpen = _router.CurrentRoute == MainWindowRoute.NotificationCenter;
        NotificationBellButton.IsEnabled = !notificationCenterOpen;
        NotificationBellIcon.Foreground = notificationCenterOpen
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.45)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        NotificationBadgeDot.Fill = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        NotificationBadgeDot.Visibility = (_notificationStore.HasSavedNotifications && !notificationCenterOpen)
            ? Visibility.Visible
            : Visibility.Collapsed;
        ToolTipService.SetToolTip(NotificationBellButton, _localeStore.T("notification_center"));
    }

    private void ApplyVisualsAndRebuild()
    {
        _lastAppliedSettings = _settingsStore.Snapshot;
        ApplyThemeAndChrome();
        RebuildSidebar();
        UpdateTopDecorationBar();
        UpdateErrorBanner();
        RebuildRouteContent();
    }

    private void ApplyThemeAndChrome()
    {
        _palette = ResolveCurrentPalette();
        var fontUri = _settingsStore.Snapshot.Font;

        // Always set an explicit resolved ElementTheme instead of ElementTheme.Default so switching
        // Light -> System immediately adopts Dark when Windows is in Dark mode (even if OS theme
        // changed after startup, when Application.Current.RequestedTheme is stale).
        RootGrid.RequestedTheme = _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light;
        RootGrid.FlowDirection = _localeStore.IsRightToLeft
            ? FlowDirection.RightToLeft
            : FlowDirection.LeftToRight;

        Win32Interop.ApplyWindowsRoundedCorners(_hwnd, _palette.IsDark);

        SidebarColumn.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SidebarBackground);
        ColumnDivider.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant);
        ContentColumn.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.ContentBackground);

        UpdateNotificationBellVisualState();

        PinTopIcon.Icon = _alwaysOnTop ? CrossPasteIcon.PushPinFilled : CrossPasteIcon.PushPin;
        PinTopIcon.Foreground = ThemeBrushHelper.BrushFromArgb(
            _alwaysOnTop ? _palette.Scheme.Primary : _palette.Scheme.OnSurface);
        PinTopButton.Background = _alwaysOnTop
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);
        ToolTipService.SetToolTip(PinTopButton, _localeStore.T("always_on_top"));

        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        ToolTipService.SetToolTip(CloseWindowButton, _localeStore.T("hide_window"));

        ThemeBrushHelper.ApplyFontFamily(HeaderTitleText, fontUri);
        ThemeBrushHelper.ApplyFontFamily(ErrorBannerText, fontUri);
        _toastOverlay.UpdateAppearance(_palette, fontUri);
        _devicesModalOverlay.UpdateAppearance(_palette, fontUri);
        _shortcutsModalOverlay.UpdateAppearance(_palette, fontUri);
        _storageModalOverlay.UpdateAppearance(_palette, fontUri);
        _networkWarningModalOverlay.UpdateAppearance(_palette, fontUri);
        _updateAndNotificationModalOverlay.UpdateAppearance(_palette, fontUri);
        _pluginsModalOverlay.UpdateAppearance(_palette, fontUri);
        _tokenPopupOverlay.UpdateAppearance(_palette, fontUri);
    }

    private void UpdateTopDecorationBar()
    {
        var canBack = _router.CanNavigateBack;
        HeaderBackIcon.Visibility = canBack ? Visibility.Visible : Visibility.Collapsed;
        HeaderBackIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        HeaderTitleText.Text = _localeStore.T(MainWindowRouteMetadata.TitleKey(_router.CurrentRoute));
        HeaderTitleText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        UpdateBackHeaderVisualState();
        UpdateNotificationBellVisualState();
    }

    private void UpdateBackHeaderVisualState()
    {
        var highlight = _isBackHeaderHovered && _router.CanNavigateBack;
        HeaderTitleBorder.Background = highlight
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.16)
            : new SolidColorBrush(Colors.Transparent);
        HeaderTitleStack.Padding = new Thickness(highlight ? 8 : 0, 6, 16, 6);
    }

    private void UpdateErrorBanner()
    {
        var message = _settingsStore.LastErrorMessage;
        if (string.IsNullOrWhiteSpace(message))
        {
            ErrorBannerBorder.Visibility = Visibility.Collapsed;
            return;
        }

        ErrorBannerBorder.Visibility = Visibility.Visible;
        ErrorBannerBorder.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.ErrorContainer);
        ErrorBannerIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
        ErrorBannerText.Text = message;
        ErrorBannerText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
        ErrorBannerCloseIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnErrorContainer);
    }

    private void RebuildSidebar()
    {
        PrimaryNavStack.Children.Clear();
        SecondaryNavStack.Children.Clear();

        // Top primary group (height 36, icon 18, font 14)
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Devices, CrossPasteIcon.Devices, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.PairingCode, CrossPasteIcon.VpnKey, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Settings, CrossPasteIcon.Settings, compact: false));
        PrimaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Extension, CrossPasteIcon.Extension, compact: false));

        // Bottom secondary group (conditional network_warning + divider + optional TutorialButton + height 34, icon 16, font 13)
        if (_networkProfileStore.IsLikelyBlocking)
        {
            SecondaryNavStack.Children.Add(BuildSidebarActionRow(
                title: _localeStore.T("network_warning"),
                icon: CrossPasteIcon.Warning,
                selected: false,
                compact: false,
                tintArgb: _palette.Warning.Color,
                onClick: () => _networkProfileStore.ShowWarning()));
        }

        SecondaryNavStack.Children.Add(new Border
        {
            Height = 1,
            Margin = new Thickness(4, 0, 4, 4),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
        });

        if (FirstLaunchHandler.ShouldShowTutorialButton(_firstLaunchCompleted, _settingsStore.Snapshot.ShowTutorial))
        {
            var tutorialRow = new Grid
            {
                Padding = new Thickness(4, 2, 4, 4),
            };
            tutorialRow.Children.Add(new TutorialButtonControl(
                text: _localeStore.T("getting_started"),
                palette: _palette,
                onClick: _onOpenTutorial,
                fontFamilyUri: _settingsStore.Snapshot.Font)
            {
                HorizontalAlignment = HorizontalAlignment.Left,
            });
            SecondaryNavStack.Children.Add(tutorialRow);
        }

        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ImportData, CrossPasteIcon.Download, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ExportData, CrossPasteIcon.Upload, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.ShortcutKeys, CrossPasteIcon.Keyboard, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.Share, CrossPasteIcon.Share, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(MainWindowRoute.About, CrossPasteIcon.Info, compact: true));
        SecondaryNavStack.Children.Add(BuildSidebarRouteRow(
            MainWindowRoute.ChangeLog,
            CrossPasteIcon.AutoAwesome,
            compact: true,
            showBadge: _settingsStore.Snapshot.ShowChangelogBadge));

        SecondaryNavStack.Children.Add(BuildSidebarActionRow(
            title: _localeStore.T("check_for_updates"),
            icon: CrossPasteIcon.Refresh,
            selected: false,
            compact: true,
            tintArgb: null,
            onClick: () => _updateStore.CheckForUpdates(
                _settingsStore.Snapshot,
                _localeStore,
                _notificationStore,
                userInitiated: true)));

        SecondaryNavStack.Children.Add(BuildSidebarActionRow(
            title: _localeStore.T("quit"),
            icon: CrossPasteIcon.ExitToApp,
            selected: false,
            compact: true,
            tintArgb: _palette.Scheme.Error,
            onClick: _onQuitApplication));
    }

    private UIElement BuildSidebarRouteRow(
        MainWindowRoute route,
        CrossPasteIcon icon,
        bool compact,
        bool showBadge = false)
    {
        var selected = _router.SidebarRoot == route;
        return BuildSidebarActionRow(
            title: _localeStore.T(MainWindowRouteMetadata.TitleKey(route)),
            icon: icon,
            selected: selected,
            compact: compact,
            tintArgb: null,
            onClick: () =>
            {
                _allowLocalPairingAcceptance = true;
                _router.NavigateAndClearStack(route);
                SyncPairingLifecycle();
            },
            showBadge: showBadge);
    }

    private Button BuildSidebarActionRow(
        string title,
        CrossPasteIcon icon,
        bool selected,
        bool compact,
        uint? tintArgb,
        Action onClick,
        bool showBadge = false)
    {
        var rowHeight = compact ? 34.0 : 36.0;
        var iconSize = compact ? 16.0 : 18.0;
        var fontSize = compact ? 13.0 : 14.0;
        var fgArgb = tintArgb ?? (selected ? _palette.Scheme.OnPrimaryContainer : _palette.Scheme.OnSurfaceVariant);

        var rowGrid = new Grid
        {
            ColumnSpacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var row = new Grid
        {
            ColumnSpacing = 10,
            VerticalAlignment = VerticalAlignment.Center,
        };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = iconSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(iconView, 0);
        row.Children.Add(iconView);

        var titleText = new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font),
            FontSize = fontSize,
            FontWeight = selected ? FontWeights.Medium : FontWeights.Normal,
            Foreground = ThemeBrushHelper.BrushFromArgb(fgArgb),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(titleText, 1);
        row.Children.Add(titleText);
        Grid.SetColumn(row, 0);
        rowGrid.Children.Add(row);

        if (showBadge)
        {
            var badgeDot = new Ellipse
            {
                Width = 6,
                Height = 6,
                Fill = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(badgeDot, 1);
            rowGrid.Children.Add(badgeDot);
        }

        var baseBg = selected
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);

        var hoverBg = selected
            ? baseBg
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.06);

        var btn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Height = rowHeight,
            MinHeight = rowHeight,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(8),
            BorderThickness = new Thickness(0),
            Background = baseBg,
            Content = rowGrid,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = hoverBg;
        btn.Resources["ButtonBackgroundPressed"] = hoverBg;
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private void RebuildRouteContent()
    {
        if (!_isVisible)
        {
            return;
        }
        var currentRoute = _router.CurrentRoute;
        var currentParameter = _router.CurrentParameter;
        var isSameRoute = _lastRenderedRoute == currentRoute
            && string.Equals(_lastRenderedParameter, currentParameter, StringComparison.Ordinal);

        // Reuse stateful views in-place on theme/locale/settings updates so timers & progress survive cleanly.
        if (currentRoute == MainWindowRoute.PairingCode
            && isSameRoute
            && _activePairingCodeView is not null
            && ReferenceEquals(RouteContentHost.Content, _activePairingCodeView))
        {
            _activePairingCodeView.UpdateVisuals(_palette);
            _activePairingCodeView.UpdateFromDevicesSnapshot(_devicesStore.Snapshot);
            return;
        }

        if (currentRoute == MainWindowRoute.StorageSettings
            && isSameRoute
            && _activeStorageSettingsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeStorageSettingsView))
        {
            _activeStorageSettingsView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.ExportData
            && isSameRoute
            && _activeExportRouteView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeExportRouteView))
        {
            _activeExportRouteView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.ImportData
            && isSameRoute
            && _activeImportRouteView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeImportRouteView))
        {
            _activeImportRouteView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.NotificationCenter
            && isSameRoute
            && _activeNotificationCenterView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeNotificationCenterView))
        {
            _activeNotificationCenterView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.ChangeLog
            && isSameRoute
            && _activeChangeLogView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeChangeLogView))
        {
            _activeChangeLogView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.Extension
            && isSameRoute
            && _activeExtensionHubView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeExtensionHubView))
        {
            _activeExtensionHubView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.McpSettings
            && isSameRoute
            && _activeMcpSettingsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeMcpSettingsView))
        {
            _activeMcpSettingsView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.OcrSettings
            && isSameRoute
            && _activeOcrSettingsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeOcrSettingsView))
        {
            _activeOcrSettingsView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.CliTool
            && isSameRoute
            && _activeCliToolView is not null
            && ReferenceEquals(RouteContentHost.Content, _activeCliToolView))
        {
            _activeCliToolView.UpdateVisuals(_palette);
            return;
        }

        if (currentRoute == MainWindowRoute.Plugins
            && isSameRoute
            && _activePluginsView is not null
            && ReferenceEquals(RouteContentHost.Content, _activePluginsView))
        {
            _activePluginsView.UpdateVisuals(_palette);
            return;
        }

        double? savedScrollOffset = null;
        string? savedFocusTag = null;
        string? savedPatternDraft = null;
        int? savedPatternSelectionStart = null;
        int? savedPatternSelectionLength = null;
        if (isSameRoute)
        {
            if (FindPrimaryScrollViewer(RouteContentHost.Content) is ScrollViewer existingScroll
                && existingScroll.VerticalOffset > 0)
            {
                savedScrollOffset = existingScroll.VerticalOffset;
            }

            if (RootGrid.XamlRoot is not null
                && FocusManager.GetFocusedElement(RootGrid.XamlRoot) is FrameworkElement focused
                && focused.Tag is string tag)
            {
                savedFocusTag = tag;
            }

            if (RouteContentHost.Content is DependencyObject existingRoot
                && FindControlByTag(existingRoot, SettingsPagesBuilder.SourceExclusionPatternInputTag) is TextBox existingPatternBox
                && !string.IsNullOrEmpty(existingPatternBox.Text))
            {
                savedPatternDraft = existingPatternBox.Text;
                savedPatternSelectionStart = existingPatternBox.SelectionStart;
                savedPatternSelectionLength = existingPatternBox.SelectionLength;
            }
        }

        if (savedPatternDraft is null && _hiddenSourceExclusionPatternDraft is not null)
        {
            if (_hiddenSourceExclusionPatternRoute == currentRoute)
            {
                savedPatternDraft = _hiddenSourceExclusionPatternDraft;
            }
            _hiddenSourceExclusionPatternRoute = null;
            _hiddenSourceExclusionPatternDraft = null;
        }

        RunActiveRouteCleanups();

        UIElement nextContent;
        if (currentRoute == MainWindowRoute.PairingCode)
        {
            var pairingView = new PairingCodePageView(_localeStore, _settingsStore, _devicesStore, _palette);
            _activePairingCodeView = pairingView;
            _activeRouteCleanups.Add(() =>
            {
                pairingView.Detach();
                if (ReferenceEquals(_activePairingCodeView, pairingView))
                {
                    _activePairingCodeView = null;
                }
            });
            nextContent = pairingView;
        }
        else if (currentRoute == MainWindowRoute.StorageSettings)
        {
            var storageView = new StorageSettingsPageView(
                _localeStore,
                _settingsStore,
                _storageStore,
                _notificationStore,
                _hwnd,
                _palette);
            _activeStorageSettingsView = storageView;
            _activeRouteCleanups.Add(() =>
            {
                storageView.Detach();
                if (ReferenceEquals(_activeStorageSettingsView, storageView))
                {
                    _activeStorageSettingsView = null;
                }
            });
            nextContent = storageView;
        }
        else if (currentRoute == MainWindowRoute.ExportData)
        {
            var exportView = new ExportRoutePageView(
                _localeStore,
                _settingsStore,
                _storageStore,
                _notificationStore,
                _hwnd,
                _palette);
            _activeExportRouteView = exportView;
            _activeRouteCleanups.Add(() =>
            {
                exportView.Detach();
                if (ReferenceEquals(_activeExportRouteView, exportView))
                {
                    _activeExportRouteView = null;
                }
            });
            nextContent = exportView;
        }
        else if (currentRoute == MainWindowRoute.ImportData)
        {
            var importView = new ImportRoutePageView(
                _localeStore,
                _settingsStore,
                _storageStore,
                _notificationStore,
                _hwnd,
                _palette);
            _activeImportRouteView = importView;
            _activeRouteCleanups.Add(() =>
            {
                importView.Detach();
                if (ReferenceEquals(_activeImportRouteView, importView))
                {
                    _activeImportRouteView = null;
                }
            });
            nextContent = importView;
        }
        else if (currentRoute == MainWindowRoute.NotificationCenter)
        {
            var notificationCenterView = new NotificationCenterPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                () => _updateAndNotificationModalOverlay.ShowClearNotificationsConfirm(),
                _palette);
            _activeNotificationCenterView = notificationCenterView;
            _activeRouteCleanups.Add(() =>
            {
                notificationCenterView.Detach();
                if (ReferenceEquals(_activeNotificationCenterView, notificationCenterView))
                {
                    _activeNotificationCenterView = null;
                }
            });
            nextContent = notificationCenterView;
        }
        else if (currentRoute == MainWindowRoute.ChangeLog)
        {
            var changeLogView = new ChangeLogPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _updateStore,
                _palette);
            _activeChangeLogView = changeLogView;
            _activeRouteCleanups.Add(() =>
            {
                changeLogView.Detach();
                if (ReferenceEquals(_activeChangeLogView, changeLogView))
                {
                    _activeChangeLogView = null;
                }
            });
            nextContent = changeLogView;
        }
        else if (currentRoute == MainWindowRoute.Extension)
        {
            var extensionHubView = new ExtensionHubPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _router,
                _palette);
            _activeExtensionHubView = extensionHubView;
            _activeRouteCleanups.Add(() =>
            {
                extensionHubView.Detach();
                if (ReferenceEquals(_activeExtensionHubView, extensionHubView))
                {
                    _activeExtensionHubView = null;
                }
            });
            nextContent = extensionHubView;
        }
        else if (currentRoute == MainWindowRoute.McpSettings)
        {
            var mcpView = new McpSettingsPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _palette);
            _activeMcpSettingsView = mcpView;
            _activeRouteCleanups.Add(() =>
            {
                mcpView.Detach();
                if (ReferenceEquals(_activeMcpSettingsView, mcpView))
                {
                    _activeMcpSettingsView = null;
                }
            });
            nextContent = mcpView;
        }
        else if (currentRoute == MainWindowRoute.OcrSettings)
        {
            var ocrView = new OcrSettingsPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _palette);
            _activeOcrSettingsView = ocrView;
            _activeRouteCleanups.Add(() =>
            {
                ocrView.Detach();
                if (ReferenceEquals(_activeOcrSettingsView, ocrView))
                {
                    _activeOcrSettingsView = null;
                }
            });
            nextContent = ocrView;
        }
        else if (currentRoute == MainWindowRoute.CliTool)
        {
            var cliToolView = new CliToolPageView(
                _localeStore,
                _settingsStore,
                _notificationStore,
                _palette);
            _activeCliToolView = cliToolView;
            _activeRouteCleanups.Add(() =>
            {
                cliToolView.Detach();
                if (ReferenceEquals(_activeCliToolView, cliToolView))
                {
                    _activeCliToolView = null;
                }
            });
            nextContent = cliToolView;
        }
        else if (currentRoute == MainWindowRoute.Plugins)
        {
            var pluginsView = new PluginsPageView(
                _localeStore,
                _settingsStore,
                _pluginsStore,
                _pluginsModalOverlay.ShowEnableConsent,
                _palette);
            _activePluginsView = pluginsView;
            _activeRouteCleanups.Add(() =>
            {
                pluginsView.Detach();
                if (ReferenceEquals(_activePluginsView, pluginsView))
                {
                    _activePluginsView = null;
                }
            });
            nextContent = pluginsView;
        }
        else
        {
            var ctx = new SettingsPageContext(
                UiDispatcher: new DispatcherQueueUiDispatcher(DispatcherQueue),
                LocaleStore: _localeStore,
                SettingsStore: _settingsStore,
                DevicesStore: _devicesStore,
                ShortcutsStore: _shortcutsStore,
                StorageStore: _storageStore,
                NotificationStore: _notificationStore,
                Router: _router,
                Palette: _palette,
                OwnerHwnd: _hwnd,
                GetXamlRoot: () => RootGrid.XamlRoot,
                OnPreviewSearchWindowHeight: _onPreviewSearchWindowHeight,
                OnEndSearchWindowHeightPreview: _onEndSearchWindowHeightPreview,
                OnRebuildCurrentPage: RebuildRouteContent,
                RegisterCleanup: cleanup => _activeRouteCleanups.Add(cleanup),
                InitialSourceExclusionPatternDraft: savedPatternDraft,
                ShowAutoDownloadUpdateSetting: _updateStore.SupportsAutoDownloadSetting);

            nextContent = SettingsPagesBuilder.BuildRouteContent(currentRoute, ctx);
        }

        _lastRenderedRoute = currentRoute;
        _lastRenderedParameter = currentParameter;
        RouteContentHost.Content = nextContent;
        RouteContentHost.IsHitTestVisible = _settingsStore.IsAttached || _settingsStore.AllowOfflineMutations;
        RouteContentHost.Opacity = (_settingsStore.IsAttached || _settingsStore.AllowOfflineMutations) ? 1.0 : 0.6;

        // Mark changelog as seen only after the page is mounted and registered in _activeChangeLogView
        // so the synchronous SettingsChanged notification updates this instance in-place instead of
        // re-entrantly constructing a second ChangeLogPageView.
        if (nextContent is ChangeLogPageView mountedChangeLog)
        {
            mountedChangeLog.MarkChangelogSeenIfNeeded();
        }

        if (isSameRoute && (savedScrollOffset.HasValue || savedFocusTag is not null) && nextContent is FrameworkElement fe)
        {
            var restoreOffset = savedScrollOffset;
            var restoreTag = savedFocusTag;
            var restoreSelectionStart = savedPatternSelectionStart;
            var restoreSelectionLength = savedPatternSelectionLength;
            RoutedEventHandler? onLoaded = null;
            onLoaded = (_, _) =>
            {
                fe.Loaded -= onLoaded;
                DispatcherQueue.TryEnqueue(() =>
                {
                    if (!ReferenceEquals(RouteContentHost.Content, nextContent))
                    {
                        return;
                    }

                    if (restoreTag is not null
                        && FindControlByTag(nextContent, restoreTag) is Control targetControl
                        && targetControl.IsEnabled)
                    {
                        _ = targetControl.Focus(FocusState.Programmatic);
                        if (targetControl is TextBox restoredBox
                            && string.Equals(restoreTag, SettingsPagesBuilder.SourceExclusionPatternInputTag, StringComparison.Ordinal)
                            && restoreSelectionStart is int selStart
                            && restoreSelectionLength is int selLen)
                        {
                            var maxLen = restoredBox.Text.Length;
                            var clampedStart = Math.Clamp(selStart, 0, maxLen);
                            restoredBox.SelectionStart = clampedStart;
                            restoredBox.SelectionLength = Math.Clamp(selLen, 0, maxLen - clampedStart);
                        }
                    }

                    if (restoreOffset is double offset
                        && FindPrimaryScrollViewer(nextContent) is ScrollViewer nextScroll)
                    {
                        nextScroll.UpdateLayout();
                        nextScroll.ChangeView(null, offset, null, disableAnimation: true);
                    }
                });
            };
            fe.Loaded += onLoaded;
        }
    }

    private static ScrollViewer? FindPrimaryScrollViewer(object? content)
    {
        if (content is ScrollViewer scroll)
        {
            return scroll;
        }

        if (content is Panel panel && panel.Children.Count > 0 && panel.Children[0] is ScrollViewer childScroll)
        {
            return childScroll;
        }

        return null;
    }

    private static Control? FindControlByTag(DependencyObject root, string targetTag)
    {
        if (root is Control ctrl && ctrl.Tag is string tag && string.Equals(tag, targetTag, StringComparison.Ordinal))
        {
            return ctrl;
        }

        var count = VisualTreeHelper.GetChildrenCount(root);
        for (var i = 0; i < count; i++)
        {
            var found = FindControlByTag(VisualTreeHelper.GetChild(root, i), targetTag);
            if (found is not null)
            {
                return found;
            }
        }

        return null;
    }

    private void RunActiveRouteCleanups()
    {
        if (_activeRouteCleanups.Count == 0)
        {
            return;
        }

        var list = _activeRouteCleanups.ToArray();
        _activeRouteCleanups.Clear();
        foreach (var cleanup in list)
        {
            try
            {
                cleanup();
            }
            catch
            {
                // Ignore cleanup errors during navigation/teardown.
            }
        }
    }

    // =========================================================================
    // Window Chrome Event Handlers
    // =========================================================================

    private void DragStrip_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (!e.GetCurrentPoint(null).Properties.IsLeftButtonPressed)
        {
            return;
        }

        // Ignore clicks that originated inside interactive header buttons.
        if (e.OriginalSource is DependencyObject src
            && (IsDescendantOf(src, HeaderTitleBorder) && _router.CanNavigateBack
                || IsDescendantOf(src, NotificationBellButton)
                || IsDescendantOf(src, PinTopButton)
                || IsDescendantOf(src, CloseWindowButton)))
        {
            return;
        }

        e.Handled = true;
        Win32Interop.BeginWindowDrag(_hwnd);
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

    private void HeaderTitleBorder_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _isBackHeaderHovered = true;
        UpdateBackHeaderVisualState();
    }

    private void HeaderTitleBorder_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        _isBackHeaderHovered = false;
        UpdateBackHeaderVisualState();
    }

    private void HeaderTitleBorder_Tapped(object sender, TappedRoutedEventArgs e)
    {
        if (_router.CanNavigateBack)
        {
            e.Handled = true;
            _router.NavigateBack();
        }
    }

    private void NotificationBellButton_Click(object sender, RoutedEventArgs e)
    {
        if (_router.CurrentRoute == MainWindowRoute.NotificationCenter)
        {
            return;
        }

        _allowLocalPairingAcceptance = true;
        _router.Navigate(MainWindowRoute.NotificationCenter);
        SyncPairingLifecycle();
    }

    private void PinTopButton_Click(object sender, RoutedEventArgs e)
    {
        _alwaysOnTop = !_alwaysOnTop;
        ApplyAlwaysOnTop();
        ApplyThemeAndChrome();
    }

    private void CloseWindowButton_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        CloseWindowButton.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error);
        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnError);
    }

    private void CloseWindowButton_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        CloseWindowButton.Background = new SolidColorBrush(Colors.Transparent);
        CloseWindowIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
    }

    private void CloseWindowButton_Tapped(object sender, TappedRoutedEventArgs e)
    {
        e.Handled = true;
        HideWindow();
    }

    private void ErrorBannerDismissButton_Click(object sender, RoutedEventArgs e)
    {
        _settingsStore.LastErrorMessage = null;
    }

    private void SidebarScrollViewer_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (e.NewSize.Height > 0)
        {
            SidebarInnerGrid.MinHeight = e.NewSize.Height;
        }
    }
}
