using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using Windows.UI.ViewManagement;

namespace CrossPaste.Windows;

public sealed partial class MainWindow
{
    private bool _isShowingHeightPreview;

    private double? _previewWindowHeight;
    private long _lastTaskbarDeactivateHideTickMs;
    private bool _trayDownDismissedPanel;
    private const long TrayDeactivateSuppressWindowMs = 350;

    private readonly SearchWindowSlideInStepper _panelSlideInStepper = new();

    private TranslateTransform? _panelSlideInTransform;
    private bool _panelSlideInActive;
    private bool _hasSlideInWindowRegion;
    private int _panelSlideInPixelWidth;
    private int _panelSlideInPixelHeight;
    private int _lastSlideInRegionTopPx = -1;
    private PixelRect _lastDockedPixelRect;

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

        _panelSlideInPixelWidth = targetPixelRect.Width;
        _panelSlideInPixelHeight = targetPixelRect.Height;
        _panelSlideInStepper.Start(startOffsetY, targetPixelRect.Height);
        if (!_panelSlideInStepper.IsActive)
        {
            StopPanelSlideInAnimation();
            return;
        }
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

        var frame = _panelSlideInStepper.Step(Stopwatch.GetTimestamp(), Stopwatch.Frequency);
        if (frame.IsCompleted)
        {
            StopPanelSlideInAnimation();
            return;
        }

        if (frame.RegionTopPx != _lastSlideInRegionTopPx
            && Win32Interop.ApplyBottomRevealRegion(
                _hwnd,
                _panelSlideInPixelWidth,
                _panelSlideInPixelHeight,
                frame.RegionTopPx))
        {
            _hasSlideInWindowRegion = true;
            _lastSlideInRegionTopPx = frame.RegionTopPx;
        }

        var transform = EnsurePanelSlideInTransform();
        transform.Y = frame.TransformY;
    }

    private void StopPanelSlideInAnimation()
    {
        _panelSlideInStepper.Reset();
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

    private static bool RestoreForegroundWindow(nint targetHwnd)
    {
        if (targetHwnd == 0 || !Win32Interop.IsWindow(targetHwnd))
        {
            return false;
        }
        return Win32Interop.SetForegroundWindow(targetHwnd);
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
}
