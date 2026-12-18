using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace CrossPaste.Windows;

public sealed partial class MainWindow
{
    private const uint TrayIconId = 1;
    private const uint MenuCmdDevices = 1001;
    private const uint MenuCmdSettings = 1002;
    private const uint MenuCmdExtension = 1003;
    private const uint MenuCmdShortcuts = 1004;
    private const uint MenuCmdAbout = 1005;
    private const uint MenuCmdCheckUpdates = 1006;
    private const uint MenuCmdFaq = 1007;
    private const uint MenuCmdQuit = 1008;
    private const uint MenuCmdPortableUpdate = 1009;

    private readonly uint _taskbarCreatedMsg;
    private CrossPasteMainWindow? _managementWindow;

    private bool _firstLaunchCompleted;

    private readonly FirstLaunchTrayGuideState _trayGuideState = new();
    private TrayGuideBubbleWindow? _trayGuideWindow;
    private CancellationTokenSource? _trayGuideScheduleCts;

    private bool _platformHooksInstalled;
    private bool _trayIconAdded;
    private bool _isQuitting;
    private int _hostShutdownCompleted;

    private string _trayTooltip = "CrossPaste";

    private bool _isExitingForUpdate;

    public void InitializeHost()
    {
        _lifecycle.Start(OnLifecycleStateChanged);
    }

    public void ShutdownHostSynchronously()
    {
        if (Interlocked.Exchange(ref _hostShutdownCompleted, 1) != 0)
        {
            return;
        }

        // AppDomain.ProcessExit runs on a non-UI thread; only touch WinUI controls/timers when
        // executing on the UI dispatcher thread to avoid RPC_E_WRONG_THREAD (0x8001010E).
        var onUiThread = false;
        try
        {
            onUiThread = DispatcherQueue?.HasThreadAccess ?? false;
        }
        catch
        {
            onUiThread = false;
        }

        if (onUiThread)
        {
            Activated -= MainWindow_Activated;
            if (_bubbleWindow is not null)
            {
                _bubbleWindow.ClosedBubble -= OnBubbleClosed;
                _bubbleWindow.FocusLostToExternalApp -= OnBubbleFocusLostToExternalApp;
                _bubbleWindow.CloseForShutdown();
                _bubbleWindow = null;
            }

            CancelFirstLaunchTrayGuideSchedule();
            _trayGuideWindow?.CloseForShutdown();
            _trayGuideWindow = null;

            _pastePanelController.Shutdown();
            _managementWindow?.CloseForShutdown();
            _managementWindow = null;

            _searchToastOverlay.Detach();
            CardStripScrollbar.Detach();
        }

        _bubbleStore.EditOutcomeReported -= OnBubbleEditOutcome;
        _bubbleStore.Dispose();
        _historyStore.StateChanged -= OnHistoryStateChanged;
        _historyStore.RelativeTimesChanged -= OnRelativeTimesChanged;
        _historyStore.SettingsChanged -= OnSettingsChanged;
        _historyStore.SyncProgressChanged -= OnSyncProgressChanged;
        _settingsStore.SettingsChanged -= OnSharedSettingsChanged;
        _localeStore.LocaleChanged -= OnLocaleChanged;
        _systemThemeMonitor.SystemThemeChanged -= OnSystemThemeChanged;
        _updateStore.StateChanged -= OnUpdateStateChanged;
        _systemThemeMonitor.Dispose();
        _networkMonitor.Dispose();
        _devicesStore.RequestShowMainWindow -= OnDevicesRequestShowMainWindow;
        _shortcutsStore.ShortcutsChanged -= OnShortcutsChanged;
        _shortcutsStore.EditingModeChanged -= OnShortcutEditingModeChanged;
        _shortcutsStore.CanRegisterGlobalShortcut = null;
        _hotKeyManager.RegistrationStateChanged -= OnHotKeyRegistrationStateChanged;
        _storageStore.OnRequestRelaunchAfterMigration = null;
        _storageStore.OnRecoverAfterMigrationFailure = null;
        _hotKeyManager.Dispose();
        _shortcutsStore.Dispose();
        _storageStore.Dispose();
        _networkProfileStore.Dispose();
        _devicesStore.Dispose();
        _notificationStore.Dispose();
        _pluginsStore.Dispose();
        _settingsStore.Dispose();
        _localeStore.Dispose();
        _historyStore.Dispose();
        _lifecycle.ShutdownSynchronously();
    }

