using System.Text;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Active inline formatting flags at the current selection or caret inside the HTML rich-text editor.
/// </summary>
public readonly record struct RichTextFormattingState(
    bool Bold = false,
    bool Italic = false,
    bool Underline = false,
    bool Strikethrough = false);

public enum RichTextFormatToggle
{
    Bold,
    Italic,
    Underline,
    Strikethrough,
}

/// <summary>
/// A contiguous text slice and its resolved formatting flags read from a native rich-text control.
/// </summary>
public readonly record struct StyledTextSegment(
    string Text,
    RichTextStyle Style);

/// <summary>
/// A UTF-16 range inside a flattened <c>\r</c>-delimited document string for applying styles to a
/// WinUI <c>RichEditBox</c> without UTF-8 / UTF-16 offset drift.
/// </summary>
public readonly record struct FlattenedRichTextSpan(
    int Start,
    int Length,
    RichTextStyle Style);

/// <summary>
/// Flattened representation of a normalized <see cref="RichTextDocument"/> ready to write into
/// WinUI <c>RichEditBox</c> (<c>\r</c>-delimited paragraphs plus ordered UTF-16 style spans).
/// </summary>
public readonly record struct FlattenedRichTextDocument(
    string TextWithCr,
    FlattenedRichTextSpan[] Spans);

/// <summary>
/// Deep value equality comparer for UniFFI-generated <see cref="RichTextDocument"/> records.
/// C# records containing arrays (<c>RichTextParagraph[]</c>, <c>RichTextRun[]</c>) compare arrays
/// by reference by default, so change detection and undo/redo stacks must compare by value.
/// </summary>
public sealed class RichTextDocumentComparer : IEqualityComparer<RichTextDocument>
{
    public static readonly RichTextDocumentComparer Instance = new();

    private RichTextDocumentComparer()
    {
    }

    public bool Equals(RichTextDocument? x, RichTextDocument? y)
    {
        if (ReferenceEquals(x, y))
        {
            return true;
        }
        if (x is null || y is null)
        {
            return false;
        }

        var xp = x.Paragraphs;
        var yp = y.Paragraphs;
        if (xp.Length != yp.Length)
        {
            return false;
        }

        for (var i = 0; i < xp.Length; i++)
        {
            var xr = xp[i].Runs;
            var yr = yp[i].Runs;
            if (xr.Length != yr.Length)
            {
                return false;
            }

            for (var j = 0; j < xr.Length; j++)
            {
                if (!string.Equals(xr[j].Text, yr[j].Text, StringComparison.Ordinal)
                    || !Equals(xr[j].Style, yr[j].Style))
                {
                    return false;
                }
            }
        }

        return true;
    }

    public int GetHashCode(RichTextDocument obj)
    {
        var hash = new HashCode();
        foreach (var paragraph in obj.Paragraphs)
        {
            hash.Add(paragraph.Runs.Length);
            foreach (var run in paragraph.Runs)
            {
                hash.Add(run.Text, StringComparer.Ordinal);
                hash.Add(run.Style);
            }
        }
        return hash.ToHashCode();
    }
}

/// <summary>
/// Platform-neutral rich-text document utilities bridging Rust's <see cref="RichTextDocument"/>
/// and WinUI <c>RichEditBox</c> (<c>ITextDocument</c>).
/// </summary>
public static class RichTextDocumentHelpers
{
    public static readonly RichTextStyle PlainStyle = new(
        Bold: false,
        Italic: false,
        Underline: false,
        Strikethrough: false,
        ForegroundArgb: null,
        BackgroundArgb: null);

    public static RichTextDocument EmptyDocument() =>
        new([new RichTextParagraph(Array.Empty<RichTextRun>())]);

    /// <summary>
    /// Estimates managed memory weight in bytes for a UTF-16 plain-text snapshot.
    /// </summary>
    public static long EstimatePlainTextBytes(string? text) =>
        64L + (text is not null ? (long)text.Length * 2L : 0L);

    /// <summary>
    /// Estimates managed memory weight in bytes for a <see cref="RichTextDocument"/> snapshot.
    /// </summary>
    public static long EstimateRichTextBytes(RichTextDocument? document)
    {
        if (document is null)
        {
            return 64L;
        }

        var bytes = 64L;
        foreach (var paragraph in document.Paragraphs)
        {
            bytes += 32L;
            foreach (var run in paragraph.Runs)
            {
                bytes += 48L + (long)run.Text.Length * 2L;
            }
        }
        return bytes;
    }

    /// <summary>
    /// Normalizes a <see cref="RichTextDocument"/> via the Rust FFI canonicalizer when
    /// <c>crosspaste_ffi.dll</c> is present, falling back to an identical managed implementation
    /// for offline unit tests.
    /// </summary>
    public static RichTextDocument Normalize(RichTextDocument? document)
    {
        var input = document ?? EmptyDocument();
        try
        {
            return CrosspasteFfiMethods.NormalizeRichTextDocument(input);
        }
        catch (DllNotFoundException)
        {
            return NormalizeManaged(input);
        }
        catch (BadImageFormatException)
        {
            return NormalizeManaged(input);
        }
    }

