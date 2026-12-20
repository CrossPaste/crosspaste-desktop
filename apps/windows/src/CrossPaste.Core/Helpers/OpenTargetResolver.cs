using CrossPaste.FFI;

namespace CrossPaste.Core;

public enum OpenTargetKind
{
    None,
    OpenUrl,
    OpenFileDirect,
    RevealFileInExplorer,
    OpenColorPicker,
    OpenRtfExternal,
    FileNotFound,
}

public readonly record struct ResolvedOpenTarget(OpenTargetKind Kind, string Target);

/// <summary>
/// Resolves how the "Open" / "Edit" action behaves across clipboard card types, matching Kotlin
/// <c>DesktopUISupport.openPasteData</c>:
/// - URLs only open for <c>http</c> / <c>https</c> / <c>mailto</c> / <c>ftp</c> schemes.
/// - Color cards open the native color picker editor.
/// - RTF cards export to a managed temporary <c>.rtf</c> file and open in the default external app.
/// - Single image opens directly; multi-image reveals the primary image in Explorer.
/// - Previewable image and video files open directly; all other files (including executables and scripts)
///   and folders are revealed in Explorer instead of executed.
/// </summary>
public static class OpenTargetResolver
{
    private static readonly HashSet<string> AllowedUrlSchemes = new(StringComparer.OrdinalIgnoreCase)
    {
        Uri.UriSchemeHttp,
        Uri.UriSchemeHttps,
        Uri.UriSchemeMailto,
        Uri.UriSchemeFtp,
    };

    private static readonly HashSet<string> PreviewableImageExtensions = new(StringComparer.OrdinalIgnoreCase)
    {
        ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".ico", ".tif", ".tiff", ".heic", ".heif", ".avif",
    };

    public static bool IsPreviewableImageExtension(string path)
    {
        var ext = Path.GetExtension(path);
        return !string.IsNullOrEmpty(ext) && PreviewableImageExtensions.Contains(ext);
    }

    public static bool IsPreviewableMediaExtension(string path) =>
        IsPreviewableImageExtension(path) || ImageCardDisplayHelper.IsVideoFile(path);

    public static ResolvedOpenTarget Resolve(
        PasteCardViewModel card,
        Func<string, bool>? fileExists = null,
        Func<string, bool>? directoryExists = null)
    {
        if (card.Kind == PasteKind.Color)
        {
            return card.ColorArgb.HasValue
                ? new ResolvedOpenTarget(OpenTargetKind.OpenColorPicker, ColorFormatting.ToKotlinRgbaHexString(card.ColorArgb.Value))
                : new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
        }

        if (card.Kind == PasteKind.Rtf)
        {
            return new ResolvedOpenTarget(OpenTargetKind.OpenRtfExternal, string.Empty);
        }

        if (card.Kind == PasteKind.Url)
        {
            var raw = (card.UrlRaw ?? card.Preview ?? string.Empty).Trim();
            if (Uri.TryCreate(raw, UriKind.Absolute, out var uri)
                && AllowedUrlSchemes.Contains(uri.Scheme))
            {
                return new ResolvedOpenTarget(OpenTargetKind.OpenUrl, uri.AbsoluteUri);
            }
            return new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
        }

        if (card.Kind == PasteKind.Image)
        {
            var path = (card.PrimaryFilePath ?? card.ThumbnailPath ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.FileNotFound, string.Empty);
            }

            var checkFile = fileExists ?? File.Exists;
            var checkDir = directoryExists ?? Directory.Exists;

            if (checkDir(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.RevealFileInExplorer, path);
            }

            if (!checkFile(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.FileNotFound, path);
            }

            if ((card.FileCount ?? 1) > 1)
            {
                return new ResolvedOpenTarget(OpenTargetKind.RevealFileInExplorer, path);
            }

            if (IsPreviewableImageExtension(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.OpenFileDirect, path);
            }

            return new ResolvedOpenTarget(OpenTargetKind.RevealFileInExplorer, path);
        }

        if (card.Kind == PasteKind.File)
        {
            var path = (card.PrimaryFilePath ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.FileNotFound, string.Empty);
            }

            var checkFile = fileExists ?? File.Exists;
            var checkDir = directoryExists ?? Directory.Exists;

            if (checkDir(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.RevealFileInExplorer, path);
            }

            if (!checkFile(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.FileNotFound, path);
            }

            if (IsPreviewableMediaExtension(path))
            {
                return new ResolvedOpenTarget(OpenTargetKind.OpenFileDirect, path);
            }

            return new ResolvedOpenTarget(OpenTargetKind.RevealFileInExplorer, path);
        }

        return new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
    }
}
