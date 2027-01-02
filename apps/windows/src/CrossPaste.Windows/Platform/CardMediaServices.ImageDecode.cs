using System.Runtime.InteropServices;
using CrossPaste.Core;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics.Imaging;

namespace CrossPaste.Windows;

internal static partial class CardMediaServices
{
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

    // MARK: - Low-level Image Decoders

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