    /// <summary>
    /// Managed equivalent of Rust <c>crosspaste_ui_core::rich_text::normalize_rich_text_document</c>:
    /// splits embedded line breaks into separate paragraphs, drops empty runs, merges adjacent
    /// identical-style runs, and guarantees at least one paragraph.
    /// </summary>
    public static RichTextDocument NormalizeManaged(RichTextDocument? document)
    {
        if (document is null || document.Paragraphs.Length == 0)
        {
            return EmptyDocument();
        }

        var paragraphs = new List<RichTextParagraph>(document.Paragraphs.Length);
        foreach (var paragraph in document.Paragraphs)
        {
            var currentRuns = new List<RichTextRun>();

            void FlushParagraph()
            {
                paragraphs.Add(new RichTextParagraph(currentRuns.ToArray()));
                currentRuns = new List<RichTextRun>();
            }

            foreach (var run in paragraph.Runs)
            {
                if (string.IsNullOrEmpty(run.Text))
                {
                    continue;
                }

                var style = NormalizeStyle(run.Style);
                var segmentStart = 0;
                var text = run.Text;

                for (var i = 0; i < text.Length; i++)
                {
                    var ch = text[i];
                    if (ch is '\r' or '\n' or '\v')
                    {
                        if (i > segmentStart)
                        {
                            AppendRun(currentRuns, text[segmentStart..i], style);
                        }
                        FlushParagraph();
                        if (ch == '\r' && i + 1 < text.Length && text[i + 1] == '\n')
                        {
                            i++;
                        }
                        segmentStart = i + 1;
                    }
                }

                if (segmentStart < text.Length)
                {
                    AppendRun(currentRuns, text[segmentStart..], style);
                }
            }

            FlushParagraph();
        }

        if (paragraphs.Count == 0)
        {
            return EmptyDocument();
        }

        return new RichTextDocument(paragraphs.ToArray());
    }

    /// <summary>
    /// Flattens a <see cref="RichTextDocument"/> into a <c>\r</c>-delimited UTF-16 string and
    /// ordered UTF-16 style spans for writing into WinUI <c>RichEditBox</c>.
    /// </summary>
    public static FlattenedRichTextDocument FlattenForRichEdit(RichTextDocument? document)
    {
        var normalized = Normalize(document);
        var sb = new StringBuilder();
        var spans = new List<FlattenedRichTextSpan>();

        for (var p = 0; p < normalized.Paragraphs.Length; p++)
        {
            if (p > 0)
            {
                sb.Append('\r');
            }

            var paragraph = normalized.Paragraphs[p];
            foreach (var run in paragraph.Runs)
            {
                if (string.IsNullOrEmpty(run.Text))
                {
                    continue;
                }

                var start = sb.Length;
                sb.Append(run.Text);
                spans.Add(new FlattenedRichTextSpan(start, run.Text.Length, run.Style));
            }
        }

        return new FlattenedRichTextDocument(sb.ToString(), spans.ToArray());
    }

    /// <summary>
    /// Reconstructs a normalized <see cref="RichTextDocument"/> from ordered styled text segments
    /// enumerated from a WinUI <c>RichEditBox</c>. Automatically strips the single trailing
    /// end-of-document paragraph marker (<c>\r</c>) appended by TOM when
    /// <paramref name="stripTrailingRichEditEop"/> is <c>true</c>.
    /// </summary>
    public static RichTextDocument BuildFromStyledSegments(
        IReadOnlyList<StyledTextSegment> segments,
        bool stripTrailingRichEditEop = true)
    {
        if (segments.Count == 0)
        {
            return EmptyDocument();
        }

        var trimmed = segments;
        if (stripTrailingRichEditEop)
        {
            var copy = new List<StyledTextSegment>(segments);
            while (copy.Count > 0 && string.IsNullOrEmpty(copy[^1].Text))
            {
                copy.RemoveAt(copy.Count - 1);
            }

            if (copy.Count > 0)
            {
                var last = copy[^1];
                if (last.Text.EndsWith("\r\n", StringComparison.Ordinal))
                {
                    var shortened = last.Text[..^2];
                    if (shortened.Length == 0)
                    {
                        copy.RemoveAt(copy.Count - 1);
                    }
                    else
                    {
                        copy[^1] = last with { Text = shortened };
                    }
                }
                else if (last.Text.EndsWith('\r') || last.Text.EndsWith('\n'))
                {
                    var shortened = last.Text[..^1];
                    if (shortened.Length == 0)
                    {
                        copy.RemoveAt(copy.Count - 1);
                    }
                    else
                    {
                        copy[^1] = last with { Text = shortened };
                    }
                }
            }
            trimmed = copy;
        }

        if (trimmed.Count == 0)
        {
            return EmptyDocument();
        }

        var paragraphs = new List<RichTextParagraph>();
        var currentRuns = new List<RichTextRun>();

        void FlushParagraph()
        {
            paragraphs.Add(new RichTextParagraph(currentRuns.ToArray()));
            currentRuns = new List<RichTextRun>();
        }

        foreach (var segment in trimmed)
        {
            if (string.IsNullOrEmpty(segment.Text))
            {
                continue;
            }

            var style = NormalizeStyle(segment.Style);
            var text = segment.Text;
            var start = 0;

            for (var i = 0; i < text.Length; i++)
            {
                var ch = text[i];
                if (ch is '\r' or '\n' or '\v')
                {
                    if (i > start)
                    {
                        AppendRun(currentRuns, text[start..i], style);
                    }
                    FlushParagraph();
                    if (ch == '\r' && i + 1 < text.Length && text[i + 1] == '\n')
                    {
                        i++;
                    }
                    start = i + 1;
                }
            }

            if (start < text.Length)
            {
                AppendRun(currentRuns, text[start..], style);
            }
        }

        FlushParagraph();
        return Normalize(new RichTextDocument(paragraphs.ToArray()));
    }

