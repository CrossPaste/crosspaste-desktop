using System.Text;
using CrossPaste.FFI;

namespace CrossPaste.Core;

public enum MainWindowDropActionKind
{
    None,
    SelectImportArchive,
    RejectImportDrop,
    ConsumePaste,
}

public sealed record MainWindowDropAction(
    MainWindowDropActionKind Kind,
    string? ImportArchivePath = null,
    DroppedPastePayload? PastePayload = null);

/// <summary>
/// Pure helper for Main Window drag-and-drop content ingestion matching Kotlin
/// <c>DragTargetContentView.kt</c>, macOS <c>MainWindowDropExtractor</c>, and
/// Rust's Windows <c>CF_HTML</c> decoder.
/// </summary>
public static class MainWindowDropHelper
{
    private const string StartFragmentMarker = "<!--StartFragment-->";
    private const string EndFragmentMarker = "<!--EndFragment-->";

    /// <summary>
    /// Decides whether a dropped payload should populate the Import file picker (when on the
    /// Import route with a single regular <c>.data</c> file), be rejected with the single-archive
    /// import hint (when on the Import route with multiple files or non-<c>.data</c> content, so
    /// backup archives are never accidentally recorded and synced to paired devices), or be
    /// ingested into clipboard history and synced to paired devices.
    /// </summary>
    public static MainWindowDropAction DecideDropAction(
        DroppedPastePayload payload,
        bool onImportPage,
        Func<string, bool>? isRegularFile = null)
    {
        var hasNonFileContent = !string.IsNullOrEmpty(payload.Text)
            || !string.IsNullOrEmpty(payload.Html)
            || !string.IsNullOrEmpty(payload.Rtf)
            || !string.IsNullOrEmpty(payload.Url)
            || (payload.ImageBytes is { Length: > 0 });
        var singleFileIsRegular = onImportPage
            && ResolveSingleImportArchivePath(payload.FilePaths, isRegularFile) is not null;

        return CrosspasteFfiMethods.DecideMainWindowDrop(
            hasNonFileContent: hasNonFileContent,
            filePaths: payload.FilePaths,
            singleFileIsRegular: singleFileIsRegular,
            onImportPage: onImportPage,
            allowImportOutsideImportPage: false) switch
        {
            UiMainWindowDropDecision.SelectImportArchive selected => new MainWindowDropAction(
                MainWindowDropActionKind.SelectImportArchive,
                ImportArchivePath: selected.Path),
            UiMainWindowDropDecision.RejectImportDrop => new MainWindowDropAction(
                MainWindowDropActionKind.RejectImportDrop),
            UiMainWindowDropDecision.ConsumePaste => new MainWindowDropAction(
                MainWindowDropActionKind.ConsumePaste,
                PastePayload: payload),
            _ => new MainWindowDropAction(MainWindowDropActionKind.None),
        };
    }

    public static string? ResolveSingleImportArchivePath(
        IReadOnlyList<string> filePaths,
        Func<string, bool>? isRegularFile = null)
    {
        if (filePaths.Count != 1)
        {
            return null;
        }

        var path = filePaths[0];
        if (string.IsNullOrWhiteSpace(path) || !StorageStore.IsSupportedImportArchivePath(path))
        {
            return null;
        }

        var checkFile = isRegularFile ?? File.Exists;
        return checkFile(path) ? path : null;
    }

    public static bool HasAnyContent(DroppedPastePayload payload) =>
        payload.FilePaths.Length > 0
        || !string.IsNullOrEmpty(payload.Text)
        || !string.IsNullOrEmpty(payload.Html)
        || !string.IsNullOrEmpty(payload.Rtf)
        || !string.IsNullOrEmpty(payload.Url)
        || (payload.ImageBytes is { Length: > 0 });

    /// <summary>
    /// Returns a normalized non-file URL string from a dropped web link URI, filtering out
    /// <c>file://</c> URIs (which are handled via <c>StorageItems</c>).
    /// </summary>
    public static string? NormalizeDroppedUrl(Uri? uri)
    {
        if (uri is null || !uri.IsAbsoluteUri || uri.IsFile)
        {
            return null;
        }

        return uri.AbsoluteUri;
    }

