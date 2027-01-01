using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Storage;
using Windows.Storage.FileProperties;

namespace CrossPaste.Windows;

internal static partial class CardMediaServices
{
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

    // MARK: - Win32 SHGetFileInfo Fallback (non-existent/remote file extensions and folders)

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
}
