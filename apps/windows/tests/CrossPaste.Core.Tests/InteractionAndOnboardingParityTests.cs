using System.Collections.Concurrent;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

/// <summary>
/// Unit tests covering PR 2 Windows interaction and onboarding 1:1 parity with Kotlin Desktop &amp; macOS:
/// 1. Card Drag &amp; Drop payload construction across all 7 types
/// 2. Shift+click ordered multi-selection &amp; sequential multi-paste with cancellation/serialization
/// 3. Tag bar press-and-hold center-crossed-center drag reorder
/// 4. First-launch Main Window presentation, TutorialButton visibility, and localized CrossPaste URLs
/// 5. Color card hex parsing/editing &amp; RTF external app open + deactivation guards
/// </summary>
public sealed class InteractionAndOnboardingParityTests
{
    private static PasteCardViewModel MakeCard(long id, PasteKind kind = PasteKind.Text, string preview = "item") => new(
        Id: id,
        CreatedAtMs: 1_700_000_000_000 + id * 1000,
        Kind: kind,
        Preview: preview,
        Title: null,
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
        IsLoading: false);

    private static PasteDetailViewModel MakeDetail(
        long id,
        PasteKind kind = PasteKind.Text,
        string? fullText = null,
        string? html = null,
        string? rtf = null,
        string? url = null,
        int? colorArgb = null,
        string[]? filePaths = null) => new(
        Id: id,
        CreatedAtMs: 1_700_000_000_000,
        Kind: kind,
        Title: null,
        SourceApp: null,
        SourceIconPath: null,
        FullText: fullText,
        Html: html,
        Rtf: rtf,
        Url: url,
        UrlTitle: null,
        ColorArgb: colorArgb,
        ImagePath: null,
        ImageWidth: null,
        ImageHeight: null,
        FilePaths: filePaths ?? Array.Empty<string>(),
        SizeBytes: 0,
        Favorite: false,
        IsRemote: false,
        TagIds: Array.Empty<long>());

    private sealed class RecordingKeystrokeDispatcher : IPasteKeystrokeDispatcher
    {
        public int SendCount;
        public bool ShouldSucceed { get; set; } = true;
        public Action? OnSend { get; set; }

        public bool SendCtrlV()
        {
            Interlocked.Increment(ref SendCount);
            OnSend?.Invoke();
            return ShouldSucceed;
        }

        public bool SendPasteShortcut(WindowsPasteKeySpec spec) => SendCtrlV();
    }

    // =========================================================================
    // 1. Card Drag & Drop Payload
    // =========================================================================

