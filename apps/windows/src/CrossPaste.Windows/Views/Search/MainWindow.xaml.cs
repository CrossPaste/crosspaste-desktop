using System.Diagnostics;
using System.Numerics;
using System.Text;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Microsoft.UI.Xaml.Shapes;
using Windows.Graphics;
using Windows.System;
using Windows.UI.Core;
using Windows.UI.ViewManagement;
using WinRT.Interop;

namespace CrossPaste.Windows;

public sealed partial class MainWindow : Window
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

    private readonly Dictionary<long, PasteCardControl> _cardControlsById = new();
    private readonly List<long> _renderedCardIds = new();
    private readonly Stack<PasteCardControl> _recycledCardPool = new();
    private const int MaxRecycledCards = 8;
    private CardStripVirtualWindow _renderedVirtualWindow;
    private double _renderedVirtualCardSize;

    private readonly HorizontalWheelScrollTranslator _wheelScrollTranslator = new();
    private bool _isSmoothWheelAnimating;
    private double _smoothWheelTargetOffset;
    private double _smoothWheelLastAppliedOffset;
    private long _smoothWheelLastFrameTicks;

    private readonly nint _hwnd;
    private readonly uint _taskbarCreatedMsg;
    private CrossPasteMainWindow? _managementWindow;
    private BubbleEditorWindow? _bubbleWindow;
    private long? _activeBubblePasteId;
    private nint _previousForegroundHwnd;
    private string? _previousForegroundAppName;
    private readonly PreviousAppFocusTracker _focusTracker = new();
    private long _panelSessionId;
    private bool _isPanelVisible;
    private bool _isShowingHeightPreview;
    private bool _isDetailDialogOpen;
    private bool _isColorPickerOpen;
    private bool _isCardDragActive;
    private bool _firstLaunchCompleted;
    private readonly FirstLaunchTrayGuideState _trayGuideState = new();
    private TrayGuideBubbleWindow? _trayGuideWindow;
    private CancellationTokenSource? _trayGuideScheduleCts;
    private TutorialButtonControl? _tutorialButton;
    private double? _previewWindowHeight;
    private long _lastTaskbarDeactivateHideTickMs;
    private bool _trayDownDismissedPanel;
    private const long TrayDeactivateSuppressWindowMs = 350;
    private bool _platformHooksInstalled;
    private bool _trayIconAdded;
    private bool _isQuitting;
    private int _hostShutdownCompleted;
    private bool _suppressSearchTextChanged;
    private bool _renderedHasMoreSlot;
    private bool _isShowingLoadMoreErrorNotice;
    private Grid? _loadingMoreSlot;
    private ProgressRing? _loadingMoreRing;
    private ulong _renderedGeneration;
    private int _lastScrolledSelectionToken;
    private const double PanelSlideInDurationSeconds = 0.15;
    private Storyboard? _cardRemovalSlideStoryboard;
    private TranslateTransform? _panelSlideInTransform;
    private bool _panelSlideInActive;
    private bool _hasSlideInWindowRegion;
    private long _panelSlideInStartTimestamp;
    private double _panelSlideInStartOffsetY;
    private int _panelSlideInPixelWidth;
    private int _panelSlideInPixelHeight;
    private int _lastSlideInRegionTopPx = -1;
    private PixelRect _lastDockedPixelRect;
    private readonly List<PasteCardControl> _animatingSlideCards = new();
    private bool _isToStartHovered;
    private string? _syncUnavailableReason;
    private double _appliedWindowHeight = SearchWindowMetrics.DefaultHeight;
    private ThemeMode _appliedThemeMode = ThemeMode.System;
    private bool _appliedIsDark;
    private string _trayTooltip = "CrossPaste";
    private ThemePalette _palette;
    private readonly List<TypeFilterRowVisual> _typeFilterRows = new();
    private readonly SearchImeCompositionGuard _searchImeGuard = new();
    private bool _isSearchBoxFocused;
    private string? _lastTagBarSignature;
    private Action? _commitActiveInlineTagEdit;

    // Tag bar 200 ms press-and-hold drag reorder state (1:1 with Kotlin SearchTagsView.kt)
    private readonly TagDragReorderState _tagDragState = new();
    private readonly Dictionary<long, Border> _tagChipWrappersById = new();
    private readonly Dictionary<long, Border> _tagChipInnersById = new();
    private long? _tagPressCandidateId;
    private uint _tagPressPointerId;
    private Pointer? _tagPressPointer;
    private double _tagPressStartX;
    private double _tagLastPointerX;
    private Microsoft.UI.Dispatching.DispatcherQueueTimer? _tagLongPressTimer;
    private bool _suppressNextTagTap;
    private Brush? _tagDragSavedChipBackground;

    private sealed record TypeFilterRowVisual(
        Border HighlightRing,
        Button RowButton,
        PasteKind? Choice,
        bool IsSelected);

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

    private void MainWindow_Activated(object sender, Microsoft.UI.Xaml.WindowActivatedEventArgs args)
    {
        if (args.WindowActivationState == WindowActivationState.Deactivated)
        {
            _historyStore.ShowTop9Badges = false;
            if (_historyStore.IsTypeMenuOpen)
            {
                CloseTypeFilterPopup();
            }
        }
    }

    public void InitializeHost()
    {
        _lifecycle.Start(OnLifecycleStateChanged);
    }

    public void ShowPanel()
    {
        DismissFirstLaunchTrayGuide();
        _pasteController.CancelPendingSequence();
        CancelActiveTagDrag();
        _isCardDragActive = false;

        Interlocked.Increment(ref _panelSessionId);
        _isShowingHeightPreview = false;
        _previewWindowHeight = null;
        _trayDownDismissedPanel = false;
        _lastTaskbarDeactivateHideTickMs = 0;

        var currentForeground = Win32Interop.GetForegroundWindow();
        var resolvedTarget = _focusTracker.ResolveTargetForPanelOpen(
            Win32Interop.InspectForegroundWindow(currentForeground),
            Win32Interop.InspectForegroundWindow);
        _previousForegroundHwnd = resolvedTarget;
        _previousForegroundAppName = resolvedTarget != 0
            ? Win32Interop.GetWindowAppName(resolvedTarget)
            : null;

        if (_lifecycle.ActiveHost is ICrossPasteHost host)
        {
            if (!_historyStore.IsAttached)
            {
                _historyStore.Attach(host);
            }
            _historyStore.ResetForWindowOpen();
        }

        // Apply saved height and theme after HistoryStore.Attach loads initial settings.
        CloseTypeFilterPopup(updateStore: false);
        Win32Interop.ApplyBorderlessSearchWindowStyle(_hwnd);
        PositionBottomDockedOnActiveMonitor();
        var expectedIsDark = ThemePaletteHelper.ResolveIsDark(
            EffectiveThemeMode,
            _systemThemeMonitor.QueryIsSystemDark());
        if (Math.Abs(_appliedWindowHeight - EffectiveSearchWindowHeight) > 0.01
            || _appliedThemeMode != EffectiveThemeMode
            || _appliedIsDark != expectedIsDark)
        {
            ApplyThemeAndLocaleVisuals();
        }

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

        StopCardRemovalSlideAnimation();
        StopSmoothWheelAnimation();
        _wheelScrollTranslator.Reset();
        _lastScrolledSelectionToken = _historyStore.SelectionScrollToken;
        _isToStartHovered = false;
        UpdateToStartVisuals();
        ToStartButton.Visibility = Visibility.Collapsed;
        UpdateTargetAppBanner();
        UpdateTutorialButtonVisibility();
        UpdatePortableUpdateButtonVisibility();
        CardStripScrollViewer.ChangeView(0, null, null, disableAnimation: true);
        CardStripScrollbar.ResetVisibility();

        var wasVisible = _isPanelVisible;
        StopPanelSlideInAnimation();
        var shouldAnimateSlideIn = !wasVisible
            && ShouldAnimateSearchWindowOpen()
            && _lastDockedPixelRect.Width > 0
            && _lastDockedPixelRect.Height > 0;
        if (shouldAnimateSlideIn)
        {
            var transform = EnsurePanelSlideInTransform();
            transform.Y = EffectiveSearchWindowHeight;
            if (Win32Interop.ApplyBottomRevealRegion(
                _hwnd,
                _lastDockedPixelRect.Width,
                _lastDockedPixelRect.Height,
                _lastDockedPixelRect.Height))
            {
                _hasSlideInWindowRegion = true;
                _lastSlideInRegionTopPx = _lastDockedPixelRect.Height;
            }
        }

        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwShow);
        Activate();
        Win32Interop.SetForegroundWindow(_hwnd);
        if (EffectiveSearchWindowCoverTaskbar)
        {
            Win32Interop.PromoteTopMost(_hwnd);
        }
        _isPanelVisible = true;
        UpdateCardControlsPanelVisibility(true);
        if (shouldAnimateSlideIn)
        {
            StartPanelSlideInAnimation(EffectiveSearchWindowHeight, _lastDockedPixelRect);
        }
        FocusSearchInput();
    }

    private bool EffectiveEnableSearchWindowAnimation =>
        _settingsStore.IsAttached
            ? _settingsStore.Snapshot.EnableSearchWindowAnimation
            : _historyStore.EnableSearchWindowAnimation;

    private bool ShouldAnimateSearchWindowOpen()
    {
        if (!EffectiveEnableSearchWindowAnimation)
        {
            return false;
        }
        try
        {
            return new UISettings().AnimationsEnabled;
        }
        catch
        {
            return true;
        }
    }

    private TranslateTransform EnsurePanelSlideInTransform()
    {
        if (_panelSlideInTransform is null)
        {
            _panelSlideInTransform = new TranslateTransform();
            RootGrid.RenderTransform = _panelSlideInTransform;
        }
        return _panelSlideInTransform;
    }

    private void StartPanelSlideInAnimation(double startOffsetY, PixelRect targetPixelRect)
    {
        var transform = EnsurePanelSlideInTransform();
        transform.Y = startOffsetY;

        _panelSlideInStartOffsetY = startOffsetY;
        _panelSlideInPixelWidth = targetPixelRect.Width;
        _panelSlideInPixelHeight = targetPixelRect.Height;
        _panelSlideInStartTimestamp = Stopwatch.GetTimestamp();
        if (!_panelSlideInActive)
        {
            _panelSlideInActive = true;
            CompositionTarget.Rendering += OnPanelSlideInRendering;
        }
    }

    private void OnPanelSlideInRendering(object? sender, object e)
    {
        if (!_panelSlideInActive || !_isPanelVisible || _isQuitting)
        {
            StopPanelSlideInAnimation();
            return;
        }

        var elapsedSeconds = Stopwatch.GetElapsedTime(_panelSlideInStartTimestamp).TotalSeconds;
        var rawProgress = Math.Clamp(elapsedSeconds / PanelSlideInDurationSeconds, 0.0, 1.0);
        if (rawProgress >= 1.0)
        {
            StopPanelSlideInAnimation();
            return;
        }

        // CubicEase EaseOut: eased = 1 - (1 - t)^3, so remaining offset fraction is (1 - t)^3.
        var inv = 1.0 - rawProgress;
        var remaining = inv * inv * inv;

        var transform = EnsurePanelSlideInTransform();
        transform.Y = _panelSlideInStartOffsetY * remaining;

        var topPx = Math.Clamp((int)Math.Round(_panelSlideInPixelHeight * remaining), 0, _panelSlideInPixelHeight);
        if (topPx != _lastSlideInRegionTopPx
            && Win32Interop.ApplyBottomRevealRegion(
                _hwnd,
                _panelSlideInPixelWidth,
                _panelSlideInPixelHeight,
                topPx))
        {
            _hasSlideInWindowRegion = true;
            _lastSlideInRegionTopPx = topPx;
        }
    }

    private void StopPanelSlideInAnimation()
    {
        if (_panelSlideInActive)
        {
            _panelSlideInActive = false;
            CompositionTarget.Rendering -= OnPanelSlideInRendering;
        }
        if (_panelSlideInTransform is not null)
        {
            _panelSlideInTransform.Y = 0.0;
        }
        _lastSlideInRegionTopPx = -1;
        if (_hasSlideInWindowRegion)
        {
            _hasSlideInWindowRegion = false;
            Win32Interop.ClearWindowRegion(_hwnd);
        }
    }

    public void HidePanel(bool restorePreviousFocus)
    {
        HidePanelCore(restorePreviousFocus, endSession: true);
    }

    private void HidePanelCore(bool restorePreviousFocus, bool endSession)
    {
        PrepareHidePanelState(endSession);

        if (restorePreviousFocus)
        {
            RestoreForegroundWindow(_previousForegroundHwnd);
        }

        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
    }

    private void PrepareHidePanelState(bool endSession)
    {
        if (endSession)
        {
            Interlocked.Increment(ref _panelSessionId);
        }

        FlushPendingInlineEdits();
        CancelActiveTagDrag();
        _searchImeGuard.Reset();
        _isCardDragActive = false;
        _bubbleWindow?.HideBubble(restoreSearchFocus: false);
        CloseTypeFilterPopup(updateStore: false);
        _isPanelVisible = false;
        StopPanelSlideInAnimation();
        StopSmoothWheelAnimation();
        _wheelScrollTranslator.Reset();
        UpdateCardControlsPanelVisibility(false);
        TearDownHiddenCardStrip();
        _historyStore.DetachAndClear();
        CardMediaServices.ClearTransientCaches();
        CardImageCache.ClearTransientCaches();
        MemoryPressureReleaser.TryReclaimOnHide(_lifecycle.ActiveHost, MemoryReclaimScope.SearchPanel);
    }

    /// <summary>
    /// Unmounts all materialized cards and drains the recycle pool when the Search Window hides so
    /// offscreen visual subtrees and <c>WriteableBitmap</c> references are eligible for immediate
    /// garbage collection (Windows counterpart of macOS PR #272 immediate search panel teardown).
    /// </summary>
    private void TearDownHiddenCardStrip()
    {
        foreach (var card in _cardControlsById.Values)
        {
            CardStripPanel.Children.Remove(card);
            card.DetachFromStrip();
        }
        _cardControlsById.Clear();

        while (_recycledCardPool.Count > 0)
        {
            var pooled = _recycledCardPool.Pop();
            pooled.DetachFromStrip();
        }
        _recycledCardPool.TrimExcess();
        _renderedVirtualWindow = default;
    }

    private void UpdateCardControlsPanelVisibility(bool isVisible)
    {
        foreach (var card in _cardControlsById.Values)
        {
            card.SetPanelVisibility(isVisible);
        }
        UpdateLoadingMoreRingActivity(new SearchWindowMetrics(EffectiveSearchWindowHeight));
    }

    private void OnSyncProgressChanged()
    {
        foreach (var (pasteId, card) in _cardControlsById)
        {
            card.UpdateSyncProgress(_historyStore.GetSyncProgress(pasteId));
        }
    }

    private void FlushPendingInlineEdits()
    {
        if (_historyStore.EditingCardTitlePasteId is long editingPasteId
            && _cardControlsById.TryGetValue(editingPasteId, out var editingCard))
        {
            editingCard.CommitInlineTitleEditIfActive();
        }

        var commitTagEdit = _commitActiveInlineTagEdit;
        _commitActiveInlineTagEdit = null;
        commitTagEdit?.Invoke();
    }

    public void TogglePanel()
    {
        if (_isPanelVisible)
        {
            HidePanel(restorePreviousFocus: true);
        }
        else
        {
            ShowPanel();
        }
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

    private void ConfigureSearchWindow()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        if (Win32Interop.ResolveTrayIconPath() is { } iconPath)
        {
            appWindow.SetIcon(iconPath);
        }

        ExtendsContentIntoTitleBar = true;

        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = true;
            presenter.IsResizable = false;
            presenter.IsMinimizable = false;
            presenter.IsMaximizable = false;
            presenter.SetBorderAndTitleBar(hasBorder: false, hasTitleBar: false);
        }

        if (Win32Interop.SupportsWindows11Blur && DesktopAcrylicController.IsSupported())
        {
            SystemBackdrop = new DesktopAcrylicBackdrop();
        }

        Win32Interop.ApplyBorderlessSearchWindowStyle(_hwnd);
        PositionBottomDockedOnActiveMonitor();

        appWindow.Closing += (_, args) =>
        {
            if (!_isQuitting)
            {
                args.Cancel = true;
                HidePanel(restorePreviousFocus: true);
            }
        };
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

    private void PositionBottomDockedOnActiveMonitor(bool useWindowMonitor = false)
    {
        if (_panelSlideInActive || _hasSlideInWindowRegion)
        {
            StopPanelSlideInAnimation();
        }
        var (monitorBounds, workArea, dpiScale) = useWindowMonitor
            ? Win32Interop.GetMonitorMetricsForWindow(_hwnd)
            : Win32Interop.GetActiveMonitorMetrics(_hwnd);
        var rect = SearchWindowMetrics.BottomDockedPixelRect(
            monitorBounds,
            workArea,
            dpiScale,
            EffectiveSearchWindowHeight,
            coverTaskbar: EffectiveSearchWindowCoverTaskbar);
        _lastDockedPixelRect = rect;

        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);
        appWindow.MoveAndResize(new RectInt32(rect.X, rect.Y, rect.Width, rect.Height));
        if ((_isPanelVisible || _isShowingHeightPreview) && EffectiveSearchWindowCoverTaskbar)
        {
            Win32Interop.PromoteTopMost(_hwnd);
        }
    }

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

    private void HandleSearchWindowDeactivated(long sessionId, nint nextActiveHwnd)
    {
        if (Volatile.Read(ref _panelSessionId) != sessionId)
        {
            return;
        }

        var foreground = Win32Interop.GetForegroundWindow();
        var effectiveTarget = foreground != 0 ? foreground : nextActiveHwnd;
        var managementHwnd = _managementWindow?.Hwnd ?? 0;
        var shouldDismiss = SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: _isPanelVisible,
            isQuitting: _isQuitting,
            isBubbleVisible: _bubbleWindow is { IsWindowVisible: true },
            isDetailDialogOpen: _isDetailDialogOpen,
            searchHwnd: _hwnd,
            managementHwnd: managementHwnd,
            effectiveTargetHwnd: effectiveTarget,
            isTargetOwnedByCurrentProcess: Win32Interop.IsWindowOwnedByCurrentProcess(effectiveTarget),
            isColorPickerOpen: _isColorPickerOpen,
            isCardDragActive: _isCardDragActive);

        if (!shouldDismiss)
        {
            return;
        }

        if (Win32Interop.IsTaskbarOrTrayWindow(effectiveTarget))
        {
            _lastTaskbarDeactivateHideTickMs = Environment.TickCount64;
        }

        HidePanel(restorePreviousFocus: false);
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

    private void RebuildCardStrip(bool forceRebind)
    {
        var metrics = new SearchWindowMetrics(EffectiveSearchWindowHeight);
        var items = _historyStore.Items;
        var showHasMoreSlot = items.Count > 0
            && _historyStore.HasMore
            && !_historyStore.IsAutoLoadMorePaused;

        var currentGeneration = _historyStore.DisplayedGeneration;
        var generationChanged = currentGeneration != _renderedGeneration;

        var nextIds = new List<long>(items.Count);
        for (var i = 0; i < items.Count; i++)
        {
            nextIds.Add(items[i].Id);
        }

        var adjustedScrollOffset = CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            previousIds: _renderedCardIds,
            nextIds: nextIds,
            generationChanged: generationChanged,
            currentHorizontalOffset: CardStripScrollViewer.HorizontalOffset,
            cardSize: metrics.CardSize,
            spacing: SearchWindowMetrics.Padding);

        var removalSlideShifts = adjustedScrollOffset.HasValue
            ? null
            : CardStripViewportAnchor.ComputeRemovalSlideShifts(
                previousIds: _renderedCardIds,
                nextIds: nextIds,
                generationChanged: generationChanged,
                cardSize: metrics.CardSize,
                spacing: SearchWindowMetrics.Padding);

        // Update virtualized Canvas extent without instantiating off-screen cards.
        var totalWidth = CardStripVirtualWindow.ComputeContentWidth(
            items.Count,
            showHasMoreSlot,
            metrics.CardSize,
            SearchWindowMetrics.Padding);
        var totalHeight = metrics.CardSize + SearchWindowMetrics.Padding;
        if (CardStripVirtualWindow.ShouldUpdateDimension(CardStripPanel.Width, totalWidth))
        {
            CardStripPanel.Width = totalWidth;
        }
        if (CardStripVirtualWindow.ShouldUpdateDimension(CardStripPanel.Height, totalHeight))
        {
            CardStripPanel.Height = totalHeight;
        }

        _renderedCardIds.Clear();
        _renderedCardIds.AddRange(nextIds);
        _renderedHasMoreSlot = showHasMoreSlot;
        _renderedGeneration = currentGeneration;

        if (adjustedScrollOffset is double targetOffset)
        {
            StopSmoothWheelAnimation();
            if (targetOffset > CardStripScrollViewer.ScrollableWidth)
            {
                // Flush layout first when prepending while scrolled near the end so ScrollableWidth
                // includes the newly inserted extent before anchoring HorizontalOffset.
                CardStripScrollViewer.UpdateLayout();
            }
            CardStripScrollViewer.ChangeView(targetOffset, null, null, disableAnimation: true);
            if (targetOffset <= 0.5 && ToStartButton.Visibility != Visibility.Collapsed)
            {
                ToStartButton.Visibility = Visibility.Collapsed;
            }
        }

        var effectiveOffset = adjustedScrollOffset ?? CardStripScrollViewer.HorizontalOffset;
        SyncVirtualizedCardStrip(metrics, effectiveOffset, forceRebind);

        var viewportAnchored = adjustedScrollOffset.HasValue;
        var selectionScrollToken = _historyStore.SelectionScrollToken;
        if (!viewportAnchored && selectionScrollToken != _lastScrolledSelectionToken)
        {
            _lastScrolledSelectionToken = selectionScrollToken;
            EnsureSelectedCardVisible(metrics);
        }
        else if (viewportAnchored)
        {
            _lastScrolledSelectionToken = selectionScrollToken;
        }

        if (!viewportAnchored && removalSlideShifts is { Count: > 0 })
        {
            AnimateCardRemovalSlide(removalSlideShifts, metrics);
        }
        else if (viewportAnchored || generationChanged)
        {
            StopCardRemovalSlideAnimation();
        }

        if (_bubbleWindow is { IsWindowVisible: true })
        {
            SyncBubbleAnchor();
        }

        CardStripScrollbar.SyncFromScrollViewer(revealIfOffsetChanged: false);
        CheckAutoPagination(metrics);
    }

    private void SyncVirtualizedCardStrip(
        SearchWindowMetrics metrics,
        double horizontalOffset,
        bool forceRebind)
    {
        var items = _historyStore.Items;
        var showTop9 = _historyStore.ShowTop9Badges;
        var fontUri = _settingsStore.Snapshot.Font;
        var window = CardStripVirtualWindow.Calculate(
            itemCount: items.Count,
            horizontalOffset: horizontalOffset,
            viewportWidth: CardStripScrollViewer.ViewportWidth,
            cardSize: metrics.CardSize,
            spacing: SearchWindowMetrics.Padding);

        var neededIds = new HashSet<long>(window.Count);
        for (var i = window.StartIndex; i < window.EndIndexExclusive; i++)
        {
            neededIds.Add(items[i].Id);
        }

        // Preserve any card currently being inline-edited if it still exists in the list.
        long? preservedEditId = null;
        if (_historyStore.EditingCardTitlePasteId is long editId
            && _cardControlsById.TryGetValue(editId, out var editCard)
            && editCard.IsEditingTitle
            && _renderedCardIds.Contains(editId))
        {
            neededIds.Add(editId);
            preservedEditId = editId;
        }

        // Evict off-screen or deleted cards back into the bounded recycle pool so off-screen
        // ThemeShadow casters, GIFs, WebP timers, and Shimmer animations stay stopped.
        List<long>? evictIds = null;
        foreach (var existingId in _cardControlsById.Keys)
        {
            if (!neededIds.Contains(existingId))
            {
                evictIds ??= new List<long>();
                evictIds.Add(existingId);
            }
        }

        if (evictIds is not null)
        {
            foreach (var evictId in evictIds)
            {
                if (_cardControlsById.Remove(evictId, out var staleControl))
                {
                    var canRecycle = !staleControl.HasActiveTitleEditSession;
                    CardStripPanel.Children.Remove(staleControl);
                    staleControl.DetachFromStrip();
                    if (canRecycle && _recycledCardPool.Count < MaxRecycledCards)
                    {
                        _recycledCardPool.Push(staleControl);
                    }
                }
            }
        }

        // Materialize and position only cards inside the viewport window.
        for (var i = window.StartIndex; i < window.EndIndexExclusive; i++)
        {
            var item = items[i];
            var newlyMounted = false;
            if (!_cardControlsById.TryGetValue(item.Id, out var control))
            {
                if (_recycledCardPool.Count > 0)
                {
                    control = _recycledCardPool.Pop();
                }
                else
                {
                    control = new PasteCardControl(
                        item,
                        i,
                        metrics,
                        _palette,
                        _localeStore,
                        _historyStore.Tags,
                        _historyStore.ConnectedDevices,
                        _cardCallbacks,
                        fontUri: fontUri,
                        shadowReceiver: CardStripShadowReceiver);
                }
                _cardControlsById[item.Id] = control;
                CardStripPanel.Children.Add(control);
                newlyMounted = true;
            }

            Canvas.SetLeft(control, CardStripVirtualWindow.ComputeCardLeft(i, metrics.CardSize, SearchWindowMetrics.Padding));
            Canvas.SetTop(control, 0.0);

            control.BindData(
                item,
                i,
                metrics,
                _palette,
                _localeStore,
                _historyStore.Tags,
                _historyStore.ConnectedDevices,
                isSelected: _historyStore.IsCardSelected(item.Id),
                showTop9: showTop9,
                relativeTime: _historyStore.GetRelativeTimeLabel(item.Id),
                syncProgress: _historyStore.GetSyncProgress(item.Id),
                isPanelVisible: _isPanelVisible,
                fontUri: fontUri,
                forceRebind: forceRebind || newlyMounted);
        }

        if (preservedEditId is long activeEditId
            && !window.Contains(_renderedCardIds.IndexOf(activeEditId))
            && _cardControlsById.TryGetValue(activeEditId, out var preservedCard))
        {
            var editIdx = _renderedCardIds.IndexOf(activeEditId);
            if (editIdx >= 0)
            {
                Canvas.SetLeft(preservedCard, CardStripVirtualWindow.ComputeCardLeft(editIdx, metrics.CardSize, SearchWindowMetrics.Padding));
                Canvas.SetTop(preservedCard, 0.0);
            }
        }

        // Position trailing pagination spinner slot and keep ProgressRing idle while off-screen.
        if (_renderedHasMoreSlot)
        {
            EnsureLoadingMoreSlot(metrics);
            if (!CardStripPanel.Children.Contains(_loadingMoreSlot!))
            {
                CardStripPanel.Children.Add(_loadingMoreSlot!);
            }
            Canvas.SetLeft(
                _loadingMoreSlot!,
                CardStripVirtualWindow.ComputeCardLeft(items.Count, metrics.CardSize, SearchWindowMetrics.Padding));
            Canvas.SetTop(_loadingMoreSlot!, 0.0);
        }
        else if (_loadingMoreSlot is not null)
        {
            if (_loadingMoreRing is not null)
            {
                _loadingMoreRing.IsActive = false;
            }
            CardStripPanel.Children.Remove(_loadingMoreSlot);
        }

        _renderedVirtualWindow = window;
        _renderedVirtualCardSize = metrics.CardSize;
        UpdateLoadingMoreRingActivity(metrics);
    }

    private void UpdateLoadingMoreRingActivity(SearchWindowMetrics metrics)
    {
        if (_loadingMoreRing is null)
        {
            return;
        }
        if (!_isPanelVisible || !_renderedHasMoreSlot)
        {
            if (_loadingMoreRing.IsActive)
            {
                _loadingMoreRing.IsActive = false;
            }
            return;
        }
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        var stride = metrics.CardSize + SearchWindowMetrics.Padding;
        var remainingPx = CardStripScrollViewer.ScrollableWidth - CardStripScrollViewer.HorizontalOffset;
        var nearEnd = viewportWidth > 0 && remainingPx <= viewportWidth + stride;
        if (_loadingMoreRing.IsActive != nearEnd)
        {
            _loadingMoreRing.IsActive = nearEnd;
        }
    }

    private void StopCardRemovalSlideAnimation()
    {
        if (_cardRemovalSlideStoryboard is not null)
        {
            var sb = _cardRemovalSlideStoryboard;
            _cardRemovalSlideStoryboard = null;
            sb.Stop();
        }
        foreach (var card in _animatingSlideCards)
        {
            if (card.RenderTransform is TranslateTransform tt)
            {
                tt.X = 0;
            }
            card.RenderTransform = null;
        }
        _animatingSlideCards.Clear();
    }

    private void AnimateCardRemovalSlide(
        Dictionary<long, double> slideShiftsById,
        SearchWindowMetrics metrics)
    {
        StopCardRemovalSlideAnimation();
        if (slideShiftsById.Count == 0 || !new UISettings().AnimationsEnabled)
        {
            return;
        }

        var stride = Math.Max(1.0, metrics.CardSize + SearchWindowMetrics.Padding);
        var viewportLeft = CardStripScrollViewer.HorizontalOffset;
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        var minVisibleIdx = viewportWidth > 0
            ? Math.Max(0, (int)Math.Floor(viewportLeft / stride) - 1)
            : 0;
        var maxVisibleIdx = viewportWidth > 0
            ? Math.Min(_renderedCardIds.Count - 1, (int)Math.Ceiling((viewportLeft + viewportWidth) / stride) + 2)
            : Math.Min(_renderedCardIds.Count - 1, 12);

        var storyboard = new Storyboard();
        var duration = new Duration(TimeSpan.FromMilliseconds(220));
        var animatedAny = false;

        for (var idx = minVisibleIdx; idx <= maxVisibleIdx; idx++)
        {
            var id = _renderedCardIds[idx];
            if (!slideShiftsById.TryGetValue(id, out var startOffsetX) || Math.Abs(startOffsetX) < 0.5)
            {
                continue;
            }
            if (!_cardControlsById.TryGetValue(id, out var control))
            {
                continue;
            }

            var transform = new TranslateTransform { X = startOffsetX };
            control.RenderTransform = transform;
            _animatingSlideCards.Add(control);

            var anim = new DoubleAnimation
            {
                From = startOffsetX,
                To = 0.0,
                Duration = duration,
                EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut },
                EnableDependentAnimation = true,
            };
            Storyboard.SetTarget(anim, transform);
            Storyboard.SetTargetProperty(anim, "X");
            storyboard.Children.Add(anim);
            animatedAny = true;
        }

        if (!animatedAny)
        {
            _animatingSlideCards.Clear();
            return;
        }

        storyboard.Completed += (_, _) =>
        {
            if (ReferenceEquals(_cardRemovalSlideStoryboard, storyboard))
            {
                StopCardRemovalSlideAnimation();
            }
        };
        _cardRemovalSlideStoryboard = storyboard;
        storyboard.Begin();
    }

    private void EnsureLoadingMoreSlot(SearchWindowMetrics metrics)
    {
        if (_loadingMoreSlot is null || _loadingMoreRing is null)
        {
            _loadingMoreRing = new ProgressRing
            {
                IsActive = false,
                Width = 32,
                Height = 32,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnBackground, 0.50),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            };
            _loadingMoreSlot = new Grid
            {
                Width = metrics.CardSize,
                Height = metrics.CardSize,
                Children = { _loadingMoreRing },
            };
        }
        else
        {
            _loadingMoreSlot.Width = metrics.CardSize;
            _loadingMoreSlot.Height = metrics.CardSize;
            _loadingMoreRing.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnBackground, 0.50);
        }
    }

    private void CheckAutoPagination(SearchWindowMetrics metrics)
    {
        if (!_historyStore.HasMore || _historyStore.IsLoadingMore || _historyStore.IsAutoLoadMorePaused)
        {
            return;
        }
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        var contentWidth = CardStripVirtualWindow.ComputeContentWidth(
            _historyStore.Items.Count,
            _renderedHasMoreSlot,
            metrics.CardSize,
            SearchWindowMetrics.Padding);
        if (CardStripVirtualWindow.ShouldTriggerPagination(
            horizontalOffset: CardStripScrollViewer.HorizontalOffset,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth,
            hasMore: _historyStore.HasMore))
        {
            _ = _historyStore.LoadMoreAsync(allowRetryFailedCursor: false);
        }
    }

    private void EnsureSelectedCardVisible(SearchWindowMetrics metrics)
    {
        if (_historyStore.PrimaryScrollTargetPasteId is not long selectedId)
        {
            return;
        }

        var idx = _renderedCardIds.IndexOf(selectedId);
        if (idx < 0)
        {
            return;
        }

        var stride = metrics.CardSize + SearchWindowMetrics.Padding;
        var cardLeft = SearchWindowMetrics.Padding + idx * stride;
        var cardRight = cardLeft + metrics.CardSize;
        var viewportLeft = CardStripScrollViewer.HorizontalOffset;
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        if (viewportWidth <= 0)
        {
            return;
        }

        if (cardLeft < viewportLeft)
        {
            StopSmoothWheelAnimation();
            CardStripScrollViewer.ChangeView(Math.Max(0, cardLeft - SearchWindowMetrics.Padding), null, null);
            CardStripScrollbar.NotifyUserScrolled();
        }
        else if (cardRight > viewportLeft + viewportWidth)
        {
            StopSmoothWheelAnimation();
            CardStripScrollViewer.ChangeView(cardRight - viewportWidth + SearchWindowMetrics.Padding, null, null);
            CardStripScrollbar.NotifyUserScrolled();
        }
    }

    private void RebuildTagBar(bool forceRebuild = false)
    {
        // Never tear down the tag bar while an active press-and-hold drag is holding pointer capture.
        if (_tagDragState.DraggingTagId is not null)
        {
            return;
        }

        var tags = _historyStore.Tags;
        _tagDragState.SyncFromSource(tags);
        var isTagBarFocused = _historyStore.FocusedZone == SearchFocusZone.TagBar;
        var localeSnap = _localeStore.Snapshot;

        var sigBuilder = new StringBuilder(128);
        sigBuilder.Append(_palette.IsDark ? 'D' : 'L')
            .Append('|').Append(localeSnap.Locale)
            .Append('|').Append(localeSnap.Revision)
            .Append('|').Append(_historyStore.SelectedTagId?.ToString() ?? "-")
            .Append('|').Append(isTagBarFocused ? _historyStore.HighlightedTagIndex.ToString() : "-")
            .Append('|').Append(_historyStore.EditingTagId?.ToString() ?? "-")
            .Append('|').Append(_historyStore.DraftNewTag is DraftNewTag d ? $"{d.Name}:{d.Color}" : "-");
        for (var i = 0; i < tags.Count; i++)
        {
            var t = tags[i];
            sigBuilder.Append(';').Append(t.Id).Append(':').Append(t.Color).Append(':').Append(t.Name);
        }

        var nextSig = sigBuilder.ToString();
        if (!forceRebuild && string.Equals(_lastTagBarSignature, nextSig, StringComparison.Ordinal))
        {
            return;
        }
        _lastTagBarSignature = nextSig;

        _commitActiveInlineTagEdit = null;
        _tagChipWrappersById.Clear();
        _tagChipInnersById.Clear();
        TagBarPanel.Children.Clear();

        for (var i = 0; i < tags.Count; i++)
        {
            var tag = tags[i];
            var isSelected = _historyStore.SelectedTagId == tag.Id;
            var isKeyboardHighlighted = isTagBarFocused && _historyStore.HighlightedTagIndex == i;
            var chipPalette = TagChipPalette.Resolve(tag.Color, _palette.IsDark, _palette.Scheme.Surface);

            if (_historyStore.EditingTagId == tag.Id)
            {
                TagBarPanel.Children.Add(BuildInlineTagEditor(tag.Name, chipPalette, onCommit: name =>
                {
                    _ = _historyStore.RenameTagAsync(tag.Id, name);
                }, onCancel: () =>
                {
                    _historyStore.EditingTagId = null;
                }));
                continue;
            }

            TagBarPanel.Children.Add(BuildTagChip(tag, chipPalette, isSelected, isKeyboardHighlighted));
        }

        if (_historyStore.DraftNewTag is DraftNewTag draft)
        {
            var draftPalette = TagChipPalette.Resolve(draft.Color, _palette.IsDark, _palette.Scheme.Surface);
            TagBarPanel.Children.Add(BuildInlineTagEditor(draft.Name, draftPalette, onCommit: name =>
            {
                _ = _historyStore.CommitDraftNewTagAsync(name);
            }, onCancel: () =>
            {
                _historyStore.CancelDraftNewTag();
            }));
        }

        // Trailing '+' pill button (height = 32, minWidth = 44, matching Kotlin AddTagChip)
        var isAddHighlighted = isTagBarFocused && _historyStore.HighlightedTagIndex == tags.Count;
        var addRing = new Border
        {
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(1.5),
            BorderBrush = isAddHighlighted
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                : new SolidColorBrush(Colors.Transparent),
            Child = BuildAddTagButton(),
        };
        TagBarPanel.Children.Add(addRing);
    }

    private UIElement BuildTagChip(
        PasteTagViewModel tag,
        TagChipPalette chipPalette,
        bool isSelected,
        bool isKeyboardHighlighted)
    {
        var edge = isSelected ? TagChipEdge.Selected : TagChipEdge.Rest;
        var fontUri = _settingsStore.Snapshot.Font;
        var accentBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.AccentArgb);
        var dot = new Ellipse
        {
            Width = 8,
            Height = 8,
            Fill = accentBrush,
            VerticalAlignment = VerticalAlignment.Center,
        };
        var label = new TextBlock
        {
            Text = tag.Name,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(chipPalette.ContentArgb),
            VerticalAlignment = VerticalAlignment.Center,
            MaxWidth = 140,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        ThemeBrushHelper.ApplyFontFamily(label, fontUri);

        var content = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        content.Children.Add(dot);
        content.Children.Add(label);

        var lip = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Background = accentBrush,
            Margin = new Thickness(0, 1, 0, -1),
            Opacity = TagChipPalette.LipDepth(edge) > 0 ? 1.0 : 0.0,
            IsHitTestVisible = false,
        };

        var chip = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Padding = new Thickness(12, 0, 12, 0),
            Background = ThemeBrushHelper.BrushFromArgb(isSelected ? chipPalette.SelectedContainerArgb : chipPalette.ContainerArgb),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.BorderArgb(edge)),
            BorderThickness = new Thickness(TagChipPalette.BorderWidth(edge)),
            Child = content,
        };

        var pillHost = new Grid
        {
            Margin = new Thickness(0, 0, 0, 1),
            Children = { lip, chip },
        };

        var capturedId = tag.Id;
        chip.PointerEntered += (_, _) =>
        {
            if (isSelected || _tagDragState.IsDragging(capturedId))
            {
                return;
            }
            chip.BorderBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.BorderArgb(TagChipEdge.Hovered));
            chip.BorderThickness = new Thickness(TagChipPalette.BorderWidth(TagChipEdge.Hovered));
            lip.Opacity = TagChipPalette.LipDepth(TagChipEdge.Hovered) > 0 ? 1.0 : 0.0;
        };
        chip.PointerExited += (_, _) =>
        {
            if (isSelected || _tagDragState.IsDragging(capturedId))
            {
                return;
            }
            chip.BorderBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.BorderArgb(TagChipEdge.Rest));
            chip.BorderThickness = new Thickness(TagChipPalette.BorderWidth(TagChipEdge.Rest));
            lip.Opacity = TagChipPalette.LipDepth(TagChipEdge.Rest) > 0 ? 1.0 : 0.0;
        };
        chip.Tapped += (_, e) =>
        {
            e.Handled = true;
            if (_suppressNextTagTap)
            {
                _suppressNextTagTap = false;
                return;
            }
            _historyStore.ToggleTagFilter(capturedId);
        };
        chip.DoubleTapped += (_, e) =>
        {
            e.Handled = true;
            CancelActiveTagDrag();
            _historyStore.EditingTagId = capturedId;
        };

        chip.ContextFlyout = BuildTagContextFlyout(tag);

        var transform = new CompositeTransform();
        var wrapper = new Border
        {
            CornerRadius = new CornerRadius(18),
            BorderThickness = new Thickness(1.5),
            BorderBrush = isKeyboardHighlighted
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                : new SolidColorBrush(Colors.Transparent),
            Padding = new Thickness(1),
            RenderTransformOrigin = new global::Windows.Foundation.Point(0.5, 0.5),
            RenderTransform = transform,
            Child = pillHost,
        };

        wrapper.PointerPressed += (sender, e) => OnTagChipPointerPressed(capturedId, wrapper, e);
        wrapper.PointerMoved += (sender, e) => OnTagChipPointerMoved(capturedId, wrapper, e);
        wrapper.PointerReleased += (sender, e) => OnTagChipPointerReleased(capturedId, wrapper, e);
        wrapper.PointerCanceled += (sender, e) => OnTagChipPointerCanceled(capturedId, wrapper);
        wrapper.PointerCaptureLost += (sender, e) => OnTagChipPointerCanceled(capturedId, wrapper);

        _tagChipWrappersById[capturedId] = wrapper;
        _tagChipInnersById[capturedId] = chip;
        return wrapper;
    }

    private void OnTagChipPointerPressed(long tagId, Border wrapper, PointerRoutedEventArgs e)
    {
        if (_historyStore.IsEditingTag)
        {
            return;
        }

        var point = e.GetCurrentPoint(TagBarPanel);
        if (!point.Properties.IsLeftButtonPressed)
        {
            return;
        }

        CancelTagLongPressTimer();
        _suppressNextTagTap = false;
        _tagPressCandidateId = tagId;
        _tagPressPointerId = e.Pointer.PointerId;
        _tagPressPointer = e.Pointer;
        _tagPressStartX = point.Position.X;
        _tagLastPointerX = point.Position.X;

        var timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromMilliseconds(TagDragReorderState.LongPressTimeoutMs);
        timer.IsRepeating = false;
        timer.Tick += (_, _) =>
        {
            CancelTagLongPressTimer();
            BeginTagDragIfStillPressed(tagId, wrapper);
        };
        _tagLongPressTimer = timer;
        timer.Start();
    }

    private void BeginTagDragIfStillPressed(long tagId, Border wrapper)
    {
        if (_tagPressCandidateId != tagId || _tagPressPointer is null || _historyStore.IsEditingTag)
        {
            return;
        }

        if (!Win32Interop.IsPrimaryMouseButtonDown())
        {
            ClearTagPressCandidate();
            return;
        }

        if (!_tagChipWrappersById.TryGetValue(tagId, out var currentWrapper) || !ReferenceEquals(currentWrapper, wrapper))
        {
            return;
        }

        _tagDragState.SyncFromSource(_historyStore.Tags);
        var initialDriftX = _tagLastPointerX - _tagPressStartX;
        _tagDragState.StartDrag(tagId, initialDriftX);
        _suppressNextTagTap = true;
        wrapper.CapturePointer(_tagPressPointer);

        // Apply 1:1 Kotlin tagDragVisuals: elevated Z-index, 1.05x lift scale, solid occluding background.
        Canvas.SetZIndex(wrapper, 10);
        if (wrapper.RenderTransform is CompositeTransform ct)
        {
            ct.TranslateX = _tagDragState.DragOffsetX;
            ct.ScaleX = TagDragReorderState.DragLiftScale;
            ct.ScaleY = TagDragReorderState.DragLiftScale;
        }
        if (_tagChipInnersById.TryGetValue(tagId, out var innerChip))
        {
            _tagDragSavedChipBackground = innerChip.Background;
            innerChip.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest);
        }
        if (wrapper.Child is Grid dragPillHost && dragPillHost.Children.Count > 0 && dragPillHost.Children[0] is Border dragLip)
        {
            dragLip.Opacity = 0.0;
        }
    }

    private void OnTagChipPointerMoved(long tagId, Border wrapper, PointerRoutedEventArgs e)
    {
        if (e.Pointer.PointerId != _tagPressPointerId)
        {
            return;
        }

        var point = e.GetCurrentPoint(TagBarPanel);
        var currentX = point.Position.X;

        if (!_tagDragState.IsDragging(tagId))
        {
            if (_tagPressCandidateId == tagId)
            {
                // Motion during the 200 ms long-press wait does NOT cancel the gesture (matches Kotlin).
                _tagLastPointerX = currentX;
            }
            return;
        }

        e.Handled = true;
        var deltaX = currentX - _tagLastPointerX;
        _tagLastPointerX = currentX;

        var framesById = CaptureTagChipFrames(draggingId: tagId);
        if (_tagDragState.HandleDragMove(deltaX, framesById, out var fromIndex, out var toIndex))
        {
            if (fromIndex >= 0
                && toIndex >= 0
                && fromIndex < TagBarPanel.Children.Count
                && toIndex < TagBarPanel.Children.Count)
            {
                TagBarPanel.Children.Move((uint)fromIndex, (uint)toIndex);
                TagBarPanel.UpdateLayout();
            }
        }

        if (wrapper.RenderTransform is CompositeTransform ct)
        {
            ct.TranslateX = _tagDragState.DragOffsetX;
        }

        // Gentle horizontal edge auto-scroll when dragging inside an overflowing tag strip.
        var viewportPoint = e.GetCurrentPoint(TagBarScrollViewer).Position;
        var viewportWidth = TagBarScrollViewer.ViewportWidth;
        if (viewportWidth > 0 && TagBarScrollViewer.ScrollableWidth > 0)
        {
            const double edgeZone = 28.0;
            const double scrollStep = 14.0;
            if (viewportPoint.X < edgeZone && TagBarScrollViewer.HorizontalOffset > 0)
            {
                TagBarScrollViewer.ChangeView(Math.Max(0, TagBarScrollViewer.HorizontalOffset - scrollStep), null, null, disableAnimation: true);
            }
            else if (viewportPoint.X > viewportWidth - edgeZone && TagBarScrollViewer.HorizontalOffset < TagBarScrollViewer.ScrollableWidth)
            {
                TagBarScrollViewer.ChangeView(Math.Min(TagBarScrollViewer.ScrollableWidth, TagBarScrollViewer.HorizontalOffset + scrollStep), null, null, disableAnimation: true);
            }
        }
    }

    private void OnTagChipPointerReleased(long tagId, Border wrapper, PointerRoutedEventArgs e)
    {
        if (e.Pointer.PointerId != _tagPressPointerId)
        {
            return;
        }

        CancelTagLongPressTimer();
        var wasDragging = _tagDragState.IsDragging(tagId);
        ClearTagPressCandidate();

        if (!wasDragging)
        {
            return;
        }

        e.Handled = true;
        ResetDraggedChipVisuals(tagId, wrapper);
        // Finalize BEFORE ReleasePointerCapture: WinUI 3 raises PointerCaptureLost synchronously
        // inside ReleasePointerCapture, which would otherwise trigger CancelActiveTagDrag and
        // revert the completed reorder.
        var reorderedIds = _tagDragState.FinalizeDrag(_historyStore.Tags);
        wrapper.ReleasePointerCapture(e.Pointer);

        if (reorderedIds is not null)
        {
            _ = _historyStore.ReorderTagsAsync(reorderedIds);
        }
        else
        {
            RebuildTagBar(forceRebuild: true);
        }
    }

    private void OnTagChipPointerCanceled(long tagId, Border wrapper)
    {
        if (_tagPressCandidateId == tagId || _tagDragState.IsDragging(tagId))
        {
            CancelActiveTagDrag();
        }
    }

    private Dictionary<long, TagChipFrame> CaptureTagChipFrames(long draggingId)
    {
        var frames = new Dictionary<long, TagChipFrame>(_tagChipWrappersById.Count);
        foreach (var (id, chipWrapper) in _tagChipWrappersById)
        {
            try
            {
                var origin = chipWrapper.TransformToVisual(TagBarPanel).TransformPoint(new global::Windows.Foundation.Point(0, 0));
                var minX = origin.X;
                if (id == draggingId && chipWrapper.RenderTransform is CompositeTransform ct)
                {
                    // Remove the active visual translation so frames match the un-translated layout slot.
                    minX -= ct.TranslateX;
                }
                frames[id] = new TagChipFrame(minX, chipWrapper.ActualWidth);
            }
            catch
            {
                // Ignore if element is temporarily detached.
            }
        }
        return frames;
    }

    private void ResetDraggedChipVisuals(long tagId, Border wrapper)
    {
        Canvas.SetZIndex(wrapper, 0);
        if (wrapper.RenderTransform is CompositeTransform ct)
        {
            ct.TranslateX = 0;
            ct.ScaleX = 1.0;
            ct.ScaleY = 1.0;
        }
        if (_tagChipInnersById.TryGetValue(tagId, out var innerChip) && _tagDragSavedChipBackground is not null)
        {
            innerChip.Background = _tagDragSavedChipBackground;
        }
        if (wrapper.Child is Grid resetPillHost && resetPillHost.Children.Count > 0 && resetPillHost.Children[0] is Border resetLip)
        {
            resetLip.Opacity = _historyStore.SelectedTagId == tagId ? 1.0 : 0.0;
        }
        _tagDragSavedChipBackground = null;
    }

    private void CancelActiveTagDrag()
    {
        CancelTagLongPressTimer();
        var draggingId = _tagDragState.DraggingTagId;
        var pointer = _tagPressPointer;
        ClearTagPressCandidate();

        if (draggingId is long id)
        {
            if (_tagChipWrappersById.TryGetValue(id, out var wrapper))
            {
                ResetDraggedChipVisuals(id, wrapper);
                if (pointer is not null)
                {
                    try
                    {
                        wrapper.ReleasePointerCapture(pointer);
                    }
                    catch
                    {
                        // Ignore capture release errors during teardown.
                    }
                }
            }
            _tagDragState.CancelDrag(_historyStore.Tags);
            RebuildTagBar(forceRebuild: true);
        }
    }

    private void CancelTagLongPressTimer()
    {
        if (_tagLongPressTimer is not null)
        {
            _tagLongPressTimer.Stop();
            _tagLongPressTimer = null;
        }
    }

    private void ClearTagPressCandidate()
    {
        _tagPressCandidateId = null;
        _tagPressPointerId = 0;
        _tagPressPointer = null;
    }

    /// <summary>
    /// Builds a WYSIWYG tag right-click context menu matching macOS <c>TagChipInteractionNSView</c>:
    /// Rename, an inline horizontal row of 8 circular color swatches, a separator, and Delete.
    /// </summary>
    private Flyout BuildTagContextFlyout(PasteTagViewModel tag)
    {
        var capturedId = tag.Id;
        var fontUri = _settingsStore.Snapshot.Font;
        var transparent = new SolidColorBrush(Colors.Transparent);
        var hoverBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.06);
        var pressedBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12);
        var textBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        var selectedRingBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        var hoverRingBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.45);
        var plainToggleButtonStyle = Application.Current.Resources["CrossPastePlainToggleButtonStyle"] as Style;

        var presenterStyle = new Style(typeof(FlyoutPresenter));
        presenterStyle.Setters.Add(new Setter(Control.PaddingProperty, new Thickness(4)));
        presenterStyle.Setters.Add(new Setter(FrameworkElement.MinWidthProperty, 0.0));
        presenterStyle.Setters.Add(new Setter(FrameworkElement.MinHeightProperty, 0.0));
        presenterStyle.Setters.Add(new Setter(Control.CornerRadiusProperty, new CornerRadius(8)));
        presenterStyle.Setters.Add(new Setter(Control.BackgroundProperty, ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHigh)));
        presenterStyle.Setters.Add(new Setter(Control.BorderBrushProperty, ThemeBrushHelper.BrushFromArgb(_palette.Ui.LightBorderColor)));
        presenterStyle.Setters.Add(new Setter(Control.BorderThicknessProperty, new Thickness(1)));

        var flyout = new Flyout
        {
            ShouldConstrainToRootBounds = false,
            FlyoutPresenterStyle = presenterStyle,
        };

        Button BuildActionRow(string labelText, Action onClick)
        {
            var label = new TextBlock
            {
                Text = labelText,
                FontSize = 13,
                Foreground = textBrush,
                VerticalAlignment = VerticalAlignment.Center,
            };
            ThemeBrushHelper.ApplyFontFamily(label, fontUri);

            var btn = new Button
            {
                Height = 32,
                MinHeight = 32,
                MinWidth = 0,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                VerticalContentAlignment = VerticalAlignment.Center,
                Padding = new Thickness(10, 0, 10, 0),
                CornerRadius = new CornerRadius(4),
                BorderThickness = new Thickness(0),
                Background = transparent,
                BorderBrush = transparent,
                Foreground = textBrush,
                Content = label,
            };
            btn.Resources["ButtonBackground"] = transparent;
            btn.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
            btn.Resources["ButtonBackgroundPressed"] = pressedBrush;
            btn.Resources["ButtonBorderBrush"] = transparent;
            btn.Resources["ButtonBorderBrushPointerOver"] = transparent;
            btn.Resources["ButtonBorderBrushPressed"] = transparent;
            btn.Resources["ButtonForeground"] = textBrush;
            btn.Resources["ButtonForegroundPointerOver"] = textBrush;
            btn.Resources["ButtonForegroundPressed"] = textBrush;
            AutomationProperties.SetName(btn, labelText);
            btn.Click += (_, _) =>
            {
                flyout.Hide();
                onClick();
            };
            return btn;
        }

        var swatchRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            Padding = new Thickness(10, 6, 10, 6),
            VerticalAlignment = VerticalAlignment.Center,
        };

        for (var c = 0; c < SearchWindowMetrics.DefaultTagColors.Length; c++)
        {
            var swatchArgb = SearchWindowMetrics.DefaultTagColors[c];
            var isSelectedColor = tag.Color == swatchArgb;

            var ring = new Border
            {
                Width = 22,
                Height = 22,
                CornerRadius = new CornerRadius(11),
                BorderThickness = new Thickness(isSelectedColor ? 1.8 : 1.2),
                BorderBrush = isSelectedColor ? selectedRingBrush : transparent,
                Background = transparent,
                Child = new Ellipse
                {
                    Width = 15,
                    Height = 15,
                    Fill = ThemeBrushHelper.BrushFromArgb(unchecked((uint)swatchArgb)),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                },
            };

            var swatchBtn = new ToggleButton
            {
                Style = plainToggleButtonStyle,
                Width = 22,
                Height = 22,
                CornerRadius = new CornerRadius(11),
                IsChecked = isSelectedColor,
                Content = ring,
            };
            AutomationProperties.SetName(swatchBtn, ColorFormatting.ToHexString(unchecked((int)swatchArgb)));

            if (!isSelectedColor)
            {
                swatchBtn.PointerEntered += (_, _) => ring.BorderBrush = hoverRingBrush;
                swatchBtn.PointerExited += (_, _) => ring.BorderBrush = transparent;
            }

            swatchBtn.Click += (_, _) =>
            {
                swatchBtn.IsChecked = true;
                flyout.Hide();
                _ = _historyStore.UpdateTagColorAsync(capturedId, swatchArgb);
            };
            swatchRow.Children.Add(swatchBtn);
        }

        var separator = new Border
        {
            Height = 1,
            Margin = new Thickness(6, 4, 6, 4),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.45),
        };

        var menuRoot = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
            XYFocusKeyboardNavigation = XYFocusKeyboardNavigationMode.Enabled,
            RequestedTheme = _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light,
            FlowDirection = _localeStore.IsRightToLeft ? FlowDirection.RightToLeft : FlowDirection.LeftToRight,
        };
        menuRoot.Children.Add(BuildActionRow(_localeStore.T("rename"), () => _historyStore.EditingTagId = capturedId));
        menuRoot.Children.Add(swatchRow);
        menuRoot.Children.Add(separator);
        menuRoot.Children.Add(BuildActionRow(_localeStore.T("delete"), () => _ = _historyStore.DeleteTagAsync(capturedId)));

        flyout.Content = menuRoot;
        return flyout;
    }

    private UIElement BuildInlineTagEditor(
        string initialText,
        TagChipPalette chipPalette,
        Action<string> onCommit,
        Action onCancel)
    {
        var committed = false;
        var inlineTagTextBoxStyle = Application.Current.Resources["CrossPasteInlineTagTextBoxStyle"] as Style;
        var plainButtonStyle = Application.Current.Resources["CrossPastePlainButtonStyle"] as Style;
        var contentBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.ContentArgb);
        var accentBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.AccentArgb);

        var dot = new Ellipse
        {
            Width = 8,
            Height = 8,
            Fill = accentBrush,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var fontUri = _settingsStore.Snapshot.Font;
        var measureText = new TextBlock
        {
            Text = string.IsNullOrEmpty(initialText) ? " " : initialText,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            MaxLines = 1,
            Padding = new Thickness(0, 0, 6, 0),
            Opacity = 0,
            IsHitTestVisible = false,
            VerticalAlignment = VerticalAlignment.Center,
        };
        ThemeBrushHelper.ApplyFontFamily(measureText, fontUri);
        AutomationProperties.SetAccessibilityView(measureText, AccessibilityView.Raw);

        var box = new TextBox
        {
            Style = inlineTagTextBoxStyle,
            Text = initialText,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = contentBrush,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            AcceptsReturn = false,
            TextWrapping = TextWrapping.NoWrap,
        };
        ThemeBrushHelper.ApplyFontFamily(box, fontUri);
        box.TextChanged += (_, _) =>
        {
            measureText.Text = string.IsNullOrEmpty(box.Text) ? " " : box.Text;
        };

        var inputHost = new Grid
        {
            MinWidth = 24,
            MaxWidth = 150,
            VerticalAlignment = VerticalAlignment.Center,
        };
        inputHost.Children.Add(measureText);
        inputHost.Children.Add(box);

        Action? commitAction = null;
        void Finish(bool save)
        {
            if (committed)
            {
                return;
            }
            committed = true;
            if (ReferenceEquals(_commitActiveInlineTagEdit, commitAction))
            {
                _commitActiveInlineTagEdit = null;
            }
            if (save)
            {
                onCommit(box.Text);
            }
            else
            {
                onCancel();
            }
        }
        commitAction = () => Finish(save: true);
        _commitActiveInlineTagEdit = commitAction;

        var closeBtn = new Button
        {
            Style = plainButtonStyle,
            Width = 16,
            Height = 16,
            VerticalAlignment = VerticalAlignment.Center,
            HorizontalAlignment = HorizontalAlignment.Center,
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(chipPalette.CloseIconArgb),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        AutomationProperties.SetName(closeBtn, "Done");
        ToolTipService.SetToolTip(closeBtn, "Done");
        closeBtn.Click += (_, _) => Finish(save: true);

        var contentGrid = new Grid
        {
            ColumnSpacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        contentGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        contentGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        contentGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(dot, 0);
        Grid.SetColumn(inputHost, 1);
        Grid.SetColumn(closeBtn, 2);
        contentGrid.Children.Add(dot);
        contentGrid.Children.Add(inputHost);
        contentGrid.Children.Add(closeBtn);

        var lip = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Background = accentBrush,
            Margin = new Thickness(0, 1, 0, -1),
            IsHitTestVisible = false,
        };

        var pill = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Padding = new Thickness(12, 0, 8, 0),
            Background = ThemeBrushHelper.BrushFromArgb(chipPalette.ContainerArgb),
            BorderBrush = accentBrush,
            BorderThickness = new Thickness(TagChipPalette.BorderWidth(TagChipEdge.Selected)),
            Child = contentGrid,
        };

        var container = new Grid
        {
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 0, 0, 1),
        };
        container.Children.Add(lip);
        container.Children.Add(pill);

        box.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                Finish(save: true);
            }
            else if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                Finish(save: false);
            }
        };
        box.LostFocus += (_, _) => Finish(save: true);
        box.Loaded += (_, _) =>
        {
            container.StartBringIntoView();
            box.Focus(FocusState.Programmatic);
            box.SelectAll();
        };
        return container;
    }

    private Button BuildAddTagButton()
    {
        // 1:1 with Kotlin SearchTagsView.kt AddTagChip & macOS AddTagChipButton:
        // transparent idle capsule, zero border, Primary '+' icon, subtle hover tint.
        var transparent = new SolidColorBrush(Colors.Transparent);
        var btn = new Button
        {
            Height = SearchWindowMetrics.TagChipHeight,
            MinWidth = SearchWindowMetrics.TagAddChipMinWidth,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Background = transparent,
            BorderBrush = transparent,
            BorderThickness = new Thickness(0),
            IsTabStop = false,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Add,
                IconSize = 16,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            }
        };
        btn.Resources["ButtonBackground"] = transparent;
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.14);
        btn.Resources["ButtonBorderBrush"] = transparent;
        btn.Resources["ButtonBorderBrushPointerOver"] = transparent;
        btn.Resources["ButtonBorderBrushPressed"] = transparent;
        btn.Click += (_, _) => _historyStore.BeginDraftNewTag(_localeStore.T("unnamed"));
        return btn;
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

    private void OpenTypeFilterPopup(bool resetHighlight = true)
    {
        if (resetHighlight && !TypeFilterPopup.IsOpen)
        {
            _historyStore.OpenTypeMenu();
        }
        else
        {
            _historyStore.IsTypeMenuOpen = true;
        }

        var menuRoot = BuildTypeFilterMenuRoot();
        TypeFilterPopup.Child = menuRoot;
        PositionTypeFilterPopup(menuRoot);
        TypeFilterDismissBarrier.Visibility = Visibility.Visible;
        TypeFilterPopup.IsOpen = true;
    }

    private void CloseTypeFilterPopup(bool updateStore = true, bool restoreSearchFocus = false)
    {
        TypeFilterPopup.IsOpen = false;
        TypeFilterPopup.Child = null;
        TypeFilterDismissBarrier.Visibility = Visibility.Collapsed;
        _typeFilterRows.Clear();
        if (updateStore)
        {
            _historyStore.IsTypeMenuOpen = false;
        }
        if (restoreSearchFocus && _isPanelVisible && !_isQuitting)
        {
            FocusSearchInput();
        }
    }

    private void SelectTypeFilterChoice(PasteKind? choice)
    {
        CloseTypeFilterPopup(updateStore: false, restoreSearchFocus: false);
        _historyStore.SetSelectedKind(choice);
        if (_isPanelVisible && !_isQuitting)
        {
            FocusSearchInput();
        }
    }

    private Border BuildTypeFilterMenuRoot()
    {
        _typeFilterRows.Clear();

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };

        var fontUri = _settingsStore.Snapshot.Font;
        var choices = SearchWindowMetrics.FilterTypeChoices;
        for (var i = 0; i < choices.Length; i++)
        {
            var index = i;
            var choice = choices[i];
            var isSelected = _historyStore.SelectedKind == choice;
            var isHighlighted = _historyStore.HighlightedTypeIndex == i;

            var iconArgb = choice is PasteKind kind
                ? ThemePaletteHelper.DefaultTypeIconColors(_palette, kind).Color
                : _palette.Scheme.OnSurfaceVariant;
            var textArgb = isSelected
                ? _palette.Scheme.OnSecondaryContainer
                : _palette.Scheme.OnSurface;
            var labelText = choice is PasteKind k ? _localeStore.PasteKindTitle(k) : _localeStore.T("all");
            var textBrush = ThemeBrushHelper.BrushFromArgb(textArgb);

            var label = new TextBlock
            {
                Text = labelText,
                FontSize = 13,
                FontWeight = isSelected ? FontWeights.SemiBold : FontWeights.Medium,
                Foreground = textBrush,
                VerticalAlignment = VerticalAlignment.Center,
            };
            ThemeBrushHelper.ApplyFontFamily(label, fontUri);

            var rowContent = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 12,
                VerticalAlignment = VerticalAlignment.Center,
            };
            rowContent.Children.Add(new CrossPasteIconView
            {
                Icon = ThemeBrushHelper.IconForKind(choice),
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(iconArgb),
                VerticalAlignment = VerticalAlignment.Center,
            });
            rowContent.Children.Add(label);

            var idleBg = isSelected
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer)
                : new SolidColorBrush(Colors.Transparent);
            var hoverBg = isSelected
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.06);
            var pressedBg = isSelected
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12);
            var transparent = new SolidColorBrush(Colors.Transparent);

            var rowButton = new Button
            {
                MinWidth = 0,
                MinHeight = 0,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                VerticalAlignment = VerticalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                VerticalContentAlignment = VerticalAlignment.Center,
                CornerRadius = new CornerRadius(SearchWindowMetrics.TypeFilterMenuCornerRadius),
                Padding = new Thickness(10, 0, 10, 0),
                BorderThickness = new Thickness(0),
                Background = idleBg,
                BorderBrush = transparent,
                Foreground = textBrush,
                IsTabStop = false,
                AllowFocusOnInteraction = false,
                Content = rowContent,
            };
            rowButton.Resources["ButtonBackground"] = idleBg;
            rowButton.Resources["ButtonBackgroundPointerOver"] = hoverBg;
            rowButton.Resources["ButtonBackgroundPressed"] = pressedBg;
            rowButton.Resources["ButtonBorderBrush"] = transparent;
            rowButton.Resources["ButtonBorderBrushPointerOver"] = transparent;
            rowButton.Resources["ButtonBorderBrushPressed"] = transparent;
            rowButton.Resources["ButtonForeground"] = textBrush;
            rowButton.Resources["ButtonForegroundPointerOver"] = textBrush;
            rowButton.Resources["ButtonForegroundPressed"] = textBrush;
            AutomationProperties.SetName(rowButton, labelText);

            var highlightRing = new Border
            {
                CornerRadius = new CornerRadius(SearchWindowMetrics.TypeFilterMenuCornerRadius),
                BorderThickness = new Thickness(1.5),
                BorderBrush = isHighlighted
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                    : transparent,
                Child = rowButton,
            };

            var itemSlot = new Border
            {
                Height = SearchWindowMetrics.TypeFilterMenuRowHeight,
                Padding = new Thickness(
                    SearchWindowMetrics.TypeFilterMenuItemHorizontalMargin,
                    SearchWindowMetrics.TypeFilterMenuItemVerticalMargin,
                    SearchWindowMetrics.TypeFilterMenuItemHorizontalMargin,
                    SearchWindowMetrics.TypeFilterMenuItemVerticalMargin),
                Background = transparent,
                Child = highlightRing,
            };

            var visual = new TypeFilterRowVisual(highlightRing, rowButton, choice, isSelected);
            _typeFilterRows.Add(visual);

            rowButton.PointerEntered += (_, _) =>
            {
                if (_historyStore.HighlightedTypeIndex != index)
                {
                    _historyStore.HighlightedTypeIndex = index;
                    UpdateTypeFilterHighlightVisuals();
                }
            };
            rowButton.Click += (_, _) => SelectTypeFilterChoice(choice);

            stack.Children.Add(itemSlot);
        }

        var menuBorder = new Border
        {
            MinWidth = SearchWindowMetrics.TypeFilterMenuMinWidth,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TypeFilterMenuCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceBright),
            BorderThickness = new Thickness(1),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            Padding = new Thickness(
                0,
                SearchWindowMetrics.TypeFilterMenuVerticalPadding,
                0,
                SearchWindowMetrics.TypeFilterMenuVerticalPadding),
            RequestedTheme = _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light,
            FlowDirection = _localeStore.IsRightToLeft ? FlowDirection.RightToLeft : FlowDirection.LeftToRight,
            Shadow = new ThemeShadow(),
            Translation = new Vector3(0, 0, 16),
            Child = stack,
        };

        return menuBorder;
    }

    private void UpdateTypeFilterHighlightVisuals()
    {
        var primaryBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        var transparent = new SolidColorBrush(Colors.Transparent);
        var highlighted = _historyStore.HighlightedTypeIndex;
        for (var i = 0; i < _typeFilterRows.Count; i++)
        {
            _typeFilterRows[i].HighlightRing.BorderBrush = i == highlighted ? primaryBrush : transparent;
        }
    }

    private void PositionTypeFilterPopup(FrameworkElement menuRoot)
    {
        menuRoot.Measure(new global::Windows.Foundation.Size(double.PositiveInfinity, double.PositiveInfinity));
        var menuWidth = Math.Max(SearchWindowMetrics.TypeFilterMenuMinWidth, Math.Ceiling(menuRoot.DesiredSize.Width));
        var menuHeight = Math.Max(
            SearchWindowMetrics.TypeFilterMenuHeight(SearchWindowMetrics.FilterTypeChoices.Length),
            Math.Ceiling(menuRoot.DesiredSize.Height));

        var rootWidth = RootGrid.ActualWidth > 0 ? RootGrid.ActualWidth : 1200.0;
        var rootHeight = RootGrid.ActualHeight > 0 ? RootGrid.ActualHeight : EffectiveSearchWindowHeight;

        double searchLeft;
        double searchTop;
        double searchRight;
        double searchBottom;
        try
        {
            var transform = SearchBoxContainer.TransformToVisual(RootGrid);
            var topLeft = transform.TransformPoint(new global::Windows.Foundation.Point(0, 0));
            searchLeft = topLeft.X;
            searchTop = topLeft.Y;
            searchRight = topLeft.X + SearchBoxContainer.ActualWidth;
            searchBottom = topLeft.Y + SearchBoxContainer.ActualHeight;
        }
        catch
        {
            var (sideWidth, searchWidth) = SearchWindowMetrics.TopBarColumnWidths(rootWidth);
            searchLeft = sideWidth;
            searchTop = 12.0;
            searchRight = sideWidth + searchWidth;
            searchBottom = 52.0;
        }

        // In WinUI 3, TransformToVisual(RootGrid) and Popup.HorizontalOffset share RootGrid's
        // logical FlowDirection axis, so trailing-edge alignment always uses searchRight - menuWidth.
        var (x, y) = SearchWindowMetrics.TypeFilterMenuPosition(
            searchLeft: searchLeft,
            searchTop: searchTop,
            searchRight: searchRight,
            searchBottom: searchBottom,
            rootWidth: rootWidth,
            rootHeight: rootHeight,
            menuWidth: menuWidth,
            menuHeight: menuHeight,
            isRightToLeft: false);

        TypeFilterPopup.HorizontalOffset = x;
        TypeFilterPopup.VerticalOffset = y;
    }

    private void TypeFilterDismissBarrier_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        e.Handled = true;
        CloseTypeFilterPopup(restoreSearchFocus: true);
    }

    private void UpdateSearchBoxIndicator()
    {
        SearchBoxIndicator.Height = _isSearchBoxFocused ? 2.0 : 1.0;
        SearchBoxIndicator.Fill = ThemeBrushHelper.BrushFromArgb(
            _isSearchBoxFocused ? _palette.Scheme.Primary : _palette.Scheme.Secondary);
    }

    private void SearchBoxContainer_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (e.OriginalSource is DependencyObject source && IsDescendantOf(source, TypeFilterRingBorder))
        {
            return;
        }
        FocusSearchInput();
    }

    private static bool IsDescendantOf(DependencyObject? element, DependencyObject ancestor)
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

    private void FocusSearchInput()
    {
        _historyStore.FocusedZone = SearchFocusZone.SearchInput;
        SearchBox.Focus(FocusState.Programmatic);
    }

    private void SearchBox_GotFocus(object sender, RoutedEventArgs e)
    {
        if (TypeFilterPopup.IsOpen)
        {
            CloseTypeFilterPopup(restoreSearchFocus: false);
        }
        _isSearchBoxFocused = true;
        UpdateSearchBoxIndicator();
        _historyStore.FocusedZone = SearchFocusZone.SearchInput;
        UpdateSearchCaretState();
    }

    private void SearchBox_LostFocus(object sender, RoutedEventArgs e)
    {
        var hadDeferredQuery = _searchImeGuard.OnCompositionEnded();
        _searchImeGuard.Reset();
        _isSearchBoxFocused = false;
        UpdateSearchBoxIndicator();
        UpdateSearchCaretState();
        if (hadDeferredQuery && !_suppressSearchTextChanged)
        {
            _historyStore.UpdateSearchText(SearchBox.Text);
        }
    }

    private void SearchBox_TextCompositionStarted(TextBox sender, TextCompositionStartedEventArgs args)
    {
        _searchImeGuard.OnCompositionStarted();
        UpdateSearchCaretState();
    }

    private void SearchBox_TextCompositionEnded(TextBox sender, TextCompositionEndedEventArgs args)
    {
        var hadDeferredQuery = _searchImeGuard.OnCompositionEnded();
        UpdateSearchCaretState();
        if (hadDeferredQuery && !_suppressSearchTextChanged)
        {
            _historyStore.UpdateSearchText(SearchBox.Text);
        }
    }

    private void SearchBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (_suppressSearchTextChanged)
        {
            return;
        }
        UpdateSearchCaretState();
        if (_searchImeGuard.ShouldSubmitOnTextChanged())
        {
            _historyStore.UpdateSearchText(SearchBox.Text);
        }
    }

    private void SearchBox_SelectionChanged(object sender, RoutedEventArgs e)
    {
        UpdateSearchCaretState();
    }

    private void UpdateSearchCaretState()
    {
        var text = SearchBox.Text ?? string.Empty;
        _historyStore.IsSearchCaretAtEnd = !_searchImeGuard.IsComposing
            && SearchBox.SelectionLength == 0
            && SearchBox.SelectionStart == text.Length;
    }

    private void CardStripScrollViewer_PointerWheelChanged(object sender, PointerRoutedEventArgs e)
    {
        if (_bubbleWindow is { IsWindowVisible: true })
        {
            e.Handled = true;
            return;
        }

        var props = e.GetCurrentPoint(CardStripScrollViewer).Properties;
        var action = _wheelScrollTranslator.Translate(
            props.IsHorizontalMouseWheel,
            props.MouseWheelDelta,
            Environment.TickCount64);

        switch (action.Kind)
        {
            case HorizontalWheelScrollActionKind.PassThrough:
                StopSmoothWheelAnimation();
                return;

            case HorizontalWheelScrollActionKind.ApplyImmediate:
                StopSmoothWheelAnimation();
                if (Math.Abs(action.DeltaX) > 0.0)
                {
                    var targetOffset = Math.Clamp(
                        CardStripScrollViewer.HorizontalOffset + action.DeltaX,
                        0.0,
                        CardStripScrollViewer.ScrollableWidth);
                    CardStripScrollViewer.ChangeView(targetOffset, null, null, disableAnimation: true);
                    CardStripScrollbar.NotifyUserScrolled();
                }
                e.Handled = true;
                break;

            case HorizontalWheelScrollActionKind.SmoothDelta:
                EnqueueSmoothWheelDelta(action.DeltaX);
                CardStripScrollbar.NotifyUserScrolled();
                e.Handled = true;
                break;
        }
    }

    private void EnqueueSmoothWheelDelta(double deltaX)
    {
        var maxOffset = CardStripScrollViewer.ScrollableWidth;
        if (maxOffset <= 0.0 || Math.Abs(deltaX) <= 0.0)
        {
            return;
        }

        var animationsEnabled = true;
        try
        {
            animationsEnabled = new UISettings().AnimationsEnabled;
        }
        catch
        {
            animationsEnabled = true;
        }

        var current = CardStripScrollViewer.HorizontalOffset;
        if (!animationsEnabled || !_isPanelVisible)
        {
            StopSmoothWheelAnimation();
            var direct = Math.Clamp(current + deltaX, 0.0, maxOffset);
            CardStripScrollViewer.ChangeView(direct, null, null, disableAnimation: true);
            return;
        }

        var baseOffset = _isSmoothWheelAnimating
            && Math.Abs(current - _smoothWheelLastAppliedOffset) <= HorizontalWheelScrollTranslator.ExternalYieldEpsilonPx
            ? _smoothWheelTargetOffset
            : current;

        _smoothWheelTargetOffset = Math.Clamp(baseOffset + deltaX, 0.0, maxOffset);
        _smoothWheelLastAppliedOffset = current;

        if (Math.Abs(_smoothWheelTargetOffset - current) <= HorizontalWheelScrollTranslator.SnapEpsilonPx)
        {
            CardStripScrollViewer.ChangeView(_smoothWheelTargetOffset, null, null, disableAnimation: true);
            StopSmoothWheelAnimation();
            return;
        }

        if (!_isSmoothWheelAnimating)
        {
            _isSmoothWheelAnimating = true;
            _smoothWheelLastFrameTicks = Stopwatch.GetTimestamp();
            CompositionTarget.Rendering += OnSmoothWheelRendering;
        }
    }

    private void OnSmoothWheelRendering(object? sender, object e)
    {
        if (!_isSmoothWheelAnimating || !_isPanelVisible || _isQuitting)
        {
            StopSmoothWheelAnimation();
            return;
        }

        var current = CardStripScrollViewer.HorizontalOffset;
        if (Math.Abs(current - _smoothWheelLastAppliedOffset) > HorizontalWheelScrollTranslator.ExternalYieldEpsilonPx)
        {
            // User scrolled externally via touchpad, scrollbar drag, keyboard, or programmatic jump.
            StopSmoothWheelAnimation();
            return;
        }

        var nowTicks = Stopwatch.GetTimestamp();
        var dtSeconds = _smoothWheelLastFrameTicks > 0
            ? (double)(nowTicks - _smoothWheelLastFrameTicks) / Stopwatch.Frequency
            : 1.0 / 60.0;
        _smoothWheelLastFrameTicks = nowTicks;

        var maxOffset = CardStripScrollViewer.ScrollableWidth;
        _smoothWheelTargetOffset = Math.Clamp(_smoothWheelTargetOffset, 0.0, maxOffset);

        var (next, reached) = HorizontalWheelScrollTranslator.StepSmoothScroll(
            current,
            _smoothWheelTargetOffset,
            dtSeconds);

        _smoothWheelLastAppliedOffset = next;
        CardStripScrollViewer.ChangeView(next, null, null, disableAnimation: true);

        if (reached)
        {
            StopSmoothWheelAnimation();
        }
    }

    private void StopSmoothWheelAnimation()
    {
        if (_isSmoothWheelAnimating)
        {
            _isSmoothWheelAnimating = false;
            _smoothWheelLastFrameTicks = 0;
            CompositionTarget.Rendering -= OnSmoothWheelRendering;
        }
    }

    private void CardStripScrollViewer_ViewChanged(object sender, ScrollViewerViewChangedEventArgs e)
    {
        var metrics = new SearchWindowMetrics(EffectiveSearchWindowHeight);
        var showToStart = _historyStore.Items.Count > 0
            && CardStripViewportAnchor.ShouldShowToStart(
                CardStripScrollViewer.HorizontalOffset,
                CardStripScrollViewer.ViewportWidth,
                metrics.CardSize,
                SearchWindowMetrics.Padding);
        var nextVisibility = showToStart ? Visibility.Visible : Visibility.Collapsed;
        if (ToStartButton.Visibility != nextVisibility)
        {
            ToStartButton.Visibility = nextVisibility;
        }
        if (!showToStart && _isToStartHovered)
        {
            _isToStartHovered = false;
            UpdateToStartVisuals();
        }

        // Materialize / recycle virtualized cards only when the visible card window shifts.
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
        else
        {
            UpdateLoadingMoreRingActivity(metrics);
        }

        CheckAutoPagination(metrics);
    }

    private void RootGrid_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (_bubbleWindow is { IsWindowVisible: true })
        {
            e.Handled = true;
            if (e.Key == VirtualKey.Escape)
            {
                _bubbleWindow.HideBubble(restoreSearchFocus: true);
            }
            else
            {
                _bubbleWindow.RequestAttention();
            }
            return;
        }

        if (_isColorPickerOpen || _isDetailDialogOpen)
        {
            return;
        }

        if (_tagDragState.DraggingTagId is not null && e.Key == VirtualKey.Escape)
        {
            CancelActiveTagDrag();
            e.Handled = true;
            return;
        }

        if (_historyStore.IsEditingTag || _historyStore.EditingCardTitlePasteId.HasValue)
        {
            return;
        }

        if (_searchImeGuard.OnPreviewKeyDown(_isSearchBoxFocused, (int)e.Key, (int)e.OriginalKey))
        {
            return;
        }

        var isCtrl = IsModifierPressed(VirtualKey.Control);
        var isShift = IsModifierPressed(VirtualKey.Shift);
        var isAlt = IsModifierPressed(VirtualKey.Menu);
        var isWin = IsModifierPressed(VirtualKey.LeftWindows) || IsModifierPressed(VirtualKey.RightWindows);

        if (e.Key == VirtualKey.Control)
        {
            _historyStore.ShowTop9Badges = true;
            return;
        }

        // User-configured HideWindow shortcut takes precedence over fixed Search Window shortcuts
        // (e.g. Ctrl+1..9 or Ctrl+Y) so both Search and Main windows behave consistently.
        var hideBinding = _shortcutsStore.Binding(ShortcutAction.HideWindow);
        if (hideBinding is not null
            && WindowsShortcutKeyMapper.MatchesKeyDown(
                hideBinding,
                (uint)e.Key,
                isCtrl,
                isAlt,
                isShift,
                isWin,
                _shortcutsStore.KeyCatalog))
        {
            HandleGlobalShortcutAction(ShortcutAction.HideWindow, 0);
            e.Handled = true;
            return;
        }

        // Ctrl+1..9 quick paste
        if (isCtrl && !isAlt && !isShift && e.Key is >= VirtualKey.Number1 and <= VirtualKey.Number9)
        {
            var oneBased = (int)(e.Key - VirtualKey.Number1) + 1;
            if (_historyStore.GetTop9Item(oneBased) is PasteCardViewModel card)
            {
                _historyStore.SelectById(card.Id);
                TriggerPaste(card.Id, PasteWriteMode.Default);
                e.Handled = true;
            }
            return;
        }

        // Ctrl+Y opens detail dialog for selected card
        if (isCtrl && !isAlt && !isShift && e.Key == VirtualKey.Y)
        {
            if (_historyStore.SelectedPasteId is long pasteId)
            {
                _ = HandleOpenDetailAsync(pasteId);
                e.Handled = true;
            }
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            if (_historyStore.IsTypeMenuOpen)
            {
                CloseTypeFilterPopup(restoreSearchFocus: true);
                e.Handled = true;
                return;
            }

            // If HideWindow is unassigned or mapped to Escape, bare Esc hides the Search Window.
            if (hideBinding is null
                || hideBinding.Keys.Length == 0
                || WindowsShortcutKeyMapper.IsBareEscapeBinding(hideBinding))
            {
                HidePanel(restorePreviousFocus: true);
                e.Handled = true;
                return;
            }
        }

        var keyCode = MapKeyCode(e.Key);
        var stroke = new SearchKeyStroke(
            Key: keyCode,
            IsCtrlPressed: isCtrl,
            IsShiftPressed: isShift,
            IsAltPressed: isAlt);

        var keyState = new SearchKeyState(
            Zone: _historyStore.FocusedZone,
            IsSearchCaretAtEnd: _historyStore.IsSearchCaretAtEnd,
            IsSearchEmpty: string.IsNullOrEmpty(SearchBox.Text),
            IsTypeMenuOpen: _historyStore.IsTypeMenuOpen,
            IsRightToLeft: _localeStore.IsRightToLeft,
            IsComposing: _searchImeGuard.IsComposing);

        var action = SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, keyState, stroke);
        // When the card strip ScrollViewer owns focus, handle list navigation/paste in Preview
        // so ScrollViewer.OnKeyDown cannot swallow Left/Right/Up before RootGrid_KeyDown runs.
        if (action is null && keyState.Zone == SearchFocusZone.PasteList)
        {
            action = SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, keyState, stroke);
        }
        if (action is SearchWindowKeyAction resolved)
        {
            HandleKeyAction(resolved);
            e.Handled = true;
        }
    }

    private void RootGrid_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Handled
            || _isColorPickerOpen
            || _isDetailDialogOpen
            || _historyStore.IsEditingTag
            || _historyStore.EditingCardTitlePasteId.HasValue
            || _searchImeGuard.ShouldSuppressBubbleKeyDown())
        {
            return;
        }

        var keyCode = MapKeyCode(e.Key);
        var stroke = new SearchKeyStroke(
            Key: keyCode,
            IsCtrlPressed: IsModifierPressed(VirtualKey.Control),
            IsShiftPressed: IsModifierPressed(VirtualKey.Shift),
            IsAltPressed: IsModifierPressed(VirtualKey.Menu));

        var keyState = new SearchKeyState(
            Zone: _historyStore.FocusedZone,
            IsSearchCaretAtEnd: _historyStore.IsSearchCaretAtEnd,
            IsSearchEmpty: string.IsNullOrEmpty(SearchBox.Text),
            IsTypeMenuOpen: _historyStore.IsTypeMenuOpen,
            IsRightToLeft: _localeStore.IsRightToLeft,
            IsComposing: _searchImeGuard.IsComposing);

        var action = SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, keyState, stroke);
        if (action is SearchWindowKeyAction resolved)
        {
            HandleKeyAction(resolved);
            e.Handled = true;
        }
    }

    private void RootGrid_PreviewKeyUp(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Control)
        {
            _historyStore.ShowTop9Badges = false;
        }
    }

    private void HandleKeyAction(SearchWindowKeyAction action)
    {
        switch (action)
        {
            case SearchWindowKeyAction.Paste:
                if (_historyStore.HasCurrentGenerationResults)
                {
                    var selectedIds = _historyStore.SelectedPasteIds;
                    if (selectedIds.Count > 0)
                    {
                        TriggerSequentialPaste(selectedIds.ToArray(), PasteWriteMode.Default);
                    }
                }
                break;

            case SearchWindowKeyAction.SelectPrev:
                _historyStore.MoveSelection(-1);
                break;

            case SearchWindowKeyAction.SelectNext:
                _historyStore.MoveSelection(+1);
                break;

            case SearchWindowKeyAction.FocusSearchInput:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                FocusSearchInput();
                break;

            case SearchWindowKeyAction.FocusTypeFilter:
                _historyStore.FocusedZone = SearchFocusZone.TypeFilter;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusTagBar:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.HighlightedTagIndex = 0;
                _historyStore.FocusedZone = SearchFocusZone.TagBar;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusTagBarEnd:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.HighlightedTagIndex = _historyStore.Tags.Count;
                _historyStore.FocusedZone = SearchFocusZone.TagBar;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusSettings:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.FocusedZone = SearchFocusZone.Settings;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusPasteList:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.FocusedZone = SearchFocusZone.PasteList;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.OpenTypeMenu:
                OpenTypeFilterPopup(resetHighlight: true);
                break;

            case SearchWindowKeyAction.HighlightPrevType:
                _historyStore.HighlightedTypeIndex = Math.Max(0, _historyStore.HighlightedTypeIndex - 1);
                if (TypeFilterPopup.IsOpen)
                {
                    UpdateTypeFilterHighlightVisuals();
                }
                else
                {
                    OpenTypeFilterPopup(resetHighlight: false);
                }
                break;

            case SearchWindowKeyAction.HighlightNextType:
                _historyStore.HighlightedTypeIndex = Math.Min(
                    SearchWindowMetrics.FilterTypeChoices.Length - 1,
                    _historyStore.HighlightedTypeIndex + 1);
                if (TypeFilterPopup.IsOpen)
                {
                    UpdateTypeFilterHighlightVisuals();
                }
                else
                {
                    OpenTypeFilterPopup(resetHighlight: false);
                }
                break;

            case SearchWindowKeyAction.ConfirmType:
                SelectTypeFilterChoice(SearchWindowMetrics.FilterTypeChoices[_historyStore.HighlightedTypeIndex]);
                break;

            case SearchWindowKeyAction.HighlightPrevTag:
                if (_historyStore.HighlightedTagIndex <= 0)
                {
                    _historyStore.FocusedZone = SearchFocusZone.TypeFilter;
                }
                else
                {
                    _historyStore.HighlightedTagIndex--;
                }
                break;

            case SearchWindowKeyAction.HighlightNextTag:
                if (_historyStore.HighlightedTagIndex >= _historyStore.Tags.Count)
                {
                    _historyStore.FocusedZone = SearchFocusZone.Settings;
                }
                else
                {
                    _historyStore.HighlightedTagIndex++;
                }
                break;

            case SearchWindowKeyAction.ActivateTag:
                if (_historyStore.HighlightedTagIndex < _historyStore.Tags.Count)
                {
                    _historyStore.ToggleTagFilter(_historyStore.Tags[_historyStore.HighlightedTagIndex].Id);
                }
                else
                {
                    _historyStore.BeginDraftNewTag(_localeStore.T("unnamed"));
                }
                break;

            case SearchWindowKeyAction.OpenSettings:
                OpenSettingsPlaceholder();
                break;

            case SearchWindowKeyAction.Consume:
                break;
        }
    }

    private static bool IsModifierPressed(VirtualKey key)
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(key);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }

    private static SearchKeyCode MapKeyCode(VirtualKey key) => key switch
    {
        VirtualKey.Tab => SearchKeyCode.Tab,
        VirtualKey.Enter => SearchKeyCode.Enter,
        VirtualKey.Space => SearchKeyCode.Space,
        VirtualKey.Left => SearchKeyCode.Left,
        VirtualKey.Right => SearchKeyCode.Right,
        VirtualKey.Up => SearchKeyCode.Up,
        VirtualKey.Down => SearchKeyCode.Down,
        VirtualKey.N => SearchKeyCode.LetterN,
        VirtualKey.P => SearchKeyCode.LetterP,
        VirtualKey.Escape => SearchKeyCode.Escape,
        _ => SearchKeyCode.Other,
    };

    private void TriggerPaste(long pasteId, PasteWriteMode mode)
    {
        TriggerSequentialPaste([pasteId], mode);
    }

    private void TriggerSequentialPaste(IReadOnlyList<long> pasteIds, PasteWriteMode mode)
    {
        if (pasteIds.Count == 0)
        {
            return;
        }

        var host = _lifecycle.ActiveHost;
        if (host is null)
        {
            ShowNotice("CrossPaste host is not running.", InfoBarSeverity.Warning);
            return;
        }

        var targetHwnd = _previousForegroundHwnd;
        var sessionId = Volatile.Read(ref _panelSessionId);
        var preparedHideForSession = false;

        var started = _pasteController.PerformSequentialPaste(
            pasteIds,
            mode,
            host,
            onBeforeFocusRestore: () =>
            {
                if (Volatile.Read(ref _panelSessionId) == sessionId && _isPanelVisible)
                {
                    PrepareHidePanelState(endSession: false);
                    preparedHideForSession = true;
                }
            },
            restoreFocus: () =>
            {
                try
                {
                    if (Volatile.Read(ref _panelSessionId) != sessionId)
                    {
                        return false;
                    }
                    return RestoreForegroundWindow(targetHwnd);
                }
                finally
                {
                    if (preparedHideForSession)
                    {
                        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
                    }
                }
            },
            isTargetForeground: () =>
                Volatile.Read(ref _panelSessionId) == sessionId
                && Win32Interop.IsTargetWindowForeground(targetHwnd),
            onComplete: OnPasteCompleted,
            pasteSpec: _shortcutsStore.PasteKeySpec,
            onBeforeSendKeystroke: () => _hotKeyManager.SuppressTemporarily(),
            updateCreateTime: true,
            areShortcutModifiersDown: Win32Interop.AreAnyShortcutModifiersDown);

        if (!started)
        {
            ShowNotice("Paste already in progress…", InfoBarSeverity.Informational);
            return;
        }

        if (pasteIds.Count > 1)
        {
            _historyStore.ResetSelectionToFirst();
        }
    }

    private void OnPasteCompleted(PasteDispatchResult result)
    {
        switch (result)
        {
            case PasteDispatchResult.PastedAutomatically:
                CloseNoticeBanner();
                break;

            case PasteDispatchResult.CopiedManualPasteRequired:
            {
                var message = _localeStore.T(
                    "paste_manually_required",
                    ("shortcut", _shortcutsStore.PasteShortcutDisplayString));
                if (_isPanelVisible)
                {
                    ShowNotice(message, InfoBarSeverity.Informational);
                }
                else
                {
                    ShowGlobalShortcutFeedback(message, isError: false);
                }
                break;
            }

            case PasteDispatchResult.Failed failed:
                if (_isPanelVisible)
                {
                    ShowNotice(failed.Message, InfoBarSeverity.Error);
                }
                else
                {
                    ShowGlobalShortcutFeedback(failed.Message, isError: true);
                }
                break;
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

    private async Task HandleCopyPasteAsync(long pasteId)
    {
        var error = await _historyStore.CopyPasteAsync(pasteId);
        if (error is not null)
        {
            _notificationStore.PushLocal(
                title: _localeStore.T("copy_failed"),
                message: error,
                messageType: NotificationMessageType.Error);
        }
        else
        {
            _notificationStore.PushLocal(
                title: _localeStore.T("copy_successful"),
                messageType: NotificationMessageType.Success);
        }
    }

    private async Task HandleCutPasteAsync(long pasteId)
    {
        var error = await _historyStore.CutPasteAsync(pasteId);
        if (error is not null)
        {
            _notificationStore.PushLocal(
                title: _localeStore.T("copy_failed"),
                message: error,
                messageType: NotificationMessageType.Error);
        }
        else
        {
            _notificationStore.PushLocal(
                title: _localeStore.T("copy_successful"),
                messageType: NotificationMessageType.Success);
        }
    }

    private void HandleEditPaste(long pasteId)
    {
        if (_isQuitting || !_isPanelVisible || _lifecycle.ActiveHost is not ICrossPasteHost host)
        {
            return;
        }

        var bubble = EnsureBubbleWindow();
        var (searchRect, workArea, dpiScale) = ResolveBubbleAnchorMetrics();
        var itemCenterX = ResolveCardCenterXDip(pasteId);

        _activeBubblePasteId = pasteId;
        BubbleModalBarrier.Visibility = Visibility.Visible;
        bubble.ShowForPaste(
            pasteId: pasteId,
            host: host,
            searchWindowPixelRect: searchRect,
            dpiScale: dpiScale,
            itemCenterXDip: itemCenterX,
            workAreaPixelRect: workArea,
            palette: _palette,
            fontUri: _settingsStore.Snapshot.Font);
    }

    private BubbleEditorWindow EnsureBubbleWindow()
    {
        if (_bubbleWindow is not null)
        {
            return _bubbleWindow;
        }

        var bubble = new BubbleEditorWindow(
            store: _bubbleStore,
            localeStore: _localeStore,
            dispatcher: _dispatcher,
            ownerSearchHwnd: _hwnd,
            getManagementHwnd: () => _managementWindow?.Hwnd ?? 0,
            initialPalette: _palette,
            initialFontUri: _settingsStore.Snapshot.Font);
        bubble.ClosedBubble += OnBubbleClosed;
        bubble.FocusLostToExternalApp += OnBubbleFocusLostToExternalApp;
        _bubbleWindow = bubble;
        return bubble;
    }

    private void SyncBubbleAnchor()
    {
        if (_bubbleWindow is not { IsWindowVisible: true } bubble)
        {
            return;
        }

        var (searchRect, workArea, dpiScale) = ResolveBubbleAnchorMetrics();
        var itemCenterX = _activeBubblePasteId is long id ? ResolveCardCenterXDip(id) : null;
        bubble.UpdateAnchor(
            searchWindowPixelRect: searchRect,
            dpiScale: dpiScale,
            itemCenterXDip: itemCenterX,
            workAreaPixelRect: workArea,
            showAndActivate: false);
    }

    private (PixelRect SearchRect, PixelRect WorkArea, double DpiScale) ResolveBubbleAnchorMetrics()
    {
        var (workArea, dpiScale) = Win32Interop.GetWorkAreaMetricsForWindow(_hwnd);
        var searchRect = Win32Interop.GetWindowPixelRect(_hwnd)
            ?? SearchWindowMetrics.BottomDockedPixelRect(workArea, dpiScale, EffectiveSearchWindowHeight);
        return (searchRect, workArea, dpiScale);
    }

    private double? ResolveCardCenterXDip(long pasteId)
    {
        var isRtl = _localeStore.IsRightToLeft;
        var rootWidth = RootGrid.ActualWidth;

        if (_cardControlsById.TryGetValue(pasteId, out var control) && control.ActualWidth > 0)
        {
            try
            {
                var transform = control.TransformToVisual(RootGrid);
                var pt = transform.TransformPoint(new global::Windows.Foundation.Point(control.ActualWidth / 2.0, 0));
                return BubbleWindowMetrics.ToPhysicalLeftX(pt.X, rootWidth, isRtl);
            }
            catch
            {
                // Fall back to index-based offset calculation when visual tree is updating.
            }
        }

        var idx = _renderedCardIds.IndexOf(pasteId);
        if (idx < 0)
        {
            return null;
        }

        var metrics = new SearchWindowMetrics(EffectiveSearchWindowHeight);
        var stride = metrics.CardSize + SearchWindowMetrics.Padding;
        var logicalCenterX = SearchWindowMetrics.Padding + idx * stride + metrics.CardSize / 2.0 - CardStripScrollViewer.HorizontalOffset;
        var viewportWidth = rootWidth > 0 ? rootWidth : CardStripScrollViewer.ViewportWidth;
        return BubbleWindowMetrics.ToPhysicalLeftX(logicalCenterX, viewportWidth, isRtl);
    }

    private void BubbleModalBarrier_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        e.Handled = true;
        _bubbleWindow?.RequestAttention();
    }

    private void OnBubbleClosed(bool restoreSearchFocus)
    {
        _activeBubblePasteId = null;
        BubbleModalBarrier.Visibility = Visibility.Collapsed;
        if (restoreSearchFocus && _isPanelVisible && !_isQuitting)
        {
            Activate();
            Win32Interop.SetForegroundWindow(_hwnd);
            FocusSearchInput();
        }
    }

    private void OnBubbleFocusLostToExternalApp()
    {
        if (_isPanelVisible && !_isQuitting)
        {
            HidePanel(restorePreviousFocus: false);
        }
    }

    private void OnBubbleEditOutcome(bool saved)
    {
        if (_isQuitting)
        {
            return;
        }

        _notificationStore.PushLocal(
            title: _localeStore.T(saved ? "save_successful" : "save_failed"),
            messageType: saved ? NotificationMessageType.Success : NotificationMessageType.Error);
    }

    private async Task HandleOpenPasteAsync(long pasteId)
    {
        var card = _historyStore.Items.FirstOrDefault(i => i.Id == pasteId);
        if (card is null)
        {
            return;
        }

        var resolved = OpenTargetResolver.Resolve(card);
        switch (resolved.Kind)
        {
            case OpenTargetKind.OpenColorPicker:
                if (card.ColorArgb is int initialArgb)
                {
                    await HandleOpenColorPickerAsync(pasteId, initialArgb);
                }
                break;

            case OpenTargetKind.OpenRtfExternal:
                await HandleOpenRtfExternalAsync(pasteId);
                break;

            case OpenTargetKind.OpenUrl:
                if (Win32Interop.TryOpenShellTarget(resolved.Target))
                {
                    if (_isPanelVisible)
                    {
                        HidePanel(restorePreviousFocus: false);
                    }
                }
                else
                {
                    _notificationStore.PushLocal(
                        title: _localeStore.T("failed_to_open_link"),
                        message: resolved.Target,
                        messageType: NotificationMessageType.Error);
                }
                break;

            case OpenTargetKind.OpenFileDirect:
                if (Win32Interop.TryOpenShellTarget(resolved.Target))
                {
                    if (_isPanelVisible)
                    {
                        HidePanel(restorePreviousFocus: false);
                    }
                }
                else
                {
                    _notificationStore.PushLocal(
                        title: _localeStore.T("failed_to_open_file"),
                        messageType: NotificationMessageType.Error);
                }
                break;

            case OpenTargetKind.RevealFileInExplorer:
                if (Win32Interop.TryRevealFileInExplorer(resolved.Target))
                {
                    if (_isPanelVisible)
                    {
                        HidePanel(restorePreviousFocus: false);
                    }
                }
                else
                {
                    _notificationStore.PushLocal(
                        title: _localeStore.T("failed_to_browse_file_pasteboard"),
                        messageType: NotificationMessageType.Error);
                }
                break;

            case OpenTargetKind.FileNotFound:
                _notificationStore.PushLocal(
                    title: _localeStore.T("file_not_found"),
                    messageType: NotificationMessageType.Error);
                break;
        }
    }

    private async Task HandleOpenColorPickerAsync(long pasteId, int originalArgb)
    {
        if (!_isPanelVisible || _isQuitting || _isColorPickerOpen || _isDetailDialogOpen || RootGrid.XamlRoot is null)
        {
            return;
        }

        var sessionId = Volatile.Read(ref _panelSessionId);
        _isColorPickerOpen = true;
        int? pickedArgb;
        try
        {
            pickedArgb = await ColorPickerDialog.ShowAsync(
                RootGrid.XamlRoot,
                originalArgb,
                _palette,
                _localeStore,
                requestedTheme: _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light);
        }
        finally
        {
            _isColorPickerOpen = false;
        }

        if (pickedArgb is not int nextArgb || _isQuitting || Volatile.Read(ref _panelSessionId) != sessionId)
        {
            return;
        }

        var outcome = await _historyStore.UpdatePasteColorAsync(pasteId, nextArgb, originalArgb);
        if (_isQuitting)
        {
            return;
        }

        var saved = outcome is PasteEditOutcome.Updated;
        _notificationStore.PushLocal(
            title: _localeStore.T(saved ? "save_successful" : "save_failed"),
            messageType: saved ? NotificationMessageType.Success : NotificationMessageType.Error);
    }

    private async Task HandleOpenRtfExternalAsync(long pasteId)
    {
        var path = await _historyStore.PrepareRtfTempFileAsync(pasteId);
        if (_isQuitting)
        {
            return;
        }

        if (!string.IsNullOrEmpty(path) && Win32Interop.TryOpenShellTarget(path))
        {
            if (_isPanelVisible)
            {
                HidePanel(restorePreviousFocus: false);
            }
        }
        else
        {
            _notificationStore.PushLocal(
                title: _localeStore.T("failed_to_open_rtf_pasteboard"),
                messageType: NotificationMessageType.Error);
        }
    }

    private async Task HandleExtractTextAsync(long pasteId)
    {
        var card = _historyStore.Items.FirstOrDefault(i => i.Id == pasteId);
        if (card is null)
        {
            return;
        }

        var fallbackPath = card.ThumbnailPath ?? card.PrimaryFilePath;
        var fallbackPaths = !string.IsNullOrEmpty(fallbackPath)
            ? new[] { fallbackPath }
            : Array.Empty<string>();

        IReadOnlyList<string> paths = fallbackPaths;
        var needsDetailLookup = (card.FileCount ?? 1) > 1 || fallbackPaths.Length == 0;
        if (needsDetailLookup)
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

            if (detail is not null && detail.FilePaths.Length > 0)
            {
                var existing = detail.FilePaths.Where(File.Exists).ToArray();
                paths = existing.Length > 0 ? existing : detail.FilePaths;
            }
        }

        if (paths.Count == 0 || _isQuitting)
        {
            return;
        }

        var legacyOcrLanguage = _settingsStore.Snapshot.OcrLanguage;
        var outcome = await WindowsOcrService.RecognizeTextAsync(paths, legacyOcrLanguage);
        if (_isQuitting)
        {
            return;
        }

        switch (outcome.Status)
        {
            case WindowsOcrStatus.NoLanguagePacksInstalled:
                _notificationStore.PushLocal(
                    title: _localeStore.T("ocr_windows_no_languages"),
                    messageType: NotificationMessageType.Error,
                    durationMs: 4_000);
                if (_isPanelVisible)
                {
                    HidePanel(restorePreviousFocus: false);
                }
                OpenManagementWindow(MainWindowRoute.OcrSettings, MainWindowTrigger.System);
                break;

            case WindowsOcrStatus.Failed:
                _notificationStore.PushLocal(
                    title: !string.IsNullOrWhiteSpace(outcome.ErrorMessage)
                        ? outcome.ErrorMessage
                        : _localeStore.T("copy_failed"),
                    messageType: NotificationMessageType.Error,
                    durationMs: 3_500);
                break;

            case WindowsOcrStatus.Succeeded:
                if (string.IsNullOrWhiteSpace(outcome.Text))
                {
                    break;
                }

                var writeOutcome = await _historyStore.RecordExtractedTextAsync(
                    outcome.Text,
                    hostOverride: _lifecycle.ActiveHost);
                if (_isQuitting || writeOutcome is null)
                {
                    break;
                }

                _notificationStore.PushLocal(
                    title: _localeStore.T(writeOutcome.WrittenToClipboard ? "copy_successful" : "copy_failed"),
                    messageType: writeOutcome.WrittenToClipboard
                        ? NotificationMessageType.Success
                        : NotificationMessageType.Error);
                break;
        }
    }

    private async Task HandleOpenDetailAsync(long pasteId)
    {
        if (!_isPanelVisible || _isQuitting || _isDetailDialogOpen)
        {
            return;
        }

        var sessionId = Volatile.Read(ref _panelSessionId);
        var detail = await _historyStore.GetPasteDetailAsync(pasteId);
        if (detail is null
            || RootGrid.XamlRoot is null
            || !_isPanelVisible
            || _isQuitting
            || _isDetailDialogOpen
            || Volatile.Read(ref _panelSessionId) != sessionId)
        {
            return;
        }

        _isDetailDialogOpen = true;
        try
        {
            await PasteDetailDialog.ShowAsync(
                RootGrid.XamlRoot,
                detail,
                _historyStore.Tags,
                _historyStore.GetRelativeTimeLabel(detail.Id),
                _palette,
                _localeStore,
                DispatcherQueue,
                onCopy: id => _ = HandleCopyPasteAsync(id),
                onPaste: (id, mode) => TriggerPaste(id, mode),
                onToggleTagAsync: (id, tagId) => _historyStore.TogglePasteTagAsync(id, tagId),
                onDelete: id => _ = _historyStore.DeletePasteAsync(id),
                fontUri: _settingsStore.Snapshot.Font,
                requestedTheme: _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light);
        }
        finally
        {
            _isDetailDialogOpen = false;
        }
    }

    private async Task HandleSyncToDeviceAsync(long pasteId, string targetDeviceId)
    {
        var error = await _historyStore.SyncPasteToDeviceAsync(pasteId, targetDeviceId);
        if (error is not null)
        {
            ShowNotice(error, InfoBarSeverity.Error);
        }
    }

    private static bool RestoreForegroundWindow(nint targetHwnd)
    {
        if (targetHwnd == 0 || !Win32Interop.IsWindow(targetHwnd))
        {
            return false;
        }
        return Win32Interop.SetForegroundWindow(targetHwnd);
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

    private void PreviewSearchWindowHeight(double height)
    {
        var clamped = Math.Clamp(height, SearchWindowMetrics.MinHeight, SearchWindowMetrics.MaxHeight);
        _previewWindowHeight = clamped;

        if (!_isPanelVisible && !_isShowingHeightPreview)
        {
            _isShowingHeightPreview = true;
            if (_lifecycle.ActiveHost is ICrossPasteHost host && !_historyStore.IsAttached)
            {
                _historyStore.Attach(host);
            }
            PositionBottomDockedOnActiveMonitor();
            ApplyThemeAndLocaleVisuals();
            Win32Interop.ShowWindow(_hwnd, Win32Interop.SwShowNoActivate);
            if (EffectiveSearchWindowCoverTaskbar)
            {
                Win32Interop.PromoteTopMost(_hwnd);
            }
        }
        else
        {
            PositionBottomDockedOnActiveMonitor(useWindowMonitor: true);
            RebuildCardStrip(forceRebind: true);
        }
    }

    private void EndSearchWindowHeightPreview()
    {
        var wasPreviewing = _isShowingHeightPreview;
        _previewWindowHeight = null;
        _isShowingHeightPreview = false;

        if (wasPreviewing && !_isPanelVisible)
        {
            _historyStore.Detach();
            Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
        }
        else if (_isPanelVisible)
        {
            PositionBottomDockedOnActiveMonitor(useWindowMonitor: true);
            RebuildCardStrip(forceRebind: true);
        }
    }

    private void ToStartButton_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _isToStartHovered = true;
        UpdateToStartVisuals();
    }

    private void ToStartButton_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        _isToStartHovered = false;
        UpdateToStartVisuals();
    }

    private void ToStartButton_Click(object sender, RoutedEventArgs e)
    {
        StopSmoothWheelAnimation();
        CardStripScrollViewer.ChangeView(0.0, null, null, disableAnimation: false);
    }

    private bool _isExitingForUpdate;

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
