using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Dispatching;

namespace CrossPaste.Windows;

/// <summary>
/// Coordinates the Windows Floating Paste Panel edge button (<see cref="FloatingPasteButtonWindow"/>)
/// and Quick Paste Panel (<see cref="FloatingPastePanelWindow"/>): settings synchronization,
/// session position persistence, display-unplug fallback, live button resizing, 500 ms fullscreen
/// auto-suppression polling, non-activating paste dispatch, and right-click Win32 context menu.
/// Mirrors Kotlin <c>DesktopAppWindowManager.kt</c> / <c>PastePanelButtonWindow.kt</c> and macOS
/// <c>PastePanelWindowController.swift</c> 1:1.
/// </summary>
internal sealed class PastePanelWindowController : IDisposable
{
    private const uint CmdShowMain = 2001;
    private const uint CmdSettings = 2002;
    private const uint CmdShortcutKeys = 2003;
    private const uint CmdHideButton = 2004;
    private const uint CmdQuit = 2005;

    private readonly DispatcherQueue _dispatcherQueue;
    private readonly IUiDispatcher _dispatcher;
    private readonly nint _menuOwnerHwnd;
    private readonly Func<ICrossPasteHost?> _getActiveHost;
    private readonly LocaleStore _localeStore;
    private readonly ShortcutsStore _shortcutsStore;
    private readonly StorageStore _storageStore;
    private readonly NotificationStore _notificationStore;
    private readonly Action _onBeforeSendKeystroke;
    private readonly Action _onShowMainWindow;
    private readonly Action _onOpenSettings;
    private readonly Action _onOpenShortcutKeys;
    private readonly Action _onHideButtonRequested;
    private readonly Action _onQuitApplication;

    private readonly PastePanelStore _store;

    private FloatingPasteButtonWindow? _buttonWindow;
    private FloatingPastePanelWindow? _panelWindow;
    private nint _buttonHwnd;

    private ThemePalette _palette;
    private string? _fontUri;
    private bool _buttonEnabled;
    private bool _buttonSuppressedForFullscreen;
    private bool _panelRequestedOpen;
    private PastePanelButtonSize _buttonSize = PastePanelButtonSize.Normal;
    private PixelRect? _rememberedButtonRect;
    private double _rememberedDpiScale = 1.0;

    private CancellationTokenSource? _fullscreenPollCts;
    private bool _disposed;

    public PastePanelWindowController(
        DispatcherQueue dispatcherQueue,
        IUiDispatcher dispatcher,
        nint menuOwnerHwnd,
        Func<ICrossPasteHost?> getActiveHost,
        LocaleStore localeStore,
        ShortcutsStore shortcutsStore,
        StorageStore storageStore,
        NotificationStore notificationStore,
        IPasteKeystrokeDispatcher keystrokeDispatcher,
        ThemePalette initialPalette,
        string? initialFontUri,
        Action onBeforeSendKeystroke,
        Action onShowMainWindow,
        Action onOpenSettings,
        Action onOpenShortcutKeys,
        Action onHideButtonRequested,
        Action onQuitApplication)
    {
        _dispatcherQueue = dispatcherQueue;
        _dispatcher = dispatcher;
        _menuOwnerHwnd = menuOwnerHwnd;
        _getActiveHost = getActiveHost;
        _localeStore = localeStore;
        _shortcutsStore = shortcutsStore;
        _storageStore = storageStore;
        _notificationStore = notificationStore;
        _palette = initialPalette;
        _fontUri = initialFontUri;
        _onBeforeSendKeystroke = onBeforeSendKeystroke;
        _onShowMainWindow = onShowMainWindow;
        _onOpenSettings = onOpenSettings;
        _onOpenShortcutKeys = onOpenShortcutKeys;
        _onHideButtonRequested = onHideButtonRequested;
        _onQuitApplication = onQuitApplication;

        _store = new PastePanelStore(
            dispatcher: _dispatcher,
            localeStore: _localeStore,
            notificationStore: _notificationStore,
            keystrokeDispatcher: keystrokeDispatcher);
    }