    [Fact]
    public void CardDragPayload_LoadingCardReturnsEmptyAndSkipsDetailFetch()
    {
        var loading = MakeCard(1, PasteKind.Image, "photo.png") with { IsLoading = true };
        Assert.False(CardDragPayloadBuilder.RequiresDetailFetch(loading));
        var payload = CardDragPayloadBuilder.Build(loading, detail: null);
        Assert.False(payload.HasPayload);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void CardDragPayload_ColorCardBuildsHexWithoutDetailFetch()
    {
        var opaqueColor = MakeCard(2, PasteKind.Color, "#336699FF") with { ColorArgb = unchecked((int)0xFF336699) };
        Assert.False(CardDragPayloadBuilder.RequiresDetailFetch(opaqueColor));
        var opaquePayload = CardDragPayloadBuilder.Build(opaqueColor, detail: null);
        Assert.True(opaquePayload.HasPayload);
        Assert.Equal("#336699FF", opaquePayload.Text);

        var translucent = MakeCard(3, PasteKind.Color, "#33669980") with { ColorArgb = unchecked((int)0x80336699) };
        var translucentPayload = CardDragPayloadBuilder.Build(translucent, detail: null);
        Assert.Equal("#33669980", translucentPayload.Text);
    }

    [Fact]
    public void CardDragPayload_TextHtmlRtfRequireFullDetailAndNeverFallbackToTruncatedPreview()
    {
        var textCard = MakeCard(10, PasteKind.Text, "truncated preview...");
        Assert.True(CardDragPayloadBuilder.RequiresDetailFetch(textCard));
        Assert.False(CardDragPayloadBuilder.Build(textCard, detail: null).HasPayload);

        var textPayload = CardDragPayloadBuilder.Build(textCard, MakeDetail(10, PasteKind.Text, fullText: "Full untrimmed body"));
        Assert.Equal("Full untrimmed body", textPayload.Text);

        var htmlCard = MakeCard(11, PasteKind.Html, "hello");
        var htmlPayload = CardDragPayloadBuilder.Build(
            htmlCard,
            MakeDetail(11, PasteKind.Html, fullText: "hello", html: "<p><b>hello</b></p>"));
        Assert.Equal("<p><b>hello</b></p>", htmlPayload.Html);
        Assert.Equal("hello", htmlPayload.Text);

        var rtfCard = MakeCard(12, PasteKind.Rtf, "hello");
        var rtfPayload = CardDragPayloadBuilder.Build(
            rtfCard,
            MakeDetail(12, PasteKind.Rtf, fullText: "hello", rtf: @"{\rtf1\ansi hello}"));
        Assert.Equal(@"{\rtf1\ansi hello}", rtfPayload.Rtf);
        Assert.Equal("hello", rtfPayload.Text);
    }

    [Fact]
    public void CardDragPayload_UrlPopulatesWebUriForHttpHttpsAndTextForAllSchemes()
    {
        var httpsCard = MakeCard(20, PasteKind.Url, "https://crosspaste.com") with { UrlRaw = "https://crosspaste.com" };
        var httpsPayload = CardDragPayloadBuilder.Build(httpsCard, MakeDetail(20, PasteKind.Url, url: "https://crosspaste.com/docs"));
        Assert.Equal("https://crosspaste.com/docs", httpsPayload.Text);
        Assert.Equal(new Uri("https://crosspaste.com/docs"), httpsPayload.WebUri);

        var mailtoCard = MakeCard(21, PasteKind.Url, "mailto:support@crosspaste.com") with { UrlRaw = "mailto:support@crosspaste.com" };
        var mailtoPayload = CardDragPayloadBuilder.Build(mailtoCard, MakeDetail(21, PasteKind.Url, url: "mailto:support@crosspaste.com"));
        Assert.Equal("mailto:support@crosspaste.com", mailtoPayload.Text);
        Assert.Null(mailtoPayload.WebUri);
    }

    [Fact]
    public void CardDragPayload_ImageAndFileHandleSingleMultiDirectoriesAndMissingPaths()
    {
        var existingFiles = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            @"C:\Data\img1.png",
            @"C:\Data\img2.png",
            @"C:\Data\doc.pdf",
        };
        var existingDirs = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
        {
            @"C:\Data\FolderA",
        };

        var singleImage = MakeCard(30, PasteKind.Image) with { PrimaryFilePath = @"C:\Data\img1.png" };
        var singlePayload = CardDragPayloadBuilder.Build(
            singleImage,
            MakeDetail(30, PasteKind.Image, filePaths: [@"C:\Data\img1.png"]),
            fileExists: existingFiles.Contains,
            directoryExists: existingDirs.Contains);
        Assert.Equal(@"C:\Data\img1.png", singlePayload.BitmapFilePath);
        Assert.Single(singlePayload.StorageEntries);
        Assert.False(singlePayload.StorageEntries[0].IsDirectory);

        var multiImage = MakeCard(31, PasteKind.Image) with { PrimaryFilePath = @"C:\Data\img1.png", FileCount = 2 };
        var multiPayload = CardDragPayloadBuilder.Build(
            multiImage,
            MakeDetail(31, PasteKind.Image, filePaths: [@"C:\Data\img1.png", @"C:\Data\img2.png", @"C:\Data\missing.png"]),
            fileExists: existingFiles.Contains,
            directoryExists: existingDirs.Contains);
        Assert.Null(multiPayload.BitmapFilePath);
        Assert.Equal(2, multiPayload.StorageEntries.Count);

        var mixedFiles = MakeCard(32, PasteKind.File) with { PrimaryFilePath = @"C:\Data\doc.pdf", FileCount = 2 };
        var filePayload = CardDragPayloadBuilder.Build(
            mixedFiles,
            MakeDetail(32, PasteKind.File, filePaths: [@"C:\Data\doc.pdf", @"C:\Data\FolderA", @"C:\Data\doc.pdf"]),
            fileExists: existingFiles.Contains,
            directoryExists: existingDirs.Contains);
        Assert.Null(filePayload.BitmapFilePath);
        Assert.Equal(2, filePayload.StorageEntries.Count);
        Assert.False(filePayload.StorageEntries[0].IsDirectory);
        Assert.True(filePayload.StorageEntries[1].IsDirectory);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void CardDragVisualHelper_ComputePreviewSizeShrinksByFifteenPercentInDipSpace()
    {
        // Standard 260x260 DIP card shrinks 15% -> 221x221 (WinUI DragUI applies display DPI scaling).
        var standard = CardDragVisualHelper.ComputePreviewSize(260.0, 260.0);
        Assert.Equal(221, standard.Width);
        Assert.Equal(221, standard.Height);

        // Tall 360x360 DIP card shrinks 15% -> 306x306.
        var tall = CardDragVisualHelper.ComputePreviewSize(360.0, 360.0);
        Assert.Equal(306, tall.Width);
        Assert.Equal(306, tall.Height);

        // Compact 180x180 DIP card shrinks 15% -> 153x153.
        var compact = CardDragVisualHelper.ComputePreviewSize(180.0, 180.0);
        Assert.Equal(153, compact.Width);
        Assert.Equal(153, compact.Height);

        // Invalid dimensions return empty preview size.
        var invalid = CardDragVisualHelper.ComputePreviewSize(0.0, 260.0);
        Assert.Equal(0, invalid.Width);
        Assert.Equal(0, invalid.Height);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void CardDragVisualHelper_ComputeAnchorPointMapsProportionallyAndClamps()
    {
        var center = CardDragVisualHelper.ComputeAnchorPoint(130.0, 130.0, 260.0, 260.0, 374, 374);
        Assert.Equal(187.0, center.X);
        Assert.Equal(187.0, center.Y);

        var quarter = CardDragVisualHelper.ComputeAnchorPoint(65.0, 195.0, 260.0, 260.0, 200, 200);
        Assert.Equal(50.0, quarter.X);
        Assert.Equal(150.0, quarter.Y);

        var clamped = CardDragVisualHelper.ComputeAnchorPoint(-20.0, 500.0, 260.0, 260.0, 200, 200);
        Assert.Equal(0.0, clamped.X);
        Assert.Equal(200.0, clamped.Y);

        var fallbackCenter = CardDragVisualHelper.ComputeAnchorPoint(double.NaN, double.NaN, 260.0, 260.0, 200, 200);
        Assert.Equal(100.0, fallbackCenter.X);
        Assert.Equal(100.0, fallbackCenter.Y);
    }

    [Fact]
    public void CardDragVisualHelper_ApplyPremultipliedOpacityScalesChannelsAndPreservesInvariant()
    {
        // Pixel 0: opaque white (255, 255, 255, 255)
        // Pixel 1: translucent premultiplied color (50, 100, 128, 128)
        // Pixel 2: transparent corner (0, 0, 0, 0)
        byte[] pixels =
        [
            255, 255, 255, 255,
            50, 100, 128, 128,
            0, 0, 0, 0,
        ];

        CardDragVisualHelper.ApplyPremultipliedOpacity(pixels, CardDragVisualHelper.PreviewOpacity);

        // 255 * 0.70 = 178.5 -> 179
        Assert.Equal(179, pixels[3]);
        Assert.Equal(179, pixels[0]);
        Assert.Equal(179, pixels[1]);
        Assert.Equal(179, pixels[2]);

        // Translucent pixel scales proportionally and preserves B,G,R <= A
        Assert.Equal(90, pixels[7]);
        Assert.True(pixels[4] <= pixels[7] && pixels[5] <= pixels[7] && pixels[6] <= pixels[7]);
        Assert.Equal(35, pixels[4]);
        Assert.Equal(70, pixels[5]);
        Assert.Equal(90, pixels[6]);

        // Transparent corner stays strictly zero
        Assert.Equal(0, pixels[8]);
        Assert.Equal(0, pixels[9]);
        Assert.Equal(0, pixels[10]);
        Assert.Equal(0, pixels[11]);

        // Zero opacity clears all channels
        CardDragVisualHelper.ApplyPremultipliedOpacity(pixels, 0.0);
        Assert.All(pixels, b => Assert.Equal(0, b));
    }

    // =========================================================================
    // 2. Shift + Click Multi-Selection & Sequential Multi-Paste
    // =========================================================================

    [Fact]
    public void HistoryStore_ShiftClickMaintainsOrderedMultiSelectionAndKeepsAtLeastOne()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, clipboardWriteQueue: new SerialClipboardWriteQueue());
        store.Attach(host);

        var cards = new[] { MakeCard(10), MakeCard(20), MakeCard(30), MakeCard(40) };
        host.LastListener!.OnSnapshot(new HistorySnapshot(1, store.CurrentGeneration, cards, null, false));

        // Initial selection defaults to first item (10)
        Assert.Equal([10L], store.SelectedPasteIds);
        Assert.True(store.IsCardSelected(10));
        Assert.False(store.IsCardSelected(30));

        // Shift+click 30, then 20 -> preserves click order [10, 30, 20]
        store.ClickCard(30, isShiftPressed: true);
        store.ClickCard(20, isShiftPressed: true);
        Assert.Equal([10L, 30L, 20L], store.SelectedPasteIds);
        Assert.Equal(20L, store.PrimaryScrollTargetPasteId);
        Assert.Equal(SearchFocusZone.PasteList, store.FocusedZone);

        // Shift+click 10 -> deselects 10, leaving [30, 20]
        store.ClickCard(10, isShiftPressed: true);
        Assert.Equal([30L, 20L], store.SelectedPasteIds);

        // Shift+click 30 -> deselects 30, leaving [20]
        store.ClickCard(30, isShiftPressed: true);
        Assert.Equal([20L], store.SelectedPasteIds);

        // Shift+click last remaining item (20) -> MUST keep [20] selected
        store.ClickCard(20, isShiftPressed: true);
        Assert.Equal([20L], store.SelectedPasteIds);

        // Arrow navigation collapses multi-selection using min/max index (Kotlin PasteSelectionViewModel)
        store.ClickCard(40, isShiftPressed: true); // [20, 40] (indexes 1 and 3)
        store.MoveSelection(-1); // min(1,3) - 1 = index 0 -> card 10
        Assert.Equal([10L], store.SelectedPasteIds);

        store.ClickCard(30, isShiftPressed: true); // [10, 30] (indexes 0 and 2)
        store.MoveSelection(+1); // max(0,2) + 1 = index 3 -> card 40
        Assert.Equal([40L], store.SelectedPasteIds);

        // Plain click collapses multi-selection to single item
        store.ClickCard(10, isShiftPressed: true);
        Assert.Equal([40L, 10L], store.SelectedPasteIds);
        store.ClickCard(20, isShiftPressed: false);
        Assert.Equal([20L], store.SelectedPasteIds);

        // Live snapshot refresh preserves surviving selected IDs in click order and drops deleted ones
        store.ClickCard(40, isShiftPressed: true);
        store.ClickCard(10, isShiftPressed: true); // [20, 40, 10]
        host.LastListener!.OnSnapshot(new HistorySnapshot(2, store.CurrentGeneration, [MakeCard(10), MakeCard(20)], null, false));
        Assert.Equal([20L, 10L], store.SelectedPasteIds);
    }

    [Fact]
    public async Task PasteActionController_SequentialPasteWritesInOrderAndHidesOnce()
    {
        var writtenIds = new ConcurrentQueue<long>();
        var host = new FakeHost
        {
            OnPasteSelected = (id, _) =>
            {
                writtenIds.Enqueue(id);
                return new PasteWriteOutcome(id, WrittenToClipboard: true, ReadyToPaste: true);
            }
        };
        var keystrokes = new RecordingKeystrokeDispatcher();
        var controller = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keystrokes,
            focusRestoreDelay: TimeSpan.Zero,
            focusPollInterval: TimeSpan.FromMilliseconds(1),
            focusRestoreTimeout: TimeSpan.FromMilliseconds(50),
            sequentialPasteInterval: TimeSpan.FromMilliseconds(15),
            writeQueue: new SerialClipboardWriteQueue());