    private void UpdatePortableUpdateButtonVisibility()
    {
        PortableUpdateButton.Visibility = _updateStore.HasPortableZipUpdateAvailable
            ? Visibility.Visible
            : Visibility.Collapsed;
    }

    private void OnUpdateStateChanged()
    {
        if (!_isQuitting)
        {
            UpdatePortableUpdateButtonVisibility();
        }
    }

    private void PortableUpdateButton_Click(object sender, RoutedEventArgs e)
    {
        TriggerPortableUpdateFlow();
    }

    private void TriggerPortableUpdateFlow()
    {
        var settings = _settingsStore.Snapshot;
        var shouldOpenChangeLog = _updateStore.ShouldOpenChangeLogForPrimaryUpdateAction(settings);
        _updateStore.TriggerPrimaryUpdateAction(
            settings,
            _localeStore,
            _notificationStore);
        if (_isPanelVisible)
        {
            HidePanel(restorePreviousFocus: false);
        }
        if (shouldOpenChangeLog)
        {
            OpenManagementWindow(MainWindowRoute.ChangeLog, MainWindowTrigger.User);
        }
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
        _trayIconAdded = Win32Interop.AddTrayIcon(_hwnd, TrayIconId, _trayTooltip);
    }

    private void CleanupPlatformHooks()
    {
        StopPanelSlideInAnimation();
        Win32Interop.RemoveForegroundFocusHook();
        _focusTracker.Reset();
        _hotKeyManager.UnregisterAll();
        if (_trayIconAdded)
        {
            Win32Interop.RemoveTrayIcon(_hwnd, TrayIconId);
            _trayIconAdded = false;
        }
        _platformHooksInstalled = false;
        Win32Interop.RemoveWindowMessageHook(_hwnd);
    }

    private void OnSystemForegroundWindowChanged(nint hwnd)
    {
        if (_isQuitting || hwnd == 0)
        {
            return;
        }

        _focusTracker.RecordForeground(Win32Interop.InspectForegroundWindow(hwnd));
    }