    public bool IsButtonVisible => _buttonWindow?.IsVisible == true;
    public bool IsPanelVisible => _panelWindow?.IsWindowVisible == true;
    public bool IsSuppressedForFullscreen => _buttonSuppressedForFullscreen;

    public bool OwnsWindowHandle(nint hWnd) =>
        hWnd != 0
        && ((_buttonWindow is { Hwnd: var bh } && bh == hWnd)
            || (_panelWindow is { Hwnd: var ph } && ph == hWnd));

    /// <summary>
    /// Synchronizes floating button visibility, size, theme palette, and UI font with settings.
    /// </summary>
    public void ApplySettings(
        bool showButton,
        PastePanelButtonSize buttonSize,
        ThemePalette palette,
        string? fontUri)
    {
        if (_disposed)
        {
            return;
        }

        _palette = palette;
        _fontUri = fontUri;
        _panelWindow?.ApplyAppearance(palette, fontUri);

        if (buttonSize != _buttonSize)
        {
            ResizeButton(buttonSize);
        }

        if (showButton != _buttonEnabled)
        {
            _buttonEnabled = showButton;
            if (showButton)
            {
                ShowButtonWindow();
                StartFullscreenPolling();
            }
            else
            {
                StopFullscreenPolling();
                _buttonSuppressedForFullscreen = false;
                HideButtonAndPanel();
            }
        }
    }

    public void ApplyAppearance(ThemePalette palette, string? fontUri)
    {
        if (_disposed)
        {
            return;
        }

        _palette = palette;
        _fontUri = fontUri;
        _panelWindow?.ApplyAppearance(palette, fontUri);
    }

    /// <summary>
    /// Brings back a floating button that was temporarily hidden over a full-screen app instead
    /// of toggling the persisted setting off unseen (matches Kotlin <c>revealPastePanelButton</c>).
    /// </summary>
    public bool RevealButtonIfSuppressed()
    {
        if (_disposed || !_buttonEnabled || !_buttonSuppressedForFullscreen)
        {
            return false;
        }

        _buttonSuppressedForFullscreen = false;
        if (_buttonWindow is not null)
        {
            var (rect, dpi) = ResolveButtonRectForShow();
            _rememberedButtonRect = rect;
            _rememberedDpiScale = dpi;
            _buttonWindow.ShowAt(rect, dpi, _buttonSize);
        }
        return true;
    }

    public void HandleDisplayChange()
    {
        if (_disposed || !_buttonEnabled)
        {
            return;
        }

        var displays = Win32Interop.EnumerateDisplayMonitors();
        if (_rememberedButtonRect is PixelRect remembered
            && displays.Count > 0
            && !PastePanelMetrics.IsRectOnAnyDisplay(remembered, displays))
        {
            var (workArea, dpi) = Win32Interop.GetActiveWorkAreaMetrics(_menuOwnerHwnd);
            var reset = PastePanelMetrics.DefaultButtonPixelRect(workArea, dpi, _buttonSize);
            _rememberedButtonRect = reset;
            _rememberedDpiScale = dpi;
            _buttonWindow?.UpdateBounds(reset, dpi, _buttonSize);
            if (_panelRequestedOpen)
            {
                PositionPanelBesideButton(showIfHidden: false);
            }
        }
    }

    public void TogglePanel()
    {
        if (_panelRequestedOpen)
        {
            HidePanel();
        }
        else
        {
            ShowPanel();
        }
    }

    public void ShowPanel()
    {
        if (_disposed)
        {
            return;
        }

        var host = _getActiveHost();
        if (host is null)
        {
            return;
        }

        EnsurePanelWindow();
        _panelRequestedOpen = true;
        _buttonWindow?.SetPanelOpen(true);

        _store.OnShown(host);
        PositionPanelBesideButton(showIfHidden: true);
    }

