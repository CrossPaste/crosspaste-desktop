using System.Runtime.InteropServices;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Dispatching;

namespace CrossPaste.Windows;

internal enum SequentialPasteStartStatus
{
    Started,
    HostNotRunning,
    AlreadyInProgress,
}

/// <summary>
/// Narrow L3 shell contract consumed by the L4 Search Window (<see cref="MainWindow"/>) so views
/// never import or touch <see cref="ICrossPasteHost"/> or <see cref="AppLifecycleController"/>.
/// </summary>
internal interface ISearchWindowShell
{
    bool IsQuitting { get; }
    bool IsHostRunning { get; }
    bool IsFirstLaunchCompleted { get; }
    nint ManagementWindowHwnd { get; }

    bool HandleShellWindowMessage(uint msg, nuint wParam, nint lParam);
    nint ResolveTargetHwndForPanelOpen(nint currentForeground);
    void OnBeforeShowSearchPanel();
    void EnsureHistoryAttachedForPanelOpen();
    void EnsureHistoryAttachedForHeightPreview();
    void RecordTaskbarDeactivateHide();
    void ReclaimSearchPanelMemory();
    void OpenManagementWindow(
        MainWindowRoute? route = MainWindowRoute.Devices,
        MainWindowTrigger trigger = MainWindowTrigger.User);
    void OpenTutorialAndDismiss();
    void TriggerPortableUpdateFlow();
    void HandleGlobalShortcutAction(ShortcutAction action, nint triggerForegroundHwnd);
    void ShowGlobalShortcutFeedback(string message, bool isError);
    SequentialPasteStartStatus PerformSequentialPaste(
        IReadOnlyList<long> pasteIds,
        PasteWriteMode mode,
        Action onBeforeFocusRestore,
        Func<bool> restoreFocus,
        Func<bool> isTargetForeground,
        Action<PasteDispatchResult> onComplete);
    Task<PasteDetailViewModel?> GetPasteDetailWithHostFallbackAsync(long pasteId);
    Task<PasteWriteOutcome?> RecordExtractedTextAsync(string text);
}

/// <summary>
/// L3 application shell coordinator for Windows. Owns <see cref="AppLifecycleController"/>,
/// all L2 domain stores, platform monitors/hooks (hotkeys, network, system theme, focus tracking),
/// <see cref="TrayController"/>, <see cref="PastePanelWindowController"/>, and orchestrates the
/// Search Window (<see cref="MainWindow"/>) and Management Window (<see cref="CrossPasteMainWindow"/>).
/// </summary>
internal sealed class AppShellCoordinator : ISearchWindowShell
{
    private readonly LaunchOptions _launchOptions;
    private readonly DispatcherQueue _dispatcherQueue;
    private readonly IUiDispatcher _dispatcher;
    private readonly WindowsSystemThemeMonitor _systemThemeMonitor;
    private readonly WindowsNetworkStateMonitor _networkMonitor = new();
    private readonly PreviousAppFocusTracker _focusTracker = new();

    private readonly AppLifecycleController _lifecycle;
    private readonly HistoryStore _historyStore;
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
    private readonly PasteActionController _pasteController;
    private readonly BubbleEditorStore _bubbleStore;

    private readonly MainWindow _searchWindow;
    private readonly TrayController _trayController;
    private readonly WindowsGlobalHotKeyManager _hotKeyManager;
    private readonly PastePanelWindowController _pastePanelController;
    private readonly PerfScenarioRunner? _perfRunner = PerfScenarioRunner.FromEnvironment();

    private CrossPasteMainWindow? _managementWindow;

    private bool _firstLaunchCompleted;
    private bool _platformHooksInstalled;
    private bool _isQuitting;
    private bool _isExitingForUpdate;
    private int _shellTeardownCompleted;
    private Task? _quitTask;

