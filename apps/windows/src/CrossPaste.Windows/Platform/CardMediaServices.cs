using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics.Imaging;
using Windows.Storage;
using Windows.Storage.FileProperties;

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
internal static class CardMediaServices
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

    // MARK: - Image Metadata Cache (off-UI-thread EXIF dimensions + animation frame count + file size)

    public static bool TryGetImageMetadata(long cardId, string path, out ImageFileMetadata? metadata)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            metadata = null;
            return false;
        }
        if (ImageMetadata.TryGet(new CardPathKey(cardId, path), out var found))
        {
            metadata = found;
            return true;
        }
        metadata = null;
        return false;
    }

    public static Task<ImageFileMetadata?> LoadImageMetadataAsync(
        long cardId,
        string path,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(path) || cancellationToken.IsCancellationRequested)
        {
            return Task.FromResult<ImageFileMetadata?>(null);
        }
        var key = new CardPathKey(cardId, path);
        if (ImageMetadata.TryGet(key, out var cached))
        {
            return Task.FromResult<ImageFileMetadata?>(cached);
        }
        var epoch = Volatile.Read(ref _cacheEpoch);
        var inFlightKey = new EpochedKey<CardPathKey>(key, epoch);
        var task = InFlightImageMetadata.GetOrAdd(inFlightKey, _ => ReadImageMetadataInternalAsync(inFlightKey));
        return AwaitOrDefaultOnCancelAsync(task, cancellationToken);
    }

    private static async Task<ImageFileMetadata?> ReadImageMetadataInternalAsync(EpochedKey<CardPathKey> inFlightKey)
    {
        var key = inFlightKey.Key;
        var epoch = inFlightKey.Epoch;
        try
        {
            var meta = await Task.Run(() => ReadImageMetadataOffThreadAsync(key.Path)).ConfigureAwait(false);
            if (meta is not null && Volatile.Read(ref _cacheEpoch) == epoch)
            {
                ImageMetadata.Set(key, meta);
            }
            return meta;
        }
        catch
        {
            return null;
        }
        finally
        {
            InFlightImageMetadata.TryRemove(inFlightKey, out _);
        }
    }

    private static async Task<ImageFileMetadata?> ReadImageMetadataOffThreadAsync(string path)
    {
        if (!File.Exists(path))
        {
            return null;
        }

        await using var stream = new FileStream(
            path,
            FileMode.Open,
            FileAccess.Read,
            FileShare.ReadWrite | FileShare.Delete,
            bufferSize: 4096,
            useAsync: true);
        var fileSize = stream.Length;
        using var ras = stream.AsRandomAccessStream();
        var decoder = await BitmapDecoder.CreateAsync(ras);
        var width = (int)decoder.OrientedPixelWidth;
        var height = (int)decoder.OrientedPixelHeight;
        var isAnimated = decoder.FrameCount > 1;
        return new ImageFileMetadata(width, height, fileSize, isAnimated);
    }

    // MARK: - Smart Static Image Decode Cache (off-UI-thread EXIF-oriented, DPI-sized)

    public static bool TryGetSmartImage(
        long cardId,
        string path,
        int maxPixelSize,
        out DecodedBitmapEntry? entry,
        int topSliceTargetWidthPx = 0,
        int topSliceTargetHeightPx = 0) =>
        SmartImages.TryGet(
            BuildSmartImageKey(cardId, path, maxPixelSize, topSliceTargetWidthPx, topSliceTargetHeightPx),
            out entry);

    public static Task<DecodedBitmapEntry?> LoadSmartImageAsync(
        long cardId,
        string path,
        int maxPixelSize,
        DispatcherQueue dispatcherQueue,
        CancellationToken cancellationToken = default,
        int topSliceTargetWidthPx = 0,
        int topSliceTargetHeightPx = 0)
    {
        if (string.IsNullOrWhiteSpace(path) || cancellationToken.IsCancellationRequested)
        {
            return Task.FromResult<DecodedBitmapEntry?>(null);
        }
        var key = BuildSmartImageKey(cardId, path, maxPixelSize, topSliceTargetWidthPx, topSliceTargetHeightPx);
        if (SmartImages.TryGet(key, out var cached))
        {
            return Task.FromResult(cached);
        }
        var epoch = Volatile.Read(ref _cacheEpoch);
        var inFlightKey = new EpochedKey<SmartImageKey>(key, epoch);
        var task = InFlightSmartImages.GetOrAdd(inFlightKey, _ => DecodeSmartImageInternalAsync(inFlightKey, dispatcherQueue));
        return AwaitOrDefaultOnCancelAsync(task, cancellationToken);
    }

    private static SmartImageKey BuildSmartImageKey(
        long cardId,
        string path,
        int maxPixelSize,
        int topSliceTargetWidthPx,
        int topSliceTargetHeightPx)
    {
        var clampedMax = Math.Clamp(maxPixelSize, 1, MaxStaticDecodeDimensionCapPx);
        if (topSliceTargetWidthPx > 0 && topSliceTargetHeightPx > 0)
        {
            return new SmartImageKey(
                cardId,
                path,
                clampedMax,
                Math.Clamp(topSliceTargetWidthPx, MinTopSliceTargetPx, MaxStaticDecodeDimensionCapPx),
                Math.Clamp(topSliceTargetHeightPx, MinTopSliceTargetPx, MaxStaticDecodeDimensionCapPx));
        }
        return new SmartImageKey(cardId, path, clampedMax);
    }

    private static async Task<DecodedBitmapEntry?> DecodeSmartImageInternalAsync(
        EpochedKey<SmartImageKey> inFlightKey,
        DispatcherQueue dispatcherQueue)
    {
        var key = inFlightKey.Key;
        var epoch = inFlightKey.Epoch;
        var acquired = false;
        try
        {
            await DecodeConcurrency.WaitAsync().ConfigureAwait(false);
            acquired = true;

            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }

            var decoded = await Task.Run(() => DecodeImageToBgraAsync(
                key.Path,
                key.MaxPixelSize,
                key.TopSliceTargetWidthPx,
                key.TopSliceTargetHeightPx)).ConfigureAwait(false);
            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            if (decoded is null)
            {
                CacheSmartImage(key, null, 0);
                return null;
            }

            var (pixels, width, height, topCropped) = decoded.Value;
            var bitmap = await CreateWriteableBitmapOnUiThreadAsync(dispatcherQueue, pixels, width, height)
                .ConfigureAwait(false);
            if (bitmap is null || Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }

            var entry = new DecodedBitmapEntry(bitmap, width, height, topCropped);
            CacheSmartImage(key, entry, (long)width * height * 4L);
            return entry;
        }
        catch
        {
            if (Volatile.Read(ref _cacheEpoch) == epoch)
            {
                CacheSmartImage(key, null, 0);
            }
            return null;
        }
        finally
        {
            if (acquired)
            {
                DecodeConcurrency.Release();
            }
            InFlightSmartImages.TryRemove(inFlightKey, out _);
        }
    }

    private static void CacheSmartImage(SmartImageKey key, DecodedBitmapEntry? entry, long byteCost)
    {
        SmartImages.Set(key, entry, byteCost);
    }

    /// <summary>
    /// Loads an animated GIF/WebP into a WinUI <see cref="BitmapImage"/> from an in-memory buffer
    /// (avoiding file locks) with <c>AutoPlay</c> controlled by search-window visibility and optional
    /// decode downsampling via <paramref name="decodePixelWidth"/>.
    /// </summary>
    public static async Task<BitmapImage?> LoadAnimatedBitmapImageAsync(
        string path,
        bool autoPlay,
        DispatcherQueue dispatcherQueue,
        int decodePixelWidth = 0,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(path) || cancellationToken.IsCancellationRequested)
        {
            return null;
        }

        var acquired = false;
        var handedOffRelease = false;
        try
        {
            try
            {
                await DecodeConcurrency.WaitAsync(cancellationToken).ConfigureAwait(false);
                acquired = true;
            }
            catch (OperationCanceledException)
            {
                return null;
            }

            if (cancellationToken.IsCancellationRequested)
            {
                return null;
            }

            byte[]? bytes;
            try
            {
                bytes = await Task.Run(() =>
                {
                    if (cancellationToken.IsCancellationRequested || !File.Exists(path))
                    {
                        return null;
                    }
                    var info = new FileInfo(path);
                    if (info.Length <= 0 || info.Length > MaxAnimatedImageBytes)
                    {
                        return null;
                    }
                    return File.ReadAllBytes(path);
                }, cancellationToken).ConfigureAwait(false);
            }
            catch
            {
                return null;
            }
            if (bytes is null || bytes.Length == 0 || cancellationToken.IsCancellationRequested)
            {
                return null;
            }

            var clampedDecodeWidth = decodePixelWidth > 0
                ? Math.Clamp(decodePixelWidth, 64, MaxAnimatedFrameDimensionPx * 2)
                : 0;
            var tcs = new TaskCompletionSource<BitmapImage?>(TaskCreationOptions.RunContinuationsAsynchronously);
            if (!dispatcherQueue.TryEnqueue(async () =>
            {
                try
                {
                    if (cancellationToken.IsCancellationRequested)
                    {
                        tcs.TrySetResult(null);
                        return;
                    }
                    using var ms = new MemoryStream(bytes, writable: false);
                    using var ras = ms.AsRandomAccessStream();
                    var bitmap = new BitmapImage
                    {
                        AutoPlay = autoPlay,
                        CreateOptions = BitmapCreateOptions.None,
                    };
                    if (clampedDecodeWidth > 0)
                    {
                        bitmap.DecodePixelWidth = clampedDecodeWidth;
                    }
                    await bitmap.SetSourceAsync(ras);
                    if (cancellationToken.IsCancellationRequested)
                    {
                        bitmap.Stop();
                        tcs.TrySetResult(null);
                        return;
                    }
                    // Only use native BitmapImage animation when WinUI actually animates the format
                    // (true for animated GIF; false for animated WebP, which uses frame-by-frame playback).
                    if (!bitmap.IsAnimatedBitmap)
                    {
                        tcs.TrySetResult(null);
                        return;
                    }
                    tcs.TrySetResult(bitmap);
                }
                catch
                {
                    tcs.TrySetResult(null);
                }
                finally
                {
                    DecodeConcurrency.Release();
                }
            }))
            {
                tcs.TrySetResult(null);
                return null;
            }

            handedOffRelease = true;
            return await AwaitOrDefaultOnCancelAsync(tcs.Task, cancellationToken).ConfigureAwait(false);
        }
        finally
        {
            if (acquired && !handedOffRelease)
            {
                DecodeConcurrency.Release();
            }
        }
    }

    /// <summary>
    /// Decodes a multi-frame image (e.g. animated WebP where WinUI <see cref="BitmapImage.IsAnimatedBitmap"/>
    /// is <c>false</c>) into a bounded sequence of <see cref="AnimatedImageFrame"/>s off the UI thread.
    /// </summary>
    public static Task<DecodedAnimatedSequence?> LoadAnimatedFramesAsync(
        long cardId,
        string path,
        int maxPixelSize,
        DispatcherQueue dispatcherQueue,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(path) || cancellationToken.IsCancellationRequested)
        {
            return Task.FromResult<DecodedAnimatedSequence?>(null);
        }
        var clampedMax = Math.Clamp(maxPixelSize, 64, MaxAnimatedFrameDimensionPx);
        var key = new SmartImageKey(cardId, path, clampedMax);
        if (AnimatedSequences.TryGet(key, out var cached))
        {
            return Task.FromResult(cached);
        }
        var epoch = Volatile.Read(ref _cacheEpoch);
        var inFlightKey = new EpochedKey<SmartImageKey>(key, epoch);
        var task = InFlightAnimatedSequences.GetOrAdd(inFlightKey, _ => DecodeAnimatedFramesInternalAsync(inFlightKey, dispatcherQueue));
        return AwaitOrDefaultOnCancelAsync(task, cancellationToken);
    }

    private static async Task<DecodedAnimatedSequence?> DecodeAnimatedFramesInternalAsync(
        EpochedKey<SmartImageKey> inFlightKey,
        DispatcherQueue dispatcherQueue)
    {
        var key = inFlightKey.Key;
        var epoch = inFlightKey.Epoch;
        var acquired = false;
        try
        {
            await DecodeConcurrency.WaitAsync().ConfigureAwait(false);
            acquired = true;

            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }

            var decoded = await Task.Run(() => DecodeAnimatedFramesOffThreadAsync(key.Path, key.MaxPixelSize))
                .ConfigureAwait(false);
            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            if (decoded is null || decoded.Value.Frames.Count < 2)
            {
                CacheAnimatedSequence(key, null, 0);
                return null;
            }

            var (rawFrames, width, height) = decoded.Value;
            var uiFrames = await CreateAnimatedFramesOnUiThreadAsync(dispatcherQueue, rawFrames, width, height)
                .ConfigureAwait(false);
            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            if (uiFrames is null || uiFrames.Count < 2)
            {
                CacheAnimatedSequence(key, null, 0);
                return null;
            }

            var seq = new DecodedAnimatedSequence(uiFrames, width, height);
            var byteCost = (long)width * height * 4L * uiFrames.Count;
            CacheAnimatedSequence(key, seq, byteCost);
            return seq;
        }
        catch
        {
            if (Volatile.Read(ref _cacheEpoch) == epoch)
            {
                CacheAnimatedSequence(key, null, 0);
            }
            return null;
        }
        finally
        {
            if (acquired)
            {
                DecodeConcurrency.Release();
            }
            InFlightAnimatedSequences.TryRemove(inFlightKey, out _);
        }
    }

    private static void CacheAnimatedSequence(SmartImageKey key, DecodedAnimatedSequence? seq, long byteCost)
    {
        AnimatedSequences.Set(key, seq, byteCost);
    }

    private static async Task<(List<(byte[] Pixels, TimeSpan Delay)> Frames, int Width, int Height)?> DecodeAnimatedFramesOffThreadAsync(
        string path,
        int maxPixelSize)
    {
        if (!File.Exists(path))
        {
            return null;
        }
        var fileInfo = new FileInfo(path);
        if (fileInfo.Length <= 0 || fileInfo.Length > MaxAnimatedImageBytes)
        {
            return null;
        }

        await using var stream = new FileStream(
            path,
            FileMode.Open,
            FileAccess.Read,
            FileShare.ReadWrite | FileShare.Delete,
            bufferSize: 8192,
            useAsync: true);
        using var ras = stream.AsRandomAccessStream();
        var decoder = await BitmapDecoder.CreateAsync(ras);
        var totalFrames = (int)Math.Min(decoder.FrameCount, MaxScannedAnimatedFrames);
        if (totalFrames < 2)
        {
            return null;
        }

        var canvasRawW = (int)decoder.PixelWidth;
        var canvasRawH = (int)decoder.PixelHeight;
        var canvasOrientedW = (int)decoder.OrientedPixelWidth;
        var canvasOrientedH = (int)decoder.OrientedPixelHeight;
        if (canvasRawW <= 0 || canvasRawH <= 0 || canvasOrientedW <= 0 || canvasOrientedH <= 0)
        {
            return null;
        }

        var canvasSizes = ImageCardDisplayHelper.ComputeExifTransformSizes(
            canvasRawW,
            canvasRawH,
            canvasOrientedW,
            canvasOrientedH,
            maxPixelSize);
        var outW = canvasSizes.OutputOrientedWidth;
        var outH = canvasSizes.OutputOrientedHeight;
        var bytesPerFrame = (long)outW * outH * 4;
        if (bytesPerFrame <= 0)
        {
            return null;
        }

        var maxFramesByMem = (int)Math.Max(2, MaxDecodedAnimatedPixelBytes / bytesPerFrame);
        var maxKeptFrames = Math.Min(MaxDecodedAnimatedFrames, maxFramesByMem);

        // Pass 1: inspect frame delays & placement across the full timeline so long animations
        // stay within the decoded-bitmap budget by uniformly sampling the entire sequence and
        // merging skipped frame durations rather than truncating to the opening prefix.
        var rawDelays = new int[totalFrames];
        var placements = new (int OffsetX, int OffsetY, bool DisposeToBackground, bool AlphaBlend)[totalFrames];
        var allFullCanvasReplace = true;
        var placementPropsSupported = true;

        for (var i = 0; i < totalFrames; i++)
        {
            var frame = await decoder.GetFrameAsync((uint)i);
            rawDelays[i] = await ReadFrameDelayMsAsync(frame);
            if (placementPropsSupported)
            {
                var (placement, supported) = await ReadWebpFramePlacementAsync(frame);
                placements[i] = placement;
                placementPropsSupported = supported;
            }

            var frameOrientedW = (int)frame.OrientedPixelWidth;
            var frameOrientedH = (int)frame.OrientedPixelHeight;
            var p = placements[i];
            if (p.OffsetX != 0 || p.OffsetY != 0
                || frameOrientedW != canvasOrientedW
                || frameOrientedH != canvasOrientedH
                || p.AlphaBlend)
            {
                allFullCanvasReplace = false;
            }
        }

        var plan = ImageCardDisplayHelper.BuildAnimatedFrameSamplingPlan(rawDelays, maxKeptFrames);
        if (plan.KeptFrameIndices.Length < 2)
        {
            return null;
        }

        var result = new List<(byte[] Pixels, TimeSpan Delay)>(plan.KeptFrameIndices.Length);
        var expectedBytes = outW * outH * 4;

        if (allFullCanvasReplace)
        {
            // Fast path (standard Windows WIC WebP output): frames are already full-canvas
            // pre-composited, so decode pixels only for the sampled frames across the timeline.
            for (var slot = 0; slot < plan.KeptFrameIndices.Length; slot++)
            {
                var frame = await decoder.GetFrameAsync((uint)plan.KeptFrameIndices[slot]);
                var transform = new BitmapTransform();
                if (canvasSizes.NeedsScaling)
                {
                    transform.ScaledWidth = canvasSizes.TransformScaledWidth;
                    transform.ScaledHeight = canvasSizes.TransformScaledHeight;
                    transform.InterpolationMode = BitmapInterpolationMode.Fant;
                }
                var data = await frame.GetPixelDataAsync(
                    BitmapPixelFormat.Bgra8,
                    BitmapAlphaMode.Premultiplied,
                    transform,
                    ExifOrientationMode.RespectExifOrientation,
                    ColorManagementMode.DoNotColorManage);
                var frameBytes = data.DetachPixelData();
                if (frameBytes.Length < expectedBytes)
                {
                    continue;
                }
                result.Add((frameBytes, TimeSpan.FromMilliseconds(plan.MergedFrameDelaysMs[slot])));
            }

            return (result, outW, outH);
        }

        // General compositing path (partial sub-frames or alpha-blended deltas): composite
        // sequentially onto a single reusable canvas and snapshot only the sampled frames.
        var scaleX = outW / (double)canvasOrientedW;
        var scaleY = outH / (double)canvasOrientedH;
        var canvas = new byte[expectedBytes];
        var nextSlot = 0;

        for (var idx = 0; idx < totalFrames && nextSlot < plan.KeptFrameIndices.Length; idx++)
        {
            var frame = await decoder.GetFrameAsync((uint)idx);
            var (offsetX, offsetY, disposeToBackground, alphaBlend) = placements[idx];

            var frameRawW = (int)frame.PixelWidth;
            var frameRawH = (int)frame.PixelHeight;
            var frameOrientedW = (int)frame.OrientedPixelWidth;
            var frameOrientedH = (int)frame.OrientedPixelHeight;
            var isKept = plan.KeptFrameIndices[nextSlot] == idx;
            if (frameRawW <= 0 || frameRawH <= 0 || frameOrientedW <= 0 || frameOrientedH <= 0)
            {
                if (isKept)
                {
                    nextSlot++;
                }
                continue;
            }

            var isFullCanvasFrame = offsetX == 0 && offsetY == 0
                && frameOrientedW == canvasOrientedW && frameOrientedH == canvasOrientedH;

            if (isFullCanvasFrame)
            {
                var transform = new BitmapTransform();
                if (canvasSizes.NeedsScaling)
                {
                    transform.ScaledWidth = canvasSizes.TransformScaledWidth;
                    transform.ScaledHeight = canvasSizes.TransformScaledHeight;
                    transform.InterpolationMode = BitmapInterpolationMode.Fant;
                }
                var data = await frame.GetPixelDataAsync(
                    BitmapPixelFormat.Bgra8,
                    BitmapAlphaMode.Premultiplied,
                    transform,
                    ExifOrientationMode.RespectExifOrientation,
                    ColorManagementMode.DoNotColorManage);
                var frameBytes = data.DetachPixelData();
                if (frameBytes.Length < expectedBytes)
                {
                    if (isKept)
                    {
                        nextSlot++;
                    }
                    continue;
                }
                if (alphaBlend && idx > 0)
                {
                    ImageCardDisplayHelper.CompositePremultipliedBgraFrame(
                        canvas, outW, outH, frameBytes, outW, outH, 0, 0, alphaBlend: true);
                }
                else
                {
                    Buffer.BlockCopy(frameBytes, 0, canvas, 0, canvas.Length);
                }
                if (isKept)
                {
                    result.Add(((byte[])canvas.Clone(), TimeSpan.FromMilliseconds(plan.MergedFrameDelaysMs[nextSlot])));
                    nextSlot++;
                }
                if (disposeToBackground)
                {
                    Array.Clear(canvas, 0, canvas.Length);
                }
            }
            else
            {
                var scaledSubW = Math.Max(1, (int)Math.Round(frameOrientedW * scaleX));
                var scaledSubH = Math.Max(1, (int)Math.Round(frameOrientedH * scaleY));
                var subMax = Math.Max(scaledSubW, scaledSubH);
                var subSizes = ImageCardDisplayHelper.ComputeExifTransformSizes(
                    frameRawW, frameRawH, frameOrientedW, frameOrientedH, subMax);
                var transform = new BitmapTransform();
                if (subSizes.NeedsScaling)
                {
                    transform.ScaledWidth = subSizes.TransformScaledWidth;
                    transform.ScaledHeight = subSizes.TransformScaledHeight;
                    transform.InterpolationMode = BitmapInterpolationMode.Fant;
                }
                var data = await frame.GetPixelDataAsync(
                    BitmapPixelFormat.Bgra8,
                    BitmapAlphaMode.Premultiplied,
                    transform,
                    ExifOrientationMode.RespectExifOrientation,
                    ColorManagementMode.DoNotColorManage);
                var subBytes = data.DetachPixelData();
                var scaledOffX = (int)Math.Round(offsetX * scaleX);
                var scaledOffY = (int)Math.Round(offsetY * scaleY);
                ImageCardDisplayHelper.CompositePremultipliedBgraFrame(
                    canvas,
                    outW,
                    outH,
                    subBytes,
                    subSizes.OutputOrientedWidth,
                    subSizes.OutputOrientedHeight,
                    scaledOffX,
                    scaledOffY,
                    alphaBlend);
                if (isKept)
                {
                    result.Add(((byte[])canvas.Clone(), TimeSpan.FromMilliseconds(plan.MergedFrameDelaysMs[nextSlot])));
                    nextSlot++;
                }
                if (disposeToBackground)
                {
                    ClearCanvasRect(canvas, outW, outH, scaledOffX, scaledOffY,
                        subSizes.OutputOrientedWidth, subSizes.OutputOrientedHeight);
                }
            }
        }

        return (result, outW, outH);
    }

    private static void ClearCanvasRect(
        byte[] canvas,
        int canvasWidth,
        int canvasHeight,
        int offsetX,
        int offsetY,
        int width,
        int height)
    {
        for (var y = 0; y < height; y++)
        {
            var dstY = offsetY + y;
            if ((uint)dstY >= (uint)canvasHeight)
            {
                continue;
            }
            var startX = Math.Max(0, offsetX);
            var endX = Math.Min(canvasWidth, offsetX + width);
            if (endX <= startX)
            {
                continue;
            }
            Array.Clear(canvas, (dstY * canvasWidth + startX) * 4, (endX - startX) * 4);
        }
    }

    private static async Task<int> ReadFrameDelayMsAsync(BitmapFrame frame)
    {
        foreach (var query in new[] { "/anmf/FrameDuration", "/FrameDuration" })
        {
            try
            {
                var webpProps = await frame.BitmapProperties.GetPropertiesAsync(new[] { query });
                if (webpProps.TryGetValue(query, out var durProp) && durProp.Value is not null)
                {
                    var ms = Convert.ToInt32(durProp.Value);
                    return ImageCardDisplayHelper.ClampAnimationFrameDelayMs(ms);
                }
            }
            catch
            {
                // Try next metadata path.
            }
        }

        try
        {
            var gifProps = await frame.BitmapProperties.GetPropertiesAsync(new[] { "/grctlext/Delay" });
            if (gifProps.TryGetValue("/grctlext/Delay", out var delayProp) && delayProp.Value is not null)
            {
                var centiseconds = Convert.ToInt32(delayProp.Value);
                return ImageCardDisplayHelper.ClampAnimationFrameDelayMs(centiseconds * 10);
            }
        }
        catch
        {
            // Fall through to default delay.
        }

        return ImageCardDisplayHelper.DefaultAnimationFrameDelayMs;
    }

    private static async Task<((int OffsetX, int OffsetY, bool DisposeToBackground, bool AlphaBlend) Placement, bool Supported)> ReadWebpFramePlacementAsync(
        BitmapFrame frame)
    {
        try
        {
            var props = await frame.BitmapProperties.GetPropertiesAsync(
                new[]
                {
                    "/anmf/FrameOffsetX",
                    "/anmf/FrameOffsetY",
                    "/anmf/DisposalMethod",
                    "/anmf/AlphaBlending",
                });
            var offX = props.TryGetValue("/anmf/FrameOffsetX", out var xProp) && xProp.Value is not null
                ? Convert.ToInt32(xProp.Value)
                : 0;
            var offY = props.TryGetValue("/anmf/FrameOffsetY", out var yProp) && yProp.Value is not null
                ? Convert.ToInt32(yProp.Value)
                : 0;
            var dispose = props.TryGetValue("/anmf/DisposalMethod", out var dProp) && dProp.Value is not null
                && Convert.ToInt32(dProp.Value) != 0;
            // Default to false (replace): Windows WIC's WebP decoder outputs pre-composited
            // full-canvas frames and only exposes /anmf/FrameDuration.
            var blend = props.TryGetValue("/anmf/AlphaBlending", out var bProp) && bProp.Value is not null
                && Convert.ToInt32(bProp.Value) != 0;
            return ((offX, offY, dispose, blend), props.Count > 0);
        }
        catch
        {
            return ((0, 0, false, false), false);
        }
    }

    private static Task<List<AnimatedImageFrame>?> CreateAnimatedFramesOnUiThreadAsync(
        DispatcherQueue dispatcherQueue,
        List<(byte[] Pixels, TimeSpan Delay)> rawFrames,
        int width,
        int height)
    {
        // Upload animated WebP WriteableBitmap frames in small chunks across Low-priority UI turns
        // so a 120-frame (~32 MB) animation never stalls scrolling in a single synchronous callback.
        const int FramesPerChunk = 6;
        var tcs = new TaskCompletionSource<List<AnimatedImageFrame>?>(TaskCreationOptions.RunContinuationsAsynchronously);
        var list = new List<AnimatedImageFrame>(rawFrames.Count);
        var expectedBytes = width * height * 4;
        var nextIndex = 0;

        void UploadChunk()
        {
            try
            {
                var end = Math.Min(rawFrames.Count, nextIndex + FramesPerChunk);
                for (; nextIndex < end; nextIndex++)
                {
                    var (pixels, delay) = rawFrames[nextIndex];
                    var wb = new WriteableBitmap(width, height);
                    using (var s = wb.PixelBuffer.AsStream())
                    {
                        s.Write(pixels, 0, Math.Min(pixels.Length, expectedBytes));
                    }
                    wb.Invalidate();
                    list.Add(new AnimatedImageFrame(wb, delay));
                }

                if (nextIndex >= rawFrames.Count)
                {
                    tcs.TrySetResult(list);
                }
                else if (!dispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, UploadChunk))
                {
                    tcs.TrySetResult(null);
                }
            }
            catch
            {
                tcs.TrySetResult(null);
            }
        }

        if (!dispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, UploadChunk))
        {
            tcs.TrySetResult(null);
        }
        return tcs.Task;
    }

    /// <summary>
    /// Loads a vector <c>.svg</c> image via WinUI 3 <see cref="SvgImageSource"/> off an in-memory
    /// buffer (matching macOS SVG preview support).
    /// </summary>
    public static async Task<SvgLoadResult> LoadSvgImageSourceAsync(
        string path,
        double targetWidthPx,
        double targetHeightPx,
        DispatcherQueue dispatcherQueue)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return new SvgLoadResult(null, 0);
        }

        byte[]? bytes;
        long fileSize = 0;
        try
        {
            var read = await Task.Run(() =>
            {
                if (!File.Exists(path))
                {
                    return ((byte[]?)null, 0L);
                }
                var info = new FileInfo(path);
                if (info.Length <= 0 || info.Length > MaxSvgBytes)
                {
                    return ((byte[]?)null, info.Length);
                }
                return ((byte[]?)File.ReadAllBytes(path), info.Length);
            }).ConfigureAwait(false);
            bytes = read.Item1;
            fileSize = read.Item2;
        }
        catch
        {
            return new SvgLoadResult(null, 0);
        }

        if (bytes is null || bytes.Length == 0)
        {
            return new SvgLoadResult(null, fileSize);
        }

        var headerLength = Math.Min(bytes.Length, 4096);
        var parsedDims = ImageCardDisplayHelper.ParseSvgDimensions(
            System.Text.Encoding.UTF8.GetString(bytes, 0, headerLength));

        var tcs = new TaskCompletionSource<SvgImageSource?>(TaskCreationOptions.RunContinuationsAsynchronously);
        if (!dispatcherQueue.TryEnqueue(async () =>
        {
            try
            {
                using var ms = new MemoryStream(bytes, writable: false);
                using var ras = ms.AsRandomAccessStream();
                var svg = new SvgImageSource
                {
                    RasterizePixelWidth = Math.Clamp(Math.Ceiling(targetWidthPx), 64.0, 1024.0),
                    RasterizePixelHeight = Math.Clamp(Math.Ceiling(targetHeightPx), 64.0, 1024.0),
                };
                var status = await svg.SetSourceAsync(ras);
                tcs.TrySetResult(status == SvgImageSourceLoadStatus.Success ? svg : null);
            }
            catch
            {
                tcs.TrySetResult(null);
            }
        }))
        {
            tcs.TrySetResult(null);
        }

        var source = await tcs.Task;
        return new SvgLoadResult(source, fileSize, parsedDims?.Width, parsedDims?.Height);
    }

    // MARK: - Rich Text Preview Cache (off-UI-thread HTML & RTF -> RichTextDocument)

    public static bool TryGetRichTextPreview(string cacheKey, out RichTextDocument? doc) =>
        RichTextPreviews.TryGet(cacheKey, out doc);

    public static Task<RichTextDocument?> LoadRichTextPreviewAsync(
        string cacheKey,
        string? html,
        string? rtf,
        CancellationToken cancellationToken = default)
    {
        if (cancellationToken.IsCancellationRequested)
        {
            return Task.FromResult<RichTextDocument?>(null);
        }
        if (RichTextPreviews.TryGet(cacheKey, out var cached))
        {
            return Task.FromResult(cached);
        }

        var epoch = Volatile.Read(ref _cacheEpoch);
        var inFlightKey = new EpochedKey<string>(cacheKey, epoch);
        var task = InFlightRichText.GetOrAdd(inFlightKey, _ => LoadRichTextInternalAsync(inFlightKey, html, rtf));
        return AwaitOrDefaultOnCancelAsync(task, cancellationToken);
    }

    private static async Task<RichTextDocument?> LoadRichTextInternalAsync(
        EpochedKey<string> inFlightKey,
        string? html,
        string? rtf)
    {
        var cacheKey = inFlightKey.Key;
        var epoch = inFlightKey.Epoch;
        try
        {
            var doc = await Task.Run(() =>
            {
                if (!string.IsNullOrWhiteSpace(html))
                {
                    return RichTextPreviewHelper.ParseHtmlPreview(html);
                }
                if (!string.IsNullOrWhiteSpace(rtf))
                {
                    return RichTextPreviewHelper.ParseRtfPreview(rtf);
                }
                return null;
            }).ConfigureAwait(false);

            if (Volatile.Read(ref _cacheEpoch) == epoch)
            {
                RichTextPreviews.Set(cacheKey, doc);
            }
            return doc;
        }
        catch
        {
            return null;
        }
        finally
        {
            InFlightRichText.TryRemove(inFlightKey, out _);
        }
    }

    // MARK: - Native Windows File / Folder Shell Icons (WinRT StorageItem + SHGetFileInfo fallback)

    public static Task<WriteableBitmap?> LoadFileIconAsync(
        string? path,
        uint requestedSizePx,
        DispatcherQueue dispatcherQueue,
        bool isDirectory = false,
        CancellationToken cancellationToken = default)
    {
        if (cancellationToken.IsCancellationRequested)
        {
            return Task.FromResult<WriteableBitmap?>(null);
        }
        var normalized = (path ?? string.Empty).Trim();
        var sizePx = Math.Clamp(requestedSizePx, 32u, 256u);
        var cacheKey = normalized.Length == 0
            ? (isDirectory ? "__generic_dir__" : "__generic_file__")
            : normalized.ToLowerInvariant();
        var key = new ShellIconKey(cacheKey, isDirectory, sizePx);

        if (ShellIcons.TryGet(key, out var cached))
        {
            return Task.FromResult(cached);
        }

        var epoch = Volatile.Read(ref _cacheEpoch);
        var inFlightKey = new EpochedKey<ShellIconKey>(key, epoch);
        var task = InFlightShellIcons.GetOrAdd(
            inFlightKey,
            _ => LoadFileIconInternalAsync(inFlightKey, normalized, isDirectory, sizePx, dispatcherQueue));
        return AwaitOrDefaultOnCancelAsync(task, cancellationToken);
    }

    private static async Task<WriteableBitmap?> LoadFileIconInternalAsync(
        EpochedKey<ShellIconKey> inFlightKey,
        string path,
        bool isDirectory,
        uint sizePx,
        DispatcherQueue dispatcherQueue)
    {
        var key = inFlightKey.Key;
        var epoch = inFlightKey.Epoch;
        var acquired = false;
        try
        {
            await DecodeConcurrency.WaitAsync().ConfigureAwait(false);
            acquired = true;

            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }

            var decoded = await Task.Run(() => DecodeShellFileIconBgraAsync(path, isDirectory, sizePx)).ConfigureAwait(false);
            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            if (decoded is null)
            {
                CacheShellIcon(key, null, 0);
                return null;
            }
            var (pixels, width, height) = decoded.Value;
            var bitmap = await CreateWriteableBitmapOnUiThreadAsync(dispatcherQueue, pixels, width, height)
                .ConfigureAwait(false);
            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            CacheShellIcon(key, bitmap, bitmap is null ? 0 : (long)width * height * 4L);
            return bitmap;
        }
        catch
        {
            if (Volatile.Read(ref _cacheEpoch) == epoch)
            {
                CacheShellIcon(key, null, 0);
            }
            return null;
        }
        finally
        {
            if (acquired)
            {
                DecodeConcurrency.Release();
            }
            InFlightShellIcons.TryRemove(inFlightKey, out _);
        }
    }

    private static void CacheShellIcon(ShellIconKey key, WriteableBitmap? bitmap, long byteCost)
    {
        ShellIcons.Set(key, bitmap, byteCost);
    }

    private static async Task<(byte[] Pixels, int Width, int Height)?> DecodeShellFileIconBgraAsync(
        string path,
        bool isDirectoryHint,
        uint sizePx)
    {
        var isDir = isDirectoryHint;
        if (!string.IsNullOrWhiteSpace(path))
        {
            try
            {
                if (Directory.Exists(path))
                {
                    isDir = true;
                    var folder = await StorageFolder.GetFolderFromPathAsync(path);
                    using var thumb = await folder.GetThumbnailAsync(
                        ThumbnailMode.SingleItem,
                        sizePx,
                        ThumbnailOptions.UseCurrentScale);
                    if (thumb is not null)
                    {
                        return await DecodeRandomAccessStreamToBgraAsync(thumb, (int)sizePx);
                    }
                }
                else if (File.Exists(path))
                {
                    var file = await StorageFile.GetFileFromPathAsync(path);
                    using var thumb = await file.GetThumbnailAsync(
                        ThumbnailMode.SingleItem,
                        sizePx,
                        ThumbnailOptions.UseCurrentScale);
                    if (thumb is not null)
                    {
                        return await DecodeRandomAccessStreamToBgraAsync(thumb, (int)sizePx);
                    }
                }
            }
            catch
            {
                // Fall through to extension-based SHGetFileInfo icon lookup.
            }
        }

        // Fallback: extension/directory Windows Shell icon via SHGetFileInfoW (works for non-existent/remote paths).
        return ExtractShellExtensionIconBgra(path, isDir);
    }

    // MARK: - Native Windows Video Thumbnail Cache (WinRT StorageFile ThumbnailMode.VideosView)

    public static bool TryGetVideoThumbnail(long cardId, string path, out DecodedBitmapEntry? entry) =>
        VideoThumbnails.TryGet(new CardPathKey(cardId, path), out entry);

    public static Task<DecodedBitmapEntry?> LoadVideoThumbnailAsync(
        long cardId,
        string path,
        uint requestedSizePx,
        DispatcherQueue dispatcherQueue,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(path) || cancellationToken.IsCancellationRequested)
        {
            return Task.FromResult<DecodedBitmapEntry?>(null);
        }
        var key = new CardPathKey(cardId, path);
        if (VideoThumbnails.TryGet(key, out var cached))
        {
            return Task.FromResult(cached);
        }
        var epoch = Volatile.Read(ref _cacheEpoch);
        var inFlightKey = new EpochedKey<CardPathKey>(key, epoch);
        var task = InFlightVideoThumbs.GetOrAdd(
            inFlightKey,
            _ => LoadVideoThumbnailInternalAsync(inFlightKey, Math.Clamp(requestedSizePx, 128u, 768u), dispatcherQueue));
        return AwaitOrDefaultOnCancelAsync(task, cancellationToken);
    }

    private static async Task<DecodedBitmapEntry?> LoadVideoThumbnailInternalAsync(
        EpochedKey<CardPathKey> inFlightKey,
        uint sizePx,
        DispatcherQueue dispatcherQueue)
    {
        var key = inFlightKey.Key;
        var epoch = inFlightKey.Epoch;
        var acquired = false;
        try
        {
            await DecodeConcurrency.WaitAsync().ConfigureAwait(false);
            acquired = true;

            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }

            var decoded = await Task.Run(() => DecodeVideoThumbnailBgraAsync(key.Path, sizePx)).ConfigureAwait(false);
            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            if (decoded is null)
            {
                CacheVideoThumb(key, null, 0);
                return null;
            }
            var (pixels, width, height) = decoded.Value;
            var bitmap = await CreateWriteableBitmapOnUiThreadAsync(dispatcherQueue, pixels, width, height)
                .ConfigureAwait(false);
            if (bitmap is null || Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            var entry = new DecodedBitmapEntry(bitmap, width, height);
            CacheVideoThumb(key, entry, (long)width * height * 4L);
            return entry;
        }
        catch
        {
            if (Volatile.Read(ref _cacheEpoch) == epoch)
            {
                CacheVideoThumb(key, null, 0);
            }
            return null;
        }
        finally
        {
            if (acquired)
            {
                DecodeConcurrency.Release();
            }
            InFlightVideoThumbs.TryRemove(inFlightKey, out _);
        }
    }

    private static void CacheVideoThumb(CardPathKey key, DecodedBitmapEntry? entry, long byteCost)
    {
        VideoThumbnails.Set(key, entry, byteCost);
    }

    private static async Task<(byte[] Pixels, int Width, int Height)?> DecodeVideoThumbnailBgraAsync(
        string path,
        uint sizePx)
    {
        if (!File.Exists(path))
        {
            return null;
        }
        var file = await StorageFile.GetFileFromPathAsync(path);
        using var thumb = await file.GetThumbnailAsync(
            ThumbnailMode.VideosView,
            sizePx,
            ThumbnailOptions.UseCurrentScale);
        // Only accept actual video frame thumbnails (never generic shell file icons).
        if (thumb is null || thumb.Type != ThumbnailType.Image)
        {
            return null;
        }
        return await DecodeRandomAccessStreamToBgraAsync(thumb, (int)sizePx);
    }

    // MARK: - 5 epx Transparent Checkerboard Bitmap (1:1 with Kotlin TransparentBackground.kt)

    public static WriteableBitmap GetOrCreateCheckerboard(double widthEpx, double heightEpx, double dpiScale)
    {
        var scale = dpiScale > 0 ? dpiScale : 1.0;
        var widthPx = Math.Clamp((int)Math.Ceiling(widthEpx * scale), 16, 1024);
        var heightPx = Math.Clamp((int)Math.Ceiling(heightEpx * scale), 16, 1024);
        var squarePx = Math.Max(2, (int)Math.Round(ImageCardDisplayHelper.TransparentCheckerSquareSize * scale));
        var key = new CheckerKey(widthPx, heightPx, squarePx);
        if (Checkerboards.TryGet(key, out var cached))
        {
            return cached;
        }

        var pixels = new byte[widthPx * heightPx * 4];
        const byte light = 0xFF;
        const byte gray = 0xE2;
        for (var y = 0; y < heightPx; y++)
        {
            var rowParity = (y / squarePx) & 1;
            var rowOffset = y * widthPx * 4;
            for (var x = 0; x < widthPx; x++)
            {
                // 1:1 with Kotlin TransparentBackground.kt & macOS TransparentBackgroundView:
                // (row + col) % 2 == 0 -> #E2E2E2 gray, otherwise #FFFFFF white.
                var c = (((x / squarePx) & 1) ^ rowParity) == 0 ? gray : light;
                var idx = rowOffset + x * 4;
                pixels[idx] = c;
                pixels[idx + 1] = c;
                pixels[idx + 2] = c;
                pixels[idx + 3] = 0xFF;
            }
        }

        var wb = new WriteableBitmap(widthPx, heightPx);
        using (var s = wb.PixelBuffer.AsStream())
        {
            s.Write(pixels, 0, pixels.Length);
        }
        wb.Invalidate();

        Checkerboards.Set(key, wb, (long)widthPx * heightPx * 4L);
        return wb;
    }

    // MARK: - Low-level Image & Shell Icon Decoders

    private static async Task<(byte[] Pixels, int Width, int Height, bool TopCropped)?> DecodeImageToBgraAsync(
        string path,
        int maxPixelSize,
        int topSliceTargetWidthPx = 0,
        int topSliceTargetHeightPx = 0)
    {
        if (!File.Exists(path))
        {
            return null;
        }
        await using var fileStream = new FileStream(
            path,
            FileMode.Open,
            FileAccess.Read,
            FileShare.ReadWrite | FileShare.Delete,
            bufferSize: 8192,
            useAsync: true);
        using var ras = fileStream.AsRandomAccessStream();
        return await DecodeRandomAccessStreamToBgraWithSliceAsync(
            ras,
            maxPixelSize,
            topSliceTargetWidthPx,
            topSliceTargetHeightPx);
    }

    private static async Task<(byte[] Pixels, int Width, int Height)?> DecodeRandomAccessStreamToBgraAsync(
        global::Windows.Storage.Streams.IRandomAccessStream ras,
        int maxPixelSize)
    {
        var decoded = await DecodeRandomAccessStreamToBgraWithSliceAsync(ras, maxPixelSize, 0, 0);
        return decoded is { } result ? (result.Pixels, result.Width, result.Height) : null;
    }

    private static async Task<(byte[] Pixels, int Width, int Height, bool TopCropped)?> DecodeRandomAccessStreamToBgraWithSliceAsync(
        global::Windows.Storage.Streams.IRandomAccessStream ras,
        int maxPixelSize,
        int topSliceTargetWidthPx,
        int topSliceTargetHeightPx)
    {
        var decoder = await BitmapDecoder.CreateAsync(ras);
        var rawWidth = (int)decoder.PixelWidth;
        var rawHeight = (int)decoder.PixelHeight;
        var orientedWidth = (int)decoder.OrientedPixelWidth;
        var orientedHeight = (int)decoder.OrientedPixelHeight;
        if (rawWidth <= 0 || rawHeight <= 0 || orientedWidth <= 0 || orientedHeight <= 0)
        {
            return null;
        }

        if (topSliceTargetWidthPx > 0
            && topSliceTargetHeightPx > 0
            && rawWidth == orientedWidth
            && rawHeight == orientedHeight
            && SmartImageDisplayStrategy.Default.IsLongScreenshot(orientedWidth, orientedHeight))
        {
            var isNormalOrientation = await IsNormalExifOrientationAsync(decoder);
            var slicePlan = ImageCardDisplayHelper.TryComputeLongScreenshotTopSlicePlan(
                rawWidth,
                rawHeight,
                orientedWidth,
                orientedHeight,
                isNormalOrientation,
                topSliceTargetWidthPx,
                topSliceTargetHeightPx,
                MaxStaticDecodeDimensionCapPx);
            if (slicePlan is { } slice)
            {
                var sliceTransform = new BitmapTransform
                {
                    Bounds = new BitmapBounds
                    {
                        X = slice.BoundsX,
                        Y = slice.BoundsY,
                        Width = slice.SliceWidth,
                        Height = slice.SliceHeight,
                    },
                };
                if (slice.NeedsScaling)
                {
                    sliceTransform.ScaledWidth = slice.ScaledWidth;
                    sliceTransform.ScaledHeight = slice.ScaledHeight;
                    sliceTransform.InterpolationMode = BitmapInterpolationMode.Fant;
                }

                var slicePixelData = await decoder.GetPixelDataAsync(
                    BitmapPixelFormat.Bgra8,
                    BitmapAlphaMode.Premultiplied,
                    sliceTransform,
                    ExifOrientationMode.RespectExifOrientation,
                    ColorManagementMode.DoNotColorManage);
                var sliceBytes = slicePixelData.DetachPixelData();
                var sliceW = (int)slice.SliceWidth;
                var sliceH = (int)slice.SliceHeight;
                if (sliceBytes.Length >= sliceW * sliceH * 4)
                {
                    return (sliceBytes, sliceW, sliceH, true);
                }
            }
        }

        var sizes = ImageCardDisplayHelper.ComputeExifTransformSizes(
            rawWidth,
            rawHeight,
            orientedWidth,
            orientedHeight,
            maxPixelSize);
        var transform = new BitmapTransform();
        if (sizes.NeedsScaling)
        {
            transform.ScaledWidth = sizes.TransformScaledWidth;
            transform.ScaledHeight = sizes.TransformScaledHeight;
            transform.InterpolationMode = BitmapInterpolationMode.Fant;
        }

        var pixelData = await decoder.GetPixelDataAsync(
            BitmapPixelFormat.Bgra8,
            BitmapAlphaMode.Premultiplied,
            transform,
            ExifOrientationMode.RespectExifOrientation,
            ColorManagementMode.DoNotColorManage);
        var bytes = pixelData.DetachPixelData();
        var targetWidth = sizes.OutputOrientedWidth;
        var targetHeight = sizes.OutputOrientedHeight;
        if (bytes.Length < targetWidth * targetHeight * 4)
        {
            return null;
        }
        return (bytes, targetWidth, targetHeight, false);
    }

    private static async Task<bool> IsNormalExifOrientationAsync(BitmapDecoder decoder)
    {
        const int WincodecErrPropertyNotSupported = unchecked((int)0x88982F41);
        const int WincodecErrUnsupportedOperation = unchecked((int)0x88982F81);
        try
        {
            var props = await decoder.BitmapProperties.GetPropertiesAsync(new[] { "System.Photo.Orientation" });
            if (!props.TryGetValue("System.Photo.Orientation", out var typed) || typed.Value is null)
            {
                return true;
            }
            return Convert.ToUInt16(typed.Value) == 1;
        }
        catch (COMException ex) when (ex.HResult is WincodecErrPropertyNotSupported or WincodecErrUnsupportedOperation)
        {
            // Codecs without EXIF property support (e.g., standard PNG/BMP/GIF screenshots)
            // always decode in normal top-left orientation.
            return true;
        }
        catch
        {
            return false;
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

    // Minimal Win32 SHGetFileInfo fallback for non-existent/remote file extensions and folders.
    private const uint ShgfiIcon = 0x0000_0100;
    private const uint ShgfiLargeIcon = 0x0000_0000;
    private const uint ShgfiUseFileAttributes = 0x0000_0010;
    private const uint FileAttributeDirectory = 0x0000_0010;
    private const uint FileAttributeNormal = 0x0000_0080;

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ShFileInfo
    {
        public nint hIcon;
        public int iIcon;
        public uint dwAttributes;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string szDisplayName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 80)]
        public string szTypeName;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct IconInfo
    {
        [MarshalAs(UnmanagedType.Bool)]
        public bool fIcon;
        public int xHotspot;
        public int yHotspot;
        public nint hbmMask;
        public nint hbmColor;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BitmapInfoHeader
    {
        public uint biSize;
        public int biWidth;
        public int biHeight;
        public ushort biPlanes;
        public ushort biBitCount;
        public uint biCompression;
        public uint biSizeImage;
        public int biXPelsPerMeter;
        public int biYPelsPerMeter;
        public uint biClrUsed;
        public uint biClrImportant;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct GdiBitmap
    {
        public int bmType;
        public int bmWidth;
        public int bmHeight;
        public int bmWidthBytes;
        public ushort bmPlanes;
        public ushort bmBitsPixel;
        public nint bmBits;
    }

    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    private static extern nint SHGetFileInfoW(
        string pszPath,
        uint dwFileAttributes,
        out ShFileInfo psfi,
        uint cbFileInfo,
        uint uFlags);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DestroyIcon(nint hIcon);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetIconInfo(nint hIcon, out IconInfo piconinfo);

    [DllImport("gdi32.dll")]
    private static extern int GetObjectW(nint hgdiobj, int cbBuffer, out GdiBitmap lpvObject);

    [DllImport("gdi32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DeleteObject(nint hObject);

    [DllImport("user32.dll")]
    private static extern nint GetDC(nint hWnd);

    [DllImport("user32.dll")]
    private static extern int ReleaseDC(nint hWnd, nint hDC);

    [DllImport("gdi32.dll")]
    private static extern int GetDIBits(
        nint hdc,
        nint hbm,
        uint start,
        uint cLines,
        byte[] lpvBits,
        ref BitmapInfoHeader lpbmi,
        uint usage);

    private static (byte[] Pixels, int Width, int Height)? ExtractShellExtensionIconBgra(string path, bool isDirectory)
    {
        var attrs = isDirectory ? FileAttributeDirectory : FileAttributeNormal;
        string query;
        if (isDirectory)
        {
            query = "folder";
        }
        else
        {
            var ext = string.IsNullOrWhiteSpace(path) ? ".bin" : Path.GetExtension(path);
            query = string.IsNullOrEmpty(ext) ? "file" : $"file{ext}";
        }
        if (SHGetFileInfoW(query, attrs, out var shfi, (uint)Marshal.SizeOf<ShFileInfo>(), ShgfiIcon | ShgfiLargeIcon | ShgfiUseFileAttributes) == 0
            || shfi.hIcon == 0)
        {
            return null;
        }

        try
        {
            if (!GetIconInfo(shfi.hIcon, out var iconInfo))
            {
                return null;
            }
            try
            {
                if (iconInfo.hbmColor == 0)
                {
                    return null;
                }
                if (GetObjectW(iconInfo.hbmColor, Marshal.SizeOf<GdiBitmap>(), out var bmp) == 0
                    || bmp.bmWidth <= 0 || bmp.bmHeight <= 0)
                {
                    return null;
                }
                var width = bmp.bmWidth;
                var height = bmp.bmHeight;
                var bmi = new BitmapInfoHeader
                {
                    biSize = (uint)Marshal.SizeOf<BitmapInfoHeader>(),
                    biWidth = width,
                    biHeight = -height, // top-down DIB
                    biPlanes = 1,
                    biBitCount = 32,
                    biCompression = 0, // BI_RGB
                };
                var pixels = new byte[width * height * 4];
                var hdc = GetDC(0);
                try
                {
                    if (GetDIBits(hdc, iconInfo.hbmColor, 0, (uint)height, pixels, ref bmi, 0) == 0)
                    {
                        return null;
                    }
                }
                finally
                {
                    if (hdc != 0)
                    {
                        _ = ReleaseDC(0, hdc);
                    }
                }

                // Premultiply RGB by alpha for WinUI WriteableBitmap BGRA8 premultiplied format.
                var hasNonZeroAlpha = false;
                for (var i = 3; i < pixels.Length; i += 4)
                {
                    if (pixels[i] != 0)
                    {
                        hasNonZeroAlpha = true;
                        break;
                    }
                }
                if (!hasNonZeroAlpha)
                {
                    for (var i = 3; i < pixels.Length; i += 4)
                    {
                        pixels[i] = 255;
                    }
                }
                else
                {
                    for (var i = 0; i < pixels.Length; i += 4)
                    {
                        var a = pixels[i + 3];
                        if (a < 255)
                        {
                            pixels[i] = (byte)((pixels[i] * a + 127) / 255);
                            pixels[i + 1] = (byte)((pixels[i + 1] * a + 127) / 255);
                            pixels[i + 2] = (byte)((pixels[i + 2] * a + 127) / 255);
                        }
                    }
                }

                return (pixels, width, height);
            }
            finally
            {
                if (iconInfo.hbmColor != 0)
                {
                    _ = DeleteObject(iconInfo.hbmColor);
                }
                if (iconInfo.hbmMask != 0)
                {
                    _ = DeleteObject(iconInfo.hbmMask);
                }
            }
        }
        finally
        {
            _ = DestroyIcon(shfi.hIcon);
        }
    }

    /// <summary>
    /// Loads a local image file into a <see cref="BitmapImage"/> via <see cref="FileStream"/> and
    /// <see cref="BitmapSource.SetSource"/> instead of <c>new BitmapImage(new Uri(path))</c>,
    /// avoiding WinRT URI failures on extended-length (<c>\\?\</c>) paths or filenames containing
    /// <c>#</c> or <c>%</c>. Must be called on the UI thread.
    /// </summary>
    public static BitmapImage LoadLocalBitmapImage(string path, int? decodePixelWidth = null)
    {
        const long maxLocalImageBytes = 16 * 1024 * 1024;
        using var fileStream = new FileStream(
            path,
            FileMode.Open,
            FileAccess.Read,
            FileShare.ReadWrite | FileShare.Delete);
        if (fileStream.Length <= 0 || fileStream.Length > maxLocalImageBytes)
        {
            throw new InvalidDataException($"Local image file size out of bounds: {fileStream.Length}");
        }

        using var ms = new MemoryStream((int)fileStream.Length);
        fileStream.CopyTo(ms);
        ms.Position = 0;
        using var ras = ms.AsRandomAccessStream();

        var bitmap = new BitmapImage
        {
            CreateOptions = BitmapCreateOptions.None,
        };
        if (decodePixelWidth is > 0)
        {
            bitmap.DecodePixelWidth = decodePixelWidth.Value;
        }
        bitmap.SetSource(ras);
        return bitmap;
    }
}