    public void HidePanel()
    {
        _panelRequestedOpen = false;
        _buttonWindow?.SetPanelOpen(false);
        _store.OnHidden();
        _panelWindow?.HideWindow();
    }

    public void Shutdown()
    {
        Dispose();
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _disposed = true;
        StopFullscreenPolling();
        _buttonEnabled = false;
        _buttonSuppressedForFullscreen = false;
        _panelRequestedOpen = false;

        _store.Dispose();

        if (_panelWindow is not null)
        {
            _panelWindow.CloseForShutdown();
            _panelWindow = null;
        }

        if (_buttonWindow is not null)
        {
            Volatile.Write(ref _buttonHwnd, 0);
            _buttonWindow.PrimaryClicked -= OnButtonPrimaryClicked;
            _buttonWindow.SecondaryClicked -= OnButtonSecondaryClicked;
            _buttonWindow.Moved -= OnButtonMoved;
            _buttonWindow.Dispose();
            _buttonWindow = null;
        }
    }

    private void EnsureButtonWindow()
    {
        if (_buttonWindow is not null)
        {
            return;
        }

        _buttonWindow = new FloatingPasteButtonWindow(_dispatcherQueue);
        Volatile.Write(ref _buttonHwnd, _buttonWindow.Hwnd);
        _buttonWindow.PrimaryClicked += OnButtonPrimaryClicked;
        _buttonWindow.SecondaryClicked += OnButtonSecondaryClicked;
        _buttonWindow.Moved += OnButtonMoved;
    }

    private void EnsurePanelWindow()
    {
        if (_panelWindow is not null)
        {
            return;
        }

        _panelWindow = new FloatingPastePanelWindow(
            store: _store,
            localeStore: _localeStore,
            notificationStore: _notificationStore,
            initialPalette: _palette,
            initialFontUri: _fontUri,
            onRowClick: OnPanelRowClicked,
            onWindowHideRequested: HidePanel,
            onReclaimMemory: () => MemoryPressureReleaser.TryReclaimOnHide(
                _getActiveHost(),
                MemoryReclaimScope.SecondaryWindow));
    }

    private void ShowButtonWindow()
    {
        EnsureButtonWindow();
        var (rect, dpi) = ResolveButtonRectForShow();
        _rememberedButtonRect = rect;
        _rememberedDpiScale = dpi;
        _buttonWindow!.SetPanelOpen(_panelRequestedOpen);
        if (!_buttonSuppressedForFullscreen)
        {
            _buttonWindow.ShowAt(rect, dpi, _buttonSize);
        }
    }

    private void HideButtonAndPanel()
    {
        HidePanel();
        _buttonWindow?.Hide();
    }

    private (PixelRect Rect, double DpiScale) ResolveButtonRectForShow()
    {
        var displays = Win32Interop.EnumerateDisplayMonitors();
        if (_rememberedButtonRect is PixelRect remembered
            && PastePanelMetrics.FindDisplayContaining(remembered, displays) is DisplayMonitorInfo hostDisplay)
        {
            var expectedSize = PastePanelMetrics.ButtonSizePixels(_buttonSize, hostDisplay.DpiScale);
            if (remembered.Width != expectedSize)
            {
                return (
                    PastePanelMetrics.ResizedButtonPixelRect(remembered, hostDisplay.DpiScale, _buttonSize),
                    hostDisplay.DpiScale);
            }
            return (remembered, hostDisplay.DpiScale);
        }

        var (workArea, dpi) = Win32Interop.GetActiveWorkAreaMetrics(_menuOwnerHwnd);
        return (PastePanelMetrics.DefaultButtonPixelRect(workArea, dpi, _buttonSize), dpi);
    }