    private bool HandleWindowMessage(uint msg, nuint wParam, nint lParam)
    {
        if (_taskbarCreatedMsg != 0 && msg == _taskbarCreatedMsg)
        {
            if (_platformHooksInstalled)
            {
                _dispatcher.TryEnqueue(RestoreTrayIconAfterTaskbarCreated);
            }
            return false;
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
                _pastePanelController.HandleDisplayChange();
                if (_isPanelVisible || _isShowingHeightPreview)
                {
                    PositionBottomDockedOnActiveMonitor(useWindowMonitor: true);
                }
                if (_trayGuideWindow is { IsWindowVisible: true })
                {
                    _ = RepositionActiveTrayGuideAsync();
                }
            });
            return false;
        }

        if (msg == Win32Interop.WmSettingChange)
        {
            if (wParam == Win32Interop.SpiSetWorkArea)
            {
                _dispatcher.TryEnqueue(() =>
                {
                    if (_isPanelVisible || _isShowingHeightPreview)
                    {
                        PositionBottomDockedOnActiveMonitor(useWindowMonitor: true);
                    }
                    if (_trayGuideWindow is { IsWindowVisible: true })
                    {
                        _ = RepositionActiveTrayGuideAsync();
                    }
                });
            }
            var area = lParam != 0
                ? System.Runtime.InteropServices.Marshal.PtrToStringUni(lParam)
                : null;
            if (area is null || string.Equals(area, "ImmersiveColorSet", StringComparison.OrdinalIgnoreCase))
            {
                _dispatcher.TryEnqueue(_systemThemeMonitor.Refresh);
            }
            return false;
        }

        if (msg == Win32Interop.WmActivate)
        {
            var activationState = (ushort)(wParam.ToUInt64() & 0xFFFF);
            if (activationState == Win32Interop.WaInactive)
            {
                var sessionId = Volatile.Read(ref _panelSessionId);
                var nextHwnd = lParam;
                _dispatcher.TryEnqueue(() => HandleSearchWindowDeactivated(sessionId, nextHwnd));
            }
            return false;
        }

        if (msg == Win32Interop.WmHotkey && _hotKeyManager.HandleHotKeyMessage((int)wParam))
        {
            return true;
        }

        if (msg == Win32Interop.WmTrayIcon)
        {
            var trayEvent = (uint)(lParam.ToInt64() & 0xFFFF);
            if (trayEvent == Win32Interop.WmLButtonDown)
            {
                _dispatcher.TryEnqueue(HandleTrayIconLeftButtonDown);
                return true;
            }
            if (trayEvent == Win32Interop.WmLButtonUp)
            {
                _dispatcher.TryEnqueue(HandleTrayIconLeftButtonUp);
                return true;
            }
            if (trayEvent is Win32Interop.WmRButtonUp or Win32Interop.WmContextMenu)
            {
                _dispatcher.TryEnqueue(OpenTrayContextMenu);
                return true;
            }
        }

        return false;
    }

    private void HandleTrayIconLeftButtonDown()
    {
        DismissFirstLaunchTrayGuide();
        if (_isPanelVisible)
        {
            _trayDownDismissedPanel = true;
            _lastTaskbarDeactivateHideTickMs = 0;
            HidePanel(restorePreviousFocus: true);
            return;
        }

        var recentlyDismissedByTaskbar = _lastTaskbarDeactivateHideTickMs != 0
            && (Environment.TickCount64 - _lastTaskbarDeactivateHideTickMs) <= TrayDeactivateSuppressWindowMs;
        _trayDownDismissedPanel = recentlyDismissedByTaskbar;
        if (recentlyDismissedByTaskbar)
        {
            _lastTaskbarDeactivateHideTickMs = 0;
        }
    }

    private void HandleTrayIconLeftButtonUp()
    {
        DismissFirstLaunchTrayGuide();
        if (_trayDownDismissedPanel)
        {
            _trayDownDismissedPanel = false;
            return;
        }

        if (!_isPanelVisible
            && _lastTaskbarDeactivateHideTickMs != 0
            && (Environment.TickCount64 - _lastTaskbarDeactivateHideTickMs) <= TrayDeactivateSuppressWindowMs)
        {
            _lastTaskbarDeactivateHideTickMs = 0;
            return;
        }

        _lastTaskbarDeactivateHideTickMs = 0;
        TogglePanel();
    }

    private void RestoreTrayIconAfterTaskbarCreated()
    {
        if (!_platformHooksInstalled || _isQuitting)
        {
            return;
        }
        _trayIconAdded = Win32Interop.AddTrayIcon(_hwnd, TrayIconId, _trayTooltip);
    }

    private void OpenTrayContextMenu()
    {
        DismissFirstLaunchTrayGuide();
        var entries = new List<TrayMenuEntry>(11);
        if (_updateStore.FormatPortableUpdateTrayLabel(_localeStore) is string updateLabel)
        {
            entries.Add(new TrayMenuEntry(MenuCmdPortableUpdate, updateLabel));
            entries.Add(TrayMenuEntry.Separator);
        }

        entries.Add(new(MenuCmdDevices, _localeStore.T("devices")));
        entries.Add(new(MenuCmdSettings, _localeStore.T("settings")));
        entries.Add(new(MenuCmdExtension, _localeStore.T("extension")));
        entries.Add(new(MenuCmdShortcuts, _localeStore.T("shortcut_keys")));
        entries.Add(new(MenuCmdAbout, _localeStore.T("about")));
        entries.Add(new(MenuCmdCheckUpdates, _localeStore.T("check_for_updates")));
        entries.Add(new(MenuCmdFaq, _localeStore.T("faq")));
        entries.Add(TrayMenuEntry.Separator);
        entries.Add(new(MenuCmdQuit, _localeStore.T("quit"), IsEnabled: !_storageStore.IsMigrating));

        var cmd = Win32Interop.ShowTrayContextMenu(_hwnd, entries);
        switch (cmd)
        {
            case MenuCmdPortableUpdate:
                TriggerPortableUpdateFlow();
                break;
            case MenuCmdDevices:
                OpenManagementWindow(MainWindowRoute.Devices);
                break;
            case MenuCmdSettings:
                OpenManagementWindow(MainWindowRoute.Settings);
                break;
            case MenuCmdExtension:
                OpenManagementWindow(MainWindowRoute.Extension);
                break;
            case MenuCmdShortcuts:
                OpenManagementWindow(MainWindowRoute.ShortcutKeys);
                break;
            case MenuCmdAbout:
                OpenManagementWindow(MainWindowRoute.About);
                break;
            case MenuCmdCheckUpdates:
                _updateStore.CheckForUpdates(
                    _settingsStore.Snapshot,
                    _localeStore,
                    _notificationStore,
                    userInitiated: true);
                break;
            case MenuCmdFaq:
                Win32Interop.OpenShellTarget(CrossPasteWebUrlBuilder.FaqUrl(_localeStore.Snapshot.Locale));
                break;
            case MenuCmdQuit:
                QuitApplication();
                break;
        }
    }

    private void OnLifecycleStateChanged(HostLifecycleState state)
    {
        switch (state)
        {
            case HostLifecycleState.Starting:
                UpdateEmptyStateVisuals();
                break;

            case HostLifecycleState.Running running:
                AttachStoresToActiveHost(running.SyncStatus);
                InstallPlatformHooks();
                ApplyThemeAndLocaleVisuals();
                var isFirstLaunch = _lifecycle.ActiveHost?.IsFirstLaunch() ?? false;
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
                        ScheduleFirstLaunchTrayGuide();
                    }
                    else
                    {
                        ShowPanel();
                    }
                }
                break;

            case HostLifecycleState.AlreadyRunning already:
                var pidText = string.IsNullOrEmpty(already.RunningPid)
                    ? "Another CrossPaste instance is already running."
                    : $"Another CrossPaste instance is already running (PID {already.RunningPid}).";
                if (!_launchOptions.StartMinimized)
                {
                    Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
                    Win32Interop.ShowInfoMessageBox(0, "CrossPaste", pidText);
                }
                QuitApplication();
                break;

            case HostLifecycleState.Failed failed:
                Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
                Win32Interop.ShowErrorMessageBox(0, "CrossPaste", failed.Message);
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
            _networkMonitor.Start(
                onNetworkChanged: () =>
                {
                    try
                    {
                        host.NotifyNetworkChanged();
                    }
                    catch
                    {
                        // Ignore errors while host is transitioning or shutting down.
                    }
                },
                onSystemWake: () =>
                {
                    try
                    {
                        host.NotifySystemWake();
                    }
                    catch
                    {
                        // Ignore errors while host is transitioning or shutting down.
                    }
                });
            SyncPastePanelSettings();
            _updateStore.StartPeriodicChecks(
                settingsProvider: () => _settingsStore.Snapshot,
                localeStore: _localeStore,
                notificationStore: _notificationStore,
                isReadyProvider: () => _settingsStore.IsAttached);
            if (_isPanelVisible)
            {
                _historyStore.Attach(host);
                PositionBottomDockedOnActiveMonitor();
            }
        }
    }

    private void RecoverFromMigrationFailure(string errorMessage)
    {
        DismissFirstLaunchTrayGuide();
        _bubbleWindow?.HideBubble(restoreSearchFocus: false);
        _pastePanelController.HidePanel();
        if (_isPanelVisible)
        {
            HidePanel(restorePreviousFocus: false);
        }

        _networkMonitor.Stop();
        _notificationStore.Detach();
        _storageStore.Detach();
        _pluginsStore.Detach();
        _networkProfileStore.Detach();
        _devicesStore.Detach();
        _shortcutsStore.Detach();
        _settingsStore.Detach();
        _localeStore.Detach();
        _historyStore.Detach();

        _lifecycle.Restart(state =>
        {
            if (state is HostLifecycleState.Running running)
            {
                AttachStoresToActiveHost(running.SyncStatus);
                ApplyThemeAndLocaleVisuals();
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
        if (_isQuitting)
        {
            return;
        }
        _isQuitting = true;

        _pasteController.CancelPendingSequence();
        CancelActiveTagDrag();
        CleanupPlatformHooks();
        ShutdownHostSynchronously();
        _ = Win32Interop.RelaunchCurrentProcess();
        Close();
    }

    private void ApplySyncStatus(SyncStatus status)
    {
        switch (status)
        {
            case SyncStatus.Running running:
                _syncUnavailableReason = null;
                _trayTooltip = $"CrossPaste (sync port {running.Port})";
                break;

            case SyncStatus.Unavailable unavailable:
                _syncUnavailableReason = unavailable.Reason;
                _trayTooltip = "CrossPaste (sync unavailable)";
                break;
        }
        UpdateSyncUnavailableIndicator();

        if (_trayIconAdded)
        {
            Win32Interop.UpdateTrayIconTooltip(_hwnd, TrayIconId, _trayTooltip);
        }
        else if (_platformHooksInstalled)
        {
            _trayIconAdded = Win32Interop.AddTrayIcon(_hwnd, TrayIconId, _trayTooltip);
        }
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

    /// <summary>
    /// Executes any of the 10 user-configurable global shortcut actions, mirroring Kotlin
    /// <c>DesktopShortKeysAction.kt</c> and macOS <c>AppDelegate.handleGlobalShortcutAction</c>.
    /// </summary>
    private void HandleGlobalShortcutAction(ShortcutAction action, nint triggerForegroundHwnd)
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
                if (_isPanelVisible)
                {
                    HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(route: null, trigger: MainWindowTrigger.User);
                break;

            case ShortcutAction.ShowSearch:
                TogglePanel();
                break;

            case ShortcutAction.ShowPastePanel:
                if (!_pastePanelController.RevealButtonIfSuppressed())
                {
                    _settingsStore.Update(new SettingsPatch(
                        ShowPastePanelButton: !_settingsStore.Snapshot.ShowPastePanelButton));
                }
                break;

            case ShortcutAction.HideWindow:
                if (_bubbleWindow is { IsWindowVisible: true })
                {
                    _bubbleWindow.HideBubble(restoreSearchFocus: true);
                    return;
                }

                if (_isPanelVisible && _historyStore.IsTypeMenuOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: true);
                    return;
                }

                if (_managementWindow is { IsWindowVisible: true, HasActiveModal: false })
                {
                    _managementWindow.HideWindow();
                }

                if (_isPanelVisible)
                {
                    HidePanel(restorePreviousFocus: true);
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

    private void PerformGlobalShortcutPaste(ShortcutPasteKind kind, nint triggerForegroundHwnd)
    {
        var host = _lifecycle.ActiveHost;
        if (host is null)
        {
            return;
        }

        var managementHwnd = _managementWindow?.Hwnd ?? 0;
        var bubbleHwnd = _bubbleWindow?.Hwnd ?? 0;
        var validTargetHwnd = triggerForegroundHwnd != 0
            && triggerForegroundHwnd != _hwnd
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

    private void ShowGlobalShortcutFeedback(string message, bool isError)
    {
        var foreground = Win32Interop.GetForegroundWindow();
        var isManagementForeground = _managementWindow is { IsWindowVisible: true } mgmt
            && foreground == mgmt.Hwnd;

        // Search Window and Quick Paste Panel are always-on-top; Management Window is only guaranteed unobscured when foreground.
        if (_isPanelVisible || _pastePanelController.IsPanelVisible || isManagementForeground)
        {
            _notificationStore.PushLocal(
                title: message,
                messageType: isError ? NotificationMessageType.Error : NotificationMessageType.Info);
        }
        else if (_trayIconAdded)
        {
            _ = Win32Interop.ShowTrayBalloonNotification(
                _hwnd,
                TrayIconId,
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

    private void OnDevicesRequestShowMainWindow()
    {
        if (_isQuitting)
        {
            return;
        }

        if (_isPanelVisible)
        {
            HidePanel(restorePreviousFocus: false);
        }

        OpenManagementWindow(route: null, trigger: MainWindowTrigger.System);
    }

    private void OnUpdateRequestShowMainWindow()
    {
        if (_isQuitting)
        {
            return;
        }

        if (_isPanelVisible)
        {
            HidePanel(restorePreviousFocus: false);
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
        if (!mainVisible && !_isPanelVisible)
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
        if (!mainVisible && !_isPanelVisible)
        {
            Win32Interop.ShowErrorMessageBox(0, "CrossPaste", message);
        }
    }

    private void MarkFirstLaunchCompleted()
    {
        _firstLaunchCompleted = true;
        _managementWindow?.SetFirstLaunchCompleted(true);
        UpdateTutorialButtonVisibility();
    }

    private void ScheduleFirstLaunchTrayGuide()
    {
        if (!_trayGuideState.TryScheduleForFirstLaunch(
                isFirstLaunch: true,
                startMinimized: _launchOptions.StartMinimized))
        {
            return;
        }

        CancelFirstLaunchTrayGuideSchedule();
        var cts = new CancellationTokenSource();
        _trayGuideScheduleCts = cts;
        _ = ShowFirstLaunchTrayGuideAfterDelayAsync(cts.Token);
    }

    private async Task ShowFirstLaunchTrayGuideAfterDelayAsync(CancellationToken token)
    {
        try
        {
            await Task.Delay(TrayGuideBubbleMetrics.ShowDelayMs, token).ConfigureAwait(false);
            if (token.IsCancellationRequested)
            {
                return;
            }

            var probe = await ProbeTrayGuideAnchorWithTimeoutAsync(token).ConfigureAwait(false);
            if (token.IsCancellationRequested)
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (token.IsCancellationRequested
                    || _isQuitting
                    || _isPanelVisible)
                {
                    return;
                }

                if (!TrayGuideBubbleMetrics.ShouldShowBubble(probe))
                {
                    _ = _trayGuideState.Dismiss();
                    return;
                }

                if (!_trayGuideState.TryBeginDisplay())
                {
                    return;
                }

                _trayGuideWindow ??= new TrayGuideBubbleWindow(
                    localeStore: _localeStore,
                    initialPalette: _palette,
                    initialFontUri: _settingsStore.Snapshot.Font,
                    onDismissed: OnTrayGuideBubbleDismissed);

                _trayGuideWindow.ShowWithAnchor(probe, _palette, _settingsStore.Snapshot.Font);
            });
        }
        catch (OperationCanceledException)
        {
            // Cancelled due to user dismissal, search panel open, or shutdown.
        }
        catch
        {
            // Never allow an onboarding tooltip probe failure to disrupt app startup.
            _dispatcher.TryEnqueue(() => _ = _trayGuideState.Dismiss());
        }
    }

    private void OnTrayGuideBubbleDismissed()
    {
        _ = _trayGuideState.Dismiss();
        // Defer Window.Close() to the next dispatcher turn so we never tear down the XAML tree
        // re-entrantly inside a PointerReleased handler.
        _dispatcher.TryEnqueue(ReleaseTrayGuideWindow);
    }

    private void ReleaseTrayGuideWindow()
    {
        var guide = _trayGuideWindow;
        _trayGuideWindow = null;
        guide?.CloseForShutdown();
    }

    private async Task RepositionActiveTrayGuideAsync()
    {
        try
        {
            var probe = await ProbeTrayGuideAnchorWithTimeoutAsync(CancellationToken.None).ConfigureAwait(false);
            _dispatcher.TryEnqueue(() =>
            {
                if (!_isQuitting && _trayGuideWindow is { IsWindowVisible: true } guide)
                {
                    if (!TrayGuideBubbleMetrics.ShouldShowBubble(probe))
                    {
                        DismissFirstLaunchTrayGuide();
                        return;
                    }
                    guide.Reposition(probe);
                }
            });
        }
        catch
        {
            // Ignore transient display-change probe errors.
        }
    }

    private async Task<TrayAnchorProbe> ProbeTrayGuideAnchorWithTimeoutAsync(CancellationToken token)
    {
        var hwnd = _hwnd;
        var probeTask = Task.Run(() => Win32Interop.ProbeTrayGuideAnchor(hwnd, TrayIconId, allowUiAutomation: true));
        try
        {
            return await probeTask.WaitAsync(TimeSpan.FromMilliseconds(400), token).ConfigureAwait(false);
        }
        catch (TimeoutException)
        {
            return Win32Interop.ProbeTrayGuideAnchor(hwnd, TrayIconId, allowUiAutomation: false);
        }
    }

    private void DismissFirstLaunchTrayGuide()
    {
        CancelFirstLaunchTrayGuideSchedule();
        _ = _trayGuideState.Dismiss();
        _trayGuideWindow?.Dismiss();
    }

    private void CancelFirstLaunchTrayGuideSchedule()
    {
        var cts = _trayGuideScheduleCts;
        _trayGuideScheduleCts = null;
        if (cts is not null)
        {
            try
            {
                cts.Cancel();
            }
            catch
            {
            }
            cts.Dispose();
        }
    }

    private void UpdateTutorialButtonVisibility()
    {
        var shouldShow = FirstLaunchHandler.ShouldShowTutorialButton(
            _firstLaunchCompleted,
            _settingsStore.Snapshot.ShowTutorial);
        _tutorialButton?.SetShown(shouldShow);
    }

    private void OpenTutorialAndDismiss()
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
            systemThemeMonitor: _systemThemeMonitor,
            onPreviewSearchWindowHeight: PreviewSearchWindowHeight,
            onEndSearchWindowHeightPreview: EndSearchWindowHeightPreview,
            onQuitApplication: QuitApplication,
            onOpenTutorial: OpenTutorialAndDismiss,
            onDropPastePayload: HandleMainWindowDroppedPayload,
            getActiveHost: () => _lifecycle.ActiveHost,
            firstLaunchCompleted: _firstLaunchCompleted,
            initialRoute: route ?? MainWindowRoute.Devices);

        _managementWindow.ShowRoute(route, trigger: trigger);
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
            catch
            {
                // Ignore drop ingestion errors while host is transitioning or shutting down.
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
        if (!_dispatcher.TryEnqueue(() =>
        {
            try
            {
                QuitApplication();
            }
            finally
            {
                tcs.TrySetResult();
            }
        }))
        {
            tcs.TrySetResult();
        }
        return tcs.Task;
    }

    private void QuitApplication()
    {
        if (_isQuitting || (!_isExitingForUpdate && _storageStore.IsMigrating))
        {
            return;
        }
        _isQuitting = true;

        _updateStore.Dispose();
        _pasteController.CancelPendingSequence();
        CancelActiveTagDrag();
        CleanupPlatformHooks();
        ShutdownHostSynchronously();
        Close();
    }
}