    public AppShellCoordinator(LaunchOptions launchOptions)
    {
        _launchOptions = launchOptions;
        _dispatcherQueue = DispatcherQueue.GetForCurrentThread();
        _dispatcher = new DispatcherQueueUiDispatcher(_dispatcherQueue);
        _systemThemeMonitor = new WindowsSystemThemeMonitor(_dispatcher);
        _lifecycle = new AppLifecycleController(_dispatcher);

        _historyStore = new HistoryStore(_dispatcher);
        _localeStore = new LocaleStore(_dispatcher);
        _settingsStore = new SettingsStore(_dispatcher, localeStore: _localeStore);
        _devicesStore = new DevicesStore(_dispatcher);
        _networkProfileStore = new NetworkProfileStore(_dispatcher);
        _shortcutsStore = new ShortcutsStore(_dispatcher, localeStore: _localeStore);
        _storageStore = new StorageStore(_dispatcher);
        _notificationStore = new NotificationStore(_dispatcher)
        {
            IsSoundEnabled = () => _settingsStore.Snapshot.EnableSoundEffect,
            SoundPlayer = Win32Interop.PlayNotificationSound,
            IsInAppOverlayVisible = () =>
                (_searchWindow?.IsPanelVisible ?? false)
                || (_pastePanelController?.IsPanelVisible ?? false)
                || (_managementWindow is { IsWindowVisible: true, IsMinimized: false } mgmt
                    && (mgmt.IsAlwaysOnTop || Win32Interop.GetForegroundWindow() == mgmt.Hwnd)),
            SystemNotifier = notification =>
            {
                if (_trayController is null)
                {
                    return false;
                }

                var body = string.IsNullOrWhiteSpace(notification.Message)
                    ? notification.Title
                    : $"{notification.Title}\n{notification.Message}";
                return _trayController.ShowBalloonNotification(
                    "CrossPaste",
                    body,
                    isError: notification.MessageType == NotificationMessageType.Error);
            },
        };
        _updateStore = new UpdateCheckStore(_dispatcher, Win32Interop.OpenShellTarget);
        _pluginsStore = new PluginsStore(_dispatcher, url => Win32Interop.OpenShellTarget(url));
        _accountStore = new AccountStore(_dispatcher, localeStore: _localeStore);
        _pasteController = new PasteActionController(_dispatcher, new WindowsPasteKeystrokeDispatcher());
        _bubbleStore = new BubbleEditorStore(_dispatcher);

        _devicesStore.RequestShowMainWindow += OnDevicesRequestShowMainWindow;
        _storageStore.CanStartMigration = () => !_isQuitting && !_isExitingForUpdate;
        _storageStore.OnRequestRelaunchAfterMigration = RelaunchApplicationAfterMigration;
        _storageStore.OnRecoverAfterMigrationFailure = RecoverFromMigrationFailure;
        _updateStore.OnRequestShowMainWindowForUpdate = OnUpdateRequestShowMainWindow;
        _updateStore.OnUserCheckUpToDate = OnUserCheckUpToDate;
        _updateStore.OnUserCheckError = OnUserCheckError;
        _updateStore.TryBeginExitForUpdateAsync = TryBeginExitForUpdateAsync;
        _updateStore.OnAbortExitForUpdate = () => _dispatcher.TryEnqueue(() => _isExitingForUpdate = false);
        _updateStore.OnRequestExitApplicationForUpdate = RequestExitForUpdateAsync;

        _historyStore.SettingsChanged += OnShellSettingsChanged;
        _settingsStore.SettingsChanged += OnShellSharedSettingsChanged;
        _localeStore.LocaleChanged += OnShellLocaleChanged;
        _systemThemeMonitor.SystemThemeChanged += OnShellSystemThemeChanged;

        _searchWindow = new MainWindow(
            shell: this,
            dispatcher: _dispatcher,
            systemThemeMonitor: _systemThemeMonitor,
            historyStore: _historyStore,
            localeStore: _localeStore,
            settingsStore: _settingsStore,
            shortcutsStore: _shortcutsStore,
            notificationStore: _notificationStore,
            updateStore: _updateStore,
            pluginsStore: _pluginsStore,
            bubbleStore: _bubbleStore);

        var ownerHwnd = _searchWindow.Hwnd;
        _trayController = new TrayController(
            ownerHwnd: ownerHwnd,
            dispatcher: _dispatcher,
            localeStore: _localeStore,
            settingsStore: _settingsStore,
            storageStore: _storageStore,
            updateStore: _updateStore,
            notificationStore: _notificationStore,
            isQuitting: () => _isQuitting,
            isPanelVisible: () => _searchWindow.IsPanelVisible,
            isPlatformHooksInstalled: () => _platformHooksInstalled,
            resolvePalette: ResolveCurrentPalette,
            hidePanel: restorePreviousFocus => _searchWindow.HidePanel(restorePreviousFocus),
            togglePanel: () => _searchWindow.TogglePanel(),
            openManagementWindow: route => OpenManagementWindow(route),
            triggerPortableUpdateFlow: TriggerPortableUpdateFlow,
            quitApplication: QuitApplication);

        _hotKeyManager = new WindowsGlobalHotKeyManager(ownerHwnd, (action, foregroundHwnd) =>
            _dispatcher.TryEnqueue(() => HandleGlobalShortcutAction(action, foregroundHwnd)));
        _hotKeyManager.RegistrationStateChanged += OnHotKeyRegistrationStateChanged;
        _shortcutsStore.CanRegisterGlobalShortcut = ProbeGlobalShortcutAvailability;
        _shortcutsStore.ShortcutsChanged += OnShortcutsChanged;
        _shortcutsStore.EditingModeChanged += OnShortcutEditingModeChanged;

        _pastePanelController = new PastePanelWindowController(
            dispatcherQueue: _dispatcherQueue,
            dispatcher: _dispatcher,
            menuOwnerHwnd: ownerHwnd,
            getActiveHost: () => _lifecycle.ActiveHost,
            localeStore: _localeStore,
            shortcutsStore: _shortcutsStore,
            storageStore: _storageStore,
            notificationStore: _notificationStore,
            keystrokeDispatcher: new WindowsPasteKeystrokeDispatcher(),
            initialPalette: ResolveCurrentPalette(),
            initialFontUri: _settingsStore.Snapshot.Font,
            onBeforeSendKeystroke: () => _hotKeyManager.SuppressTemporarily(),
            onShowMainWindow: () =>
            {
                if (_searchWindow.IsPanelVisible)
                {
                    _searchWindow.HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(route: null, trigger: MainWindowTrigger.User);
            },
            onOpenSettings: () =>
            {
                if (_searchWindow.IsPanelVisible)
                {
                    _searchWindow.HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(MainWindowRoute.Settings);
            },
            onOpenShortcutKeys: () =>
            {
                if (_searchWindow.IsPanelVisible)
                {
                    _searchWindow.HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(MainWindowRoute.ShortcutKeys);
            },
            onHideButtonRequested: () => _settingsStore.Update(new SettingsPatch(ShowPastePanelButton: false)),
            onQuitApplication: QuitApplication);
    }

    public bool IsQuitting => _isQuitting;
    public bool IsHostRunning => _lifecycle.ActiveHost is not null;
    public bool IsFirstLaunchCompleted => _firstLaunchCompleted;
    public nint ManagementWindowHwnd => _managementWindow?.Hwnd ?? 0;

    private ThemeMode EffectiveThemeMode =>
        _settingsStore.IsAttached
            ? _settingsStore.Snapshot.ThemeMode
            : _historyStore.ThemeMode;

    private ThemePalette ResolveCurrentPalette()
    {
        var isSystemDark = _systemThemeMonitor.QueryIsSystemDark();
        return ThemePaletteHelper.Resolve(EffectiveThemeMode, isSystemDark);
    }

    public void InitializeHost()
    {
        _lifecycle.Start(OnLifecycleStateChanged);
    }

    public void ShutdownHostSynchronously()
    {
        TeardownShellResourcesForShutdown();
        _lifecycle.ShutdownSynchronously();
    }

    private void TeardownShellResourcesForShutdown()
    {
        if (Interlocked.Exchange(ref _shellTeardownCompleted, 1) != 0)
        {
            return;
        }

        ShellLogger.Info("AppShellCoordinator", "Shutting down Windows shell coordinator and host");

        // AppDomain.ProcessExit runs on a non-UI thread; only touch WinUI controls/timers when
        // executing on the UI dispatcher thread to avoid RPC_E_WRONG_THREAD (0x8001010E).
        var onUiThread = false;
        try
        {
            onUiThread = _dispatcherQueue?.HasThreadAccess ?? false;
        }
        catch
        {
            onUiThread = false;
        }

        if (onUiThread)
        {
            _searchWindow.DetachUiForShutdown();
            _trayController.ShutdownOnUiThread();
            _pastePanelController.Shutdown();
            _managementWindow?.CloseForShutdown();
            _managementWindow = null;
        }

        _searchWindow.UnsubscribeStoresForShutdown();
        _historyStore.SettingsChanged -= OnShellSettingsChanged;
        _settingsStore.SettingsChanged -= OnShellSharedSettingsChanged;
        _localeStore.LocaleChanged -= OnShellLocaleChanged;
        _systemThemeMonitor.SystemThemeChanged -= OnShellSystemThemeChanged;
        _devicesStore.RequestShowMainWindow -= OnDevicesRequestShowMainWindow;
        _shortcutsStore.ShortcutsChanged -= OnShortcutsChanged;
        _shortcutsStore.EditingModeChanged -= OnShortcutEditingModeChanged;
        _shortcutsStore.CanRegisterGlobalShortcut = null;
        _hotKeyManager.RegistrationStateChanged -= OnHotKeyRegistrationStateChanged;
        _storageStore.OnRequestRelaunchAfterMigration = null;
        _storageStore.OnRecoverAfterMigrationFailure = null;

        _updateStore.Dispose();
        _bubbleStore.Dispose();
        _systemThemeMonitor.Dispose();
        _networkMonitor.Dispose();
        _hotKeyManager.Dispose();
        _shortcutsStore.Dispose();
        _storageStore.Dispose();
        _networkProfileStore.Dispose();
        _devicesStore.Dispose();
        _notificationStore.Dispose();
        _pluginsStore.Dispose();
        _accountStore.Dispose();
        _settingsStore.Dispose();
        _localeStore.Dispose();
        _historyStore.Dispose();
    }

    public bool HandleShellWindowMessage(uint msg, nuint wParam, nint lParam)
    {
        if (_trayController is not null && _trayController.TryHandleWindowMessage(msg, lParam))
        {
            return true;
        }

        if (msg == Win32Interop.WmPowerBroadcast)
        {
            _networkMonitor.HandlePowerBroadcast(wParam);
            return false;
        }

        if (msg == Win32Interop.WmDisplayChange)
        {
            _dispatcher.TryEnqueue(() =>
            {
                _pastePanelController?.HandleDisplayChange();
                _searchWindow.RepositionIfVisible(useWindowMonitor: true);
                _trayController?.HandleDisplayOrWorkAreaChanged();
            });
            return false;
        }

        if (msg == Win32Interop.WmSettingChange)
        {
            if (wParam == Win32Interop.SpiSetWorkArea)
            {
                _dispatcher.TryEnqueue(() =>
                {
                    _searchWindow.RepositionIfVisible(useWindowMonitor: true);
                    _trayController?.HandleDisplayOrWorkAreaChanged();
                });
            }
            // Per Win32 WM_SETTINGCHANGE documentation, lParam is only a string pointer when
            // wParam == 0 (policy/area broadcast); guard against small integer/ATOM values
            // (<= 0xFFFF) before marshalling as UTF-16.
            string? area = null;
            if (wParam == 0 && unchecked((nuint)lParam) > 0xFFFF)
            {
                area = Marshal.PtrToStringUni(lParam);
            }
            if ((wParam == 0 && area is null)
                || string.Equals(area, "ImmersiveColorSet", StringComparison.OrdinalIgnoreCase))
            {
                _dispatcher.TryEnqueue(_systemThemeMonitor.Refresh);
            }
            return false;
        }

        if (msg == Win32Interop.WmHotkey && _hotKeyManager is not null && _hotKeyManager.HandleHotKeyMessage((int)wParam))
        {
            return true;
        }

        return false;
    }

    public nint ResolveTargetHwndForPanelOpen(nint currentForeground) =>
        _focusTracker.ResolveTargetForPanelOpen(
            Win32Interop.InspectForegroundWindow(currentForeground),
            Win32Interop.InspectForegroundWindow);

    public void OnBeforeShowSearchPanel()
    {
        _trayController.DismissFirstLaunchTrayGuide();
        _trayController.ResetTrayToggleSuppression();
        _pasteController.CancelPendingSequence();
    }

    public void EnsureHistoryAttachedForPanelOpen()
    {
        if (_lifecycle.ActiveHost is ICrossPasteHost host)
        {
            if (!_historyStore.IsAttached)
            {
                _historyStore.Attach(host);
            }
            _historyStore.ResetForWindowOpen();
        }
    }

    public void EnsureHistoryAttachedForHeightPreview()
    {
        if (_lifecycle.ActiveHost is ICrossPasteHost host && !_historyStore.IsAttached)
        {
            _historyStore.Attach(host);
        }
    }

    public void RecordTaskbarDeactivateHide()
    {
        _trayController.RecordTaskbarDeactivateHide();
    }

    public void ReclaimSearchPanelMemory()
    {
        MemoryPressureReleaser.TryReclaimOnHide(_lifecycle.ActiveHost, MemoryReclaimScope.SearchPanel);
    }

    public SequentialPasteStartStatus PerformSequentialPaste(
        IReadOnlyList<long> pasteIds,
        PasteWriteMode mode,
        Action onBeforeFocusRestore,
        Func<bool> restoreFocus,
        Func<bool> isTargetForeground,
        Action<PasteDispatchResult> onComplete)
    {
        var host = _lifecycle.ActiveHost;
        if (host is null)
        {
            return SequentialPasteStartStatus.HostNotRunning;
        }

        var started = _pasteController.PerformSequentialPaste(
            pasteIds,
            mode,
            host,
            onBeforeFocusRestore: onBeforeFocusRestore,
            restoreFocus: restoreFocus,
            isTargetForeground: isTargetForeground,
            onComplete: onComplete,
            pasteSpec: _shortcutsStore.PasteKeySpec,
            onBeforeSendKeystroke: () => _hotKeyManager.SuppressTemporarily(),
            updateCreateTime: true,
            areShortcutModifiersDown: Win32Interop.AreAnyShortcutModifiersDown);

        return started
            ? SequentialPasteStartStatus.Started
            : SequentialPasteStartStatus.AlreadyInProgress;
    }

    public async Task<PasteDetailViewModel?> GetPasteDetailWithHostFallbackAsync(long pasteId)
    {
        var detail = await _historyStore.GetPasteDetailAsync(pasteId);
        if (detail is null && _lifecycle.ActiveHost is ICrossPasteHost activeHost)
        {
            try
            {
                detail = await Task.Run(() => activeHost.GetPasteDetail(pasteId));
            }
            catch
            {
                detail = null;
            }
        }
        return detail;
    }

    public Task<PasteWriteOutcome?> RecordExtractedTextAsync(string text) =>
        _historyStore.RecordExtractedTextAsync(text, hostOverride: _lifecycle.ActiveHost);

    public void TriggerPortableUpdateFlow()
    {
        var settings = _settingsStore.Snapshot;
        var shouldOpenChangeLog = _updateStore.ShouldOpenChangeLogForPrimaryUpdateAction(settings);
        _updateStore.TriggerPrimaryUpdateAction(
            settings,
            _localeStore,
            _notificationStore);
        if (_searchWindow.IsPanelVisible)
        {
            _searchWindow.HidePanel(restorePreviousFocus: false);
        }
        if (shouldOpenChangeLog)
        {
            OpenManagementWindow(MainWindowRoute.ChangeLog, MainWindowTrigger.User);
        }
    }

    public void OpenTutorialAndDismiss()
    {
        Win32Interop.OpenShellTarget(CrossPasteWebUrlBuilder.TutorialUrl(_localeStore.Snapshot.Locale));
        _settingsStore.Update(new SettingsPatch(ShowTutorial: false));
    }

    public void OpenManagementWindow(
        MainWindowRoute? route = MainWindowRoute.Devices,
        MainWindowTrigger trigger = MainWindowTrigger.User)
    {
        _managementWindow ??= new CrossPasteMainWindow(
            localeStore: _localeStore,
            settingsStore: _settingsStore,
            devicesStore: _devicesStore,
            networkProfileStore: _networkProfileStore,
            shortcutsStore: _shortcutsStore,
            storageStore: _storageStore,
            notificationStore: _notificationStore,
            updateStore: _updateStore,
            pluginsStore: _pluginsStore,
            accountStore: _accountStore,
            systemThemeMonitor: _systemThemeMonitor,
            onPreviewSearchWindowHeight: _searchWindow.PreviewSearchWindowHeight,
            onEndSearchWindowHeightPreview: _searchWindow.EndSearchWindowHeightPreview,
            onQuitApplication: QuitApplication,
            onOpenTutorial: OpenTutorialAndDismiss,
            onDropPastePayload: HandleMainWindowDroppedPayload,
            onReclaimMemory: () => MemoryPressureReleaser.TryReclaimOnHide(
                _lifecycle.ActiveHost,
                MemoryReclaimScope.SecondaryWindow),
            firstLaunchCompleted: _firstLaunchCompleted,
            initialRoute: route ?? MainWindowRoute.Devices);

        _managementWindow.ShowRoute(route, trigger: trigger);
    }

    /// <summary>
    /// Executes any of the 10 user-configurable global shortcut actions, mirroring Kotlin
    /// <c>DesktopShortKeysAction.kt</c> and macOS <c>AppDelegate.handleGlobalShortcutAction</c>.
    /// </summary>
    public void HandleGlobalShortcutAction(ShortcutAction action, nint triggerForegroundHwnd)
    {
        if (_isQuitting)
        {
            return;
        }

        switch (action)
        {
            case ShortcutAction.Paste:
                break;

            case ShortcutAction.ShowMain:
                if (_searchWindow.IsPanelVisible)
                {
                    _searchWindow.HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(route: null, trigger: MainWindowTrigger.User);
                break;

            case ShortcutAction.ShowSearch:
                _searchWindow.TogglePanel();
                break;

            case ShortcutAction.ShowPastePanel:
                if (!_pastePanelController.RevealButtonIfSuppressed())
                {
                    _settingsStore.Update(new SettingsPatch(
                        ShowPastePanelButton: !_settingsStore.Snapshot.ShowPastePanelButton));
                }
                break;

            case ShortcutAction.HideWindow:
                if (_searchWindow.TryDismissModalOverlayForHideShortcut())
                {
                    return;
                }

                if (_managementWindow is { IsWindowVisible: true, HasActiveModal: false })
                {
                    _managementWindow.HideWindow();
                }

                if (_searchWindow.IsPanelVisible)
                {
                    _searchWindow.HidePanel(restorePreviousFocus: true);
                }

                _pastePanelController.HidePanel();
                break;

            case ShortcutAction.TogglePasteboardMonitoring:
                {
                    var nextEnabled = !_settingsStore.Snapshot.EnablePasteboardListening;
                    if (_settingsStore.Update(new SettingsPatch(EnablePasteboardListening: nextEnabled))
                        && _settingsStore.Snapshot.EnableSoundEffect)
                    {
                        Win32Interop.PlayToggleSound(nextEnabled);
                    }
                }
                break;

            case ShortcutAction.ToggleEncrypt:
                _settingsStore.Update(new SettingsPatch(
                    EnableEncryptSync: !_settingsStore.Snapshot.EnableEncryptSync));
                break;

            case ShortcutAction.PastePlainText:
                PerformGlobalShortcutPaste(ShortcutPasteKind.PlainText, triggerForegroundHwnd);
                break;

            case ShortcutAction.PastePrimaryType:
                PerformGlobalShortcutPaste(ShortcutPasteKind.PrimaryType, triggerForegroundHwnd);
                break;

            case ShortcutAction.PasteLocalLast:
                PerformGlobalShortcutPaste(ShortcutPasteKind.LocalLast, triggerForegroundHwnd);
                break;

            case ShortcutAction.PasteRemoteLast:
                PerformGlobalShortcutPaste(ShortcutPasteKind.RemoteLast, triggerForegroundHwnd);
                break;
        }
    }

    public void ShowGlobalShortcutFeedback(string message, bool isError)
    {
        var foreground = Win32Interop.GetForegroundWindow();
        var isManagementForeground = _managementWindow is { IsWindowVisible: true } mgmt
            && foreground == mgmt.Hwnd;

        // Search Window and Quick Paste Panel are always-on-top; Management Window is only guaranteed unobscured when foreground.
        if (_searchWindow.IsPanelVisible || _pastePanelController.IsPanelVisible || isManagementForeground)
        {
            _notificationStore.PushLocal(
                title: message,
                messageType: isError ? NotificationMessageType.Error : NotificationMessageType.Info);
        }
        else if (_trayController.IsTrayIconAdded)
        {
            _ = _trayController.ShowBalloonNotification(
                "CrossPaste",
                message,
                isError: isError);
        }
        else
        {
            _notificationStore.PushLocal(
                title: message,
                messageType: isError ? NotificationMessageType.Error : NotificationMessageType.Info);
        }
    }

    private void OnShellSettingsChanged()
    {
        ApplyAuxShellAppearance();
        SyncPastePanelSettings();
    }

    private void OnShellSharedSettingsChanged(SettingsSnapshot _)
    {
        ApplyAuxShellAppearance();
        SyncPastePanelSettings();
    }

    private void OnShellLocaleChanged(LocaleSnapshot _)
    {
        ApplyAuxShellAppearance();
        _historyStore.RefreshRelativeTimes();
        _notificationStore.RefreshSavedNotificationsLocalizationAndTimes();
    }

    private void OnShellSystemThemeChanged(bool _)
    {
        if (!_isQuitting && EffectiveThemeMode == ThemeMode.System)
        {
            ApplyAuxShellAppearance();
        }
    }

    private void ApplyAuxShellAppearance()
    {
        if (_isQuitting)
        {
            return;
        }

        var palette = ResolveCurrentPalette();
        var fontUri = _settingsStore.Snapshot.Font;
        _pastePanelController?.ApplyAppearance(palette, fontUri);
        _trayController?.ApplyAppearance(palette, fontUri);
    }

    private void ApplyAllShellVisuals()
    {
        _searchWindow.RefreshThemeAndLocaleVisuals();
        ApplyAuxShellAppearance();
    }

    private void SyncPastePanelSettings()
    {
        if (_isQuitting || !_settingsStore.IsAttached || _pastePanelController is null)
        {
            return;
        }

        var snap = _settingsStore.Snapshot;
        _pastePanelController.ApplySettings(
            showButton: snap.ShowPastePanelButton,
            buttonSize: snap.PastePanelButtonSize,
            palette: ResolveCurrentPalette(),
            fontUri: snap.Font);
    }

    private void InstallPlatformHooks()
    {
        if (_platformHooksInstalled)
        {
            return;
        }
        _platformHooksInstalled = true;

        _ = Win32Interop.InstallForegroundFocusHook(OnSystemForegroundWindowChanged);
        _focusTracker.RecordForeground(
            Win32Interop.InspectForegroundWindow(Win32Interop.GetForegroundWindow()));
        _hotKeyManager.Apply(_shortcutsStore.Snapshot);
        _trayController.InstallTrayIcon();
    }

    private void CleanupPlatformHooks()
    {
        _searchWindow.StopPanelSlideInAnimationForShutdown();
        Win32Interop.RemoveForegroundFocusHook();
        _focusTracker.Reset();
        _hotKeyManager.UnregisterAll();
        _trayController.RemoveTrayIcon();
        _platformHooksInstalled = false;
        _searchWindow.RemoveWindowMessageHook();
    }

    private void OnSystemForegroundWindowChanged(nint hwnd)
    {
        if (_isQuitting || hwnd == 0)
        {
            return;
        }

        _focusTracker.RecordForeground(Win32Interop.InspectForegroundWindow(hwnd));
    }

    private void OnLifecycleStateChanged(HostLifecycleState state)
    {
        switch (state)
        {
            case HostLifecycleState.Starting:
                _searchWindow.RefreshEmptyStateVisuals();
                break;

            case HostLifecycleState.Running running:
                var isFirstLaunch = _lifecycle.ActiveHost?.IsFirstLaunch() ?? false;
                ShellLogger.Info(
                    "AppShellCoordinator",
                    $"Host running (appInstanceId={running.AppInstanceId}, firstLaunch={isFirstLaunch}, startMinimized={_launchOptions.StartMinimized}, syncStatus={running.SyncStatus})");
                AttachStoresToActiveHost(running.SyncStatus);
                InstallPlatformHooks();
                ApplyAllShellVisuals();
                _perfRunner?.OnHostReady(isFirstLaunch, _searchWindow, _historyStore);
                if (!_launchOptions.StartMinimized)
                {
                    FirstLaunchHandler.HandleFirstLaunch(
                        firstLaunch: isFirstLaunch,
                        firstLaunchCompleted: _firstLaunchCompleted,
                        showMainWindow: () => OpenManagementWindow(
                            route: MainWindowRoute.Devices,
                            trigger: MainWindowTrigger.System),
                        markFirstLaunchCompleted: MarkFirstLaunchCompleted);
                    if (isFirstLaunch)
                    {
                        _trayController.ScheduleFirstLaunchTrayGuide(_launchOptions.StartMinimized);
                    }
                }
                break;

            case HostLifecycleState.AlreadyRunning already:
                var pidText = string.IsNullOrEmpty(already.RunningPid)
                    ? "Another CrossPaste instance is already running."
                    : $"Another CrossPaste instance is already running (PID {already.RunningPid}).";
                ShellLogger.Info("AppShellCoordinator", $"Exiting duplicate instance: {pidText}");
                if (!_launchOptions.StartMinimized)
                {
                    Win32Interop.ShowWindow(_searchWindow.Hwnd, Win32Interop.SwHide);
                    Win32Interop.ShowInfoMessageBox(0, "CrossPaste", pidText);
                }
                QuitApplication();
                break;

            case HostLifecycleState.Failed failed:
                ShellLogger.Error("AppShellCoordinator", $"Startup failed: {failed.Message}");
                var crashPath = ShellLogger.RecordCrashLog($"Windows startup failed: {failed.Message}");
                var dialogText = string.IsNullOrEmpty(crashPath)
                    ? failed.Message
                    : $"{failed.Message}\n\nDetails were written to:\n{crashPath}";
                Win32Interop.ShowWindow(_searchWindow.Hwnd, Win32Interop.SwHide);
                Win32Interop.ShowErrorMessageBox(0, "CrossPaste", dialogText);
                QuitApplication();
                break;

            case HostLifecycleState.Stopped:
                break;
        }
    }

    private void AttachStoresToActiveHost(SyncStatus syncStatus)
    {
        ApplySyncStatus(syncStatus);
        if (_lifecycle.ActiveHost is ICrossPasteHost host)
        {
            _localeStore.Attach(host);
            _settingsStore.Attach(host);
            _settingsStore.SeedChangelogVersionIfNeeded();
            _devicesStore.Attach(host);
            _networkProfileStore.Attach(host);
            _shortcutsStore.Attach(host);
            _notificationStore.Attach(host);
            _storageStore.Attach(host);
            _pluginsStore.Attach(host);
            _accountStore.Attach(host);
            _bubbleStore.Attach(host);
            _networkMonitor.Start(
                onNetworkChanged: () =>
                {
                    try
                    {
                        host.NotifyNetworkChanged();
                    }
                    catch (Exception ex)
                    {
                        ShellLogger.Debug("AppShellCoordinator", $"NotifyNetworkChanged skipped: {ex.Message}");
                    }
                },
                onSystemWake: () =>
                {
                    try
                    {
                        host.NotifySystemWake();
                    }
                    catch (Exception ex)
                    {
                        ShellLogger.Debug("AppShellCoordinator", $"NotifySystemWake skipped: {ex.Message}");
                    }
                });
            SyncPastePanelSettings();
            _updateStore.StartPeriodicChecks(
                settingsProvider: () => _settingsStore.Snapshot,
                localeStore: _localeStore,
                notificationStore: _notificationStore,
                isReadyProvider: () => _settingsStore.IsAttached);
            if (_searchWindow.IsPanelVisible)
            {
                _historyStore.Attach(host);
                _searchWindow.RepositionIfVisible(useWindowMonitor: false);
            }
        }
    }

    private void RecoverFromMigrationFailure(string errorMessage)
    {
        ShellLogger.Warn("AppShellCoordinator", $"Recovering host after storage migration failure: {errorMessage}");
        _trayController.DismissFirstLaunchTrayGuide();
        _searchWindow.HideBubbleForRecovery();
        _pastePanelController.HidePanel();
        if (_searchWindow.IsPanelVisible)
        {
            _searchWindow.HidePanel(restorePreviousFocus: false);
        }

        _networkMonitor.Stop();
        _notificationStore.Detach();
        _storageStore.Detach();
        _pluginsStore.Detach();
        _accountStore.Detach();
        _networkProfileStore.Detach();
        _devicesStore.Detach();
        _shortcutsStore.Detach();
        _settingsStore.Detach();
        _localeStore.Detach();
        _bubbleStore.Detach();
        _historyStore.Detach();

        _lifecycle.Restart(state =>
        {
            if (state is HostLifecycleState.Running running)
            {
                AttachStoresToActiveHost(running.SyncStatus);
                ApplyAllShellVisuals();
                _storageStore.RefreshStatistics();
                _notificationStore.PushLocal(
                    title: errorMessage,
                    messageType: NotificationMessageType.Error,
                    durationMs: null);
            }
            else
            {
                OnLifecycleStateChanged(state);
            }
        });
    }

    private void RelaunchApplicationAfterMigration()
    {
        _ = BeginQuitAsync(relaunchAfterShutdown: true);
    }

    private void ApplySyncStatus(SyncStatus status)
    {
        string? syncUnavailableReason;
        string trayTooltip;
        switch (status)
        {
            case SyncStatus.Running running:
                syncUnavailableReason = null;
                trayTooltip = $"CrossPaste (sync port {running.Port})";
                break;

            case SyncStatus.Unavailable unavailable:
                syncUnavailableReason = unavailable.Reason;
                trayTooltip = "CrossPaste (sync unavailable)";
                break;

            default:
                syncUnavailableReason = null;
                trayTooltip = "CrossPaste";
                break;
        }

        _searchWindow.SetSyncUnavailableReason(syncUnavailableReason);
        _trayController.UpdateTooltip(trayTooltip);
    }

    private bool ProbeGlobalShortcutAvailability(ShortcutAction action, IReadOnlyList<ShortcutKeyViewModel> keys)
    {
        var probe = new ShortcutBindingViewModel(
            Action: action,
            Keys: keys as ShortcutKeyViewModel[] ?? keys.ToArray(),
            HasReservedPasteConflict: false);
        var spec = WindowsShortcutKeyMapper.Win32HotKeySpec(probe);
        return spec is null || _hotKeyManager.ProbeAvailability(spec.Value);
    }

    private void OnHotKeyRegistrationStateChanged(IReadOnlySet<ShortcutAction> failedActions)
    {
        _shortcutsStore.SetRegistrationFailedActions(failedActions);
    }

    private void OnShortcutsChanged(ShortcutsSnapshot next)
    {
        if (_platformHooksInstalled)
        {
            _hotKeyManager.Apply(next);
        }
    }

    private void OnShortcutEditingModeChanged(bool isEditing)
    {
        _hotKeyManager.SetSuspended(isEditing);
    }

    private void PerformGlobalShortcutPaste(ShortcutPasteKind kind, nint triggerForegroundHwnd)
    {
        var host = _lifecycle.ActiveHost;
        if (host is null)
        {
            return;
        }

        var managementHwnd = _managementWindow?.Hwnd ?? 0;
        var bubbleHwnd = _searchWindow.BubbleWindowHwnd;
        var validTargetHwnd = triggerForegroundHwnd != 0
            && triggerForegroundHwnd != _searchWindow.Hwnd
            && triggerForegroundHwnd != managementHwnd
            && triggerForegroundHwnd != bubbleHwnd
            && !_pastePanelController.OwnsWindowHandle(triggerForegroundHwnd)
            && Win32Interop.IsWindow(triggerForegroundHwnd)
                ? triggerForegroundHwnd
                : 0;

        var started = _pasteController.PerformGlobalShortcutPaste(
            kind: kind,
            host: host,
            pasteSpec: _shortcutsStore.PasteKeySpec,
            areShortcutModifiersDown: Win32Interop.AreAnyShortcutModifiersDown,
            onBeforeSendKeystroke: () => _hotKeyManager.SuppressTemporarily(),
            onComplete: result =>
            {
                switch (result)
                {
                    case ShortcutPasteDispatchResult.NoItemAvailable:
                    case ShortcutPasteDispatchResult.PastedAutomatically:
                        break;

                    case ShortcutPasteDispatchResult.CopiedManualPasteRequired:
                        ShowGlobalShortcutFeedback(
                            _localeStore.T(
                                "paste_manually_required",
                                ("shortcut", _shortcutsStore.PasteShortcutDisplayString)),
                            isError: false);
                        break;

                    case ShortcutPasteDispatchResult.Failed:
                        ShowGlobalShortcutFeedback(
                            _localeStore.T("copy_failed"),
                            isError: true);
                        break;
                }
            },
            isTargetForeground: () =>
                validTargetHwnd != 0
                && Win32Interop.GetForegroundWindow() == validTargetHwnd);

        if (!started)
        {
            ShowGlobalShortcutFeedback("Paste already in progress…", isError: false);
        }
    }

    private void OnDevicesRequestShowMainWindow()
    {
        if (_isQuitting)
        {
            return;
        }

        if (_searchWindow.IsPanelVisible)
        {
            _searchWindow.HidePanel(restorePreviousFocus: false);
        }

        OpenManagementWindow(route: null, trigger: MainWindowTrigger.System);
    }

    private void OnUpdateRequestShowMainWindow()
    {
        if (_isQuitting)
        {
            return;
        }

        if (_searchWindow.IsPanelVisible)
        {
            _searchWindow.HidePanel(restorePreviousFocus: false);
        }

        OpenManagementWindow(route: null, trigger: MainWindowTrigger.System);
    }

    private void OnUserCheckUpToDate(string message)
    {
        if (_isQuitting)
        {
            return;
        }

        var mainVisible = _managementWindow?.IsWindowVisible == true;
        if (!mainVisible && !_searchWindow.IsPanelVisible)
        {
            Win32Interop.ShowInfoMessageBox(0, "CrossPaste", message);
        }
    }

    private void OnUserCheckError(string message)
    {
        if (_isQuitting)
        {
            return;
        }

        var mainVisible = _managementWindow?.IsWindowVisible == true;
        if (!mainVisible && !_searchWindow.IsPanelVisible)
        {
            Win32Interop.ShowErrorMessageBox(0, "CrossPaste", message);
        }
    }

    private void MarkFirstLaunchCompleted()
    {
        _firstLaunchCompleted = true;
        _managementWindow?.SetFirstLaunchCompleted(true);
        _searchWindow.RefreshTutorialButtonVisibility();
    }

    private void HandleMainWindowDroppedPayload(DroppedPastePayload payload)
    {
        var host = _lifecycle.ActiveHost;
        if (host is null || !MainWindowDropHelper.HasAnyContent(payload))
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                _ = host.ConsumeDroppedContent(payload);
            }
            catch (Exception ex)
            {
                // Ignore drop ingestion errors while host is transitioning or shutting down.
                ShellLogger.Warn("AppShellCoordinator", $"Dropped content ingestion failed: {ex.Message}");
            }
        });
    }

    private Task<bool> TryBeginExitForUpdateAsync()
    {
        var tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!_dispatcher.TryEnqueue(() =>
        {
            if (_isQuitting
                || _isExitingForUpdate
                || _storageStore.IsMigrating
                || !_updateStore.CanApplyUpdateWithSettings(_settingsStore.Snapshot))
            {
                tcs.TrySetResult(false);
                return;
            }

            _isExitingForUpdate = true;
            tcs.TrySetResult(true);
        }))
        {
            tcs.TrySetResult(false);
        }
        return tcs.Task;
    }

