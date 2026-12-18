using System.Numerics;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using WinRT.Interop;

namespace CrossPaste.Windows;

public sealed partial class MainWindow : Window
{
    private readonly LaunchOptions _launchOptions;
    private readonly IUiDispatcher _dispatcher;
    private readonly WindowsSystemThemeMonitor _systemThemeMonitor;

    private readonly WindowsNetworkStateMonitor _networkMonitor = new();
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
    private readonly PasteActionController _pasteController;
    private readonly PasteCardCallbacks _cardCallbacks;
    private readonly NotificationToastOverlay _searchToastOverlay;
    private readonly WindowsGlobalHotKeyManager _hotKeyManager;
    private readonly PastePanelWindowController _pastePanelController;
    private readonly BubbleEditorStore _bubbleStore;

    private readonly nint _hwnd;

    private nint _previousForegroundHwnd;
    private string? _previousForegroundAppName;

    private readonly PreviousAppFocusTracker _focusTracker = new();
    private long _panelSessionId;
    private bool _isPanelVisible;

    private bool _isCardDragActive;

    private TutorialButtonControl? _tutorialButton;

    private bool _isToStartHovered;
    private string? _syncUnavailableReason;
    private double _appliedWindowHeight = SearchWindowMetrics.DefaultHeight;
    private ThemeMode _appliedThemeMode = ThemeMode.System;
    private bool _appliedIsDark;

    private ThemePalette _palette;

    public MainWindow(LaunchOptions launchOptions)
    {
        _launchOptions = launchOptions;
        InitializeComponent();

        _dispatcher = new DispatcherQueueUiDispatcher(DispatcherQueue);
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
                _isPanelVisible
                || _pastePanelController.IsPanelVisible
                || (_managementWindow is { IsWindowVisible: true, IsMinimized: false } mgmt
                    && (mgmt.IsAlwaysOnTop || Win32Interop.GetForegroundWindow() == mgmt.Hwnd)),
            SystemNotifier = notification =>
            {
                if (!_trayIconAdded)
                {
                    return false;
                }

                var body = string.IsNullOrWhiteSpace(notification.Message)
                    ? notification.Title
                    : $"{notification.Title}\n{notification.Message}";
                return Win32Interop.ShowTrayBalloonNotification(
                    _hwnd,
                    TrayIconId,
                    "CrossPaste",
                    body,
                    isError: notification.MessageType == NotificationMessageType.Error);
            },
        };
        _updateStore = new UpdateCheckStore(_dispatcher, Win32Interop.OpenShellTarget);
        _pluginsStore = new PluginsStore(_dispatcher, url => Win32Interop.OpenShellTarget(url));
        _pasteController = new PasteActionController(_dispatcher, new WindowsPasteKeystrokeDispatcher());
        _bubbleStore = new BubbleEditorStore(_dispatcher);
        _bubbleStore.EditOutcomeReported += OnBubbleEditOutcome;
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

