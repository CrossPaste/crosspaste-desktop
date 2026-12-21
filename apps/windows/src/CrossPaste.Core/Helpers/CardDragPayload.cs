using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct CardDragStorageEntry(string Path, bool IsDirectory);

/// <summary>
/// Platform-neutral payload produced when dragging a clipboard card from the Search Window to
/// external applications (matching Kotlin <c>SidePasteItemView</c> + macOS <c>CardDragProvider</c>).
/// </summary>
public sealed record CardDragPayload(
    string? Text,
    string? Html,
    string? Rtf,
    Uri? WebUri,
    string? BitmapFilePath,
    IReadOnlyList<CardDragStorageEntry> StorageEntries)
{
    public static CardDragPayload Empty { get; } = new(
        Text: null,
        Html: null,
        Rtf: null,
        WebUri: null,
        BitmapFilePath: null,
        StorageEntries: Array.Empty<CardDragStorageEntry>());

    public bool HasPayload =>
        !string.IsNullOrEmpty(Text)
        || !string.IsNullOrEmpty(Html)
        || !string.IsNullOrEmpty(Rtf)
        || WebUri is not null
        || !string.IsNullOrEmpty(BitmapFilePath)
        || StorageEntries.Count > 0;
}

/// <summary>
/// Builds a <see cref="CardDragPayload"/> for any of the 7 clipboard card types without ever
/// silently exporting a truncated preview string when full detail loading is required.
/// </summary>
public static class CardDragPayloadBuilder
{
    /// <summary>
    /// Returns <c>true</c> when the card requires an off-UI-thread <c>GetPasteDetail</c> fetch
    /// before building the drag payload.
    /// </summary>
    public static bool RequiresDetailFetch(PasteCardViewModel card) =>
        !card.IsLoading && card.Kind != PasteKind.Color;

    public static CardDragPayload Build(
        PasteCardViewModel card,
        PasteDetailViewModel? detail,
        Func<string, bool>? fileExists = null,
        Func<string, bool>? directoryExists = null)
    {
        if (card.IsLoading)
        {
            return CardDragPayload.Empty;
        }

        var checkFile = fileExists ?? File.Exists;
        var checkDir = directoryExists ?? Directory.Exists;

        switch (card.Kind)
        {
            case PasteKind.Color:
            {
                var hex = card.ColorArgb is int argb
                    ? ColorFormatting.ToKotlinRgbaHexString(argb)
                    : card.Preview;
                return string.IsNullOrEmpty(hex)
                    ? CardDragPayload.Empty
                    : CardDragPayload.Empty with { Text = hex };
            }

            case PasteKind.Text:
            case PasteKind.Unknown:
            {
                var fullText = detail?.FullText;
                return string.IsNullOrEmpty(fullText)
                    ? CardDragPayload.Empty
                    : CardDragPayload.Empty with { Text = fullText };
            }

            case PasteKind.Html:
            {
                var html = !string.IsNullOrEmpty(detail?.Html) ? detail.Html : detail?.FullText;
                var plain = detail?.FullText;
                if (string.IsNullOrEmpty(html) && string.IsNullOrEmpty(plain))
                {
                    return CardDragPayload.Empty;
                }
                return CardDragPayload.Empty with
                {
                    Html = html,
                    Text = string.IsNullOrEmpty(plain) ? null : plain,
                };
            }

            case PasteKind.Rtf:
            {
                var rtf = !string.IsNullOrEmpty(detail?.Rtf) ? detail.Rtf : null;
                var plain = detail?.FullText;
                if (string.IsNullOrEmpty(rtf) && string.IsNullOrEmpty(plain))
                {
                    return CardDragPayload.Empty;
                }
                return CardDragPayload.Empty with
                {
                    Rtf = rtf,
                    Text = string.IsNullOrEmpty(plain) ? null : plain,
                };
            }

            case PasteKind.Url:
            {
                var raw = (detail?.Url ?? card.UrlRaw ?? string.Empty).Trim();
                if (string.IsNullOrEmpty(raw))
                {
                    return CardDragPayload.Empty;
                }
                Uri? webUri = null;
                if (Uri.TryCreate(raw, UriKind.Absolute, out var parsed)
                    && (string.Equals(parsed.Scheme, Uri.UriSchemeHttp, StringComparison.OrdinalIgnoreCase)
                        || string.Equals(parsed.Scheme, Uri.UriSchemeHttps, StringComparison.OrdinalIgnoreCase)))
                {
                    webUri = parsed;
                }
                return CardDragPayload.Empty with
                {
                    Text = raw,
                    WebUri = webUri,
                };
            }

            case PasteKind.Image:
            {
                var entries = CollectExistingEntries(
                    detail?.FilePaths,
                    fallbackPaths: [card.PrimaryFilePath, card.ThumbnailPath],
                    checkFile,
                    checkDir);
                if (entries.Count == 0)
                {
                    return CardDragPayload.Empty;
                }
                var bitmapPath = entries.Count == 1 && !entries[0].IsDirectory
                    ? entries[0].Path
                    : null;
                return CardDragPayload.Empty with
                {
                    BitmapFilePath = bitmapPath,
                    StorageEntries = entries,
                };
            }

            case PasteKind.File:
            {
                var entries = CollectExistingEntries(
                    detail?.FilePaths,
                    fallbackPaths: [card.PrimaryFilePath],
                    checkFile,
                    checkDir);
                if (entries.Count == 0)
                {
                    return CardDragPayload.Empty;
                }
                return CardDragPayload.Empty with
                {
                    StorageEntries = entries,
                };
            }

            default:
                return CardDragPayload.Empty;
        }
    }

