using CrossPaste.Core;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class SecondaryWindowMemoryTests
{
    [Fact]
    public void PastePanelStore_OnHidden_ReleasesLoadedItemsAndPaginationState()
    {
        var dispatcher = new ImmediateDispatcher();
        using var locale = new LocaleStore(dispatcher);
        using var notifications = new NotificationStore(dispatcher);
        var keystrokes = new NoopKeystrokeSender();
        using var host = new FakeHost();

        using var store = new PastePanelStore(
            dispatcher,
            locale,
            notifications,
            keystrokes);
        store.AttachHostForTesting(host);
        store.ApplySnapshotForTesting(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items:
            [
                MakeCard(1, "First"),
                MakeCard(2, "Second"),
                MakeCard(3, "Third"),
            ],
            NextCursor: new HistoryCursor(CreatedAtMs: 1000, Id: 3),
            HasMore: true));

        Assert.Equal(3, store.Items.Count);
        Assert.True(store.HasMore);

        store.OnHidden();

        Assert.Empty(store.Items);
        Assert.False(store.HasMore);
        Assert.Null(store.HighlightedPasteId);
    }

    [Fact]
    public void IdleMemoryReclaimCoordinator_InvokesHostReleaseIdleMemoryBeforeManagedReclaimAndDebouncesPerScope()
    {
        using var host = new FakeHost();
        var events = new List<string>();
        host.OnReleaseIdleMemory = () => events.Add("host");

        var nowTicks = TimeSpan.FromSeconds(10).Ticks;
        var coordinator = new IdleMemoryReclaimCoordinator(
            reclaimManagedAndOsMemory: () => events.Add("managed"),
            cooldown: TimeSpan.FromSeconds(3),
            utcNowTicks: () => nowTicks,
            scheduleBackground: work => work());

        // First SearchPanel hide triggers host shrink first, then managed/OS reclaim.
        Assert.True(coordinator.TryReclaimOnHide(host, MemoryReclaimScope.SearchPanel));
        Assert.Equal(1, host.ReleaseIdleMemoryCount);
        Assert.Equal(new[] { "host", "managed" }, events);

        // Repeat SearchPanel hide inside 3s cooldown is debounced.
        nowTicks += TimeSpan.FromSeconds(2).Ticks;
        Assert.False(coordinator.TryReclaimOnHide(host, MemoryReclaimScope.SearchPanel));
        Assert.Equal(1, host.ReleaseIdleMemoryCount);

        // SecondaryWindow uses an independent cooldown so hiding it right after SearchPanel still runs.
        Assert.True(coordinator.TryReclaimOnHide(host, MemoryReclaimScope.SecondaryWindow));
        Assert.Equal(2, host.ReleaseIdleMemoryCount);
        Assert.Equal(new[] { "host", "managed", "host", "managed" }, events);

        // Once SearchPanel cooldown elapses (3s total), it dispatches again.
        nowTicks += TimeSpan.FromSeconds(1).Ticks;
        Assert.True(coordinator.TryReclaimOnHide(host, MemoryReclaimScope.SearchPanel));
        Assert.Equal(3, host.ReleaseIdleMemoryCount);
    }

    [Fact]
    public void IdleMemoryReclaimCoordinator_HandlesNullOrThrowingHostSafely()
    {
        var managedCount = 0;
        var nowTicks = TimeSpan.FromSeconds(5).Ticks;
        var coordinator = new IdleMemoryReclaimCoordinator(
            reclaimManagedAndOsMemory: () => managedCount++,
            cooldown: TimeSpan.FromSeconds(3),
            utcNowTicks: () => nowTicks,
            scheduleBackground: work => work());

        Assert.True(coordinator.TryReclaimOnHide(host: null, MemoryReclaimScope.SearchPanel));
        Assert.Equal(1, managedCount);

        using var throwingHost = new FakeHost
        {
            OnReleaseIdleMemory = () => throw new InvalidOperationException("simulated shutdown race"),
        };
        Assert.True(coordinator.TryReclaimOnHide(throwingHost, MemoryReclaimScope.SecondaryWindow));
        Assert.Equal(1, throwingHost.ReleaseIdleMemoryCount);
        Assert.Equal(2, managedCount);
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

    private sealed class NoopKeystrokeSender : IPasteKeystrokeDispatcher
    {
        public bool SendCtrlV() => true;
        public bool SendPasteShortcut(WindowsPasteKeySpec spec) => true;
    }
}