        _cardCallbacks = new PasteCardCallbacks(
            OnSelect: (pasteId, isShiftPressed) => _historyStore.ClickCard(pasteId, isShiftPressed),
            OnDoubleTap: (pasteId, isShiftPressed) =>
            {
                if (isShiftPressed || !_historyStore.HasCurrentGenerationResults)
                {
                    return;
                }
                _historyStore.SelectById(pasteId);
                TriggerPaste(pasteId, PasteWriteMode.Default);
            },
            OnDragStateChanged: isDragging => _isCardDragActive = isDragging,
            OnCopy: pasteId => _ = HandleCopyPasteAsync(pasteId),
            OnCut: pasteId => _ = HandleCutPasteAsync(pasteId),
            OnEdit: HandleEditPaste,
            OnOpen: pasteId => _ = HandleOpenPasteAsync(pasteId),
            OnOpenDetail: pasteId => _ = HandleOpenDetailAsync(pasteId),
            OnExtractText: pasteId => _ = HandleExtractTextAsync(pasteId),
            GetPluginMenuItems: kind => _pluginsStore.ContributedMenuItems(kind),
            OnRunPlugin: (dirPath, pasteId, actionId) => _pluginsStore.RunPlugin(dirPath, pasteId, actionId),
            OnDelete: pasteId => _ = _historyStore.DeletePasteAsync(pasteId),
            OnEditingTitleChanged: pasteId => _historyStore.EditingCardTitlePasteId = pasteId,
            OnCommitTitleAsync: (pasteId, newTitle) => _historyStore.UpdatePasteTitleAsync(pasteId, newTitle),
            OnGetCachedPasteTags: pasteId => _historyStore.GetCachedPasteTags(pasteId),
            OnLoadPasteTagsAsync: pasteId => _historyStore.LoadPasteTagsAsync(pasteId),
            OnTogglePasteTagAsync: (pasteId, tagId) => _historyStore.TogglePasteTagAsync(pasteId, tagId),
            OnLoadConnectedDevicesAsync: () => _historyStore.LoadConnectedDevicesAsync(),
            OnSyncToDeviceAsync: (pasteId, deviceId) => HandleSyncToDeviceAsync(pasteId, deviceId),
            OnLoadPasteDetailAsync: pasteId => _historyStore.GetPasteDetailAsync(pasteId));

        _palette = ResolveCurrentPalette();
        _tutorialButton = new TutorialButtonControl(
            text: _localeStore.T("getting_started"),
            palette: _palette,
            onClick: OpenTutorialAndDismiss,
            fontFamilyUri: _settingsStore.Snapshot.Font);
        _tutorialButton.SetShown(false);
        TutorialButtonHost.Content = _tutorialButton;

        _searchToastOverlay = new NotificationToastOverlay(_notificationStore, _palette, topPadding: 12.0);
        SearchNotificationOverlayHost.Children.Add(_searchToastOverlay);

        _historyStore.StateChanged += OnHistoryStateChanged;
        _historyStore.RelativeTimesChanged += OnRelativeTimesChanged;
        _historyStore.SettingsChanged += OnSettingsChanged;
        _historyStore.SyncProgressChanged += OnSyncProgressChanged;
        _settingsStore.SettingsChanged += OnSharedSettingsChanged;
        _localeStore.LocaleChanged += OnLocaleChanged;
        _systemThemeMonitor.SystemThemeChanged += OnSystemThemeChanged;
        _updateStore.StateChanged += OnUpdateStateChanged;

        _hwnd = WindowNative.GetWindowHandle(this);
        _taskbarCreatedMsg = Win32Interop.RegisterWindowMessage("TaskbarCreated");
        _hotKeyManager = new WindowsGlobalHotKeyManager(_hwnd, (action, foregroundHwnd) =>
            _dispatcher.TryEnqueue(() => HandleGlobalShortcutAction(action, foregroundHwnd)));
        _hotKeyManager.RegistrationStateChanged += OnHotKeyRegistrationStateChanged;
        _shortcutsStore.CanRegisterGlobalShortcut = ProbeGlobalShortcutAvailability;
        _shortcutsStore.ShortcutsChanged += OnShortcutsChanged;
        _shortcutsStore.EditingModeChanged += OnShortcutEditingModeChanged;

