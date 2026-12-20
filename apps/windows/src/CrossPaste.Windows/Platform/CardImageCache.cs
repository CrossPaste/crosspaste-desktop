using System.Collections.Concurrent;
using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics.Imaging;

namespace CrossPaste.Windows;

internal sealed record SideSourceIconEntry(
    WriteableBitmap Bitmap,
    int Width,
    int Height,
    uint? ExtractedHeaderArgb);

/// <summary>
/// In-memory decoded image and color cache for clipboard cards so selection changes and repaints
/// never trigger redundant disk decodes or blank-frame image reloads.
/// </summary>
internal static class CardImageCache
{
    private const int MaxIconEntries = 128;
    private const long MaxIconBytes = 8L * 1024 * 1024;
    private const int MaxHeaderColorEntries = 512;

    private readonly record struct SideIconKey(string Path, int RequestSizePx);
    private readonly record struct EpochedSideIconKey(SideIconKey Key, long Epoch);

    private static readonly BoundedByteLruCache<SideIconKey, SideSourceIconEntry?> SideIcons =
        new(MaxIconEntries, MaxIconBytes);
    private static readonly BoundedByteLruCache<string, uint?> HeaderColors =
        new(MaxHeaderColorEntries, comparer: StringComparer.OrdinalIgnoreCase);
    private static readonly ConcurrentDictionary<EpochedSideIconKey, Task<SideSourceIconEntry?>> InFlightSideIcons = new();
    private static readonly SemaphoreSlim DecodeConcurrency = new(3, 3);
    private static long _cacheEpoch;

    public static bool TryGetSideSourceIcon(string path, int requestSizePx, out SideSourceIconEntry? entry) =>
        SideIcons.TryGet(new SideIconKey(path, requestSizePx), out entry);

    public static bool TryGetExtractedHeaderColor(string path, out uint? argb) =>
        HeaderColors.TryGet(path, out argb);

    /// <summary>
    /// Clears cached source-icon bitmaps and extracted colors when the Search Window hides so
    /// GPU/RAM surfaces are released immediately and stale in-flight decodes cannot repopulate them.
    /// </summary>
    public static void ClearTransientCaches()
    {
        Interlocked.Increment(ref _cacheEpoch);
        SideIcons.Clear();
        HeaderColors.Clear();
    }

    public static Task<SideSourceIconEntry?> LoadSideSourceIconAsync(
        string path,
        int requestSizePx,
        DispatcherQueue dispatcherQueue,
        CancellationToken cancellationToken = default)
    {
        if (cancellationToken.IsCancellationRequested)
        {
            return Task.FromResult<SideSourceIconEntry?>(null);
        }

        var key = new SideIconKey(path, requestSizePx);
        if (SideIcons.TryGet(key, out var cached))
        {
            return Task.FromResult(cached);
        }

        var epoch = Volatile.Read(ref _cacheEpoch);
        var inFlightKey = new EpochedSideIconKey(key, epoch);
        var task = InFlightSideIcons.GetOrAdd(inFlightKey, _ => DecodeAndCacheSideIconAsync(inFlightKey, dispatcherQueue));
        return AwaitOrDefaultOnCancelAsync(task, cancellationToken);
    }

    private static async Task<SideSourceIconEntry?> AwaitOrDefaultOnCancelAsync(
        Task<SideSourceIconEntry?> task,
        CancellationToken cancellationToken)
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

