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
/// Resolves how the "Open" / "Edit" action behaves across clipboard card types, delegating URL
/// scheme/bare-domain validation and media/multi-file/non-regular policy decisions to
/// <c>crosspaste-ui-core</c> via <see cref="CrosspasteFfiMethods"/>:
/// - URLs only open for <c>http</c> / <c>https</c> / <c>mailto</c> / <c>ftp</c> schemes and
///   syntactically valid bare domains / IDN hosts (rejecting control characters and relative paths).
/// - Color cards open the native color picker editor when <c>ColorArgb</c> is present.
/// - RTF cards export to a managed temporary <c>.rtf</c> file and open in the default external app.
/// - Single regular raster image opens directly; multi-image, SVG, and reparse points reveal in Explorer.
/// - Single regular previewable raster image or video file opens directly; multi-file pastes,
///   reparse points, SVGs, executables/scripts, and folders are revealed in Explorer.
/// </summary>
public static class OpenTargetResolver
{
    public static bool IsPreviewableImageExtension(string path) =>
        !string.IsNullOrWhiteSpace(path) && CrosspasteFfiMethods.IsPreviewableImagePath(path);

    public static bool IsPreviewableMediaExtension(string path) =>
        !string.IsNullOrWhiteSpace(path) && CrosspasteFfiMethods.IsPreviewableMediaPath(path);

    public static bool IsReparsePoint(string path)
    {
        try
        {
            return (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;
        }
        catch
        {
            return false;
        }
    }

    public static ResolvedOpenTarget Resolve(
        PasteCardViewModel card,
        Func<string, bool>? fileExists = null,
        Func<string, bool>? directoryExists = null,
        Func<string, bool>? isReparsePoint = null)
    {
        if (card.Kind == PasteKind.Color && !card.ColorArgb.HasValue)
        {
            return new ResolvedOpenTarget(OpenTargetKind.None, string.Empty);
        }

        string? primaryPath = card.Kind switch
        {
            PasteKind.Image => card.PrimaryFilePath ?? card.ThumbnailPath,
            PasteKind.File => card.PrimaryFilePath,
            _ => card.PrimaryFilePath,
        };

        var localProbe = UiLocalFileProbe.Missing;
        if ((card.Kind == PasteKind.Image || card.Kind == PasteKind.File)
            && !string.IsNullOrWhiteSpace(primaryPath))
        {
            var checkFile = fileExists ?? File.Exists;
            var checkDir = directoryExists ?? Directory.Exists;
            var checkReparse = isReparsePoint ?? IsReparsePoint;

            if (checkDir(primaryPath))
            {
                localProbe = UiLocalFileProbe.NonRegularOrDirectory;
            }
            else if (!checkFile(primaryPath))
            {
                localProbe = UiLocalFileProbe.Missing;
            }
            else if (checkReparse(primaryPath))
            {
                localProbe = UiLocalFileProbe.NonRegularOrDirectory;
            }
            else
            {
                localProbe = UiLocalFileProbe.RegularFile;
            }
        }

        var fileCount = (uint)Math.Max(1, card.FileCount ?? 1);
        return CrosspasteFfiMethods.ResolveCardOpenDecision(
            pasteId: card.Id,
            kind: card.Kind,
            colorArgb: card.ColorArgb,
            urlRaw: card.UrlRaw,
            urlPreview: card.Preview ?? string.Empty,
            primaryFilePath: primaryPath,
            fileCount: fileCount,
            localProbe: localProbe) switch
        {
            UiCardOpenDecision.OpenColorPicker color => new ResolvedOpenTarget(
                OpenTargetKind.OpenColorPicker,
                ColorFormatting.ToKotlinRgbaHexString(color.InitialArgb)),
            UiCardOpenDecision.OpenRtfExternal => new ResolvedOpenTarget(
                OpenTargetKind.OpenRtfExternal,
                string.Empty),
            UiCardOpenDecision.OpenUrl openUrl => new ResolvedOpenTarget(
                OpenTargetKind.OpenUrl,
                openUrl.Url),
            UiCardOpenDecision.OpenFileDirect direct => new ResolvedOpenTarget(
                OpenTargetKind.OpenFileDirect,
                direct.Path),
            UiCardOpenDecision.RevealFile reveal => new ResolvedOpenTarget(
                OpenTargetKind.RevealFileInExplorer,
                reveal.Path),
            UiCardOpenDecision.FileNotFound => new ResolvedOpenTarget(
                OpenTargetKind.FileNotFound,
                string.IsNullOrWhiteSpace(primaryPath) ? string.Empty : primaryPath),
            _ => new ResolvedOpenTarget(OpenTargetKind.None, string.Empty),
        };
    }
}
