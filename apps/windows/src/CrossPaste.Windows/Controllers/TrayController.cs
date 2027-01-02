using CrossPaste.Core;
using CrossPaste.FFI;

namespace CrossPaste.Windows;

/// <summary>
/// L3 controller for the Windows system tray icon, localized tray context menu,
/// taskbar-recreate restoration, tray left-click deactivate suppression, and the
/// first-launch tray guide onboarding bubble.
/// </summary>
internal sealed class TrayController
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
    private const long TrayDeactivateSuppressWindowMs = 350;

    private readonly nint _hwnd;
    private readonly uint _taskbarCreatedMsg;
    private readonly IUiDispatcher _dispatcher;
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly StorageStore _storageStore;
    private readonly UpdateCheckStore _updateStore;
    private readonly NotificationStore _notificationStore;

    private readonly Func<bool> _isQuitting;
    private readonly Func<bool> _isPanelVisible;
    private readonly Func<bool> _isPlatformHooksInstalled;
    private readonly Func<ThemePalette> _resolvePalette;
    private readonly Action<bool> _hidePanel;
    private readonly Action _togglePanel;
    private readonly Action<MainWindowRoute> _openManagementWindow;
    private readonly Action _triggerPortableUpdateFlow;
    private readonly Action _quitApplication;

    private readonly FirstLaunchTrayGuideState _trayGuideState = new();
    private TrayGuideBubbleWindow? _trayGuideWindow;
    private CancellationTokenSource? _trayGuideScheduleCts;

    private bool _trayIconAdded;
    private string _trayTooltip = "CrossPaste";
    private long _lastTaskbarDeactivateHideTickMs;
    private bool _trayDownDismissedPanel;

    public TrayController(
        nint ownerHwnd,
        IUiDispatcher dispatcher,
        LocaleStore localeStore,
        SettingsStore settingsStore,
        StorageStore storageStore,
        UpdateCheckStore updateStore,
        NotificationStore notificationStore,
        Func<bool> isQuitting,
        Func<bool> isPanelVisible,
        Func<bool> isPlatformHooksInstalled,
        Func<ThemePalette> resolvePalette,
        Action<bool> hidePanel,
        Action togglePanel,
        Action<MainWindowRoute> openManagementWindow,
        Action triggerPortableUpdateFlow,
        Action quitApplication)
    {
        _hwnd = ownerHwnd;
        _taskbarCreatedMsg = Win32Interop.RegisterWindowMessage("TaskbarCreated");
        _dispatcher = dispatcher;
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _storageStore = storageStore;
        _updateStore = updateStore;
        _notificationStore = notificationStore;
        _isQuitting = isQuitting;
        _isPanelVisible = isPanelVisible;
        _isPlatformHooksInstalled = isPlatformHooksInstalled;
        _resolvePalette = resolvePalette;
        _hidePanel = hidePanel;
        _togglePanel = togglePanel;
        _openManagementWindow = openManagementWindow;
        _triggerPortableUpdateFlow = triggerPortableUpdateFlow;
        _quitApplication = quitApplication;
    }

    public bool IsTrayIconAdded => _trayIconAdded;

    public void InstallTrayIcon()
    {
        _trayIconAdded = Win32Interop.AddTrayIcon(_hwnd, TrayIconId, _trayTooltip);
        if (!_trayIconAdded)
        {
            ShellLogger.Warn("TrayController", "Failed to add Windows system tray icon");
        }
    }

    public void RemoveTrayIcon()
    {
        if (_trayIconAdded)
        {
            Win32Interop.RemoveTrayIcon(_hwnd, TrayIconId);
            _trayIconAdded = false;
        }
    }

    public void UpdateTooltip(string tooltip)
    {
        _trayTooltip = tooltip;
        if (_trayIconAdded)
        {
            Win32Interop.UpdateTrayIconTooltip(_hwnd, TrayIconId, _trayTooltip);
        }
        else if (_isPlatformHooksInstalled())
        {
            _trayIconAdded = Win32Interop.AddTrayIcon(_hwnd, TrayIconId, _trayTooltip);
        }
    }

    public bool ShowBalloonNotification(string title, string body, bool isError)
    {
        if (!_trayIconAdded)
        {
            return false;
        }

        return Win32Interop.ShowTrayBalloonNotification(
            _hwnd,
            TrayIconId,
            title,
            body,
            isError: isError);
    }

    public void RecordTaskbarDeactivateHide()
    {
        _lastTaskbarDeactivateHideTickMs = Environment.TickCount64;
    }

    public void ResetTrayToggleSuppression()
    {
        _trayDownDismissedPanel = false;
        _lastTaskbarDeactivateHideTickMs = 0;
    }

    public bool TryHandleWindowMessage(uint msg, nint lParam)
    {
        if (_taskbarCreatedMsg != 0 && msg == _taskbarCreatedMsg)
        {
            if (_isPlatformHooksInstalled())
            {
                _dispatcher.TryEnqueue(RestoreTrayIconAfterTaskbarCreated);
            }
            return false;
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

    public void HandleDisplayOrWorkAreaChanged()
    {
        if (_trayGuideWindow is { IsWindowVisible: true })
        {
            _ = RepositionActiveTrayGuideAsync();
        }
    }

    public void ApplyAppearance(ThemePalette palette, string? fontUri)
    {
        if (_trayGuideWindow is { IsWindowVisible: true })
        {
            _trayGuideWindow.ApplyAppearance(palette, fontUri);
        }
    }

    public void ScheduleFirstLaunchTrayGuide(bool startMinimized)
    {
        if (!_trayGuideState.TryScheduleForFirstLaunch(
                isFirstLaunch: true,
                startMinimized: startMinimized))
        {
            return;
        }

        CancelFirstLaunchTrayGuideSchedule();
        var cts = new CancellationTokenSource();
        _trayGuideScheduleCts = cts;
        _ = ShowFirstLaunchTrayGuideAfterDelayAsync(cts.Token);
    }

    public void DismissFirstLaunchTrayGuide()
    {
        CancelFirstLaunchTrayGuideSchedule();
        _ = _trayGuideState.Dismiss();
        _trayGuideWindow?.Dismiss();
    }

    public void ShutdownOnUiThread()
    {
        CancelFirstLaunchTrayGuideSchedule();
        _trayGuideWindow?.CloseForShutdown();
        _trayGuideWindow = null;
    }

    private void HandleTrayIconLeftButtonDown()
    {
        DismissFirstLaunchTrayGuide();
        if (_isPanelVisible())
        {
            _trayDownDismissedPanel = true;
            _lastTaskbarDeactivateHideTickMs = 0;
            _hidePanel(true);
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

        if (!_isPanelVisible()
            && _lastTaskbarDeactivateHideTickMs != 0
            && (Environment.TickCount64 - _lastTaskbarDeactivateHideTickMs) <= TrayDeactivateSuppressWindowMs)
        {
            _lastTaskbarDeactivateHideTickMs = 0;
            return;
        }

        _lastTaskbarDeactivateHideTickMs = 0;
        _togglePanel();
    }

    private void RestoreTrayIconAfterTaskbarCreated()
    {
        if (!_isPlatformHooksInstalled() || _isQuitting())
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
                _triggerPortableUpdateFlow();
                break;
            case MenuCmdDevices:
                _openManagementWindow(MainWindowRoute.Devices);
                break;
            case MenuCmdSettings:
                _openManagementWindow(MainWindowRoute.Settings);
                break;
            case MenuCmdExtension:
                _openManagementWindow(MainWindowRoute.Extension);
                break;
            case MenuCmdShortcuts:
                _openManagementWindow(MainWindowRoute.ShortcutKeys);
                break;
            case MenuCmdAbout:
                _openManagementWindow(MainWindowRoute.About);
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
                _quitApplication();
                break;
        }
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
                    || _isQuitting()
                    || _isPanelVisible())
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

                var palette = _resolvePalette();
                var fontUri = _settingsStore.Snapshot.Font;
                _trayGuideWindow ??= new TrayGuideBubbleWindow(
                    localeStore: _localeStore,
                    initialPalette: palette,
                    initialFontUri: fontUri,
                    onDismissed: OnTrayGuideBubbleDismissed);

                _trayGuideWindow.ShowWithAnchor(probe, palette, fontUri);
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
                if (!_isQuitting() && _trayGuideWindow is { IsWindowVisible: true } guide)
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
}