    private static async Task<SideSourceIconEntry?> DecodeAndCacheSideIconAsync(
        EpochedSideIconKey inFlightKey,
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

            var decoded = await Task.Run(() => DecodeCropAndExtractAsync(key.Path, key.RequestSizePx))
                .ConfigureAwait(false);
            if (Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }
            if (decoded is null)
            {
                CacheSideIcon(key, null, 0);
                return null;
            }

            var (croppedBytes, cropWidth, cropHeight, headerArgb) = decoded.Value;
            HeaderColors.Set(key.Path, headerArgb);

            var bitmap = await CreateWriteableBitmapOnUiThreadAsync(
                dispatcherQueue,
                croppedBytes,
                cropWidth,
                cropHeight).ConfigureAwait(false);
            if (bitmap is null || Volatile.Read(ref _cacheEpoch) != epoch)
            {
                return null;
            }

            var entry = new SideSourceIconEntry(bitmap, cropWidth, cropHeight, headerArgb);
            CacheSideIcon(key, entry, (long)cropWidth * cropHeight * 4L);
            return entry;
        }
        catch
        {
            if (Volatile.Read(ref _cacheEpoch) == epoch)
            {
                CacheSideIcon(key, null, 0);
            }
            return null;
        }
        finally
        {
            if (acquired)
            {
                DecodeConcurrency.Release();
            }
            InFlightSideIcons.TryRemove(inFlightKey, out _);
        }
    }

    private static void CacheSideIcon(SideIconKey key, SideSourceIconEntry? entry, long byteCost)
    {
        SideIcons.Set(key, entry, byteCost);
    }

    private static async Task<(byte[] Pixels, int Width, int Height, uint? HeaderArgb)?> DecodeCropAndExtractAsync(
        string path,
        int requestSizePx)
    {
        if (string.IsNullOrWhiteSpace(path) || !File.Exists(path))
        {
            return null;
        }

        await using var fileStream = new FileStream(
            path,
            FileMode.Open,
            FileAccess.Read,
            FileShare.ReadWrite | FileShare.Delete,
            bufferSize: 4096,
            useAsync: true);
        using var ras = fileStream.AsRandomAccessStream();
        var decoder = await BitmapDecoder.CreateAsync(ras);

        var rawWidth = (int)decoder.PixelWidth;
        var rawHeight = (int)decoder.PixelHeight;
        var orientedWidth = (int)decoder.OrientedPixelWidth;
        var orientedHeight = (int)decoder.OrientedPixelHeight;
        if (rawWidth <= 0 || rawHeight <= 0 || orientedWidth <= 0 || orientedHeight <= 0)
        {
            return null;
        }

        var maxDecodeDim = Math.Max(requestSizePx * 2, 160);
        var sizes = ImageCardDisplayHelper.ComputeExifTransformSizes(
            rawWidth,
            rawHeight,
            orientedWidth,
            orientedHeight,
            maxDecodeDim);
        var transform = new BitmapTransform();
        if (sizes.NeedsScaling)
        {
            transform.ScaledWidth = sizes.TransformScaledWidth;
            transform.ScaledHeight = sizes.TransformScaledHeight;
            transform.InterpolationMode = BitmapInterpolationMode.Fant;
        }
        var targetWidth = sizes.OutputOrientedWidth;
        var targetHeight = sizes.OutputOrientedHeight;

        var pixelData = await decoder.GetPixelDataAsync(
            BitmapPixelFormat.Bgra8,
            BitmapAlphaMode.Premultiplied,
            transform,
            ExifOrientationMode.RespectExifOrientation,
            ColorManagementMode.DoNotColorManage);

        var rawPixels = pixelData.DetachPixelData();
        if (rawPixels.Length < targetWidth * targetHeight * 4)
        {
            return null;
        }

        var headerArgb = IconColorExtractor.ExtractDominantColorArgb(
            rawPixels,
            targetWidth,
            targetHeight,
            isBgra: true,
            isPremultiplied: true);

        var trim = SourceIconCropper.DetectSymmetricTrim(rawPixels, targetWidth, targetHeight);
        var cropRect = SourceIconCropper.SideCardCropRect(targetWidth, targetHeight, trim);
        if (cropRect is PixelRect rect)
        {
            var cropped = SourceIconCropper.CropPixels(rawPixels, targetWidth, targetHeight, rect);
            return (cropped, rect.Width, rect.Height, headerArgb);
        }

        return (rawPixels, targetWidth, targetHeight, headerArgb);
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