    private static List<CardDragStorageEntry> CollectExistingEntries(
        string[]? detailPaths,
        string?[] fallbackPaths,
        Func<string, bool> checkFile,
        Func<string, bool> checkDir)
    {
        var candidates = detailPaths is { Length: > 0 }
            ? detailPaths
            : fallbackPaths;

        var entries = new List<CardDragStorageEntry>();
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        foreach (var raw in candidates)
        {
            if (string.IsNullOrWhiteSpace(raw))
            {
                continue;
            }
            var trimmed = raw.Trim();
            if (!seen.Add(trimmed))
            {
                continue;
            }
            if (checkDir(trimmed))
            {
                entries.Add(new CardDragStorageEntry(trimmed, IsDirectory: true));
            }
            else if (checkFile(trimmed))
            {
                entries.Add(new CardDragStorageEntry(trimmed, IsDirectory: false));
            }
        }

        return entries;
    }
}

public readonly record struct CardDragPreviewSize(
    int Width,
    int Height);

public readonly record struct CardDragAnchorPoint(double X, double Y);

/// <summary>
/// Drag preview geometry and premultiplied BGRA8 alpha scaling for Windows card drag-and-drop so
/// clipboard cards shrink slightly into a translucent ghost that keeps external drop targets
/// clearly visible beneath the pointer.
/// </summary>
public static class CardDragVisualHelper
{
    /// <summary>Linear scale applied to the dragged card snapshot (15% smaller).</summary>
    public const double PreviewScale = 0.85;

    /// <summary>Translucency applied to the dragged ghost bitmap so drop targets remain visible.</summary>
    public const double PreviewOpacity = 0.70;

    /// <summary>Opacity applied to the source card in the strip while dragging is active.</summary>
    public const double SourceDimOpacity = 0.45;

    /// <summary>Subtle scale applied to the source card in the strip while dragging is active.</summary>
    public const double SourceDragScale = 0.96;

    /// <summary>
    /// Computes the target dimensions passed to <c>RenderTargetBitmap.RenderAsync</c> for
    /// <c>DragUI.SetContentFromSoftwareBitmap</c>. WinUI 3 applies display DPI scaling to the
    /// supplied <c>SoftwareBitmap</c> automatically (ignoring <c>DpiX</c>/<c>DpiY</c>), so the
    /// rendered bitmap dimensions stay in logical DIPs rather than being pre-multiplied by
    /// <c>RasterizationScale</c>.
    /// </summary>
    public static CardDragPreviewSize ComputePreviewSize(
        double cardWidthDip,
        double cardHeightDip) =>
        CrosspasteFfiMethods.ComputeCardDragPreviewSize(cardWidthDip, cardHeightDip) is { } size
            ? new CardDragPreviewSize(size.Width, size.Height)
            : new CardDragPreviewSize(0, 0);

    /// <summary>
    /// Maps the pointer grab position inside the source card (DIPs) proportionally into the
    /// rendered drag bitmap's pixel coordinate space so the card shrinks smoothly around the cursor.
    /// </summary>
    public static CardDragAnchorPoint ComputeAnchorPoint(
        double grabXDip,
        double grabYDip,
        double cardWidthDip,
        double cardHeightDip,
        int bitmapPixelWidth,
        int bitmapPixelHeight)
    {
        var anchor = CrosspasteFfiMethods.ComputeCardDragAnchorPoint(
            grabXDip,
            grabYDip,
            cardWidthDip,
            cardHeightDip,
            bitmapPixelWidth,
            bitmapPixelHeight);
        return new CardDragAnchorPoint(anchor.X, anchor.Y);
    }

    /// <summary>
    /// Scales a premultiplied BGRA8 pixel buffer's opacity in-place while preserving the
    /// premultiplied-alpha invariant (<c>B, G, R &lt;= A</c>) and keeping transparent pixels zero.
    /// </summary>
    public static void ApplyPremultipliedOpacity(Span<byte> bgraPixels, double opacity)
    {
        var clamped = double.IsFinite(opacity) ? Math.Clamp(opacity, 0.0, 1.0) : 1.0;
        var scale255 = (int)Math.Round(clamped * 255.0, MidpointRounding.AwayFromZero);
        if (scale255 >= 255)
        {
            return;
        }

        var length = bgraPixels.Length - (bgraPixels.Length % 4);
        if (scale255 <= 0)
        {
            bgraPixels[..length].Clear();
            return;
        }

        for (var i = 0; i < length; i += 4)
        {
            var a = bgraPixels[i + 3];
            if (a == 0)
            {
                bgraPixels[i] = 0;
                bgraPixels[i + 1] = 0;
                bgraPixels[i + 2] = 0;
                continue;
            }

            var newA = (a * scale255 + 127) / 255;
            var newB = (bgraPixels[i] * scale255 + 127) / 255;
            var newG = (bgraPixels[i + 1] * scale255 + 127) / 255;
            var newR = (bgraPixels[i + 2] * scale255 + 127) / 255;

            bgraPixels[i] = (byte)Math.Min(newB, newA);
            bgraPixels[i + 1] = (byte)Math.Min(newG, newA);
            bgraPixels[i + 2] = (byte)Math.Min(newR, newA);
            bgraPixels[i + 3] = (byte)newA;
        }
    }
}