    /// <summary>
    /// Computes aggregate formatting state across selected segments, ignoring pure paragraph
    /// separator runs (<c>\r</c>/<c>\n</c>/<c>\v</c>) so an all-bold multi-paragraph selection
    /// reports <see cref="RichTextFormattingState.Bold"/> as <c>true</c> and unbolds in one toggle.
    /// </summary>
    public static RichTextFormattingState ComputeSelectionFormattingState(
        IEnumerable<StyledTextSegment> selectedSegments,
        RichTextFormattingState caretFallback)
    {
        var allBold = true;
        var allItalic = true;
        var allUnderline = true;
        var allStrike = true;
        var sawContent = false;

        foreach (var seg in selectedSegments)
        {
            if (!ContainsNonLineBreakCharacter(seg.Text))
            {
                continue;
            }

            sawContent = true;
            if (!seg.Style.Bold) allBold = false;
            if (!seg.Style.Italic) allItalic = false;
            if (!seg.Style.Underline) allUnderline = false;
            if (!seg.Style.Strikethrough) allStrike = false;
        }

        return sawContent
            ? new RichTextFormattingState(allBold, allItalic, allUnderline, allStrike)
            : caretFallback;
    }

    /// <summary>
    /// Computes whether toggling <paramref name="toggle"/> should enable or disable the flag.
    /// </summary>
    public static bool NextToggleEnabled(RichTextFormattingState current, RichTextFormatToggle toggle) => toggle switch
    {
        RichTextFormatToggle.Bold => !current.Bold,
        RichTextFormatToggle.Italic => !current.Italic,
        RichTextFormatToggle.Underline => !current.Underline,
        RichTextFormatToggle.Strikethrough => !current.Strikethrough,
        _ => false,
    };

    /// <summary>
    /// Resolves explicit foreground/background ARGB colors read from a native rich-text run,
    /// stripping default editor ink color and transparent or default-background fills.
    /// </summary>
    public static (int? ForegroundArgb, int? BackgroundArgb) ResolveExplicitColors(
        uint rawForegroundArgb,
        uint rawBackgroundArgb,
        uint defaultForegroundArgb,
        uint? defaultBackgroundArgb = null)
    {
        int? fg = null;
        if (((rawForegroundArgb >> 24) & 0xFF) > 0 && rawForegroundArgb != defaultForegroundArgb)
        {
            fg = unchecked((int)rawForegroundArgb);
        }

        int? bg = null;
        if (((rawBackgroundArgb >> 24) & 0xFF) > 0
            && (defaultBackgroundArgb is null || rawBackgroundArgb != defaultBackgroundArgb.Value))
        {
            bg = unchecked((int)rawBackgroundArgb);
        }

        return (fg, bg);
    }

    private static RichTextStyle NormalizeStyle(RichTextStyle style)
    {
        int? fg = style.ForegroundArgb is int rawFg && ((unchecked((uint)rawFg) >> 24) & 0xFF) > 0
            ? rawFg
            : null;
        int? bg = style.BackgroundArgb is int rawBg && ((unchecked((uint)rawBg) >> 24) & 0xFF) > 0
            ? rawBg
            : null;
        return new RichTextStyle(
            Bold: style.Bold,
            Italic: style.Italic,
            Underline: style.Underline,
            Strikethrough: style.Strikethrough,
            ForegroundArgb: fg,
            BackgroundArgb: bg);
    }

    private static void AppendRun(List<RichTextRun> runs, string text, RichTextStyle style)
    {
        if (string.IsNullOrEmpty(text))
        {
            return;
        }

        if (runs.Count > 0 && Equals(runs[^1].Style, style))
        {
            runs[^1] = runs[^1] with { Text = runs[^1].Text + text };
        }
        else
        {
            runs.Add(new RichTextRun(text, style));
        }
    }

    private static bool ContainsNonLineBreakCharacter(string text)
    {
        for (var i = 0; i < text.Length; i++)
        {
            if (text[i] is not ('\r' or '\n' or '\v'))
            {
                return true;
            }
        }
        return false;
    }
}
