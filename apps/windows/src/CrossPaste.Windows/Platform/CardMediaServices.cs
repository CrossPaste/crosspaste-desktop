using System.Collections.Concurrent;
using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;

namespace CrossPaste.Windows;

internal sealed record ImageFileMetadata(
    int PixelWidth,
    int PixelHeight,
    long FileSizeBytes,
    bool IsAnimated);

internal sealed record DecodedBitmapEntry(
    WriteableBitmap Bitmap,
    int PixelWidth,
    int PixelHeight,
    bool TopCropped = false);

internal sealed record AnimatedImageFrame(
    WriteableBitmap Bitmap,
    TimeSpan Delay);

internal sealed record DecodedAnimatedSequence(
    IReadOnlyList<AnimatedImageFrame> Frames,
    int PixelWidth,
    int PixelHeight);

internal sealed record SvgLoadResult(
    SvgImageSource? Source,
    long FileSizeBytes,
    int? ParsedWidth = null,
    int? ParsedHeight = null);

/// <summary>
/// Off-UI-thread media metadata, decoded bitmap, animated WebP frame sequence, SVG, rich-text
/// preview, and Windows Shell icon / video-thumbnail caches for <see cref="PasteCardControl"/>.
/// </summary>
internal static partial class CardMediaServices
{
    private const int MaxMetadataEntries = 256;
    private const int MaxDecodedBitmapEntries = 64;
    private const long MaxDecodedBitmapBytes = 24L * 1024 * 1024;
    private const int MaxAnimatedSequenceEntries = 4;
    private const long MaxAnimatedSequenceCacheBytes = 24L * 1024 * 1024;
    private const int MaxRichTextEntries = 64;
    private const int MaxShellIconEntries = 128;
    private const long MaxShellIconBytes = 8L * 1024 * 1024;
    private const int MaxVideoThumbEntries = 48;
    private const long MaxVideoThumbBytes = 16L * 1024 * 1024;
    private const int MaxCheckerboardEntries = 8;
    private const long MaxCheckerboardBytes = 8L * 1024 * 1024;
    private const long MaxAnimatedImageBytes = 32 * 1024 * 1024;
    private const long MaxSvgBytes = 16 * 1024 * 1024;
    private const int MaxDecodedAnimatedFrames = 120;
    private const uint MaxScannedAnimatedFrames = 4096;
    private const long MaxDecodedAnimatedPixelBytes = 16L * 1024 * 1024;
    private const int MaxAnimatedFrameDimensionPx = 512;
    private static readonly int MaxStaticDecodeDimensionCapPx = SmartImageDisplayStrategy.CardDecodeMaxCapPx;
    private static readonly int MinTopSliceTargetPx = SmartImageDisplayStrategy.MinTopSliceTargetPx;

    private readonly record struct CardPathKey(long CardId, string Path);
    private readonly record struct SmartImageKey(
        long CardId,
        string Path,
        int MaxPixelSize,
        int TopSliceTargetWidthPx = 0,
        int TopSliceTargetHeightPx = 0);
    private readonly record struct ShellIconKey(string CacheKey, bool IsDirectory, uint SizePx);
    private readonly record struct CheckerKey(int WidthPx, int HeightPx, int SquarePx);
    private readonly record struct EpochedKey<TKey>(TKey Key, long Epoch) where TKey : notnull;

    private static readonly BoundedByteLruCache<CardPathKey, ImageFileMetadata> ImageMetadata =
        new(MaxMetadataEntries);
    private static readonly ConcurrentDictionary<EpochedKey<CardPathKey>, Task<ImageFileMetadata?>> InFlightImageMetadata = new();

    private static readonly BoundedByteLruCache<SmartImageKey, DecodedBitmapEntry?> SmartImages =
        new(MaxDecodedBitmapEntries, MaxDecodedBitmapBytes);
    private static readonly ConcurrentDictionary<EpochedKey<SmartImageKey>, Task<DecodedBitmapEntry?>> InFlightSmartImages = new();

    private static readonly BoundedByteLruCache<SmartImageKey, DecodedAnimatedSequence?> AnimatedSequences =
        new(MaxAnimatedSequenceEntries, MaxAnimatedSequenceCacheBytes);
    private static readonly ConcurrentDictionary<EpochedKey<SmartImageKey>, Task<DecodedAnimatedSequence?>> InFlightAnimatedSequences = new();

    private static readonly BoundedByteLruCache<string, RichTextDocument?> RichTextPreviews =
        new(MaxRichTextEntries, comparer: StringComparer.Ordinal);
    private static readonly ConcurrentDictionary<EpochedKey<string>, Task<RichTextDocument?>> InFlightRichText = new();

    private static readonly BoundedByteLruCache<ShellIconKey, WriteableBitmap?> ShellIcons =
        new(MaxShellIconEntries, MaxShellIconBytes);
    private static readonly ConcurrentDictionary<EpochedKey<ShellIconKey>, Task<WriteableBitmap?>> InFlightShellIcons = new();

    private static readonly BoundedByteLruCache<CardPathKey, DecodedBitmapEntry?> VideoThumbnails =
        new(MaxVideoThumbEntries, MaxVideoThumbBytes);
    private static readonly ConcurrentDictionary<EpochedKey<CardPathKey>, Task<DecodedBitmapEntry?>> InFlightVideoThumbs = new();

    private static readonly BoundedByteLruCache<CheckerKey, WriteableBitmap> Checkerboards =
        new(MaxCheckerboardEntries, MaxCheckerboardBytes);

    private static readonly SemaphoreSlim DecodeConcurrency = new(4, 4);
    private static long _cacheEpoch;

    /// <summary>
    /// Drops all transient decoded bitmaps, animated frame sequences, shell icons, video
    /// thumbnails, rich-text previews, and metadata caches when the Search Window hides so
    /// GPU/RAM allocations are returned promptly and stale in-flight decodes are discarded.
    /// </summary>
    public static void ClearTransientCaches()
    {
        Interlocked.Increment(ref _cacheEpoch);
        ImageMetadata.Clear();
        SmartImages.Clear();
        AnimatedSequences.Clear();
        RichTextPreviews.Clear();
        ShellIcons.Clear();
        VideoThumbnails.Clear();
        Checkerboards.Clear();
    }

    private static async Task<T?> AwaitOrDefaultOnCancelAsync<T>(
        Task<T?> task,
        CancellationToken cancellationToken) where T : class
    {
        if (!cancellationToken.CanBeCanceled)
        {
            return await task.ConfigureAwait(false);
        }
        try
        {
            return await task.WaitAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return null;
        }
    }

    private static Task<WriteableBitmap?> CreateWriteableBitmapOnUiThreadAsync(
        DispatcherQueue dispatcherQueue,
        byte[] bgraPixels,
        int width,
        int height)
    {
        var tcs = new TaskCompletionSource<WriteableBitmap?>(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!dispatcherQueue.TryEnqueue(() =>
        {
            try
            {
                var wb = new WriteableBitmap(width, height);
                using (var stream = wb.PixelBuffer.AsStream())
                {
                    stream.Write(bgraPixels, 0, bgraPixels.Length);
                }
                wb.Invalidate();
                tcs.TrySetResult(wb);
            }
            catch
            {
                tcs.TrySetResult(null);
            }
        }))
        {
            tcs.TrySetResult(null);
        }
        return tcs.Task;
    }
}