        _pastePanelController = new PastePanelWindowController(
            dispatcherQueue: DispatcherQueue,
            dispatcher: _dispatcher,
            menuOwnerHwnd: _hwnd,
            getActiveHost: () => _lifecycle.ActiveHost,
            localeStore: _localeStore,
            shortcutsStore: _shortcutsStore,
            storageStore: _storageStore,
            notificationStore: _notificationStore,
            keystrokeDispatcher: new WindowsPasteKeystrokeDispatcher(),
            initialPalette: _palette,
            initialFontUri: _settingsStore.Snapshot.Font,
            onBeforeSendKeystroke: () => _hotKeyManager.SuppressTemporarily(),
            onShowMainWindow: () =>
            {
                if (_isPanelVisible)
                {
                    HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(route: null, trigger: MainWindowTrigger.User);
            },
            onOpenSettings: () =>
            {
                if (_isPanelVisible)
                {
                    HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(MainWindowRoute.Settings);
            },
            onOpenShortcutKeys: () =>
            {
                if (_isPanelVisible)
                {
                    HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(MainWindowRoute.ShortcutKeys);
            },
            onHideButtonRequested: () => _settingsStore.Update(new SettingsPatch(ShowPastePanelButton: false)),
            onQuitApplication: QuitApplication);

        CardStripScrollViewer.AddHandler(
            UIElement.PointerWheelChangedEvent,
            new PointerEventHandler(CardStripScrollViewer_PointerWheelChanged),
            handledEventsToo: true);
        CardStripScrollViewer.SizeChanged += (_, _) =>
        {
            if (_historyStore.Items.Count == 0)
            {
                return;
            }
            var metrics = new SearchWindowMetrics(EffectiveSearchWindowHeight);
            var nextWindow = CardStripVirtualWindow.Calculate(
                itemCount: _historyStore.Items.Count,
                horizontalOffset: CardStripScrollViewer.HorizontalOffset,
                viewportWidth: CardStripScrollViewer.ViewportWidth,
                cardSize: metrics.CardSize,
                spacing: SearchWindowMetrics.Padding);
            if (nextWindow != _renderedVirtualWindow || Math.Abs(_renderedVirtualCardSize - metrics.CardSize) > 0.5)
            {
                SyncVirtualizedCardStrip(metrics, CardStripScrollViewer.HorizontalOffset, forceRebind: false);
            }
        };
        CardStripScrollbar.Attach(CardStripScrollViewer, CardStripPanel);

        var toStartShadow = new ThemeShadow();
        toStartShadow.Receivers.Add(CardStripShadowReceiver);
        ToStartButton.Shadow = toStartShadow;
        ToStartButton.Translation = new Vector3(0, 0, 8);
        ToStartButton.OpacityTransition = new ScalarTransition { Duration = TimeSpan.FromMilliseconds(150) };

        ConfigureSearchWindow();
        ApplyThemeAndLocaleVisuals();
        Activated += MainWindow_Activated;
        Win32Interop.InstallWindowMessageHook(_hwnd, HandleWindowMessage);
    }

    private double EffectiveSearchWindowHeight =>
        _previewWindowHeight
        ?? (_settingsStore.IsAttached
            ? _settingsStore.Snapshot.SearchWindowHeight
            : _historyStore.SearchWindowHeight);

    private bool EffectiveSearchWindowCoverTaskbar =>
        _settingsStore.IsAttached
            ? _settingsStore.Snapshot.SearchWindowCoverTaskbar
            : _historyStore.SearchWindowCoverTaskbar;

    private ThemeMode EffectiveThemeMode =>
        _settingsStore.IsAttached
            ? _settingsStore.Snapshot.ThemeMode
            : _historyStore.ThemeMode;

    private ThemePalette ResolveCurrentPalette()
    {
        var isSystemDark = _systemThemeMonitor.QueryIsSystemDark();
        return ThemePaletteHelper.Resolve(EffectiveThemeMode, isSystemDark);
    }

    private void OnSystemThemeChanged(bool _)
    {
        if (!_isQuitting && EffectiveThemeMode == ThemeMode.System)
        {
            ApplyThemeAndLocaleVisuals();
        }
    }

    private void ApplyThemeAndLocaleVisuals()
    {
        _palette = ResolveCurrentPalette();
        _appliedWindowHeight = EffectiveSearchWindowHeight;
        _appliedThemeMode = EffectiveThemeMode;
        var isDark = _palette.IsDark;
        _appliedIsDark = isDark;

        // Always set an explicit resolved ElementTheme instead of ElementTheme.Default so switching
        // Light -> System immediately adopts Dark when Windows is in Dark mode (even if OS theme
        // changed after startup, when Application.Current.RequestedTheme is stale).
        RootGrid.RequestedTheme = isDark ? ElementTheme.Dark : ElementTheme.Light;
        RootGrid.FlowDirection = _localeStore.IsRightToLeft
            ? FlowDirection.RightToLeft
            : FlowDirection.LeftToRight;

        Win32Interop.ApplyWindowsBlurBackdrop(_hwnd, isDark);

        // Windows 11 22H2+ blur backdrop with translucent GeneralBackground (alpha 0.30, matching Kotlin);
        // older Windows uses opaque GeneralBackground.
        RootGrid.Background = Win32Interop.SupportsWindows11Blur
            ? ThemeBrushHelper.BrushFromArgb(_palette.Ui.GeneralBackground, 0.30)
            : ThemeBrushHelper.BrushFromArgb(_palette.Ui.GeneralBackground);

        // In dark mode both GeneralBackground and SurfaceContainerHighest are #2A2A2A; lift the
        // search bar fill slightly over SurfaceContainerHighest so the unified search field surface
        // (spanning leading search icon, input, and trailing type filter) stands out cleanly.
        var searchContainerBgArgb = isDark
            ? TagChipPalette.CompositeOver(0x18FF_FFFFu, _palette.Scheme.SurfaceContainerHighest)
            : _palette.Scheme.SurfaceContainerHighest;
        SearchBoxContainer.Background = ThemeBrushHelper.BrushFromArgb(searchContainerBgArgb);
        var onSurfaceBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        var placeholderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.50);
        SearchBox.Foreground = onSurfaceBrush;
        SearchBox.PlaceholderForeground = placeholderBrush;
        SearchBox.Resources["TextControlForeground"] = onSurfaceBrush;
        SearchBox.Resources["TextControlForegroundPointerOver"] = onSurfaceBrush;
        SearchBox.Resources["TextControlForegroundFocused"] = onSurfaceBrush;
        SearchBox.Resources["TextControlPlaceholderForeground"] = placeholderBrush;
        SearchBox.Resources["TextControlPlaceholderForegroundPointerOver"] = placeholderBrush;
        SearchBox.Resources["TextControlPlaceholderForegroundFocused"] = placeholderBrush;
        var hoverBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
        var pressedBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.14);
        var primaryBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        var onPrimaryBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary);

