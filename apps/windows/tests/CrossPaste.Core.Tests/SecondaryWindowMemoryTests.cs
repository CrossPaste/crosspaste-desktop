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