        var hideCount = 0;
        var completion = new TaskCompletionSource<PasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);

        var started = controller.PerformSequentialPaste(
            [30L, 10L, 20L],
            PasteWriteMode.Default,
            host,
            onBeforeFocusRestore: () => Interlocked.Increment(ref hideCount),
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => completion.TrySetResult(r));

        Assert.True(started);
        // Second overlapping paste is rejected cleanly while sequence is in flight
        Assert.False(controller.PerformSequentialPaste(
            [99L],
            PasteWriteMode.Default,
            host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: _ => { }));

        var result = await completion.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var pasted = Assert.IsType<PasteDispatchResult.PastedAutomatically>(result);
        Assert.Equal(20L, pasted.PasteId);
        Assert.Equal([30L, 10L, 20L], writtenIds.ToArray());
        Assert.Equal(1, hideCount);
        Assert.Equal(3, Volatile.Read(ref keystrokes.SendCount));
        Assert.False(controller.IsPasteInFlight);
    }

    [Fact]
    public async Task PasteActionController_CancelPendingSequenceStopsRemainingItemsImmediately()
    {
        var writtenIds = new ConcurrentQueue<long>();
        var firstKeystrokeSent = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var host = new FakeHost
        {
            OnPasteSelected = (id, _) =>
            {
                writtenIds.Enqueue(id);
                return new PasteWriteOutcome(id, WrittenToClipboard: true, ReadyToPaste: true);
            }
        };
        var keystrokes = new RecordingKeystrokeDispatcher
        {
            OnSend = () => firstKeystrokeSent.TrySetResult()
        };
        var controller = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keystrokes,
            focusRestoreDelay: TimeSpan.Zero,
            sequentialPasteInterval: TimeSpan.FromSeconds(5),
            writeQueue: new SerialClipboardWriteQueue());

        var completedCount = 0;
        Assert.True(controller.PerformSequentialPaste(
            [1L, 2L, 3L],
            PasteWriteMode.Default,
            host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: _ => Interlocked.Increment(ref completedCount)));

        await firstKeystrokeSent.Task.WaitAsync(TimeSpan.FromSeconds(5));
        controller.CancelPendingSequence();
        Assert.False(controller.IsPasteInFlight);

        await Task.Delay(50);
        Assert.Equal([1L], writtenIds.ToArray());
        Assert.Equal(1, Volatile.Read(ref keystrokes.SendCount));
        Assert.Equal(0, Volatile.Read(ref completedCount));
    }

    [Fact]
    public async Task PasteActionController_StopsSequenceWhenTargetLosesFocusMidBatch()
    {
        var writtenIds = new ConcurrentQueue<long>();
        var isForeground = 1;
        var host = new FakeHost
        {
            OnPasteSelected = (id, _) =>
            {
                writtenIds.Enqueue(id);
                return new PasteWriteOutcome(id, WrittenToClipboard: true, ReadyToPaste: true);
            }
        };
        var keystrokes = new RecordingKeystrokeDispatcher
        {
            OnSend = () => Interlocked.Exchange(ref isForeground, 0)
        };
        var controller = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keystrokes,
            focusRestoreDelay: TimeSpan.Zero,
            sequentialPasteInterval: TimeSpan.FromMilliseconds(10),
            writeQueue: new SerialClipboardWriteQueue());

        var completion = new TaskCompletionSource<PasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        controller.PerformSequentialPaste(
            [11L, 22L, 33L],
            PasteWriteMode.Default,
            host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => Volatile.Read(ref isForeground) != 0,
            onComplete: r => completion.TrySetResult(r));

        var result = await completion.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var pasted = Assert.IsType<PasteDispatchResult.PastedAutomatically>(result);
        Assert.Equal(11L, pasted.PasteId);
        Assert.Equal([11L], writtenIds.ToArray());
        Assert.Equal(1, Volatile.Read(ref keystrokes.SendCount));
    }

    [Fact]
    public async Task SerialClipboardWriteQueue_SerializesOverlappingWritesStrictly()
    {
        var queue = new SerialClipboardWriteQueue();
        var events = new ConcurrentQueue<string>();
        var firstEntered = new ManualResetEventSlim(false);
        var allowFirstFinish = new ManualResetEventSlim(false);

        var t1 = queue.RunAsync(() =>
        {
            events.Enqueue("start-1");
            firstEntered.Set();
            allowFirstFinish.Wait(TimeSpan.FromSeconds(5));
            events.Enqueue("end-1");
            return 1;
        });

        Assert.True(firstEntered.Wait(TimeSpan.FromSeconds(5)));

        var t2 = queue.RunAsync(() =>
        {
            events.Enqueue("start-2");
            events.Enqueue("end-2");
            return 2;
        });

        await Task.Delay(25);
        allowFirstFinish.Set();

        Assert.Equal(1, await t1);
        Assert.Equal(2, await t2);
        Assert.Equal(["start-1", "end-1", "start-2", "end-2"], events.ToArray());
    }

    // =========================================================================
    // 3. Tag Bar Drag Reorder
    // =========================================================================

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void TagDragReorderState_SwapsOnCenterCrossWithUnequalWidthCompensation()
    {
        var tagA = new PasteTagViewModel(1, "A", unchecked((long)0xFF4285F4), 1);
        var tagB = new PasteTagViewModel(2, "LongTagName", unchecked((long)0xFF34A853), 2);
        var tagC = new PasteTagViewModel(3, "C", unchecked((long)0xFFEA4335), 3);
        var persisted = new List<PasteTagViewModel> { tagA, tagB, tagC };

        var state = new TagDragReorderState(persisted);
        state.StartDrag(tagId: 1, initialDriftX: 0);
        Assert.True(state.IsDragging(1));

        // Layout frames: A=[0..40] (mid 20), B=[48..148] (mid 98), C=[156..196] (mid 176)
        var frames = new Dictionary<long, TagChipFrame>
        {
            [1] = new TagChipFrame(0, 40),
            [2] = new TagChipFrame(48, 100),
            [3] = new TagChipFrame(156, 40),
        };

        // Moving 70px puts A center at 90 <= B center 98 -> no swap yet (hysteresis)
        Assert.False(state.HandleDragMove(70, frames, out _, out _));
        Assert.Equal([1L, 2L, 3L], state.DisplayList.Select(t => t.Id).ToArray());

        // Moving +10px puts A center at 100 > B center 98 -> swap A(0) with B(1)!
        Assert.True(state.HandleDragMove(10, frames, out var fromIdx, out var toIdx));
        Assert.Equal(0, fromIdx);
        Assert.Equal(1, toIdx);
        Assert.Equal([2L, 1L, 3L], state.DisplayList.Select(t => t.Id).ToArray());

        // Unequal-width compensation: A lands at B.MaxX - A.Width = 148 - 40 = 108, so DragOffsetX = 80 + (0 - 108) = -28
        Assert.Equal(-28.0, state.DragOffsetX, precision: 6);

        // SyncFromSource must NOT clobber active drag order
        state.SyncFromSource(persisted);
        Assert.Equal([2L, 1L, 3L], state.DisplayList.Select(t => t.Id).ToArray());

        // Finalize returns changed order
        var finalOrder = state.FinalizeDrag(persisted);
        Assert.NotNull(finalOrder);
        Assert.Equal([2L, 1L, 3L], finalOrder);
        Assert.Null(state.DraggingTagId);
        Assert.Equal(0.0, state.DragOffsetX);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void TagDragReorderState_UnchangedOrderReturnsNullAndCancelReverts()
    {
        var tags = new List<PasteTagViewModel>
        {
            new(1, "Work", 1, 1),
            new(2, "Home", 2, 2),
        };
        var state = new TagDragReorderState(tags);

        state.StartDrag(1, 0);
        Assert.Null(state.FinalizeDrag(tags));

        state.StartDrag(1, 0);
        var frames = new Dictionary<long, TagChipFrame>
        {
            [1] = new TagChipFrame(0, 50),
            [2] = new TagChipFrame(58, 50),
        };
        Assert.True(state.HandleDragMove(70, frames, out _, out _));
        Assert.Equal([2L, 1L], state.DisplayList.Select(t => t.Id).ToArray());

        state.CancelDrag(tags);
        Assert.Null(state.DraggingTagId);
        Assert.Equal([1L, 2L], state.DisplayList.Select(t => t.Id).ToArray());
    }

    [Fact]
    public async Task HistoryStore_ReorderTagsAsyncAppliesOptimisticOrderImmediately()
    {
        var host = new FakeHost();
        host.StoredTags.Add(new PasteTagViewModel(1, "Alpha", 1, 1));
        host.StoredTags.Add(new PasteTagViewModel(2, "Beta", 2, 2));

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, clipboardWriteQueue: new SerialClipboardWriteQueue());
        store.Attach(host);
        await store.RefreshTagsAsync();
        Assert.Equal([1L, 2L], store.Tags.Select(t => t.Id).ToArray());

        await store.ReorderTagsAsync([2L, 1L]);
        Assert.Equal([2L, 1L], store.Tags.Select(t => t.Id).ToArray());
        Assert.Equal([2L, 1L], host.StoredTags.Select(t => t.Id).ToArray());
    }

    // =========================================================================
    // 4. First-Launch & TutorialButton + Localized CrossPaste URLs
    // =========================================================================

    [Fact]
    public void FirstLaunchHandler_ShowsMainWindowOnceAndControlsTutorialVisibility()
    {
        var showCount = 0;
        var markCount = 0;

        // Non-first launch: does nothing
        FirstLaunchHandler.HandleFirstLaunch(
            firstLaunch: false,
            firstLaunchCompleted: false,
            showMainWindow: () => showCount++,
            markFirstLaunchCompleted: () => markCount++);
        Assert.Equal(0, showCount);
        Assert.Equal(0, markCount);

        // Fresh first launch: shows main window and marks completed
        FirstLaunchHandler.HandleFirstLaunch(
            firstLaunch: true,
            firstLaunchCompleted: false,
            showMainWindow: () => showCount++,
            markFirstLaunchCompleted: () => markCount++);
        Assert.Equal(1, showCount);
        Assert.Equal(1, markCount);

        // Already completed: never shows again
        FirstLaunchHandler.HandleFirstLaunch(
            firstLaunch: true,
            firstLaunchCompleted: true,
            showMainWindow: () => showCount++,
            markFirstLaunchCompleted: () => markCount++);
        Assert.Equal(1, showCount);
        Assert.Equal(1, markCount);

        Assert.False(FirstLaunchHandler.ShouldShowTutorialButton(firstLaunchCompleted: false, showTutorialConfig: true));
        Assert.False(FirstLaunchHandler.ShouldShowTutorialButton(firstLaunchCompleted: true, showTutorialConfig: false));
        Assert.True(FirstLaunchHandler.ShouldShowTutorialButton(firstLaunchCompleted: true, showTutorialConfig: true));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void CrossPasteWebUrlBuilder_RoutesLocalizedPathsMatchingKotlinAndMacOS()
    {
        Assert.Equal("https://crosspaste.com/tutorial/pasteboard", CrossPasteWebUrlBuilder.TutorialUrl("zh"));
        Assert.Equal("https://crosspaste.com/ja/tutorial/pasteboard", CrossPasteWebUrlBuilder.TutorialUrl("ja"));
        Assert.Equal("https://crosspaste.com/es/tutorial/pasteboard", CrossPasteWebUrlBuilder.TutorialUrl("es"));
        Assert.Equal("https://crosspaste.com/en/tutorial/pasteboard", CrossPasteWebUrlBuilder.TutorialUrl("en"));
        Assert.Equal("https://crosspaste.com/en/tutorial/pasteboard", CrossPasteWebUrlBuilder.TutorialUrl("fa"));
        Assert.Equal("https://crosspaste.com/en/tutorial/pasteboard", CrossPasteWebUrlBuilder.TutorialUrl(null));

        Assert.Equal("https://crosspaste.com/FAQ", CrossPasteWebUrlBuilder.FaqUrl("zh"));
        Assert.Equal("https://crosspaste.com/ja/FAQ", CrossPasteWebUrlBuilder.FaqUrl("JA"));
        Assert.Equal("https://crosspaste.com/es/download", CrossPasteWebUrlBuilder.DownloadUrl("es"));
        Assert.Equal("https://crosspaste.com/en/download", CrossPasteWebUrlBuilder.DownloadUrl("de"));
    }

    // =========================================================================
    // 5. Color Picker Edit & RTF External App Open + Deactivation Guards
    // =========================================================================

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ColorFormatting_ParsesAndFormatsRgbaHexColors()
    {
        Assert.True(ColorFormatting.TryParseHexColor("#336699", out var opaque));
        Assert.Equal(unchecked((int)0xFF336699), opaque);
        Assert.Equal("#336699", ColorFormatting.ToRgbaHexString(opaque));
        Assert.Equal("#336699FF", ColorFormatting.ToKotlinRgbaHexString(opaque));

        // Alpha last (#RRGGBBAA), matching Kotlin PasteContentEditor.parseColorHex
        Assert.True(ColorFormatting.TryParseHexColor("11223380", out var translucent));
        Assert.Equal(unchecked((int)0x80112233), translucent);
        Assert.Equal("#11223380", ColorFormatting.ToRgbaHexString(translucent));
        Assert.Equal(ColorFormatting.PackArgb(0x80, 0x11, 0x22, 0x33), translucent);

        Assert.False(ColorFormatting.TryParseHexColor("", out _));
        Assert.False(ColorFormatting.TryParseHexColor("#1234", out _));
        Assert.False(ColorFormatting.TryParseHexColor("#ZZZZZZ", out _));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void OpenTargetResolver_HandlesColorRtfMultiImageAndMissingFiles()
    {
        var colorCard = MakeCard(1, PasteKind.Color, "#112233FF") with { ColorArgb = unchecked((int)0xFF112233) };
        Assert.Equal(OpenTargetKind.OpenColorPicker, OpenTargetResolver.Resolve(colorCard).Kind);

        var rtfCard = MakeCard(2, PasteKind.Rtf, "Rich text");
        Assert.Equal(OpenTargetKind.OpenRtfExternal, OpenTargetResolver.Resolve(rtfCard).Kind);

        var singleImage = MakeCard(3, PasteKind.Image) with { PrimaryFilePath = @"C:\Img\a.png", FileCount = 1 };
        Assert.Equal(
            OpenTargetKind.OpenFileDirect,
            OpenTargetResolver.Resolve(singleImage, fileExists: _ => true, directoryExists: _ => false).Kind);

        var multiImage = MakeCard(4, PasteKind.Image) with { PrimaryFilePath = @"C:\Img\a.png", FileCount = 3 };
        Assert.Equal(
            OpenTargetKind.RevealFileInExplorer,
            OpenTargetResolver.Resolve(multiImage, fileExists: _ => true, directoryExists: _ => false).Kind);

        var missingFile = MakeCard(5, PasteKind.File) with { PrimaryFilePath = @"C:\Missing\a.pdf" };
        Assert.Equal(
            OpenTargetKind.FileNotFound,
            OpenTargetResolver.Resolve(missingFile, fileExists: _ => false, directoryExists: _ => false).Kind);
    }

    [Fact]
    public async Task HistoryStore_UpdatePasteColorAndPrepareRtfTempFileRoundTripThroughHost()
    {
        var host = new FakeHost();
        (long id, int next, int orig)? capturedColor = null;
        host.OnUpdatePasteColor = (id, next, orig) =>
        {
            capturedColor = (id, next, orig);
            return new PasteEditOutcome.Updated();
        };
        host.OnPrepareRtfTempFile = id => $@"C:\Users\Test\.crosspaste\temp\{id}.rtf";

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, clipboardWriteQueue: new SerialClipboardWriteQueue());
        store.Attach(host);

        var outcome = await store.UpdatePasteColorAsync(42, unchecked((int)0xFF00AAFF), unchecked((int)0xFFFF0000));
        Assert.IsType<PasteEditOutcome.Updated>(outcome);
        Assert.Equal((42L, unchecked((int)0xFF00AAFF), unchecked((int)0xFFFF0000)), capturedColor);

        var rtfPath = await store.PrepareRtfTempFileAsync(42);
        Assert.Equal(@"C:\Users\Test\.crosspaste\temp\42.rtf", rtfPath);
    }

    [Fact]
    public void SearchWindowMetrics_DoesNotDismissWhileColorPickerOrCardDragIsActive()
    {
        Assert.False(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true,
            isQuitting: false,
            isBubbleVisible: false,
            isDetailDialogOpen: false,
            searchHwnd: 100,
            managementHwnd: 200,
            effectiveTargetHwnd: 999,
            isTargetOwnedByCurrentProcess: false,
            isColorPickerOpen: true,
            isCardDragActive: false));

        Assert.False(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true,
            isQuitting: false,
            isBubbleVisible: false,
            isDetailDialogOpen: false,
            searchHwnd: 100,
            managementHwnd: 200,
            effectiveTargetHwnd: 999,
            isTargetOwnedByCurrentProcess: false,
            isColorPickerOpen: false,
            isCardDragActive: true));

        Assert.True(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true,
            isQuitting: false,
            isBubbleVisible: false,
            isDetailDialogOpen: false,
            searchHwnd: 100,
            managementHwnd: 200,
            effectiveTargetHwnd: 999,
            isTargetOwnedByCurrentProcess: false,
            isColorPickerOpen: false,
            isCardDragActive: false));
    }

    // =========================================================================
    // 6. Codex PR #136 Review Regression Tests
    // =========================================================================

    [Theory]
    [Trait("Category", "FfiSmoke")]
    [InlineData(@"C:\Sync\payload.exe")]
    [InlineData(@"C:\Sync\script.ps1")]
    [InlineData(@"C:\Sync\run.bat")]
    [InlineData(@"C:\Sync\vector.svg")]
    [InlineData(@"C:\Sync\doc.pdf")]
    public void OpenTargetResolver_SingleImageRevealsNonImageAndExecutableAttachmentsInExplorer(string path)
    {
        var spoofedImage = MakeCard(99, PasteKind.Image) with
        {
            PrimaryFilePath = path,
            FileCount = 1,
        };

        var resolved = OpenTargetResolver.Resolve(
            spoofedImage,
            fileExists: _ => true,
            directoryExists: _ => false);

        Assert.Equal(OpenTargetKind.RevealFileInExplorer, resolved.Kind);
        Assert.Equal(path, resolved.Target);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void OpenTargetResolver_AlignsBareDomainsControlCharsMultiFileAndReparsePoints()
    {
        var bareDomain = MakeCard(101, PasteKind.Url, "crosspaste.com/docs") with
        {
            UrlRaw = "crosspaste.com/docs",
        };
        var resolvedBare = OpenTargetResolver.Resolve(bareDomain);
        Assert.Equal(OpenTargetKind.OpenUrl, resolvedBare.Kind);
        Assert.Equal("https://crosspaste.com/docs", resolvedBare.Target);

        var controlCharUrl = MakeCard(102, PasteKind.Url, "https://example.com/\nfoo") with
        {
            UrlRaw = "https://example.com/\nfoo",
        };
        Assert.Equal(OpenTargetKind.None, OpenTargetResolver.Resolve(controlCharUrl).Kind);

        var multiFileCard = MakeCard(103, PasteKind.File) with
        {
            PrimaryFilePath = @"C:\Pictures\a.png",
            FileCount = 2,
        };
        Assert.Equal(
            OpenTargetKind.RevealFileInExplorer,
            OpenTargetResolver.Resolve(multiFileCard, fileExists: _ => true, directoryExists: _ => false, isReparsePoint: _ => false).Kind);

        var reparseImage = MakeCard(104, PasteKind.Image) with
        {
            PrimaryFilePath = @"C:\Pictures\link.png",
            FileCount = 1,
        };
        Assert.Equal(
            OpenTargetKind.RevealFileInExplorer,
            OpenTargetResolver.Resolve(reparseImage, fileExists: _ => true, directoryExists: _ => false, isReparsePoint: _ => true).Kind);

        var reparseFile = MakeCard(105, PasteKind.File) with
        {
            PrimaryFilePath = @"C:\Videos\link.mp4",
            FileCount = 1,
        };
        Assert.Equal(
            OpenTargetKind.RevealFileInExplorer,
            OpenTargetResolver.Resolve(reparseFile, fileExists: _ => true, directoryExists: _ => false, isReparsePoint: _ => true).Kind);
    }

    [Fact]
    public async Task PasteActionController_SequentialPasteStopsAndReportsFailureOnSubsequentWriteException()
    {
        var writtenIds = new ConcurrentQueue<long>();
        var host = new FakeHost
        {
            OnPasteSelected = (id, _) =>
            {
                writtenIds.Enqueue(id);
                if (id == 20L)
                {
                    throw new CrossPasteException.ClipboardWriteFailed("clipboard busy");
                }
                return new PasteWriteOutcome(id, WrittenToClipboard: true, ReadyToPaste: true);
            }
        };
        var keystrokes = new RecordingKeystrokeDispatcher();
        var controller = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keystrokes,
            focusRestoreDelay: TimeSpan.Zero,
            sequentialPasteInterval: TimeSpan.FromMilliseconds(5),
            writeQueue: new SerialClipboardWriteQueue());

        var completion = new TaskCompletionSource<PasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformSequentialPaste(
            [10L, 20L, 30L],
            PasteWriteMode.Default,
            host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => completion.TrySetResult(r)));

        var result = await completion.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var failed = Assert.IsType<PasteDispatchResult.Failed>(result);
        Assert.Contains("clipboard busy", failed.Message);
        Assert.Equal([10L, 20L], writtenIds.ToArray());
        Assert.Equal(1, Volatile.Read(ref keystrokes.SendCount));
        Assert.False(controller.IsPasteInFlight);
    }

    [Fact]
    public async Task PasteActionController_SearchWindowPasteUpdatesCreateTimeAndWaitsForHeldModifiers()
    {
        var host = new FakeHost();
        var keystrokes = new RecordingKeystrokeDispatcher();
        var controller = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keystrokes,
            focusRestoreDelay: TimeSpan.Zero,
            sequentialPasteInterval: TimeSpan.FromMilliseconds(5),
            writeQueue: new SerialClipboardWriteQueue());

        var modifierPolls = 0;
        var completion = new TaskCompletionSource<PasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformSequentialPaste(
            [101L, 102L],
            PasteWriteMode.Default,
            host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => completion.TrySetResult(r),
            areShortcutModifiersDown: () => Interlocked.Increment(ref modifierPolls) <= 2,
            modifierReleaseTimeout: TimeSpan.FromMilliseconds(200),
            modifierPollInterval: TimeSpan.FromMilliseconds(5),
            releaseSettleDelay: TimeSpan.Zero));

        var result = await completion.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var pasted = Assert.IsType<PasteDispatchResult.PastedAutomatically>(result);
        Assert.Equal(102L, pasted.PasteId);
        Assert.Equal(
            [(101L, PasteWriteMode.Default, true), (102L, PasteWriteMode.Default, true)],
            host.CopyPasteCalls);
        Assert.True(modifierPolls >= 3, "Expected held shortcut modifiers to be polled until released");
        Assert.Equal(2, Volatile.Read(ref keystrokes.SendCount));

        // If modifiers stay held past timeout, degrade to manual paste without dispatching keystroke.
        var timeoutCompletion = new TaskCompletionSource<PasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformPaste(
            201L,
            PasteWriteMode.Default,
            host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => timeoutCompletion.TrySetResult(r),
            areShortcutModifiersDown: () => true,
            modifierReleaseTimeout: TimeSpan.FromMilliseconds(30),
            modifierPollInterval: TimeSpan.FromMilliseconds(5),
            releaseSettleDelay: TimeSpan.Zero));

        var timeoutResult = await timeoutCompletion.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var manual = Assert.IsType<PasteDispatchResult.CopiedManualPasteRequired>(timeoutResult);
        Assert.Equal(201L, manual.PasteId);
        Assert.Equal(2, Volatile.Read(ref keystrokes.SendCount));
    }

    [Fact]
    public async Task PasteActionController_SequentialPasteStopsWhenSubsequentItemNotWrittenOrNotReady()
    {
        var hostNotWritten = new FakeHost
        {
            OnPasteSelected = (id, _) => id == 20L
                ? new PasteWriteOutcome(id, WrittenToClipboard: false, ReadyToPaste: false)
                : new PasteWriteOutcome(id, WrittenToClipboard: true, ReadyToPaste: true),
        };
        var keystrokes1 = new RecordingKeystrokeDispatcher();
        var controller1 = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keystrokes1,
            focusRestoreDelay: TimeSpan.Zero,
            sequentialPasteInterval: TimeSpan.FromMilliseconds(5),
            writeQueue: new SerialClipboardWriteQueue());

        var c1 = new TaskCompletionSource<PasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        controller1.PerformSequentialPaste(
            [10L, 20L, 30L],
            PasteWriteMode.Default,
            hostNotWritten,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => c1.TrySetResult(r));
        Assert.IsType<PasteDispatchResult.Failed>(await c1.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(1, Volatile.Read(ref keystrokes1.SendCount));

        var hostManual = new FakeHost
        {
            OnPasteSelected = (id, _) => id == 20L
                ? new PasteWriteOutcome(id, WrittenToClipboard: true, ReadyToPaste: false)
                : new PasteWriteOutcome(id, WrittenToClipboard: true, ReadyToPaste: true),
        };
        var keystrokes2 = new RecordingKeystrokeDispatcher();
        var controller2 = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keystrokes2,
            focusRestoreDelay: TimeSpan.Zero,
            sequentialPasteInterval: TimeSpan.FromMilliseconds(5),
            writeQueue: new SerialClipboardWriteQueue());

        var c2 = new TaskCompletionSource<PasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        controller2.PerformSequentialPaste(
            [10L, 20L, 30L],
            PasteWriteMode.Default,
            hostManual,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => c2.TrySetResult(r));
        var manualResult = Assert.IsType<PasteDispatchResult.CopiedManualPasteRequired>(
            await c2.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(20L, manualResult.PasteId);
        Assert.Equal(1, Volatile.Read(ref keystrokes2.SendCount));
    }

    [Fact]
    public async Task HistoryStore_ReorderTagsAsyncSerializesRapidDragsAndPreventsStaleOverwrite()
    {
        var firstEntered = new ManualResetEventSlim(false);
        var allowFirstFinish = new ManualResetEventSlim(false);
        var recordedOrders = new ConcurrentQueue<long[]>();

        var host = new FakeHost();
        host.StoredTags.Add(new PasteTagViewModel(1, "One", 1, 1));
        host.StoredTags.Add(new PasteTagViewModel(2, "Two", 2, 2));
        host.StoredTags.Add(new PasteTagViewModel(3, "Three", 3, 3));
        host.OnReorderTags = ids =>
        {
            recordedOrders.Enqueue(ids.ToArray());
            if (ids.SequenceEqual([2L, 1L, 3L]))
            {
                firstEntered.Set();
                allowFirstFinish.Wait(TimeSpan.FromSeconds(5));
            }
        };

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, clipboardWriteQueue: new SerialClipboardWriteQueue());
        store.Attach(host);
        await store.RefreshTagsAsync();

        var firstDrag = store.ReorderTagsAsync([2L, 1L, 3L]);
        Assert.True(firstEntered.Wait(TimeSpan.FromSeconds(5)));

        // Second drag commits while the first DB write is still blocked
        var secondDrag = store.ReorderTagsAsync([3L, 2L, 1L]);
        Assert.Equal([3L, 2L, 1L], store.Tags.Select(t => t.Id).ToArray());

        // An unrelated concurrent RefreshTagsAsync while reorders are in flight must not revert optimistic UI order
        await store.RefreshTagsAsync();
        Assert.Equal([3L, 2L, 1L], store.Tags.Select(t => t.Id).ToArray());

        allowFirstFinish.Set();
        await Task.WhenAll(firstDrag, secondDrag);

        Assert.Equal([3L, 2L, 1L], host.StoredTags.Select(t => t.Id).ToArray());
        Assert.Equal([3L, 2L, 1L], store.Tags.Select(t => t.Id).ToArray());
        var commits = recordedOrders.ToArray();
        Assert.Equal(2, commits.Length);
        Assert.Equal([2L, 1L, 3L], commits[0]);
        Assert.Equal([3L, 2L, 1L], commits[1]);
    }

    [Fact]
    public async Task HistoryStore_DelayedStaleTagRefreshNeverRevertsOrderAfterReorderCompletes()
    {
        var reorderEntered = new ManualResetEventSlim(false);
        var allowReorderFinish = new ManualResetEventSlim(false);
        var staleRefreshEntered = new ManualResetEventSlim(false);
        var allowStaleRefreshFinish = new ManualResetEventSlim(false);
        var listCallCount = 0;

        var host = new FakeHost();
        host.StoredTags.Add(new PasteTagViewModel(1, "One", 1, 1));
        host.StoredTags.Add(new PasteTagViewModel(2, "Two", 2, 2));
        host.StoredTags.Add(new PasteTagViewModel(3, "Three", 3, 3));

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, clipboardWriteQueue: new SerialClipboardWriteQueue());
        store.Attach(host);
        await store.RefreshTagsAsync();
        Assert.Equal([1L, 2L, 3L], store.Tags.Select(t => t.Id).ToArray());

        // 1. Start a stale refresh BEFORE reorder, read [1, 2, 3], then hold it until AFTER reorder finishes
        host.OnListTags = () =>
        {
            var call = Interlocked.Increment(ref listCallCount);
            if (call == 1)
            {
                var stale = host.StoredTags.ToArray();
                staleRefreshEntered.Set();
                allowStaleRefreshFinish.Wait(TimeSpan.FromSeconds(5));
                return stale;
            }
            return host.StoredTags.ToArray();
        };
        host.OnReorderTags = _ =>
        {
            reorderEntered.Set();
            allowReorderFinish.Wait(TimeSpan.FromSeconds(5));
        };

        var preReorderRefresh = store.RefreshTagsAsync();
        Assert.True(staleRefreshEntered.Wait(TimeSpan.FromSeconds(5)));

        // 2. Start reorder [3, 2, 1] and also invoke RefreshTagsAsync while reorder is in flight
        var reorderTask = store.ReorderTagsAsync([3L, 2L, 1L]);
        Assert.True(reorderEntered.Wait(TimeSpan.FromSeconds(5)));

        // Refresh initiated while reorder is in flight is skipped immediately (does not even call ListTags)
        var duringReorderRefresh = store.RefreshTagsAsync();
        Assert.True(duringReorderRefresh.IsCompletedSuccessfully);
        Assert.Equal(1, Volatile.Read(ref listCallCount));

        // 3. Complete reorder and its final post-reorder refresh -> both DB and UI are [3, 2, 1]
        allowReorderFinish.Set();
        await reorderTask;
        Assert.Equal([3L, 2L, 1L], host.StoredTags.Select(t => t.Id).ToArray());
        Assert.Equal([3L, 2L, 1L], store.Tags.Select(t => t.Id).ToArray());

        // 4. Release the delayed pre-reorder stale snapshot [1, 2, 3] -> MUST be dropped
        allowStaleRefreshFinish.Set();
        await preReorderRefresh;
        Assert.Equal([3L, 2L, 1L], host.StoredTags.Select(t => t.Id).ToArray());
        Assert.Equal([3L, 2L, 1L], store.Tags.Select(t => t.Id).ToArray());
    }

    [Fact]
    public async Task HistoryStore_OutOfOrderTagRefreshesNeverOverwriteNewerSnapshot()
    {
        var firstEntered = new ManualResetEventSlim(false);
        var allowFirstFinish = new ManualResetEventSlim(false);
        var callCount = 0;

        var host = new FakeHost();
        host.StoredTags.Add(new PasteTagViewModel(1, "Initial", 1, 1));

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, clipboardWriteQueue: new SerialClipboardWriteQueue());
        store.Attach(host);
        await store.RefreshTagsAsync();

        host.OnListTags = () =>
        {
            var call = Interlocked.Increment(ref callCount);
            if (call == 1)
            {
                firstEntered.Set();
                allowFirstFinish.Wait(TimeSpan.FromSeconds(5));
                return [new PasteTagViewModel(1, "Stale", 1, 1)];
            }
            return [new PasteTagViewModel(1, "Fresh", 1, 1), new PasteTagViewModel(2, "New", 2, 2)];
        };

        var olderRefresh = store.RefreshTagsAsync();
        Assert.True(firstEntered.Wait(TimeSpan.FromSeconds(5)));

        var newerRefresh = store.RefreshTagsAsync();
        await newerRefresh;
        Assert.Equal(["Fresh", "New"], store.Tags.Select(t => t.Name).ToArray());

        allowFirstFinish.Set();
        await olderRefresh;
        Assert.Equal(["Fresh", "New"], store.Tags.Select(t => t.Name).ToArray());
    }

    // =========================================================================
    // 7. Windows First-Launch Animated Tray Guide Bubble
    // =========================================================================

    [Fact]
    public void FirstLaunchTrayGuideState_SchedulesOnceOnNormalFirstLaunchAndDismissesPermanently()
    {
        var state = new FirstLaunchTrayGuideState();

        // Non-first launch or --minimize must never schedule.
        Assert.False(state.TryScheduleForFirstLaunch(isFirstLaunch: false, startMinimized: false));
        Assert.False(state.TryScheduleForFirstLaunch(isFirstLaunch: true, startMinimized: true));
        Assert.False(state.IsScheduled);
        Assert.False(state.IsVisible);

        // Normal first launch schedules exactly once.
        Assert.True(state.TryScheduleForFirstLaunch(isFirstLaunch: true, startMinimized: false));
        Assert.True(state.IsScheduled);
        Assert.False(state.TryScheduleForFirstLaunch(isFirstLaunch: true, startMinimized: false));

        // Transitioning to visible consumes the scheduled slot.
        Assert.True(state.TryBeginDisplay());
        Assert.False(state.IsScheduled);
        Assert.True(state.IsVisible);
        Assert.False(state.TryBeginDisplay());

        // Dismiss is permanent for the session.
        Assert.True(state.Dismiss());
        Assert.False(state.IsVisible);
        Assert.True(state.IsDismissed);
        Assert.False(state.Dismiss());
        Assert.False(state.TryScheduleForFirstLaunch(isFirstLaunch: true, startMinimized: false));
        Assert.False(state.TryBeginDisplay());
    }

    [Fact]
    public void FirstLaunchTrayGuideState_DismissingBeforeDelayCancelsDisplay()
    {
        var state = new FirstLaunchTrayGuideState();
        Assert.True(state.TryScheduleForFirstLaunch(isFirstLaunch: true, startMinimized: false));
        Assert.True(state.Dismiss());
        Assert.False(state.IsScheduled);
        Assert.True(state.IsDismissed);
        Assert.False(state.TryBeginDisplay());
    }

    [Fact]
    public void TrayGuideBubbleMetrics_ResolveAnchorPrioritizesChevronThenIconThenTrayNotifyThenWorkArea()
    {
        var monitor = new PixelRect(0, 0, 1920, 1080);
        var work = new PixelRect(0, 0, 1920, 1032);
        var taskbar = new PixelRect(0, 1032, 1920, 48);
        var trayNotify = new PixelRect(1660, 1032, 260, 48);
        var chevron = new PixelRect(1664, 1038, 32, 36);
        var icon = new PixelRect(1708, 1038, 28, 36);

        // 1. Overflow chevron wins when valid.
        var chevronAnchor = TrayGuideBubbleMetrics.ResolveAnchor(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: work,
            DpiScale: 1.0,
            TaskbarRect: taskbar,
            TrayNotifyRect: trayNotify,
            OverflowChevronRect: chevron,
            TrayIconRect: icon));
        Assert.Equal(TrayAnchorSource.OverflowChevron, chevronAnchor.Source);
        Assert.Equal(TrayGuideTailEdge.Bottom, chevronAnchor.TailEdge);
        Assert.Equal(1680.0, chevronAnchor.AnchorX, precision: 3);
        Assert.Equal(1032.0, chevronAnchor.AnchorY, precision: 3);

        // 2. When chevron is absent or oversized/invalid, falls back to visible tray icon rect.
        var iconAnchor = TrayGuideBubbleMetrics.ResolveAnchor(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: work,
            DpiScale: 1.0,
            TaskbarRect: taskbar,
            TrayNotifyRect: trayNotify,
            OverflowChevronRect: new PixelRect(0, 0, 400, 48), // too wide to be a single chevron
            TrayIconRect: icon));
        Assert.Equal(TrayAnchorSource.TrayIcon, iconAnchor.Source);
        Assert.Equal(1722.0, iconAnchor.AnchorX, precision: 3);

        // 3. When neither chevron nor icon is available, anchors to leading edge of TrayNotifyWnd (LTR & RTL).
        var ltrNotifyAnchor = TrayGuideBubbleMetrics.ResolveAnchor(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: work,
            DpiScale: 1.0,
            IsTaskbarRightToLeft: false,
            TaskbarRect: taskbar,
            TrayNotifyRect: trayNotify));
        Assert.Equal(TrayAnchorSource.TrayNotifyArea, ltrNotifyAnchor.Source);
        Assert.Equal(1660.0 + TrayGuideBubbleMetrics.TrayNotifyChevronInsetDip, ltrNotifyAnchor.AnchorX, precision: 3);

        var rtlNotifyRect = new PixelRect(0, 1032, 260, 48);
        var rtlNotifyAnchor = TrayGuideBubbleMetrics.ResolveAnchor(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: work,
            DpiScale: 1.0,
            IsTaskbarRightToLeft: true,
            TaskbarRect: taskbar,
            TrayNotifyRect: rtlNotifyRect));
        Assert.Equal(TrayAnchorSource.TrayNotifyArea, rtlNotifyAnchor.Source);
        Assert.Equal(260.0 - TrayGuideBubbleMetrics.TrayNotifyChevronInsetDip, rtlNotifyAnchor.AnchorX, precision: 3);

        // 4. When taskbar & tray notify are unavailable, falls back cleanly to WorkArea corner.
        var fallbackAnchor = TrayGuideBubbleMetrics.ResolveAnchor(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: work,
            DpiScale: 1.0));
        Assert.Equal(TrayAnchorSource.WorkAreaFallback, fallbackAnchor.Source);
        Assert.Equal(1920.0 - TrayGuideBubbleMetrics.FallbackTrailingInsetDip, fallbackAnchor.AnchorX, precision: 3);
        Assert.Equal(1032.0, fallbackAnchor.AnchorY, precision: 3);
    }

    [Fact]
    public void TrayGuideBubbleMetrics_ComputePlacementClampsToScreenAndAlignsTailToChevron()
    {
        var monitor = new PixelRect(0, 0, 1920, 1080);
        var work = new PixelRect(0, 0, 1920, 1032);
        var taskbar = new PixelRect(0, 1032, 1920, 48);

        // Chevron close to right screen edge (center X = 1830) -> bubble clamps to right margin
        // while TailCenterFraction shifts rightward so tail tip still points at 1830.
        var nearEdgeChevron = new PixelRect(1814, 1038, 32, 36);
        var placement = TrayGuideBubbleMetrics.ComputePlacement(
            new TrayAnchorProbe(
                MonitorBounds: monitor,
                WorkArea: work,
                DpiScale: 1.0,
                TaskbarRect: taskbar,
                OverflowChevronRect: nearEdgeChevron),
            measuredBodyHeightDip: 150.0);

        Assert.Equal(TrayGuideTailEdge.Bottom, placement.TailEdge);
        Assert.Equal((int)TrayGuideBubbleMetrics.BodyWidth, placement.WindowRect.Width);
        Assert.Equal((int)(150.0 + TrayGuideBubbleMetrics.TailHeight), placement.WindowRect.Height);
        Assert.Equal(1920 - (int)TrayGuideBubbleMetrics.ScreenEdgeMargin - placement.WindowRect.Width, placement.WindowRect.X);
        Assert.Equal(1032 - (int)TrayGuideBubbleMetrics.GapFromTaskbar - placement.WindowRect.Height, placement.WindowRect.Y);

        var expectedFraction = (1830.0 - placement.WindowRect.X) / placement.WindowRect.Width;
        Assert.Equal(expectedFraction, placement.TailCenterFraction, precision: 4);
        Assert.True(placement.TailCenterFraction > 0.5 && placement.TailCenterFraction <= TrayGuideBubbleMetrics.MaxTailFraction);

        // Top-docked Windows 10 taskbar flips tail upward and positions below taskbar.
        var topTaskbar = new PixelRect(0, 0, 1920, 48);
        var topWork = new PixelRect(0, 48, 1920, 1032);
        var topChevron = new PixelRect(1700, 6, 32, 36);
        var topPlacement = TrayGuideBubbleMetrics.ComputePlacement(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: topWork,
            DpiScale: 1.5,
            TaskbarRect: topTaskbar,
            OverflowChevronRect: topChevron));
        Assert.Equal(TrayGuideTailEdge.Top, topPlacement.TailEdge);
        Assert.Equal(48 + (int)Math.Round(TrayGuideBubbleMetrics.GapFromTaskbar * 1.5), topPlacement.WindowRect.Y);
        Assert.Equal((int)Math.Round(TrayGuideBubbleMetrics.BodyWidth * 1.5), topPlacement.WindowRect.Width);
    }

    [Fact]
    public void TrayGuideBubbleMetrics_EvaluateAnimationFrameIsSmoothContinuousAndStopsAtRest()
    {
        // Reduced motion disables animation immediately.
        var reduced = TrayGuideBubbleMetrics.EvaluateAnimationFrame(0.0, animationsEnabled: false);
        Assert.False(reduced.IsAnimating);
        Assert.Equal(0.0, reduced.OffsetYDip);
        Assert.Equal(1.0, reduced.ContentOpacity);

        // Entrance start: lifted above resting position, transparent.
        var start = TrayGuideBubbleMetrics.EvaluateAnimationFrame(0.0, animationsEnabled: true);
        Assert.True(start.IsAnimating);
        Assert.Equal(-TrayGuideBubbleMetrics.EntranceDropDip, start.OffsetYDip, precision: 4);
        Assert.Equal(0.0, start.ContentOpacity, precision: 4);

        // Entrance -> bob boundary is continuous at OffsetY == 0.
        var boundary = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
            TrayGuideBubbleMetrics.EntranceDurationMs,
            animationsEnabled: true);
        Assert.True(boundary.IsAnimating);
        Assert.Equal(0.0, boundary.OffsetYDip, precision: 4);
        Assert.Equal(1.0, boundary.ContentOpacity, precision: 4);

        // Mid-bob lifts smoothly to -BobAmplitudeDip.
        var midBob = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
            TrayGuideBubbleMetrics.EntranceDurationMs + (TrayGuideBubbleMetrics.BobCycleDurationMs / 2.0),
            animationsEnabled: true);
        Assert.True(midBob.IsAnimating);
        Assert.Equal(-TrayGuideBubbleMetrics.BobAmplitudeDip, midBob.OffsetYDip, precision: 4);

        // Top-tail mirrors vertical direction cleanly.
        var topMidBob = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
            TrayGuideBubbleMetrics.EntranceDurationMs + (TrayGuideBubbleMetrics.BobCycleDurationMs / 2.0),
            animationsEnabled: true,
            tailEdge: TrayGuideTailEdge.Top);
        Assert.Equal(0.0, topMidBob.OffsetXDip, precision: 4);
        Assert.Equal(TrayGuideBubbleMetrics.BobAmplitudeDip, topMidBob.OffsetYDip, precision: 4);

        // Left-tail animates horizontally (starts shifted right, pulls right & nudges left toward left taskbar).
        var leftStart = TrayGuideBubbleMetrics.EvaluateAnimationFrame(0.0, animationsEnabled: true, tailEdge: TrayGuideTailEdge.Left);
        Assert.Equal(TrayGuideBubbleMetrics.EntranceDropDip, leftStart.OffsetXDip, precision: 4);
        Assert.Equal(0.0, leftStart.OffsetYDip, precision: 4);
        var leftMidBob = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
            TrayGuideBubbleMetrics.EntranceDurationMs + (TrayGuideBubbleMetrics.BobCycleDurationMs / 2.0),
            animationsEnabled: true,
            tailEdge: TrayGuideTailEdge.Left);
        Assert.Equal(TrayGuideBubbleMetrics.BobAmplitudeDip, leftMidBob.OffsetXDip, precision: 4);
        Assert.Equal(0.0, leftMidBob.OffsetYDip, precision: 4);

        // Right-tail animates horizontally (starts shifted left, pulls left & nudges right toward right taskbar).
        var rightStart = TrayGuideBubbleMetrics.EvaluateAnimationFrame(0.0, animationsEnabled: true, tailEdge: TrayGuideTailEdge.Right);
        Assert.Equal(-TrayGuideBubbleMetrics.EntranceDropDip, rightStart.OffsetXDip, precision: 4);
        Assert.Equal(0.0, rightStart.OffsetYDip, precision: 4);
        var rightMidBob = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
            TrayGuideBubbleMetrics.EntranceDurationMs + (TrayGuideBubbleMetrics.BobCycleDurationMs / 2.0),
            animationsEnabled: true,
            tailEdge: TrayGuideTailEdge.Right);
        Assert.Equal(-TrayGuideBubbleMetrics.BobAmplitudeDip, rightMidBob.OffsetXDip, precision: 4);
        Assert.Equal(0.0, rightMidBob.OffsetYDip, precision: 4);

        // After all bob cycles, settles cleanly at rest and stops animating.
        var settled = TrayGuideBubbleMetrics.EvaluateAnimationFrame(
            TrayGuideBubbleMetrics.TotalAnimationDurationMs + 10.0,
            animationsEnabled: true);
        Assert.False(settled.IsAnimating);
        Assert.Equal(0.0, settled.OffsetXDip, precision: 4);
        Assert.Equal(0.0, settled.OffsetYDip, precision: 4);
        Assert.Equal(0.0, settled.ArrowOffsetXDip, precision: 4);
        Assert.Equal(0.0, settled.ArrowOffsetYDip, precision: 4);
        Assert.Equal(1.0, settled.ContentOpacity, precision: 4);
    }

    [Fact]
    public void TrayGuideBubbleMetrics_SupportsLeftAndRightVerticalTaskbarsAndSkipsConfirmedVisibleIcon()
    {
        var monitor = new PixelRect(0, 0, 1920, 1080);
        var bottomWork = new PixelRect(0, 0, 1920, 1032);
        var bottomTaskbar = new PixelRect(0, 1032, 1920, 48);
        var trayNotify = new PixelRect(1660, 1032, 260, 48);
        var chevron = new PixelRect(1664, 1038, 32, 36);
        var icon = new PixelRect(1708, 1038, 28, 36);

        // Hidden-icons chevron present on bottom taskbar -> show.
        Assert.True(TrayGuideBubbleMetrics.ShouldShowBubble(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: bottomWork,
            DpiScale: 1.0,
            TaskbarRect: bottomTaskbar,
            TrayNotifyRect: trayNotify,
            OverflowChevronRect: chevron,
            TrayIconRect: icon)));

        // Fallback to TrayNotifyArea or WorkArea when hidden icon has no rect -> show.
        Assert.True(TrayGuideBubbleMetrics.ShouldShowBubble(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: bottomWork,
            DpiScale: 1.0,
            TaskbarRect: bottomTaskbar,
            TrayNotifyRect: trayNotify)));
        Assert.True(TrayGuideBubbleMetrics.ShouldShowBubble(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: bottomWork,
            DpiScale: 1.0)));

        // Top horizontal taskbar with chevron -> show.
        Assert.True(TrayGuideBubbleMetrics.ShouldShowBubble(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: new PixelRect(0, 48, 1920, 1032),
            DpiScale: 1.0,
            TaskbarRect: new PixelRect(0, 0, 1920, 48),
            OverflowChevronRect: new PixelRect(1700, 6, 32, 36))));

        // Hidden-icons chevron disabled & CrossPaste icon already directly visible (probe completed) -> skip.
        Assert.False(TrayGuideBubbleMetrics.ShouldShowBubble(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: bottomWork,
            DpiScale: 1.0,
            TaskbarRect: bottomTaskbar,
            TrayNotifyRect: trayNotify,
            OverflowChevronRect: null,
            TrayIconRect: icon,
            ChevronProbeCompleted: true)));

        // Windows 11 UIA timeout/fallback (ChevronProbeCompleted == false): Shell_NotifyIconGetRect
        // returns the overflow chevron rect for hidden icons -> MUST keep showing and anchor to it.
        var uiaFallbackProbe = new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: bottomWork,
            DpiScale: 1.0,
            TaskbarRect: bottomTaskbar,
            TrayNotifyRect: trayNotify,
            OverflowChevronRect: null,
            TrayIconRect: chevron,
            ChevronProbeCompleted: false);
        Assert.True(TrayGuideBubbleMetrics.ShouldShowBubble(uiaFallbackProbe));
        var fallbackPlacement = TrayGuideBubbleMetrics.ComputePlacement(uiaFallbackProbe);
        Assert.Equal(TrayAnchorSource.TrayIcon, fallbackPlacement.AnchorSource);
        var expectedChevronCenterX = chevron.X + (chevron.Width / 2.0);
        Assert.Equal(
            (expectedChevronCenterX - fallbackPlacement.WindowRect.X) / fallbackPlacement.WindowRect.Width,
            fallbackPlacement.TailCenterFraction,
            precision: 4);

        // Windows 10 right-docked vertical taskbar -> TailEdge.Right, bubble to the left of taskbar,
        // vertically aligned to chevron and clamped within bottom margin while shifting tail downward.
        var rightTaskbar = new PixelRect(1880, 0, 40, 1080);
        var rightWork = new PixelRect(0, 0, 1880, 1080);
        var rightChevron = new PixelRect(1885, 1020, 30, 30); // center Y = 1035
        var rightProbe = new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: rightWork,
            DpiScale: 1.0,
            TaskbarRect: rightTaskbar,
            OverflowChevronRect: rightChevron);
        Assert.True(TrayGuideBubbleMetrics.IsVerticalTaskbar(rightTaskbar));
        Assert.True(TrayGuideBubbleMetrics.ShouldShowBubble(rightProbe));
        var rightPlacement = TrayGuideBubbleMetrics.ComputePlacement(rightProbe, measuredBodyHeightDip: 150.0);
        Assert.Equal(TrayGuideTailEdge.Right, rightPlacement.TailEdge);
        Assert.Equal((int)(TrayGuideBubbleMetrics.BodyWidth + TrayGuideBubbleMetrics.TailHeight), rightPlacement.WindowRect.Width);
        Assert.Equal(150, rightPlacement.WindowRect.Height);
        Assert.Equal(1880 - (int)TrayGuideBubbleMetrics.GapFromTaskbar - rightPlacement.WindowRect.Width, rightPlacement.WindowRect.X);
        Assert.Equal(1080 - (int)TrayGuideBubbleMetrics.ScreenEdgeMargin - rightPlacement.WindowRect.Height, rightPlacement.WindowRect.Y);
        Assert.Equal((1035.0 - rightPlacement.WindowRect.Y) / rightPlacement.WindowRect.Height, rightPlacement.TailCenterFraction, precision: 4);

        // Windows 10 left-docked vertical taskbar -> TailEdge.Left, bubble immediately to the right of taskbar.
        var leftTaskbar = new PixelRect(0, 0, 40, 1080);
        var leftWork = new PixelRect(40, 0, 1880, 1080);
        var leftChevron = new PixelRect(5, 900, 30, 30); // center Y = 915
        var leftProbe = new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: leftWork,
            DpiScale: 1.0,
            TaskbarRect: leftTaskbar,
            OverflowChevronRect: leftChevron);
        Assert.True(TrayGuideBubbleMetrics.IsVerticalTaskbar(leftTaskbar));
        Assert.True(TrayGuideBubbleMetrics.ShouldShowBubble(leftProbe));
        var leftPlacement = TrayGuideBubbleMetrics.ComputePlacement(leftProbe, measuredBodyHeightDip: 150.0);
        Assert.Equal(TrayGuideTailEdge.Left, leftPlacement.TailEdge);
        Assert.Equal((int)(TrayGuideBubbleMetrics.BodyWidth + TrayGuideBubbleMetrics.TailHeight), leftPlacement.WindowRect.Width);
        Assert.Equal(150, leftPlacement.WindowRect.Height);
        Assert.Equal(40 + (int)TrayGuideBubbleMetrics.GapFromTaskbar, leftPlacement.WindowRect.X);
        Assert.Equal(915 - 75, leftPlacement.WindowRect.Y);
        Assert.Equal(0.5, leftPlacement.TailCenterFraction, precision: 4);

        // Vertical taskbar TrayNotifyWnd fallback anchors near top of TrayNotifyWnd.
        var rightNotifyAnchor = TrayGuideBubbleMetrics.ResolveAnchor(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: rightWork,
            DpiScale: 1.0,
            TaskbarRect: rightTaskbar,
            TrayNotifyRect: new PixelRect(1880, 860, 40, 220)));
        Assert.Equal(TrayAnchorSource.TrayNotifyArea, rightNotifyAnchor.Source);
        Assert.Equal(TrayGuideTailEdge.Right, rightNotifyAnchor.TailEdge);
        Assert.Equal(1880.0, rightNotifyAnchor.AnchorX, precision: 3);
        Assert.Equal(860.0 + TrayGuideBubbleMetrics.TrayNotifyChevronInsetDip, rightNotifyAnchor.AnchorY, precision: 3);

        // Confirmed directly-visible tray icon on a vertical taskbar still skips hidden-tray guide.
        Assert.False(TrayGuideBubbleMetrics.ShouldShowBubble(new TrayAnchorProbe(
            MonitorBounds: monitor,
            WorkArea: rightWork,
            DpiScale: 1.0,
            TaskbarRect: rightTaskbar,
            OverflowChevronRect: null,
            TrayIconRect: rightChevron,
            ChevronProbeCompleted: true)));
    }
}
