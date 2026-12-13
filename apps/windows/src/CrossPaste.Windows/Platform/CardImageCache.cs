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
    private const int MaxIconEntries = 256;
    private const int MaxThumbnailEntries = 256;

    private readonly record struct SideIconKey(string Path, int RequestSizePx);
    private readonly record struct ThumbnailKey(string Path, int DecodePixelWidth, long LastWriteUtcTicks);

    private static readonly ConcurrentDictionary<SideIconKey, SideSourceIconEntry?> SideIcons = new();
    private static readonly ConcurrentDictionary<string, uint?> HeaderColors = new(StringComparer.OrdinalIgnoreCase);
    private static readonly ConcurrentDictionary<ThumbnailKey, BitmapImage> Thumbnails = new();
    private static readonly ConcurrentDictionary<SideIconKey, Task<SideSourceIconEntry?>> InFlightSideIcons = new();

    public static bool TryGetSideSourceIcon(string path, int requestSizePx, out SideSourceIconEntry? entry) =>
        SideIcons.TryGetValue(new SideIconKey(path, requestSizePx), out entry);

    public static bool TryGetExtractedHeaderColor(string path, out uint? argb) =>
        HeaderColors.TryGetValue(path, out argb);

    public static BitmapImage? GetOrCreateThumbnail(string path, int decodePixelWidth)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return null;
        }

        long writeTicks;
        try
        {
            if (!File.Exists(path))
            {
                return null;
            }
            writeTicks = File.GetLastWriteTimeUtc(path).Ticks;
        }
        catch
        {
            return null;
        }

        var key = new ThumbnailKey(path, decodePixelWidth, writeTicks);
        if (Thumbnails.TryGetValue(key, out var cached))
        {
            return cached;
        }

        if (Thumbnails.Count >= MaxThumbnailEntries)
        {
            Thumbnails.Clear();
        }

        try
        {
            var bitmap = new BitmapImage(new Uri(path))
            {
                DecodePixelWidth = decodePixelWidth,
            };
            Thumbnails[key] = bitmap;
            return bitmap;
        }
        catch
        {
            return null;
        }
    }

    public static Task<SideSourceIconEntry?> LoadSideSourceIconAsync(
        string path,
        int requestSizePx,
        DispatcherQueue dispatcherQueue)
    {
        var key = new SideIconKey(path, requestSizePx);
        if (SideIcons.TryGetValue(key, out var cached))
        {
            return Task.FromResult(cached);
        }

        return InFlightSideIcons.GetOrAdd(key, _ => DecodeAndCacheSideIconAsync(key, dispatcherQueue));
    }

    private static async Task<SideSourceIconEntry?> DecodeAndCacheSideIconAsync(
        SideIconKey key,
        DispatcherQueue dispatcherQueue)
    {
        try
        {
            var decoded = await Task.Run(() => DecodeCropAndExtractAsync(key.Path, key.RequestSizePx));
            if (decoded is null)
            {
                CacheSideIcon(key, null);
                return null;
            }

            var (croppedBytes, cropWidth, cropHeight, headerArgb) = decoded.Value;
            HeaderColors[key.Path] = headerArgb;

            var bitmap = await CreateWriteableBitmapOnUiThreadAsync(
                dispatcherQueue,
                croppedBytes,
                cropWidth,
                cropHeight);
            if (bitmap is null)
            {
                return null;
            }

            var entry = new SideSourceIconEntry(bitmap, cropWidth, cropHeight, headerArgb);
            CacheSideIcon(key, entry);
            return entry;
        }
        catch
        {
            CacheSideIcon(key, null);
            return null;
        }
        finally
        {
            InFlightSideIcons.TryRemove(key, out _);
        }
    }

    private static void CacheSideIcon(SideIconKey key, SideSourceIconEntry? entry)
    {
        if (SideIcons.Count >= MaxIconEntries)
        {
            SideIcons.Clear();
        }
        SideIcons[key] = entry;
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
