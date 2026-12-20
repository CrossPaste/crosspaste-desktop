using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class PastePanelTests
{
    private sealed class RecordingKeystrokeDispatcher : IPasteKeystrokeDispatcher
    {
        public bool ReturnValue { get; set; } = true;
        public List<WindowsPasteKeySpec> SentSpecs { get; } = new();

        public bool SendCtrlV()
        {
            SentSpecs.Add(WindowsPasteKeySpec.DefaultCtrlV);
            return ReturnValue;
        }

        public bool SendPasteShortcut(WindowsPasteKeySpec spec)
        {
            SentSpecs.Add(spec);
            return ReturnValue;
        }
    }

    private static PasteCardViewModel MakeCard(
        long id,
        string preview = "Hello",
        string? title = null,
        PasteKind kind = PasteKind.Text,
        long createdAtMs = 1_000,
        bool isLoading = false) => new(
            Id: id,
            CreatedAtMs: createdAtMs,
            Kind: kind,
            Preview: preview,
            Title: title,
            SourceApp: null,
            SourceIconPath: null,
            ThumbnailPath: null,
            ColorArgb: null,
            FileCount: null,
            CharCount: (uint)preview.Length,
            UrlTitle: null,
            UrlRaw: null,
            PrimaryFileName: null,
            PrimaryFilePath: null,
            ExternalFolderName: null,
            IsRefFiles: false,
            ImageWidth: null,
            ImageHeight: null,
            RichBackgroundArgb: null,
            RichPreviewHtml: null,
            RichPreviewRtf: null,
            SizeBytes: preview.Length,
            Favorite: false,
            IsRemote: false,
            IsLoading: isLoading);

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ButtonSize_NormalAndSmallMatchKotlinSpec()
    {
        Assert.Equal(48.0, PastePanelMetrics.ButtonSizeDip(PastePanelButtonSize.Normal));
        Assert.Equal(36.0, PastePanelMetrics.ButtonSizeDip(PastePanelButtonSize.Small));
        Assert.Equal(72, PastePanelMetrics.ButtonSizePixels(PastePanelButtonSize.Normal, 1.5));
        Assert.Equal(54, PastePanelMetrics.ButtonSizePixels(PastePanelButtonSize.Small, 1.5));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void DefaultButtonPixelRect_DocksRightEdgeVerticallyCentered()
    {
        var workArea = new PixelRect(0, 0, 1920, 1040);
        var rect = PastePanelMetrics.DefaultButtonPixelRect(workArea, dpiScale: 1.0, PastePanelButtonSize.Normal);

        // x = 1920 - 48 - 16 = 1856, y = (1040 - 48) / 2 = 496
        Assert.Equal(new PixelRect(1856, 496, 48, 48), rect);

        // Scaled at 150% DPI: button = 72px, inset = 24px -> x = 1920 - 72 - 24 = 1824, y = (1040 - 72) / 2 = 484
        var scaled = PastePanelMetrics.DefaultButtonPixelRect(workArea, dpiScale: 1.5, PastePanelButtonSize.Normal);
        Assert.Equal(new PixelRect(1824, 484, 72, 72), scaled);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ResizedButtonPixelRect_PreservesTopLeftCorner()
    {
        var current = new PixelRect(1800, 400, 48, 48);
        var resized = PastePanelMetrics.ResizedButtonPixelRect(current, dpiScale: 1.0, PastePanelButtonSize.Small);
        Assert.Equal(new PixelRect(1800, 400, 36, 36), resized);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void PanelPixelRectBeside_PlacesLeftWhenRoomOtherwiseRightAndClamps()
    {
        var workArea = new PixelRect(0, 0, 1920, 1040);

        // Button on right edge -> panel opens to the left with 16px gap, top-aligned
        var rightButton = new PixelRect(1856, 400, 48, 48);
        var leftPanel = PastePanelMetrics.PanelPixelRectBeside(rightButton, workArea, dpiScale: 1.0);
        Assert.Equal(new PixelRect(1856 - 16 - 300, 400, 300, 420), leftPanel);

        // Button on left edge -> not enough space on left -> opens to the right
        var leftButton = new PixelRect(20, 400, 48, 48);
        var rightPanel = PastePanelMetrics.PanelPixelRectBeside(leftButton, workArea, dpiScale: 1.0);
        Assert.Equal(new PixelRect(20 + 48 + 16, 400, 300, 420), rightPanel);

        // Button near bottom -> Y clamped so bottom of panel stays within work area
        var bottomButton = new PixelRect(1856, 950, 48, 48);
        var clampedPanel = PastePanelMetrics.PanelPixelRectBeside(bottomButton, workArea, dpiScale: 1.0);
        Assert.Equal(1040 - 420, clampedPanel.Y);
        Assert.Equal(420, clampedPanel.Height);
    }

    [Fact]
    public void DisplayContainment_DetectsActiveDisplayAndUnpluggedMonitor()
    {
        var displays = new[]
        {
            new DisplayMonitorInfo(new PixelRect(0, 0, 1920, 1080), new PixelRect(0, 0, 1920, 1040), 1.0),
            new DisplayMonitorInfo(new PixelRect(1920, 0, 2560, 1440), new PixelRect(1920, 0, 2560, 1400), 1.5),
        };

        var onSecond = new PixelRect(2000, 500, 72, 72);
        Assert.True(PastePanelMetrics.IsRectOnAnyDisplay(onSecond, displays));
        Assert.Equal(1.5, PastePanelMetrics.FindDisplayContaining(onSecond, displays)?.DpiScale);

        var unpluggedOnly = new[] { displays[0] };
        Assert.False(PastePanelMetrics.IsRectOnAnyDisplay(onSecond, unpluggedOnly));
        Assert.Null(PastePanelMetrics.FindDisplayContaining(onSecond, unpluggedOnly));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void FullscreenStackAndMonitorFill_MatchesKotlinWindowsProbe()
    {
        var monitor = new PixelRect(0, 0, 1920, 1080);

        // Exact fullscreen and Chromium 1px-short fullscreen match
        Assert.True(PastePanelMetrics.WindowFillsMonitor(new PixelRect(0, 0, 1920, 1080), monitor));
        Assert.True(PastePanelMetrics.WindowFillsMonitor(new PixelRect(0, 0, 1919, 1079), monitor));

        // Maximized window overhangs by invisible resize frame (-8, -8, 1936, 1096) -> NOT fullscreen
        Assert.False(PastePanelMetrics.WindowFillsMonitor(new PixelRect(-8, -8, 1936, 1096), monitor));
        // Normal window smaller than monitor -> NOT fullscreen
        Assert.False(PastePanelMetrics.WindowFillsMonitor(new PixelRect(100, 100, 1280, 720), monitor));

        // Z-order stack: overlay above fullscreen still counts as fullscreen
        Assert.True(PastePanelMetrics.IsFullscreenOnTop(
        [
            new StackedWindowInfo(IsFullscreen: false, IsOrdinary: false), // topmost/owned overlay
            new StackedWindowInfo(IsFullscreen: true, IsOrdinary: true),
        ]));

        // Ordinary window in front of fullscreen video clears suppression
        Assert.False(PastePanelMetrics.IsFullscreenOnTop(
        [
            new StackedWindowInfo(IsFullscreen: false, IsOrdinary: true),
            new StackedWindowInfo(IsFullscreen: true, IsOrdinary: true),
        ]));

        Assert.False(PastePanelMetrics.IsFullscreenOnTop(Array.Empty<StackedWindowInfo>()));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void RowFormatter_PrefersUserTitleCollapsesWhitespaceAndHandlesLoading()
    {
        Assert.Equal(
            "My Note",
            PastePanelRowFormatter.FormatRowTitle(MakeCard(1, preview: "body", title: "  My Note  "), "Text"));

        Assert.Equal(
            "Line one Line two",
            PastePanelRowFormatter.FormatRowTitle(MakeCard(2, preview: "  Line   one\r\n\tLine   two  "), "Text"));

        Assert.Equal(
            "Image",
            PastePanelRowFormatter.FormatRowTitle(MakeCard(3, preview: "   \n\t ", kind: PasteKind.Image), "Image"));

        Assert.Equal(
            "File",
            PastePanelRowFormatter.FormatRowTitle(MakeCard(4, preview: "ignored", kind: PasteKind.File, isLoading: true), "File"));
    }

    [Fact]
    public void OrderedButtonMenuEntries_MatchKotlinExactOrder()
    {
        Assert.Equal(
            [
                PastePanelButtonMenuEntry.ShowMain,
                PastePanelButtonMenuEntry.Settings,
                PastePanelButtonMenuEntry.ShortcutKeys,
                PastePanelButtonMenuEntry.Separator,
                PastePanelButtonMenuEntry.HidePastePanelButton,
                PastePanelButtonMenuEntry.Separator,
                PastePanelButtonMenuEntry.Quit,
            ],
            PastePanelMetrics.OrderedButtonMenuEntries);

        Assert.Equal("show_main", PastePanelMetrics.MenuLocalizationKey(PastePanelButtonMenuEntry.ShowMain));
        Assert.Equal("hide_paste_panel_button", PastePanelMetrics.MenuLocalizationKey(PastePanelButtonMenuEntry.HidePastePanelButton));
        Assert.Null(PastePanelMetrics.MenuLocalizationKey(PastePanelButtonMenuEntry.Separator));
    }

    [Fact]
    public async Task PastePanelStore_PasteHighlightsByIdAndEnforcesRepeatPressGuard()
    {
        var dispatcher = new ManualUiDispatcher();
        var locale = new LocaleStore(dispatcher);
        var notifications = new NotificationStore(dispatcher);
        var keystrokes = new RecordingKeystrokeDispatcher { ReturnValue = true };
        var host = new FakeHost
        {
            OnPasteSelected = (id, _) => new PasteWriteOutcome(
                PasteId: id,
                WrittenToClipboard: true,
                ReadyToPaste: true),
        };

        using var store = new PastePanelStore(
            dispatcher,
            locale,
            notifications,
            keystrokes,
            repeatPressGuard: TimeSpan.FromMilliseconds(200));
        store.AttachHostForTesting(host);
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(10, "First", createdAtMs: 200), MakeCard(20, "Second", createdAtMs: 100)],
            NextCursor: null,
            HasMore: false));

        var firstTcs = new TaskCompletionSource<PastePanelPasteOutcome>();
        var beforeSendCount = 0;
        store.Paste(
            store.Items[1],
            pasteSpec: WindowsPasteKeySpec.DefaultCtrlV,
            pasteShortcutDisplay: "Ctrl+V",
            onBeforeSendKeystroke: () => Interlocked.Increment(ref beforeSendCount),
            onComplete: r => firstTcs.TrySetResult(r));

        // Immediate second click while in-flight is dropped as IgnoredBusy
        PastePanelPasteOutcome? secondOutcome = null;
        store.Paste(store.Items[1], onComplete: r => secondOutcome = r);
        Assert.IsType<PastePanelPasteOutcome.IgnoredBusy>(secondOutcome);

        // Wait for background task to enqueue UI completion
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (!firstTcs.Task.IsCompleted && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }

        var result = await firstTcs.Task;
        Assert.Equal(new PastePanelPasteOutcome.PastedAutomatically(20), result);
        Assert.Equal(1, beforeSendCount);
        Assert.Single(keystrokes.SentSpecs);
        Assert.Equal(20L, store.HighlightedPasteId);
        Assert.Equal(1, store.HighlightedIndex);

        // When a new clipboard item arrives at index 0, highlight stays attached to paste id 20 (now index 2)
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 2,
            QueryGeneration: 1,
            Items:
            [
                MakeCard(30, "Newest", createdAtMs: 300),
                MakeCard(10, "First", createdAtMs: 200),
                MakeCard(20, "Second", createdAtMs: 100),
            ],
            NextCursor: null,
            HasMore: false));
        Assert.Equal(20L, store.HighlightedPasteId);
        Assert.Equal(2, store.HighlightedIndex);
    }

    [Fact]
    public async Task PastePanelStore_DegradesToManualPasteToastWhenKeystrokeFails()
    {
        var dispatcher = new ManualUiDispatcher();
        var locale = new LocaleStore(dispatcher);
        var notifications = new NotificationStore(dispatcher);
        var keystrokes = new RecordingKeystrokeDispatcher { ReturnValue = false };
        var host = new FakeHost
        {
            OnPasteSelected = (id, _) => new PasteWriteOutcome(
                PasteId: id,
                WrittenToClipboard: true,
                ReadyToPaste: true),
        };

        using var store = new PastePanelStore(
            dispatcher,
            locale,
            notifications,
            keystrokes,
            repeatPressGuard: TimeSpan.Zero);
        store.AttachHostForTesting(host);
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(42, "Alpha", createdAtMs: 500)],
            NextCursor: null,
            HasMore: false));

        var done = new TaskCompletionSource<PastePanelPasteOutcome>();
        store.Paste(
            store.Items[0],
            pasteShortcutDisplay: "Ctrl+V",
            onComplete: r => done.TrySetResult(r));

        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (!done.Task.IsCompleted && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }

        Assert.Equal(new PastePanelPasteOutcome.CopiedManualPasteRequired(42), await done.Task);
        Assert.Equal(42L, store.HighlightedPasteId);
        Assert.Single(notifications.ActiveToasts);
        Assert.Equal(NotificationMessageType.Info, notifications.ActiveToasts[0].MessageType);
    }

    [Fact]
    public async Task PastePanelStore_SkipsKeystrokeAndDegradesWhenForegroundChangesDuringWrite()
    {
        var dispatcher = new ManualUiDispatcher();
        var locale = new LocaleStore(dispatcher);
        var notifications = new NotificationStore(dispatcher);
        var keystrokes = new RecordingKeystrokeDispatcher { ReturnValue = true };
        var writeStarted = new ManualResetEventSlim(false);
        var releaseWrite = new ManualResetEventSlim(false);
        var targetStillFocused = true;

        var host = new FakeHost
        {
            OnPasteSelected = (id, _) =>
            {
                writeStarted.Set();
                releaseWrite.Wait(TimeSpan.FromSeconds(2));
                return new PasteWriteOutcome(PasteId: id, WrittenToClipboard: true, ReadyToPaste: true);
            },
        };

        using var store = new PastePanelStore(
            dispatcher,
            locale,
            notifications,
            keystrokes,
            repeatPressGuard: TimeSpan.Zero);
        store.AttachHostForTesting(host);
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(77, "Secret", createdAtMs: 500)],
            NextCursor: null,
            HasMore: false));

        var done = new TaskCompletionSource<PastePanelPasteOutcome>();
        store.Paste(
            store.Items[0],
            pasteShortcutDisplay: "Ctrl+V",
            isTargetForeground: () => Volatile.Read(ref targetStillFocused),
            onComplete: r => done.TrySetResult(r));

        Assert.True(writeStarted.Wait(TimeSpan.FromSeconds(2)));
        Volatile.Write(ref targetStillFocused, false);
        releaseWrite.Set();

        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (!done.Task.IsCompleted && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }

        Assert.Equal(new PastePanelPasteOutcome.CopiedManualPasteRequired(77), await done.Task);
        Assert.Empty(keystrokes.SentSpecs);
        Assert.Single(notifications.ActiveToasts);
    }

    [Fact]
    public async Task PastePanelStore_SkipsKeystrokeWhenPanelHiddenDuringWrite()
    {
        var dispatcher = new ManualUiDispatcher();
        var locale = new LocaleStore(dispatcher);
        var notifications = new NotificationStore(dispatcher);
        var keystrokes = new RecordingKeystrokeDispatcher { ReturnValue = true };
        var writeStarted = new ManualResetEventSlim(false);
        var releaseWrite = new ManualResetEventSlim(false);

        var host = new FakeHost
        {
            OnPasteSelected = (id, _) =>
            {
                writeStarted.Set();
                releaseWrite.Wait(TimeSpan.FromSeconds(2));
                return new PasteWriteOutcome(PasteId: id, WrittenToClipboard: true, ReadyToPaste: true);
            },
        };

        using var store = new PastePanelStore(
            dispatcher,
            locale,
            notifications,
            keystrokes,
            repeatPressGuard: TimeSpan.Zero);
        store.AttachHostForTesting(host);
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(88, "Payload", createdAtMs: 500)],
            NextCursor: null,
            HasMore: false));

        var done = new TaskCompletionSource<PastePanelPasteOutcome>();
        store.Paste(
            store.Items[0],
            isTargetForeground: () => true,
            onComplete: r => done.TrySetResult(r));

        Assert.True(writeStarted.Wait(TimeSpan.FromSeconds(2)));
        store.OnHidden();
        releaseWrite.Set();

        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (!done.Task.IsCompleted && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }

        Assert.Equal(new PastePanelPasteOutcome.CopiedManualPasteRequired(88), await done.Task);
        Assert.Empty(keystrokes.SentSpecs);
        Assert.Null(store.HighlightedPasteId);
    }

    private sealed class DisposableTrackingSubscriptionHandle : ISubscriptionHandle, IDisposable
    {
        private int _cancelCount;
        private int _disposeCount;

        public int CancelCount => Volatile.Read(ref _cancelCount);
        public int DisposeCount => Volatile.Read(ref _disposeCount);

        public void SetQuery(HistoryQuery query)
        {
        }

        public void Cancel() => Interlocked.Increment(ref _cancelCount);

        public bool IsCancelled() => CancelCount > 0;

        public void Dispose() => Interlocked.Increment(ref _disposeCount);
    }

    private sealed class ToggleableUiDispatcher : IUiDispatcher
    {
        private readonly ManualUiDispatcher _inner = new();
        public bool AcceptEnqueue { get; set; } = true;

        public bool TryEnqueue(Action action) => AcceptEnqueue && _inner.TryEnqueue(action);

        public void DrainAll() => _inner.DrainAll();
    }

    [Fact]
    public async Task PastePanelStore_LateSubscriptionAfterHideAndRejectedEnqueue_CancelsAndDisposesHandleOnce()
    {
        // Case 1: panel hides while SubscribeHistory is still running in the background.
        var dispatcher = new ManualUiDispatcher();
        var locale = new LocaleStore(dispatcher);
        var keystrokes = new RecordingKeystrokeDispatcher();
        var subscribeEntered = new ManualResetEventSlim(false);
        var releaseSubscribe = new ManualResetEventSlim(false);
        var lateHandle = new DisposableTrackingSubscriptionHandle();
        var host = new FakeHost
        {
            OnSubscribeHistory = (_, _) =>
            {
                subscribeEntered.Set();
                releaseSubscribe.Wait(TimeSpan.FromSeconds(2));
                return lateHandle;
            },
        };

        using (var store = new PastePanelStore(dispatcher, locale, notificationStore: null, keystrokes))
        {
            store.OnShown(host);
            Assert.True(subscribeEntered.Wait(TimeSpan.FromSeconds(2)));
            store.OnHidden();
            releaseSubscribe.Set();

            var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
            while ((lateHandle.CancelCount == 0 || lateHandle.DisposeCount == 0) && DateTime.UtcNow < deadline)
            {
                dispatcher.DrainAll();
                await Task.Delay(10);
            }
        }

        Assert.Equal(1, lateHandle.CancelCount);
        Assert.Equal(1, lateHandle.DisposeCount);

        // Case 2: UI dispatcher rejects TryEnqueue when SubscribeHistory finishes.
        var rejectingDispatcher = new ToggleableUiDispatcher { AcceptEnqueue = false };
        var rejectedHandle = new DisposableTrackingSubscriptionHandle();
        var host2 = new FakeHost
        {
            OnSubscribeHistory = (_, _) => rejectedHandle,
        };

        using (var store2 = new PastePanelStore(rejectingDispatcher, locale, notificationStore: null, keystrokes))
        {
            store2.OnShown(host2);
            var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
            while ((rejectedHandle.CancelCount == 0 || rejectedHandle.DisposeCount == 0) && DateTime.UtcNow < deadline)
            {
                await Task.Delay(10);
            }
        }

        Assert.Equal(1, rejectedHandle.CancelCount);
        Assert.Equal(1, rejectedHandle.DisposeCount);
    }

    [Fact]
    public async Task PastePanelStore_ReportsFailureWithoutKeystrokeOrHighlightWhenWriteFails()
    {
        var dispatcher = new ManualUiDispatcher();
        var locale = new LocaleStore(dispatcher);
        var keystrokes = new RecordingKeystrokeDispatcher { ReturnValue = true };
        var host = new FakeHost
        {
            OnPasteSelected = (id, _) => new PasteWriteOutcome(
                PasteId: id,
                WrittenToClipboard: false,
                ReadyToPaste: false),
        };

        using var store = new PastePanelStore(
            dispatcher,
            locale,
            notificationStore: null,
            keystrokes,
            repeatPressGuard: TimeSpan.Zero);
        store.AttachHostForTesting(host);
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(99, "Locked", createdAtMs: 500)],
            NextCursor: null,
            HasMore: false));

        var done = new TaskCompletionSource<PastePanelPasteOutcome>();
        store.Paste(store.Items[0], onComplete: r => done.TrySetResult(r));

        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (!done.Task.IsCompleted && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }

        var outcome = await done.Task;
        Assert.IsType<PastePanelPasteOutcome.Failed>(outcome);
        Assert.Empty(keystrokes.SentSpecs);
        Assert.Null(store.HighlightedPasteId);
    }

    [Fact]
    public async Task PastePanelStore_PaginatesAndReconcilesLiveUpdates()
    {
        var dispatcher = new ManualUiDispatcher();
        var locale = new LocaleStore(dispatcher);
        var keystrokes = new RecordingKeystrokeDispatcher();
        var host = new FakeHost
        {
            OnQueryPage = query =>
            {
                if (query.After?.Id == 2)
                {
                    return new HistorySnapshot(
                        Revision: 1,
                        QueryGeneration: query.Generation,
                        Items: [MakeCard(1, "Oldest", createdAtMs: 100)],
                        NextCursor: null,
                        HasMore: false);
                }
                if (query.After?.Id == 3)
                {
                    return new HistorySnapshot(
                        Revision: 2,
                        QueryGeneration: query.Generation,
                        Items: [MakeCard(2, "Middle", createdAtMs: 200), MakeCard(1, "Oldest", createdAtMs: 100)],
                        NextCursor: null,
                        HasMore: false);
                }
                return new HistorySnapshot(1, query.Generation, Array.Empty<PasteCardViewModel>(), null, false);
            },
        };

        using var store = new PastePanelStore(
            dispatcher,
            locale,
            notificationStore: null,
            keystrokes,
            pageSize: 2,
            repeatPressGuard: TimeSpan.Zero);
        store.AttachHostForTesting(host);

        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(3, "New", createdAtMs: 300), MakeCard(2, "Middle", createdAtMs: 200)],
            NextCursor: new HistoryCursor(200, 2),
            HasMore: true));

        Assert.Equal(2, store.Items.Count);
        Assert.True(store.HasMore);

        store.LoadMore();
        var deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (store.IsLoadingMore && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }

        Assert.Equal([3L, 2L, 1L], store.Items.Select(x => x.Id).ToArray());
        Assert.False(store.HasMore);

        // Live capture inserts item 4 at head; page 1 becomes [4, 3], tail reconciles cleanly
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 2,
            QueryGeneration: 1,
            Items: [MakeCard(4, "BrandNew", createdAtMs: 400), MakeCard(3, "New", createdAtMs: 300)],
            NextCursor: new HistoryCursor(300, 3),
            HasMore: true));

        deadline = DateTime.UtcNow + TimeSpan.FromSeconds(2);
        while (DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            if (store.Items.Count == 4)
            {
                break;
            }
            await Task.Delay(10);
        }

        Assert.Equal([4L, 3L, 2L, 1L], store.Items.Select(x => x.Id).ToArray());
    }

    [Fact]
    public void ButtonBitmapRenderer_ProducesCircularGradientWithTransparentCornersAndWhiteGlyph()
    {
        const int size = 48;
        var bgra = PastePanelButtonBitmapRenderer.RenderPremultipliedBgra32(size);
        Assert.Equal(size * size * 4, bgra.Length);

        // All four corners lie outside the circle -> alpha == 0
        Assert.Equal(0, bgra[3]); // (0, 0)
        Assert.Equal(0, bgra[((size - 1) * 4) + 3]); // (47, 0)
        Assert.Equal(0, bgra[((size - 1) * size * 4) + 3]); // (0, 47)
        Assert.Equal(0, bgra[(((size - 1) * size + (size - 1)) * 4) + 3]); // (47, 47)

        // Top-interior blue gradient pixel (24, 4) is opaque and strongly blue (B > R)
        var topOffset = (4 * size + 24) * 4;
        Assert.Equal(255, bgra[topOffset + 3]);
        Assert.True(bgra[topOffset + 0] > bgra[topOffset + 2]);

        // White glyph pixels exist inside the central glyph region
        var hasBrightWhiteGlyphPixel = false;
        for (var y = 14; y < 34; y++)
        {
            for (var x = 14; x < 34; x++)
            {
                var off = (y * size + x) * 4;
                if (bgra[off + 3] == 255 && bgra[off + 0] >= 245 && bgra[off + 1] >= 245 && bgra[off + 2] >= 245)
                {
                    hasBrightWhiteGlyphPixel = true;
                    break;
                }
            }
            if (hasBrightWhiteGlyphPixel) break;
        }
        Assert.True(hasBrightWhiteGlyphPixel);
    }

    [Fact]
    public void VerticalScrollbarMetrics_HandlesNonScrollableClampingAndThumbMapping()
    {
        var nonScrollable = VerticalScrollbarMetrics.Calculate(
            contentOffsetY: 0,
            viewportHeight: 420,
            contentHeight: 300,
            trackHeight: 408);
        Assert.False(nonScrollable.IsScrollable);
        Assert.Equal(0.0, nonScrollable.ThumbHeight);
        Assert.Equal(0.0, nonScrollable.ThumbOffsetY);

        var midScroll = VerticalScrollbarMetrics.Calculate(
            contentOffsetY: 440,
            viewportHeight: 420,
            contentHeight: 1300,
            trackHeight: 408);
        Assert.True(midScroll.IsScrollable);
        Assert.Equal(880.0, midScroll.MaxScrollOffset);
        Assert.Equal(408.0 * (420.0 / 1300.0), midScroll.ThumbHeight, precision: 6);
        Assert.Equal((408.0 - midScroll.ThumbHeight) * 0.5, midScroll.ThumbOffsetY, precision: 6);

        var mappedOffset = VerticalScrollbarMetrics.ContentOffsetYForThumbOffset(
            thumbOffsetY: midScroll.ThumbOffsetY,
            thumbHeight: midScroll.ThumbHeight,
            trackHeight: 408,
            maxScrollOffset: midScroll.MaxScrollOffset);
        Assert.Equal(440.0, mappedOffset, precision: 6);

        // Very tall list clamps thumb height to MinThumbHeight (24)
        var hugeList = VerticalScrollbarMetrics.Calculate(
            contentOffsetY: 50_000,
            viewportHeight: 420,
            contentHeight: 100_000,
            trackHeight: 408);
        Assert.True(hugeList.IsScrollable);
        Assert.Equal(VerticalScrollbarMetrics.MinThumbHeight, hugeList.ThumbHeight);

        // Visibility rules honor Windows AutoHideScrollBars setting
        Assert.False(VerticalScrollbarMetrics.ShouldShowThumb(false, false, true, true, true));
        Assert.True(VerticalScrollbarMetrics.ShouldShowThumb(true, autoHideScrollBars: false, false, false, false));
        Assert.False(VerticalScrollbarMetrics.ShouldShowThumb(true, autoHideScrollBars: true, false, false, false));
        Assert.True(VerticalScrollbarMetrics.ShouldShowThumb(true, autoHideScrollBars: true, isTemporarilyVisible: true, false, false));
        Assert.True(VerticalScrollbarMetrics.ShouldShowThumb(true, autoHideScrollBars: true, false, isHovered: true, false));
        Assert.True(VerticalScrollbarMetrics.ShouldShowThumb(true, autoHideScrollBars: true, false, false, isDragging: true));

        // Vertical mouse wheel forwarding: negative delta scrolls down, positive scrolls up, clamped to [0, max]
        Assert.Equal(48.0, VerticalScrollbarMetrics.NextOffsetForWheelDelta(0.0, -120, 500.0), precision: 6);
        Assert.Equal(96.0, VerticalScrollbarMetrics.NextOffsetForWheelDelta(48.0, -120, 500.0), precision: 6);
        Assert.Equal(48.0, VerticalScrollbarMetrics.NextOffsetForWheelDelta(96.0, 120, 500.0), precision: 6);
        Assert.Equal(0.0, VerticalScrollbarMetrics.NextOffsetForWheelDelta(20.0, 120, 500.0), precision: 6);
        Assert.Equal(500.0, VerticalScrollbarMetrics.NextOffsetForWheelDelta(480.0, -120, 500.0), precision: 6);
        Assert.Equal(24.0, VerticalScrollbarMetrics.NextOffsetForWheelDelta(0.0, -60, 500.0), precision: 6);
        Assert.Equal(0.0, VerticalScrollbarMetrics.NextOffsetForWheelDelta(10.0, -120, 0.0), precision: 6);

        // Viewport-scaled wheel step matches WinUI ScrollViewer (max(48, viewportHeight * 0.15))
        Assert.Equal(48.0, VerticalScrollbarMetrics.WheelScrollStepDip(200.0), precision: 6);
        Assert.Equal(48.0, VerticalScrollbarMetrics.WheelScrollStepDip(320.0), precision: 6);
        Assert.Equal(62.7, VerticalScrollbarMetrics.WheelScrollStepDip(418.0), precision: 6);
        Assert.Equal(62.7, VerticalScrollbarMetrics.NextOffsetForWheelDelta(
            0.0, -120, 1000.0, VerticalScrollbarMetrics.WheelScrollStepDip(418.0)), precision: 6);
    }
}
