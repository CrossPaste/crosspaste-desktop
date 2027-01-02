using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;

namespace CrossPaste.Windows;

internal static partial class CardMediaServices
{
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
}