        TypeFilterButton.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
        TypeFilterButton.Resources["ButtonBackgroundPressed"] = pressedBrush;
        SettingsButton.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
        SettingsButton.Resources["ButtonBackgroundPressed"] = pressedBrush;
        PortableUpdateButton.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
        PortableUpdateButton.Resources["ButtonBackgroundPressed"] = pressedBrush;

        SearchLeadingIcon.Foreground = primaryBrush;
        TypeFilterIcon.Foreground = primaryBrush;
        SettingsIcon.Foreground = primaryBrush;
        PortableUpdateIcon.Foreground = primaryBrush;
        PortableUpdateLabel.Foreground = primaryBrush;
        PortableUpdateLabel.Text = _localeStore.T("update_now");

        // 1:1 Kotlin KeyboardView.kt + macOS QuickPasteKeycapButton styling
        var keycapBg = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest);
        var keycapHoverBg = ThemeBrushHelper.BrushFromArgb(
            TagChipPalette.CompositeOver(
                TagChipPalette.WithAlpha(_palette.Scheme.OnSurface, 0.06),
                _palette.Scheme.SurfaceContainerHighest));
        var keycapPressedBg = ThemeBrushHelper.BrushFromArgb(
            TagChipPalette.CompositeOver(
                TagChipPalette.WithAlpha(_palette.Scheme.OnSurface, 0.12),
                _palette.Scheme.SurfaceContainerHighest));
        var keycapBorder = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant);
        StyleKeycapButton(QuickPasteEnterButton, keycapBg, keycapHoverBg, keycapPressedBg, keycapBorder, onSurfaceBrush);
        StyleKeycapButton(QuickPasteDoubleClickButton, keycapBg, keycapHoverBg, keycapPressedBg, keycapBorder, onSurfaceBrush);
        QuickPasteSlashLabel.Foreground = onSurfaceBrush;

        // 1:1 Kotlin SideSearchInputView.kt + macOS cancelCutPill styling
        CancelCutButton.Background = primaryBrush;
        CancelCutButton.Foreground = onPrimaryBrush;
        CancelCutButton.Resources["ButtonBackground"] = primaryBrush;
        CancelCutButton.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.90);
        CancelCutButton.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.80);
        CancelCutButton.Resources["ButtonForeground"] = onPrimaryBrush;
        CancelCutButton.Resources["ButtonForegroundPointerOver"] = onPrimaryBrush;
        CancelCutButton.Resources["ButtonForegroundPressed"] = onPrimaryBrush;
        CancelCutIcon.Foreground = onPrimaryBrush;
        CancelCutLabel.Foreground = onPrimaryBrush;

        PasteToLabel.Foreground = onSurfaceBrush;
        if (_loadingMoreRing is not null)
        {
            _loadingMoreRing.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnBackground, 0.50);
        }

        var fontUri = _settingsStore.Snapshot.Font;
        ThemeBrushHelper.ApplyFontFamily(SearchBox, fontUri);
        ThemeBrushHelper.ApplyFontFamily(PasteToLabel, fontUri);
        ThemeBrushHelper.ApplyFontFamily(QuickPasteSlashLabel, fontUri);
        ThemeBrushHelper.ApplyFontFamily(QuickPasteDoubleClickButton, fontUri);
        ThemeBrushHelper.ApplyFontFamily(PortableUpdateLabel, fontUri);
        ThemeBrushHelper.ApplyFontFamily(SyncUnavailableLabel, fontUri);
        ThemeBrushHelper.ApplyFontFamily(CancelCutLabel, fontUri);
        ThemeBrushHelper.ApplyFontFamily(EmptyStateText, fontUri);
        ThemeBrushHelper.ApplyFontFamily(ClearFiltersButton, fontUri);
        _searchToastOverlay.UpdateAppearance(_palette, fontUri);
        CardStripScrollbar.UpdateTheme(_palette);
        _pastePanelController.ApplyAppearance(_palette, fontUri);
        _bubbleWindow?.ApplyAppearance(_palette, fontUri);
        if (_bubbleWindow is { IsWindowVisible: true })
        {
            SyncBubbleAnchor();
        }
        if (_trayGuideWindow is { IsWindowVisible: true })
        {
            _trayGuideWindow.ApplyAppearance(_palette, fontUri);
        }

        SearchBox.PlaceholderText = _localeStore.T("search_clipboard");
        QuickPasteDoubleClickButton.Content = _localeStore.T("double_click");
        CancelCutLabel.Text = _localeStore.T("cancel_cut");
        ClearFiltersButton.Content = _localeStore.T("clear_filters");
        ToolTipService.SetToolTip(ToStartButton, _localeStore.T("scroll_to_top"));
        _tutorialButton?.UpdateVisuals(_localeStore.T("getting_started"), _palette, fontUri);
        UpdateTutorialButtonVisibility();
        UpdatePortableUpdateButtonVisibility();
        UpdateSyncUnavailableIndicator();
        UpdateToStartVisuals();
        UpdateEmptyStateVisuals();
        UpdateTargetAppBanner();
        UpdateSearchBoxIndicator();
        UpdateFocusRingVisuals();
        if (_historyStore.IsTypeMenuOpen)
        {
            OpenTypeFilterPopup(resetHighlight: false);
        }
        RebuildTagBar(forceRebuild: true);
        RebuildCardStrip(forceRebind: true);
    }

    private static void StyleKeycapButton(
        Button button,
        Brush background,
        Brush hoverBackground,
        Brush pressedBackground,
        Brush borderBrush,
        Brush foreground)
    {
        button.Background = background;
        button.BorderBrush = borderBrush;
        button.Foreground = foreground;
        button.Resources["ButtonBackground"] = background;
        button.Resources["ButtonBackgroundPointerOver"] = hoverBackground;
        button.Resources["ButtonBackgroundPressed"] = pressedBackground;
        button.Resources["ButtonBorderBrush"] = borderBrush;
        button.Resources["ButtonBorderBrushPointerOver"] = borderBrush;
        button.Resources["ButtonBorderBrushPressed"] = borderBrush;
        button.Resources["ButtonForeground"] = foreground;
        button.Resources["ButtonForegroundPointerOver"] = foreground;
        button.Resources["ButtonForegroundPressed"] = foreground;
    }

    private void UpdateToStartVisuals()
    {
        var alpha = _isToStartHovered
            ? SearchWindowMetrics.ToStartHoverOpacity
            : SearchWindowMetrics.ToStartIdleOpacity;
        ToStartButton.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.AppBackground, alpha);
        ToStartIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Ui.ImportantColor, alpha);
    }

    private void UpdateSyncUnavailableIndicator()
    {
        if (string.IsNullOrWhiteSpace(_syncUnavailableReason))
        {
            SyncUnavailableBadge.Visibility = Visibility.Collapsed;
            return;
        }

        var title = _localeStore.T("sync_status_disconnected");
        SyncUnavailableBadge.Background = ThemeBrushHelper.BrushFromArgb(_palette.Warning.Container);
        SyncUnavailableIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Warning.Color);
        SyncUnavailableLabel.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Warning.OnContainer);
        SyncUnavailableLabel.Text = title;
        var rootWidth = RootGrid.ActualWidth > 0 ? RootGrid.ActualWidth : 1280.0;
        var (sideWidth, _) = SearchWindowMetrics.TopBarColumnWidths(rootWidth);
        var showLabel = (sideWidth - 32.0) >= 340.0;
        SyncUnavailableLabel.Visibility = showLabel ? Visibility.Visible : Visibility.Collapsed;
        SyncUnavailableBadge.Padding = showLabel ? new Thickness(8, 4, 8, 4) : new Thickness(5);
        ToolTipService.SetToolTip(SyncUnavailableBadge, $"{title}: {_syncUnavailableReason}");
        SyncUnavailableBadge.Visibility = Visibility.Visible;
    }

    private void UpdateTargetAppBanner()
    {
        if (string.IsNullOrWhiteSpace(_previousForegroundAppName))
        {
            LeftTargetPanel.Visibility = Visibility.Collapsed;
            return;
        }

        PasteToLabel.Text = $"{_localeStore.T("paste_to")} {_previousForegroundAppName}";
        LeftTargetPanel.Visibility = Visibility.Visible;
    }

    private void RootGrid_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        var (_, searchWidth) = SearchWindowMetrics.TopBarColumnWidths(e.NewSize.Width);
        CenterSearchColumn.Width = new GridLength(searchWidth);
        UpdateSyncUnavailableIndicator();
        if (_bubbleWindow is { IsWindowVisible: true })
        {
            SyncBubbleAnchor();
        }
        if (TypeFilterPopup.IsOpen && TypeFilterPopup.Child is FrameworkElement menuRoot)
        {
            PositionTypeFilterPopup(menuRoot);
        }
    }

    private void OnSettingsChanged()
    {
        PositionBottomDockedOnActiveMonitor(useWindowMonitor: _isPanelVisible || _isShowingHeightPreview);
        ApplyThemeAndLocaleVisuals();
        SyncPastePanelSettings();
    }

    private void OnSharedSettingsChanged(SettingsSnapshot _)
    {
        PositionBottomDockedOnActiveMonitor(useWindowMonitor: _isPanelVisible || _isShowingHeightPreview);
        ApplyThemeAndLocaleVisuals();
        SyncPastePanelSettings();
    }

    private void SyncPastePanelSettings()
    {
        if (_isQuitting || !_settingsStore.IsAttached)
        {
            return;
        }

        var snap = _settingsStore.Snapshot;
        _pastePanelController.ApplySettings(
            showButton: snap.ShowPastePanelButton,
            buttonSize: snap.PastePanelButtonSize,
            palette: _palette,
            fontUri: snap.Font);
    }

    private void OnLocaleChanged(LocaleSnapshot snapshot)
    {
        ApplyThemeAndLocaleVisuals();
        _historyStore.RefreshRelativeTimes();
        _notificationStore.RefreshSavedNotificationsLocalizationAndTimes();
    }

    private void OnRelativeTimesChanged()
    {
        foreach (var kv in _cardControlsById)
        {
            kv.Value.UpdateRelativeTime(_historyStore.GetRelativeTimeLabel(kv.Key));
        }
    }

    private void OnHistoryStateChanged()
    {
        if (_isQuitting)
        {
            return;
        }

        TypeFilterIcon.Icon = ThemeBrushHelper.IconForKind(_historyStore.SelectedKind);
        CancelCutButton.Visibility = _historyStore.PendingCutPasteId.HasValue
            ? Visibility.Visible
            : Visibility.Collapsed;

        UpdateFocusRingVisuals();
        if (TypeFilterPopup.IsOpen && _historyStore.FocusedZone != SearchFocusZone.TypeFilter)
        {
            CloseTypeFilterPopup(updateStore: true, restoreSearchFocus: false);
        }
        RebuildTagBar();
        RebuildCardStrip(forceRebind: false);

        if (!string.IsNullOrEmpty(_historyStore.LastError))
        {
            var canRetryLoadMore = _historyStore.IsAutoLoadMorePaused;
            ShowNotice(
                _historyStore.LastError,
                InfoBarSeverity.Error,
                actionLabel: canRetryLoadMore ? _localeStore.T("retry") : null,
                onAction: canRetryLoadMore ? RetryLoadMore : null);
            _isShowingLoadMoreErrorNotice = canRetryLoadMore;
        }
        else if (_isShowingLoadMoreErrorNotice)
        {
            CloseNoticeBanner();
        }

        var isEmpty = _historyStore.Items.Count == 0;
        if (isEmpty)
        {
            CardStripScrollbar.ResetVisibility();
            ToStartButton.Visibility = Visibility.Collapsed;
        }
        UpdateEmptyStateVisuals();
    }

    private void UpdateEmptyStateVisuals()
    {
        if (_lifecycle.ActiveHost is null)
        {
            EmptyStateIcon.Visibility = Visibility.Collapsed;
            ClearFiltersButton.Visibility = Visibility.Collapsed;
            EmptyStateText.Text = _localeStore.T("starting_crosspaste");
            EmptyStateText.FontSize = 14;
            EmptyStateText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.MutedText);
            EmptyStatePanel.Visibility = Visibility.Visible;
            return;
        }

        var isEmpty = _historyStore.Items.Count == 0;
        EmptyStatePanel.Visibility = isEmpty ? Visibility.Visible : Visibility.Collapsed;
        if (!isEmpty)
        {
            return;
        }

        if (_historyStore.HasActiveFilters)
        {
            EmptyStateIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant);
            EmptyStateIcon.Visibility = Visibility.Visible;
            EmptyStateText.Text = _localeStore.T("no_matching_items");
            EmptyStateText.FontSize = 14;
            EmptyStateText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant);
            ClearFiltersButton.Content = _localeStore.T("clear_filters");
            ClearFiltersButton.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
            ClearFiltersButton.Visibility = Visibility.Visible;
        }
        else
        {
            // 1:1 with Kotlin PasteEmptyScreenView.kt: centered titleLarge (22 epx) onSurface text, no icon
            EmptyStateIcon.Visibility = Visibility.Collapsed;
            ClearFiltersButton.Visibility = Visibility.Collapsed;
            EmptyStateText.Text = _localeStore.T("no_pasteboard_activity_detected_yet");
            EmptyStateText.FontSize = 22;
            EmptyStateText.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        }
    }

    private void ClearFiltersButton_Click(object sender, RoutedEventArgs e)
    {
        _searchImeGuard.Reset();
        _suppressSearchTextChanged = true;
        try
        {
            SearchBox.Text = string.Empty;
        }
        finally
        {
            _suppressSearchTextChanged = false;
        }
        UpdateSearchCaretState();
        _historyStore.ClearFilters();
        FocusSearchInput();
    }

    private void UpdateFocusRingVisuals()
    {
        var ringBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        var transparent = new SolidColorBrush(Colors.Transparent);

        TypeFilterRingBorder.BorderBrush = _historyStore.FocusedZone == SearchFocusZone.TypeFilter
            ? ringBrush
            : transparent;
        SettingsRingBorder.BorderBrush = _historyStore.FocusedZone == SearchFocusZone.Settings
            ? ringBrush
            : transparent;
    }

    private void ShowNotice(
        string message,
        InfoBarSeverity severity,
        string? actionLabel = null,
        Action? onAction = null)
    {
        _isShowingLoadMoreErrorNotice = false;
        NoticeBanner.Severity = severity;
        NoticeBanner.Message = message;
        if (!string.IsNullOrEmpty(actionLabel) && onAction is not null)
        {
            var actionButton = new Button { Content = actionLabel };
            actionButton.Click += (_, _) => onAction();
            NoticeBanner.ActionButton = actionButton;
        }
        else
        {
            NoticeBanner.ActionButton = null;
        }
        NoticeBanner.IsOpen = true;
    }

    private void CloseNoticeBanner()
    {
        _isShowingLoadMoreErrorNotice = false;
        NoticeBanner.ActionButton = null;
        NoticeBanner.IsOpen = false;
    }

    private void RetryLoadMore()
    {
        CloseNoticeBanner();
        _ = _historyStore.LoadMoreAsync(allowRetryFailedCursor: true);
    }

    private void QuickPasteKeycap_Click(object sender, RoutedEventArgs e)
    {
        if (_historyStore.HasCurrentGenerationResults)
        {
            var selectedIds = _historyStore.SelectedPasteIds;
            if (selectedIds.Count > 0)
            {
                TriggerSequentialPaste(selectedIds.ToArray(), PasteWriteMode.Default);
            }
        }
    }

    private void TypeFilterButton_Click(object sender, RoutedEventArgs e)
    {
        if (TypeFilterPopup.IsOpen)
        {
            CloseTypeFilterPopup(restoreSearchFocus: true);
        }
        else
        {
            _historyStore.FocusedZone = SearchFocusZone.TypeFilter;
            CardStripScrollViewer.Focus(FocusState.Programmatic);
            OpenTypeFilterPopup(resetHighlight: true);
        }
    }

    private void CancelCutButton_Click(object sender, RoutedEventArgs e)
    {
        _ = _historyStore.CancelCutAsync();
    }

    private void SettingsButton_Click(object sender, RoutedEventArgs e)
    {
        OpenSettingsPlaceholder();
    }

    private void OpenSettingsPlaceholder()
    {
        if (_isPanelVisible)
        {
            HidePanel(restorePreviousFocus: false);
        }
        OpenManagementWindow(MainWindowRoute.Settings);
    }
}