    private Task RequestExitForUpdateAsync()
    {
        var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!_dispatcher.TryEnqueue(() => _ = CompleteExitForUpdateAsync(tcs)))
        {
            tcs.TrySetResult();
        }
        return tcs.Task;
    }

    private async Task CompleteExitForUpdateAsync(TaskCompletionSource tcs)
    {
        try
        {
            await BeginQuitAsync(relaunchAfterShutdown: false).ConfigureAwait(false);
        }
        finally
        {
            tcs.TrySetResult();
        }
    }

    private void QuitApplication()
    {
        _ = BeginQuitAsync(relaunchAfterShutdown: false);
    }

    private Task BeginQuitAsync(bool relaunchAfterShutdown)
    {
        if (_isQuitting)
        {
            return _quitTask ?? Task.CompletedTask;
        }
        if (!relaunchAfterShutdown && !_isExitingForUpdate && _storageStore.IsMigrating)
        {
            return Task.CompletedTask;
        }

        _isQuitting = true;

        // Hide the search window and detach UI/hooks/stores immediately on the UI thread, then
        // drain Rust ServiceHost::shutdown off the UI thread so the WinUI message pump stays
        // responsive throughout the graceful shutdown window (preventing Ghost Window / MoAppHang).
        _pasteController.CancelPendingSequence();
        _searchWindow.CancelActiveTagDragForShutdown();
        CleanupPlatformHooks();
        Win32Interop.ShowWindow(_searchWindow.Hwnd, Win32Interop.SwHide);
        TeardownShellResourcesForShutdown();

        var quitTask = CompleteQuitAfterHostShutdownAsync(relaunchAfterShutdown);
        _quitTask = quitTask;
        return quitTask;
    }

    private static readonly TimeSpan PendingSettingsDrainTimeout = TimeSpan.FromSeconds(3);

    private async Task CompleteQuitAfterHostShutdownAsync(bool relaunchAfterShutdown)
    {
        // Drain any in-flight async settings updates (e.g. MSIX StartupTask or MCP toggle) with
        // a bounded budget before shutting down the Rust host so recent changes are persisted.
        await _settingsStore.DrainPendingUpdatesAsync(PendingSettingsDrainTimeout).ConfigureAwait(false);
        await _lifecycle.ShutdownAsync().ConfigureAwait(false);

        if (relaunchAfterShutdown)
        {
            _ = Win32Interop.RelaunchCurrentProcess();
        }

        var closedTcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!_dispatcher.TryEnqueue(() =>
        {
            try
            {
                _searchWindow.Close();
            }
            catch (Exception ex)
            {
                ShellLogger.Warn("AppShellCoordinator", $"Closing search window on shutdown failed: {ex.Message}");
            }
            finally
            {
                closedTcs.TrySetResult();
            }
        }))
        {
            closedTcs.TrySetResult();
        }

        await closedTcs.Task.ConfigureAwait(false);
    }
}
