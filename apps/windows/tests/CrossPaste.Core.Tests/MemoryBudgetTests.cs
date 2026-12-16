using CrossPaste.Core;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class MemoryBudgetTests
{
    [Fact]
    public void BoundedByteLruCache_EvictsLeastRecentlyUsedByEntryCount()
    {
        var cache = new BoundedByteLruCache<string, int>(maxEntries: 3);
        cache.Set("a", 1, byteCost: 10);
        cache.Set("b", 2, byteCost: 10);
        cache.Set("c", 3, byteCost: 10);

        // Touch "a" so "b" becomes least recently used.
        Assert.True(cache.TryGet("a", out var aVal));
        Assert.Equal(1, aVal);

        cache.Set("d", 4, byteCost: 10);

        Assert.Equal(3, cache.Count);
        Assert.Equal(30, cache.TotalBytes);
        Assert.False(cache.TryGet("b", out _));
        Assert.True(cache.TryGet("a", out _));
        Assert.True(cache.TryGet("c", out _));
        Assert.True(cache.TryGet("d", out _));
    }

    [Fact]
    public void BoundedByteLruCache_EnforcesByteBudgetAndTracksUpdatesAndClear()
    {
        var cache = new BoundedByteLruCache<string, string>(maxEntries: 10, maxBytes: 100);
        cache.Set("k1", "v1", byteCost: 40);
        cache.Set("k2", "v2", byteCost: 40);
        Assert.Equal(80, cache.TotalBytes);

        // Adding k3 (40 bytes -> 120 > 100) evicts k1 so total drops to 80.
        cache.Set("k3", "v3", byteCost: 40);
        Assert.Equal(2, cache.Count);
        Assert.Equal(80, cache.TotalBytes);
        Assert.False(cache.TryGet("k1", out _));
        Assert.True(cache.TryGet("k2", out _));
        Assert.True(cache.TryGet("k3", out _));

        // Updating k2 to 70 bytes (70 + 40 = 110 > 100) evicts k3.
        cache.Set("k2", "v2-large", byteCost: 70);
        Assert.Equal(1, cache.Count);
        Assert.Equal(70, cache.TotalBytes);
        Assert.True(cache.TryGet("k2", out var updated));
        Assert.Equal("v2-large", updated);
        Assert.False(cache.TryGet("k3", out _));

        // Clear resets count and total bytes to zero.
        cache.Clear();
        Assert.Equal(0, cache.Count);
        Assert.Equal(0, cache.TotalBytes);
    }

    [Fact]
    public void BoundedByteLruCache_SingleOversizedEntryRemainsWithoutInfiniteLoop()
    {
        var cache = new BoundedByteLruCache<int, string>(maxEntries: 4, maxBytes: 50);
        cache.Set(1, "small", byteCost: 20);
        cache.Set(2, "huge", byteCost: 200);

        Assert.Equal(1, cache.Count);
        Assert.Equal(200, cache.TotalBytes);
        Assert.False(cache.TryGet(1, out _));
        Assert.True(cache.TryGet(2, out var huge));
        Assert.Equal("huge", huge);
    }

    [Fact]
    public void HistoryStore_DetachAndClear_ReleasesItemsSelectionAndCachedTags()
    {
        var dispatcher = new ImmediateDispatcher();
        using var store = new HistoryStore(dispatcher);
        using var host = new FakeHost();

        store.Attach(host);
        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: new[]
            {
                MakeCard(101, "Alpha"),
                MakeCard(102, "Beta"),
            },
            NextCursor: new HistoryCursor(CreatedAtMs: 1000, Id: 102),
            HasMore: true));

        Assert.Equal(2, store.Items.Count);
        Assert.True(store.HasMore);

        store.ShowTop9Badges = true;
        Assert.True(store.ShowTop9Badges);

        var notificationsAfterHide = 0;
        store.StateChanged += () => notificationsAfterHide++;

        store.DetachAndClear();

        Assert.Equal(0, notificationsAfterHide);
        Assert.False(store.ShowTop9Badges);
        Assert.Empty(store.Items);
        Assert.Empty(store.SelectedPasteIds);
        Assert.False(store.HasMore);
        Assert.Null(store.PrimaryScrollTargetPasteId);
    }

    [Fact]
    public async Task HistoryStore_TogglePasteTagAsync_CleansUpPerPasteGateAfterCompletion()
    {
        var dispatcher = new ImmediateDispatcher();
        using var store = new HistoryStore(dispatcher);
        using var host = new FakeHost();

        store.Attach(host);
        var result = await store.TogglePasteTagAsync(pasteId: 42, tagId: 7);
        Assert.NotNull(result);
        Assert.Contains(7L, result!);

        // Repeating toggles on many distinct paste IDs should succeed without leaking gates.
        for (var id = 100L; id < 120L; id++)
        {
            var set = await store.TogglePasteTagAsync(id, 1);
            Assert.NotNull(set);
        }

        store.DetachAndClear();
        Assert.Empty(store.Items);
    }

    [Fact]
    public void LongScreenshotTopSlicePlan_CropsTallFillWidthScreenshotWithoutDistortion()
    {
        // 1000x12000 long screenshot on a 504x400 px HiDPI card:
        // scales to 504x6048 and decodes only the top 504x504 slice (~1 MB instead of ~12 MB).
        var plan = ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
            rawWidth: 1000,
            rawHeight: 12000,
            orientedWidth: 1000,
            orientedHeight: 12000,
            isNormalExifOrientation: true,
            targetWidthPx: 504,
            targetHeightPx: 400);

        Assert.NotNull(plan);
        Assert.True(plan.Value.NeedsScaling);
        Assert.Equal(504u, plan.Value.ScaledWidth);
        Assert.Equal(6048u, plan.Value.ScaledHeight);
        Assert.Equal(0u, plan.Value.BoundsX);
        Assert.Equal(0u, plan.Value.BoundsY);
        Assert.Equal(504u, plan.Value.SliceWidth);
        Assert.Equal(504u, plan.Value.SliceHeight);
    }

    [Fact]
    public void LongScreenshotTopSlicePlan_AvoidsUpscalingNarrowLongScreenshots()
    {
        // 400x4800 long screenshot on a 504x400 px card: keep 400px width, crop top 504px without scaling.
        var plan = ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
            rawWidth: 400,
            rawHeight: 4800,
            orientedWidth: 400,
            orientedHeight: 4800,
            isNormalExifOrientation: true,
            targetWidthPx: 504,
            targetHeightPx: 400);

        Assert.NotNull(plan);
        Assert.False(plan.Value.NeedsScaling);
        Assert.Equal(400u, plan.Value.ScaledWidth);
        Assert.Equal(4800u, plan.Value.ScaledHeight);
        Assert.Equal(400u, plan.Value.SliceWidth);
        Assert.Equal(504u, plan.Value.SliceHeight);
    }

    [Fact]
    public void LongScreenshotTopSlicePlan_SkipsOrdinaryCropFitRotatedAndDetailDialogRequests()
    {
        // Ordinary portrait image (CropCenter): must NOT be top-cropped.
        Assert.Null(ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
            rawWidth: 1000,
            rawHeight: 1050,
            orientedWidth: 1000,
            orientedHeight: 1050,
            isNormalExifOrientation: true,
            targetWidthPx: 504,
            targetHeightPx: 384));

        // EXIF-rotated long image (e.g. 180° or 90°): must fall back to full EXIF-oriented decode.
        Assert.Null(ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
            rawWidth: 1000,
            rawHeight: 12000,
            orientedWidth: 1000,
            orientedHeight: 12000,
            isNormalExifOrientation: false,
            targetWidthPx: 504,
            targetHeightPx: 400));
        Assert.Null(ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
            rawWidth: 12000,
            rawHeight: 1000,
            orientedWidth: 1000,
            orientedHeight: 12000,
            isNormalExifOrientation: true,
            targetWidthPx: 504,
            targetHeightPx: 400));

        // Detail dialog request (targetWidthPx == 0): must remain uncropped.
        Assert.Null(ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
            rawWidth: 1000,
            rawHeight: 12000,
            orientedWidth: 1000,
            orientedHeight: 12000,
            isNormalExifOrientation: true,
            targetWidthPx: 0,
            targetHeightPx: 0));
    }

    [Fact]
    public void LongScreenshotTopSlicePlan_ClampsExtremeHeightToMaxWicScaledHeight()
    {
        var plan = ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
            rawWidth: 1000,
            rawHeight: 200_000,
            orientedWidth: 1000,
            orientedHeight: 200_000,
            isNormalExifOrientation: true,
            targetWidthPx: 504,
            targetHeightPx: 400);

        Assert.NotNull(plan);
        Assert.True(plan.Value.NeedsScaling);
        Assert.True(plan.Value.ScaledHeight <= ImageCardDisplayHelper.MaxWicScaledHeight);
        Assert.Equal(327u, plan.Value.ScaledWidth);
        Assert.Equal(327u, plan.Value.SliceWidth);
        Assert.Equal(504u, plan.Value.SliceHeight);
    }

    private static PasteCardViewModel MakeCard(long id, string preview) => new(
        Id: id,
        CreatedAtMs: id * 1000,
        Kind: PasteKind.Text,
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

    private sealed class ImmediateDispatcher : IUiDispatcher
    {
        public bool HasThreadAccess => true;
        public bool TryEnqueue(Action action)
        {
            action();
            return true;
        }
    }
}