    private void ResizeButton(PastePanelButtonSize newSize)
    {
        _buttonSize = newSize;

        if (_rememberedButtonRect is PixelRect remembered)
        {
            var displays = Win32Interop.EnumerateDisplayMonitors();
            var dpi = PastePanelMetrics.FindDisplayContaining(remembered, displays)?.DpiScale ?? _rememberedDpiScale;
            var resized = PastePanelMetrics.ResizedButtonPixelRect(remembered, dpi, newSize);
            _rememberedButtonRect = resized;
            _rememberedDpiScale = dpi;
            _buttonWindow?.UpdateBounds(resized, dpi, newSize);
        }
        else if (_buttonWindow is not null && _buttonEnabled)
        {
            var (rect, dpi) = ResolveButtonRectForShow();
            _rememberedButtonRect = rect;
            _rememberedDpiScale = dpi;
            _buttonWindow.UpdateBounds(rect, dpi, newSize);
        }

        if (_panelRequestedOpen)
        {
            PositionPanelBesideButton(showIfHidden: false);
        }
    }

    private void PositionPanelBesideButton(bool showIfHidden)
    {
        if (_panelWindow is null)
        {
            return;
        }

        var displays = Win32Interop.EnumerateDisplayMonitors();
        PixelRect effectiveButton;
        PixelRect workArea;
        double dpiScale;

        if (_rememberedButtonRect is PixelRect remembered
            && PastePanelMetrics.FindDisplayContaining(remembered, displays) is DisplayMonitorInfo hostDisplay)
        {
            effectiveButton = remembered;
            workArea = hostDisplay.WorkArea;
            dpiScale = hostDisplay.DpiScale;
        }
        else
        {
            (workArea, dpiScale) = Win32Interop.GetActiveWorkAreaMetrics(_menuOwnerHwnd);
            effectiveButton = PastePanelMetrics.DefaultButtonPixelRect(workArea, dpiScale, _buttonSize);
        }

        var panelRect = PastePanelMetrics.PanelPixelRectBeside(effectiveButton, workArea, dpiScale);
        if (showIfHidden)
        {
            _panelWindow.ShowAt(panelRect, dpiScale);
        }
        else
        {
            _panelWindow.MoveTo(panelRect, dpiScale);
        }
    }

    private void SetSuppressedForFullscreen(bool suppressed)
    {
        if (_disposed || !_buttonEnabled || _buttonSuppressedForFullscreen == suppressed)
        {
            return;
        }

        _buttonSuppressedForFullscreen = suppressed;
        if (suppressed)
        {
            // Hides only the floating button; setting, remembered position, and open panel stay untouched.
            _buttonWindow?.Hide();
        }
        else if (_buttonWindow is not null)
        {
            var (rect, dpi) = ResolveButtonRectForShow();
            _rememberedButtonRect = rect;
            _rememberedDpiScale = dpi;
            _buttonWindow.ShowAt(rect, dpi, _buttonSize);
        }
    }

    private void StartFullscreenPolling()
    {
        StopFullscreenPolling();
        var cts = new CancellationTokenSource();
        _fullscreenPollCts = cts;
        var token = cts.Token;

        _ = Task.Run(async () =>
        {
            bool? lastFullscreen = null;
            while (!token.IsCancellationRequested)
            {
                var buttonHwnd = Volatile.Read(ref _buttonHwnd);
                var fullscreen = buttonHwnd != 0 && Win32Interop.IsFullscreenAppOverMonitor(buttonHwnd);

                if (lastFullscreen != fullscreen)
                {
                    lastFullscreen = fullscreen;
                    var captured = fullscreen;
                    _dispatcher.TryEnqueue(() =>
                    {
                        if (!token.IsCancellationRequested)
                        {
                            SetSuppressedForFullscreen(captured);
                        }
                    });
                }

                try
                {
                    await Task.Delay(PastePanelMetrics.FullscreenPollIntervalMs, token).ConfigureAwait(false);
                }
                catch (OperationCanceledException)
                {
                    break;
                }
            }
        }, token);
    }

    private void StopFullscreenPolling()
    {
        var cts = _fullscreenPollCts;
        _fullscreenPollCts = null;
        if (cts is not null)
        {
            cts.Cancel();
            cts.Dispose();
        }
    }

