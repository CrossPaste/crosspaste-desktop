using System.Text;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.Graphics;

namespace CrossPaste.Windows;

public sealed partial class MainWindow
{
    private BubbleEditorWindow? _bubbleWindow;
    private long? _activeBubblePasteId;

    private bool _isDetailDialogOpen;
    private bool _isColorPickerOpen;

    private bool _isShowingLoadMoreErrorNotice;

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
}
