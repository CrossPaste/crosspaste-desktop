using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Graphics.Imaging;

namespace CrossPaste.Windows;

internal static partial class CardMediaServices
{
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
}