    /// <summary>
    /// Unwraps a Windows <c>CF_HTML</c> payload (<c>Version:0.9...</c>) into clean HTML matching
    /// <c>crosspaste_platform::windows::cf_html::decode_cf_html</c>. Returns raw HTML unchanged
    /// when no <c>CF_HTML</c> header is present.
    /// </summary>
    public static string? UnwrapCfHtml(string? rawHtml)
    {
        if (string.IsNullOrEmpty(rawHtml))
        {
            return null;
        }

        var nulIdx = rawHtml.IndexOf('\0');
        var trimmed = nulIdx >= 0 ? rawHtml[..nulIdx] : rawHtml;
        if (trimmed.Length == 0)
        {
            return null;
        }

        if (!trimmed.StartsWith("Version:", StringComparison.OrdinalIgnoreCase))
        {
            return trimmed;
        }

        var bytes = Encoding.UTF8.GetBytes(trimmed);
        var startHtml = ParseHeaderOffset(trimmed, "StartHTML:");
        var endHtml = ParseHeaderOffset(trimmed, "EndHTML:");
        var startFragment = ParseHeaderOffset(trimmed, "StartFragment:");
        var endFragment = ParseHeaderOffset(trimmed, "EndFragment:");

        if (TryResolveRange(bytes.Length, startHtml, endHtml, out var sh, out var eh))
        {
            var htmlSlice = Encoding.UTF8.GetString(bytes, sh, eh - sh);
            if (htmlSlice.Length == 0)
            {
                return null;
            }

            if (TryResolveRange(bytes.Length, startFragment, endFragment, out var sf, out var ef)
                && sf >= sh
                && ef <= eh
                && !htmlSlice.Contains(StartFragmentMarker, StringComparison.Ordinal)
                && !htmlSlice.Contains(EndFragmentMarker, StringComparison.Ordinal))
            {
                var before = Encoding.UTF8.GetString(bytes, sh, sf - sh);
                var middle = Encoding.UTF8.GetString(bytes, sf, ef - sf);
                var after = Encoding.UTF8.GetString(bytes, ef, eh - ef);
                return string.Concat(before, StartFragmentMarker, middle, EndFragmentMarker, after);
            }

            return htmlSlice;
        }

        if (TryResolveRange(bytes.Length, startFragment, endFragment, out var fallbackStart, out var fallbackEnd))
        {
            var fragment = Encoding.UTF8.GetString(bytes, fallbackStart, fallbackEnd - fallbackStart);
            return fragment.Length > 0 ? fragment : null;
        }

        var firstTag = trimmed.IndexOf('<');
        if (firstTag >= 0)
        {
            var rest = trimmed[firstTag..];
            return rest.Length > 0 ? rest : null;
        }

        return trimmed;
    }

    private static int? ParseHeaderOffset(string text, string key)
    {
        var idx = text.IndexOf(key, StringComparison.OrdinalIgnoreCase);
        if (idx < 0)
        {
            return null;
        }

        var pos = idx + key.Length;
        while (pos < text.Length && (text[pos] == ' ' || text[pos] == '\t'))
        {
            pos++;
        }

        var end = pos;
        if (end < text.Length && text[end] == '-')
        {
            end++;
        }
        while (end < text.Length && char.IsAsciiDigit(text[end]))
        {
            end++;
        }

        if (end == pos)
        {
            return null;
        }

        return int.TryParse(
            text.AsSpan(pos, end - pos),
            System.Globalization.NumberStyles.AllowLeadingSign,
            System.Globalization.CultureInfo.InvariantCulture,
            out var parsed)
            ? parsed
            : null;
    }

    private static bool TryResolveRange(int byteLength, int? start, int? end, out int resolvedStart, out int resolvedEnd)
    {
        resolvedStart = 0;
        resolvedEnd = 0;
        if (!start.HasValue || !end.HasValue)
        {
            return false;
        }

        if (start.Value < 0 || end.Value <= start.Value || end.Value > byteLength)
        {
            return false;
        }

        resolvedStart = start.Value;
        resolvedEnd = end.Value;
        return true;
    }
}
