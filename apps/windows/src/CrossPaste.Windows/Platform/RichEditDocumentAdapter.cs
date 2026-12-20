using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml.Controls;

namespace CrossPaste.Windows;

/// <summary>
/// WebView-free bidirectional adapter between Rust's ordered-run <see cref="RichTextDocument"/>
/// and WinUI 3's native <see cref="RichEditBox"/> (<see cref="RichEditTextDocument"/> / TOM).
///
/// Uses single-call RTF 1.x import/export (<see cref="RichTextRtfCodec"/>) so loading and reading
/// back thousands of syntax-highlighted runs stays in the low-millisecond range and explicit
/// colors matching the active theme remain distinguishable from RTF auto colors (<c>\cf0</c> /
/// <c>\highlight0</c>).
/// </summary>
internal static class RichEditDocumentAdapter
{
    /// <summary>
    /// Bulk-loads <paramref name="document"/> into <paramref name="editor"/> via single-call RTF
    /// import so large highlighted documents open without UI stalls and preserve explicit vs. auto
    /// colors accurately.
    /// </summary>
    public static uint? LoadDocument(
        RichEditBox editor,
        RichTextDocument document,
        string? fontFamilyName,
        uint? defaultTextArgb = null)
    {
        uint? autoForegroundRgb = defaultTextArgb is uint argb
            ? RichTextRtfCodec.ResolveAutoForegroundRgb(document, argb)
            : null;
        var rtf = RichTextRtfCodec.ToRtf(document, fontFamilyName, autoForegroundRgb: autoForegroundRgb);
        var doc = editor.Document;

        doc.BatchDisplayUpdates();
        try
        {
            if (autoForegroundRgb is uint rgb)
            {
                var defaultFormat = doc.GetDefaultCharacterFormat();
                defaultFormat.ForegroundColor = ThemeBrushHelper.ColorFromArgb(0xFF00_0000u | rgb);
                doc.SetDefaultCharacterFormat(defaultFormat);
            }
            doc.SetText(TextSetOptions.FormatRtf, rtf);
            doc.Selection.SetRange(0, 0);
        }
        finally
        {
            doc.ApplyDisplayUpdates();
        }

        return autoForegroundRgb;
    }

    /// <summary>
    /// Reads the current content and inline formatting of <paramref name="editor"/> back into a
    /// normalized <see cref="RichTextDocument"/> via single-call RTF export.
    /// </summary>
    public static RichTextDocument ReadDocument(RichEditBox editor, uint? autoForegroundRgb = null)
    {
        var doc = editor.Document;
        doc.GetText(TextGetOptions.FormatRtf, out var rtf);
        if (string.IsNullOrWhiteSpace(rtf))
        {
            return RichTextDocumentHelpers.EmptyDocument();
        }

        return RichTextRtfCodec.FromRtf(
            rtf,
            stripTrailingRichEditPar: true,
            autoForegroundRgb: autoForegroundRgb);
    }

    /// <summary>
    /// Inspects the active inline formatting flags at the current selection (skipping pure
    /// paragraph separators) or caret typing attributes when the selection is empty.
    /// </summary>
    public static RichTextFormattingState GetActiveFormattingState(RichEditBox editor)
    {
        var doc = editor.Document;
        var selection = doc.Selection;
        var start = Math.Min(selection.StartPosition, selection.EndPosition);
        var end = Math.Max(selection.StartPosition, selection.EndPosition);

        var caretState = ReadFormattingState(selection.CharacterFormat);
        if (start == end)
        {
            return caretState;
        }

        doc.GetText(TextGetOptions.None, out var fullText);
        if (string.IsNullOrEmpty(fullText))
        {
            return caretState;
        }

        var clampedStart = Math.Clamp(start, 0, fullText.Length);
        var clampedEnd = Math.Clamp(end, clampedStart, fullText.Length);
        if (clampedStart == clampedEnd)
        {
            return caretState;
        }

        var segments = EnumerateSelectionFormattingSegments(doc, fullText, clampedStart, clampedEnd);
        return RichTextDocumentHelpers.ComputeSelectionFormattingState(segments, caretState);
    }

    /// <summary>
    /// Toggles bold, italic, underline, or strikethrough on the active selection (or caret typing
    /// attributes when empty) without altering color flags. Returns <c>true</c> if backing
    /// document content formatting changed.
    /// </summary>
    public static bool ToggleFormatting(RichEditBox editor, RichTextFormatToggle toggle)
    {
        var current = GetActiveFormattingState(editor);
        var enable = RichTextDocumentHelpers.NextToggleEnabled(current, toggle);

        var doc = editor.Document;
        var selection = doc.Selection;
        var start = Math.Min(selection.StartPosition, selection.EndPosition);
        var end = Math.Max(selection.StartPosition, selection.EndPosition);

        if (start == end)
        {
            ApplyToggleToFormat(selection.CharacterFormat, toggle, enable);
            return false;
        }

        doc.BatchDisplayUpdates();
        try
        {
            var range = doc.GetRange(start, end);
            ApplyToggleToFormat(range.CharacterFormat, toggle, enable);
            ApplyToggleToFormat(selection.CharacterFormat, toggle, enable);
        }
        finally
        {
            doc.ApplyDisplayUpdates();
        }

        return true;
    }

    private static List<StyledTextSegment> EnumerateSelectionFormattingSegments(
        RichEditTextDocument doc,
        string fullText,
        int rangeStart,
        int rangeEnd)
    {
        var segments = new List<StyledTextSegment>();
        var pos = rangeStart;

        while (pos < rangeEnd)
        {
            var probe = doc.GetRange(pos, pos);
            var moved = probe.MoveEnd(TextRangeUnit.CharacterFormat, 1);
            var nextEnd = moved > 0 && probe.EndPosition > pos
                ? Math.Min(probe.EndPosition, rangeEnd)
                : Math.Min(pos + 1, rangeEnd);

            if (nextEnd <= pos)
            {
                break;
            }

            if (probe.EndPosition != nextEnd)
            {
                probe.EndPosition = nextEnd;
            }

            var text = fullText.Substring(pos, nextEnd - pos);
            var flags = ReadFormattingState(probe.CharacterFormat);
            var style = new RichTextStyle(
                Bold: flags.Bold,
                Italic: flags.Italic,
                Underline: flags.Underline,
                Strikethrough: flags.Strikethrough,
                ForegroundArgb: null,
                BackgroundArgb: null);
            segments.Add(new StyledTextSegment(text, style));
            pos = nextEnd;
        }

        return segments;
    }

    private static RichTextFormattingState ReadFormattingState(ITextCharacterFormat format) => new(
        Bold: format.Bold == FormatEffect.On,
        Italic: format.Italic == FormatEffect.On,
        Underline: format.Underline != UnderlineType.None && format.Underline != UnderlineType.Undefined,
        Strikethrough: format.Strikethrough == FormatEffect.On);

    private static void ApplyToggleToFormat(
        ITextCharacterFormat format,
        RichTextFormatToggle toggle,
        bool enabled)
    {
        switch (toggle)
        {
            case RichTextFormatToggle.Bold:
                format.Bold = enabled ? FormatEffect.On : FormatEffect.Off;
                break;
            case RichTextFormatToggle.Italic:
                format.Italic = enabled ? FormatEffect.On : FormatEffect.Off;
                break;
            case RichTextFormatToggle.Underline:
                format.Underline = enabled ? UnderlineType.Single : UnderlineType.None;
                break;
            case RichTextFormatToggle.Strikethrough:
                format.Strikethrough = enabled ? FormatEffect.On : FormatEffect.Off;
                break;
        }
    }
}