    private void OnButtonPrimaryClicked()
    {
        if (!_disposed && _buttonEnabled)
        {
            TogglePanel();
        }
    }

    private void OnButtonMoved(PixelRect newRect)
    {
        if (_disposed)
        {
            return;
        }

        _rememberedButtonRect = newRect;
        _rememberedDpiScale = _buttonWindow?.DpiScale ?? _rememberedDpiScale;

        if (_panelRequestedOpen)
        {
            PositionPanelBesideButton(showIfHidden: false);
        }
    }

    private void OnButtonSecondaryClicked()
    {
        if (_disposed || !_buttonEnabled)
        {
            return;
        }

        // The context menu and the Quick Paste Panel never show together (Kotlin PastePanelButtonWindow.kt).
        HidePanel();

        var entries = new List<TrayMenuEntry>(PastePanelMetrics.OrderedButtonMenuEntries.Length);
        foreach (var entry in PastePanelMetrics.OrderedButtonMenuEntries)
        {
            switch (entry)
            {
                case PastePanelButtonMenuEntry.Separator:
                    entries.Add(TrayMenuEntry.Separator);
                    break;
                case PastePanelButtonMenuEntry.ShowMain:
                    entries.Add(new TrayMenuEntry(CmdShowMain, _localeStore.T("show_main")));
                    break;
                case PastePanelButtonMenuEntry.Settings:
                    entries.Add(new TrayMenuEntry(CmdSettings, _localeStore.T("settings")));
                    break;
                case PastePanelButtonMenuEntry.ShortcutKeys:
                    entries.Add(new TrayMenuEntry(CmdShortcutKeys, _localeStore.T("shortcut_keys")));
                    break;
                case PastePanelButtonMenuEntry.HidePastePanelButton:
                    entries.Add(new TrayMenuEntry(CmdHideButton, _localeStore.T("hide_paste_panel_button")));
                    break;
                case PastePanelButtonMenuEntry.Quit:
                    entries.Add(new TrayMenuEntry(CmdQuit, _localeStore.T("quit"), IsEnabled: !_storageStore.IsMigrating));
                    break;
            }
        }

        var cmd = Win32Interop.ShowPopupMenuPreservingFocus(_menuOwnerHwnd, entries);
        switch (cmd)
        {
            case CmdShowMain:
                _onShowMainWindow();
                break;
            case CmdSettings:
                _onOpenSettings();
                break;
            case CmdShortcutKeys:
                _onOpenShortcutKeys();
                break;
            case CmdHideButton:
                _onHideButtonRequested();
                break;
            case CmdQuit:
                _onQuitApplication();
                break;
        }
    }

    private void OnPanelRowClicked(PasteCardViewModel card)
    {
        if (_disposed)
        {
            return;
        }

        var triggerForegroundHwnd = Win32Interop.GetForegroundWindow();
        var hasValidTarget = triggerForegroundHwnd != 0
            && !OwnsWindowHandle(triggerForegroundHwnd)
            && Win32Interop.IsWindow(triggerForegroundHwnd);

        _store.Paste(
            item: card,
            pasteSpec: _shortcutsStore.PasteKeySpec,
            pasteShortcutDisplay: _shortcutsStore.PasteShortcutDisplayString,
            onBeforeSendKeystroke: _onBeforeSendKeystroke,
            isTargetForeground: () =>
                hasValidTarget && Win32Interop.GetForegroundWindow() == triggerForegroundHwnd,
            onComplete: outcome =>
            {
                if (_disposed)
                {
                    return;
                }

                if (outcome is PastePanelPasteOutcome.Failed failed)
                {
                    _notificationStore.PushLocal(
                        title: _localeStore.T("copy_failed"),
                        message: string.IsNullOrWhiteSpace(failed.Message) ? null : failed.Message,
                        messageType: NotificationMessageType.Error,
                        durationMs: 3_000);
                }
            });
    }
}
