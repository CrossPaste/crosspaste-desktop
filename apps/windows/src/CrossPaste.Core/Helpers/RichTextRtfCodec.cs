using System.Globalization;
using System.Runtime.InteropServices;
using System.Text;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Pure managed, WebView-free RTF 1.x encoder and decoder bridging Rust's
/// <see cref="RichTextDocument"/> and WinUI 3 <c>RichEditBox</c>
/// (<c>SetText(TextSetOptions.FormatRtf, ...)</c> / <c>GetText(TextGetOptions.FormatRtf, ...)</c>).
///
/// Using single-call RTF import/export solves two WinUI RichEdit limitations at once:
/// <list type="bullet">
///   <item>Bulk-loads thousands of syntax-highlighted runs in milliseconds instead of per-run COM calls.</item>
///   <item>Preserves explicit foreground/background colors whose RGB matches the active editor theme
///   by separating RTF auto colors (<c>\cf0</c> / <c>\highlight0</c>) from explicit palette entries
///   (<c>\cf1..N</c> / <c>\highlight1..N</c>).</item>
/// </list>
/// </summary>
public static unsafe partial class RichTextRtfCodec
{
    private const string DefaultFontFamily = "Segoe UI";
    private const double DefaultFontSizePt = 11.25; // 15 epx at 96 DPI

    private static readonly HashSet<string> IgnoredDestinationControls = new(StringComparer.Ordinal)
    {
        "stylesheet",
        "info",
        "pict",
        "object",
        "header",
        "headerl",
        "headerr",
        "headerf",
        "footer",
        "footerl",
        "footerr",
        "footerf",
        "generator",
        "listtable",
        "listoverridetable",
        "revtbl",
        "rsidtbl",
        "themedata",
        "colorschememapping",
        "datastore",
        "latentstyles",
        "xmlnstbl",
        "mmathPr",
        "pnseclvl",
        "bkmkstart",
        "bkmkend",
        "fldinst",
    };

    [LibraryImport("kernel32.dll")]
    private static partial int MultiByteToWideChar(
        uint codePage,
        uint dwFlags,
        byte* lpMultiByteStr,
        int cbMultiByte,
        char* lpWideCharStr,
        int cchWideChar);

    /// Picks a 24-bit RGB value matching <paramref name="preferredArgb"/> (or nudged by 1 LSB if
    /// an explicit foreground run in <paramref name="document"/> already uses that exact RGB) so
    /// WinUI <c>RichEditBox</c> renders uncolored runs in the active theme ink instead of Win32
    /// <c>COLOR_WINDOWTEXT</c> black in dark mode, while <see cref="FromRtf"/> maps those runs
    /// cleanly back to <c>ForegroundArgb = null</c> without stripping explicit colors.
    /// </summary>
    public static uint ResolveAutoForegroundRgb(RichTextDocument? document, uint preferredArgb)
    {
        var explicitRgbs = new HashSet<uint>();
        if (document is not null)
        {
            foreach (var paragraph in document.Paragraphs)
            {
                foreach (var run in paragraph.Runs)
                {
                    if (run.Style.ForegroundArgb is int raw)
                    {
                        var unsigned = unchecked((uint)raw);
                        if (((unsigned >> 24) & 0xFF) != 0)
                        {
                            explicitRgbs.Add(unsigned & 0x00FF_FFFFu);
                        }
                    }
                }
            }
        }

        var preferred = preferredArgb & 0x00FF_FFFFu;
        if (!explicitRgbs.Contains(preferred))
        {
            return preferred;
        }

        // Try minimal visually-indistinguishable 1..2-LSB channel nudges before scanning.
        ReadOnlySpan<uint> masks = [0x0000_0001u, 0x0000_0100u, 0x0001_0000u, 0x0000_0002u, 0x0000_0200u, 0x0002_0000u];
        foreach (var mask in masks)
        {
            var candidate = preferred ^ mask;
            if (!explicitRgbs.Contains(candidate))
            {
                return candidate;
            }
        }

        for (uint delta = 1; delta < 0x00FF_FFFFu; delta++)
        {
            var candidate = (preferred + delta) & 0x00FF_FFFFu;
            if (!explicitRgbs.Contains(candidate))
            {
                return candidate;
            }
        }

        return preferred;
    }

    /// <summary>
    /// Serializes a <see cref="RichTextDocument"/> into compact RTF 1.x suitable for single-call
    /// bulk import into WinUI <c>RichEditBox</c>. Writes <c>\par</c> strictly between paragraphs
    /// (leaving the final end-of-document marker to the control) so repeated save round-trips
    /// never append extra blank lines. Auto-colored runs use <c>\cf0</c> / <c>\highlight0</c> by
    /// default, or an explicit collision-free <paramref name="autoForegroundRgb"/> entry when
    /// supplied so <c>msftedit.dll</c> renders uncolored text in the active dark/light theme ink.
    /// </summary>
    public static string ToRtf(
        RichTextDocument? document,
        string? fontFamilyName = null,
        double fontSizePt = DefaultFontSizePt,
        uint? autoForegroundRgb = null)
    {
        var normalized = RichTextDocumentHelpers.Normalize(document);

        // Index 0 is reserved for auto color (leading ';' in \colortbl).
        // Explicit colors occupy 1..N keyed by opaque 24-bit RGB.
        var colorIndexByRgb = new Dictionary<uint, int>();
        var palette = new List<uint>();

        int RegisterRgb(uint rgb24)
        {
            var rgb = rgb24 & 0x00FF_FFFFu;
            if (!colorIndexByRgb.TryGetValue(rgb, out var idx))
            {
                palette.Add(rgb);
                idx = palette.Count; // 1-based
                colorIndexByRgb[rgb] = idx;
            }
            return idx;
        }

        var autoFgIdx = autoForegroundRgb is uint autoRgb ? RegisterRgb(autoRgb) : 0;

        int RegisterColor(int? argb, int defaultIdx)
        {
            if (argb is not int raw)
            {
                return defaultIdx;
            }
            var unsigned = unchecked((uint)raw);
            if (((unsigned >> 24) & 0xFF) == 0)
            {
                return defaultIdx;
            }
            return RegisterRgb(unsigned);
        }

        foreach (var paragraph in normalized.Paragraphs)
        {
            foreach (var run in paragraph.Runs)
            {
                _ = RegisterColor(run.Style.ForegroundArgb, autoFgIdx);
                _ = RegisterColor(run.Style.BackgroundArgb, 0);
            }
        }

        var fontName = string.IsNullOrWhiteSpace(fontFamilyName) ? DefaultFontFamily : fontFamilyName.Trim();
        var fontHalfPoints = Math.Max(8, (int)Math.Round((fontSizePt > 0 ? fontSizePt : DefaultFontSizePt) * 2.0));

        var sb = new StringBuilder(256 + normalized.Paragraphs.Length * 32);
        sb.Append(@"{\rtf1\ansi\ansicpg1252\deff0\uc1");
        sb.Append(@"{\fonttbl{\f0\fnil ");
        AppendEscapedRtfText(sb, fontName);
        sb.Append(";}}");

        sb.Append(@"{\colortbl ;");
        foreach (var rgb in palette)
        {
            var r = (rgb >> 16) & 0xFF;
            var g = (rgb >> 8) & 0xFF;
            var b = rgb & 0xFF;
            sb.Append(@"\red").Append(r.ToString(CultureInfo.InvariantCulture));
            sb.Append(@"\green").Append(g.ToString(CultureInfo.InvariantCulture));
            sb.Append(@"\blue").Append(b.ToString(CultureInfo.InvariantCulture));
            sb.Append(';');
        }
        sb.Append('}');

        sb.Append(@"\viewkind4");
        var paragraphPrefix = $@"\pard\plain\f0\fs{fontHalfPoints.ToString(CultureInfo.InvariantCulture)}\cf{autoFgIdx.ToString(CultureInfo.InvariantCulture)}\highlight0 ";

        for (var p = 0; p < normalized.Paragraphs.Length; p++)
        {
            if (p > 0)
            {
                sb.Append(@"\par");
            }
            sb.Append(paragraphPrefix);

            var curBold = false;
            var curItalic = false;
            var curUnderline = false;
            var curStrike = false;
            var curFg = autoFgIdx;
            var curBg = 0;

            foreach (var run in normalized.Paragraphs[p].Runs)
            {
                if (string.IsNullOrEmpty(run.Text))
                {
                    continue;
                }

                var style = run.Style;
                var fgIdx = RegisterColor(style.ForegroundArgb, autoFgIdx);
                var bgIdx = RegisterColor(style.BackgroundArgb, 0);

                var wroteControl = false;
                if (style.Bold != curBold)
                {
                    sb.Append(style.Bold ? @"\b" : @"\b0");
                    curBold = style.Bold;
                    wroteControl = true;
                }
                if (style.Italic != curItalic)
                {
                    sb.Append(style.Italic ? @"\i" : @"\i0");
                    curItalic = style.Italic;
                    wroteControl = true;
                }
                if (style.Underline != curUnderline)
                {
                    sb.Append(style.Underline ? @"\ul" : @"\ulnone");
                    curUnderline = style.Underline;
                    wroteControl = true;
                }
                if (style.Strikethrough != curStrike)
                {
                    sb.Append(style.Strikethrough ? @"\strike" : @"\strike0");
                    curStrike = style.Strikethrough;
                    wroteControl = true;
                }
                if (fgIdx != curFg)
                {
                    sb.Append(@"\cf").Append(fgIdx.ToString(CultureInfo.InvariantCulture));
                    curFg = fgIdx;
                    wroteControl = true;
                }
                if (bgIdx != curBg)
                {
                    sb.Append(@"\highlight").Append(bgIdx.ToString(CultureInfo.InvariantCulture));
                    curBg = bgIdx;
                    wroteControl = true;
                }

                if (wroteControl)
                {
                    sb.Append(' ');
                }

                AppendEscapedRtfText(sb, run.Text);
            }
        }

        sb.Append('}');
        return sb.ToString();
    }

    /// <summary>
    /// Rewrites any <c>\cfN</c> foreground control word in <paramref name="rtf"/> whose
    /// <c>\colortbl</c> entry matches <paramref name="autoForegroundRgb"/> back to <c>\cf0</c>
    /// (RTF auto color), leaving explicit user colors, fonts, encodings, and all other RTF
    /// formatting untouched. Used when copying or cutting from the dark/light <c>RichEditBox</c>
    /// so the temporary theme display ink never leaks to target documents.
    /// </summary>
    public static string StripAutoForegroundFromRtf(string? rtf, uint autoForegroundRgb)
    {
        if (string.IsNullOrEmpty(rtf))
        {
            return rtf ?? string.Empty;
        }

        var targetRgb = autoForegroundRgb & 0x00FF_FFFFu;
        var autoIndices = FindColorTableIndicesMatchingRgb(rtf, targetRgb);
        if (autoIndices.Count == 0)
        {
            return rtf;
        }

        var sb = new StringBuilder(rtf.Length);
        var i = 0;
        var len = rtf.Length;
        var depth = 0;
        var colorTableDepth = -1;

        while (i < len)
        {
            var ch = rtf[i];
            if (ch == '{')
            {
                depth++;
                sb.Append(ch);
                i++;
                continue;
            }
            if (ch == '}')
            {
                if (colorTableDepth == depth)
                {
                    colorTableDepth = -1;
                }
                depth = Math.Max(0, depth - 1);
                sb.Append(ch);
                i++;
                continue;
            }
            if (ch != '\\')
            {
                sb.Append(ch);
                i++;
                continue;
            }

            if (i + 1 >= len)
            {
                sb.Append(ch);
                i++;
                break;
            }

            var next = rtf[i + 1];
            if (!IsAsciiLetter(next))
            {
                // Control symbol (\\, \{, \}, \'hh, \~, \-, \_, \* etc.) — copy verbatim.
                if (next == '\'' && i + 3 < len)
                {
                    sb.Append(rtf, i, 4);
                    i += 4;
                }
                else
                {
                    sb.Append(rtf, i, 2);
                    i += 2;
                }
                continue;
            }

            var wordStart = i + 1;
            var j = wordStart;
            while (j < len && IsAsciiLetter(rtf[j]))
            {
                j++;
            }
            var wordLen = j - wordStart;

            var numStart = j;
            if (j < len && rtf[j] == '-')
            {
                j++;
            }
            var digitStart = j;
            while (j < len && rtf[j] >= '0' && rtf[j] <= '9')
            {
                j++;
            }
            var hasNumber = j > digitStart;

            if (colorTableDepth < 0
                && wordLen == 8
                && string.CompareOrdinal(rtf, wordStart, "colortbl", 0, 8) == 0)
            {
                colorTableDepth = depth;
                sb.Append(rtf, i, j - i);
                i = j;
                continue;
            }

            if (colorTableDepth < 0
                && wordLen == 2
                && rtf[wordStart] == 'c'
                && rtf[wordStart + 1] == 'f'
                && hasNumber
                && int.TryParse(rtf.AsSpan(numStart, j - numStart), NumberStyles.Integer, CultureInfo.InvariantCulture, out var cfIndex)
                && autoIndices.Contains(cfIndex))
            {
                sb.Append(@"\cf0");
                i = j;
                continue;
            }

            sb.Append(rtf, i, j - i);
            i = j;
        }

        return sb.ToString();
    }

    private static HashSet<int> FindColorTableIndicesMatchingRgb(string rtf, uint targetRgb)
    {
        var matches = new HashSet<int>();
        var i = 0;
        var len = rtf.Length;
        var depth = 0;
        var colorTableDepth = -1;
        var colorIdx = 0;
        var hasChannel = false;
        var r = 0;
        var g = 0;
        var b = 0;

        while (i < len)
        {
            var ch = rtf[i];
            if (ch == '{')
            {
                depth++;
                i++;
                continue;
            }
            if (ch == '}')
            {
                if (colorTableDepth == depth)
                {
                    break;
                }
                depth = Math.Max(0, depth - 1);
                i++;
                continue;
            }

            if (colorTableDepth >= 0 && ch == ';')
            {
                if (hasChannel)
                {
                    var rgb = (uint)(((r & 0xFF) << 16) | ((g & 0xFF) << 8) | (b & 0xFF));
                    if (rgb == targetRgb && colorIdx > 0)
                    {
                        matches.Add(colorIdx);
                    }
                }
                colorIdx++;
                hasChannel = false;
                r = g = b = 0;
                i++;
                continue;
            }

            if (ch != '\\')
            {
                i++;
                continue;
            }

            if (i + 1 >= len)
            {
                break;
            }
            if (!IsAsciiLetter(rtf[i + 1]))
            {
                i += rtf[i + 1] == '\'' && i + 3 < len ? 4 : 2;
                continue;
            }

            var wordStart = i + 1;
            var j = wordStart;
            while (j < len && IsAsciiLetter(rtf[j]))
            {
                j++;
            }
            var wordLen = j - wordStart;

            var numStart = j;
            if (j < len && rtf[j] == '-')
            {
                j++;
            }
            var digitStart = j;
            while (j < len && rtf[j] >= '0' && rtf[j] <= '9')
            {
                j++;
            }
            var hasNumber = j > digitStart;

            if (colorTableDepth < 0)
            {
                if (wordLen == 8 && string.CompareOrdinal(rtf, wordStart, "colortbl", 0, 8) == 0)
                {
                    colorTableDepth = depth;
                    colorIdx = 0;
                    hasChannel = false;
                    r = g = b = 0;
                }
            }
            else if (hasNumber
                && int.TryParse(rtf.AsSpan(numStart, j - numStart), NumberStyles.Integer, CultureInfo.InvariantCulture, out var channel))
            {
                var clamped = Math.Clamp(channel, 0, 255);
                if (wordLen == 3 && string.CompareOrdinal(rtf, wordStart, "red", 0, 3) == 0)
                {
                    r = clamped;
                    hasChannel = true;
                }
                else if (wordLen == 5 && string.CompareOrdinal(rtf, wordStart, "green", 0, 5) == 0)
                {
                    g = clamped;
                    hasChannel = true;
                }
                else if (wordLen == 4 && string.CompareOrdinal(rtf, wordStart, "blue", 0, 4) == 0)
                {
                    b = clamped;
                    hasChannel = true;
                }
            }

            if (j < len && rtf[j] == ' ')
            {
                j++;
            }
            i = j;
        }

        return matches;
    }

    /// <summary>
    /// Parses RTF 1.x produced by WinUI <c>RichEditBox</c> (or <see cref="ToRtf"/>) back into a
    /// normalized <see cref="RichTextDocument"/>, decoding per-font <c>\fcharset</c> ANSI byte
    /// escapes and preserving explicit color palette indices even when their RGB matches the
    /// current theme's default ink or background color.
    /// </summary>
    public static RichTextDocument FromRtf(
        string? rtf,
        bool stripTrailingRichEditPar = true,
        int maxParagraphs = int.MaxValue,
        int maxChars = int.MaxValue,
        uint? autoForegroundRgb = null)
    {
        if (string.IsNullOrWhiteSpace(rtf))
        {
            return RichTextDocumentHelpers.EmptyDocument();
        }
        var paragraphLimit = maxParagraphs > 0 ? maxParagraphs : int.MaxValue;
        var charLimit = maxChars > 0 ? maxChars : int.MaxValue;
        var decodedCharCount = 0;

        var colorTable = new List<int?>();
        var fontCodePages = new Dictionary<int, int>();
        var stack = new Stack<GroupState>();
        var state = GroupState.Default;

        var paragraphs = new List<List<RichTextRun>> { new() };
        var currentText = new StringBuilder();
        var currentStyle = RichTextDocumentHelpers.PlainStyle;
        var hasCurrentStyle = false;
        var lastActionWasPar = false;
        var documentCodePage = 1252;
        var defaultFontIndex = 0;

        // Color table accumulator state
        var colorHasChannel = false;
        var colorR = 0;
        var colorG = 0;
        var colorB = 0;

        // Font table entry accumulator state
        var fontEntryIndex = -1;
        var fontEntryCodePage = 0;

        // Fallback byte/char skip counter after \uN
        var skipFallbackCount = 0;
        var hexBytes = new List<byte>();

        int ActiveCodePage(in GroupState s)
        {
            var fontIdx = s.FontIndex >= 0 ? s.FontIndex : defaultFontIndex;
            if (fontCodePages.TryGetValue(fontIdx, out var fontCp) && fontCp > 0)
            {
                return fontCp;
            }
            return documentCodePage;
        }

        void CommitFontTableEntry()
        {
            if (fontEntryIndex >= 0 && fontEntryCodePage > 0)
            {
                fontCodePages[fontEntryIndex] = fontEntryCodePage;
            }
            fontEntryIndex = -1;
            fontEntryCodePage = 0;
        }

        void FlushHexBytes()
        {
            if (hexBytes.Count == 0)
            {
                return;
            }

            var decoded = DecodeAnsiBytes(hexBytes, ActiveCodePage(state));
            hexBytes.Clear();
            AppendDecodedText(decoded);
        }

        void FlushCurrentRun()
        {
            if (currentText.Length == 0)
            {
                return;
            }

            var runs = paragraphs[^1];
            var text = currentText.ToString();
            currentText.Clear();
            if (runs.Count > 0 && Equals(runs[^1].Style, currentStyle))
            {
                runs[^1] = runs[^1] with { Text = runs[^1].Text + text };
            }
            else
            {
                runs.Add(new RichTextRun(text, currentStyle));
            }
        }

        RichTextStyle ResolveCurrentStyle(in GroupState s)
        {
            int? fg = s.ForegroundIndex > 0 && s.ForegroundIndex < colorTable.Count
                ? colorTable[s.ForegroundIndex]
                : null;
            if (fg is int fgRaw
                && autoForegroundRgb is uint autoRgb
                && (unchecked((uint)fgRaw) & 0x00FF_FFFFu) == (autoRgb & 0x00FF_FFFFu))
            {
                fg = null;
            }
            int? bg = s.BackgroundIndex > 0 && s.BackgroundIndex < colorTable.Count
                ? colorTable[s.BackgroundIndex]
                : null;
            return new RichTextStyle(
                Bold: s.Bold,
                Italic: s.Italic,
                Underline: s.Underline,
                Strikethrough: s.Strikethrough,
                ForegroundArgb: fg,
                BackgroundArgb: bg);
        }

        void AppendDecodedText(string text)
        {
            if (string.IsNullOrEmpty(text))
            {
                return;
            }

            var style = ResolveCurrentStyle(state);
            if (!hasCurrentStyle || !Equals(currentStyle, style))
            {
                FlushCurrentRun();
                currentStyle = style;
                hasCurrentStyle = true;
            }
            currentText.Append(text);
            decodedCharCount += text.Length;
            lastActionWasPar = false;
        }

        void AppendChar(char ch)
        {
            var style = ResolveCurrentStyle(state);
            if (!hasCurrentStyle || !Equals(currentStyle, style))
            {
                FlushCurrentRun();
                currentStyle = style;
                hasCurrentStyle = true;
            }
            currentText.Append(ch);
            decodedCharCount++;
            lastActionWasPar = false;
        }

        bool TryAppendChar(char ch)
        {
            // Never exceed charLimit or emit a high surrogate without room for its low surrogate.
            var needed = char.IsHighSurrogate(ch) ? 2 : 1;
            if (decodedCharCount > charLimit - needed)
            {
                return false;
            }
            AppendChar(ch);
            return true;
        }

        void EmitParagraphBreak()
        {
            FlushHexBytes();
            FlushCurrentRun();
            paragraphs.Add(new List<RichTextRun>());
            lastActionWasPar = true;
        }

        var len = rtf.Length;
        var i = 0;
        var groupJustOpened = false;
        var groupDepth = 0;
        var enteredRootGroup = false;

        while (i < len)
        {
            if (decodedCharCount >= charLimit || paragraphs.Count > paragraphLimit)
            {
                break;
            }

            var ch = rtf[i];

            if (ch == '\0')
            {
                break;
            }

            if (ch == '{')
            {
                FlushHexBytes();
                stack.Push(state);
                groupDepth++;
                enteredRootGroup = true;
                groupJustOpened = true;
                skipFallbackCount = 0;
                i++;
                continue;
            }

            if (ch == '}')
            {
                FlushHexBytes();
                if (state.IsColorTable && colorHasChannel)
                {
                    colorTable.Add(PackRgb(colorR, colorG, colorB));
                    colorHasChannel = false;
                    colorR = colorG = colorB = 0;
                }
                if (state.IsFontTable)
                {
                    CommitFontTableEntry();
                }
                if (stack.Count > 0)
                {
                    state = stack.Pop();
                }
                groupDepth = Math.Max(0, groupDepth - 1);
                groupJustOpened = false;
                skipFallbackCount = 0;
                i++;

                // Stop once the root RTF group closes so trailing NUL/whitespace appended by
                // msftedit after '}' never creates a spurious trailing paragraph.
                if (enteredRootGroup && groupDepth == 0)
                {
                    break;
                }
                continue;
            }

            if (ch is '\r' or '\n')
            {
                // Raw CR/LF inside RTF source is insignificant formatting whitespace.
                i++;
                continue;
            }

            if (ch == '\\')
            {
                i++;
                if (i >= len)
                {
                    break;
                }

                var next = rtf[i];

                // Escaped literal symbols
                if (next is '\\' or '{' or '}')
                {
                    FlushHexBytes();
                    groupJustOpened = false;
                    if (!state.SkipGroup && !state.IsColorTable && !state.IsFontTable)
                    {
                        if (skipFallbackCount > 0)
                        {
                            skipFallbackCount--;
                        }
                        else
                        {
                            AppendChar(next);
                        }
                    }
                    i++;
                    continue;
                }

                // Ignorable destination marker: \*
                if (next == '*')
                {
                    FlushHexBytes();
                    if (groupJustOpened)
                    {
                        state.SkipGroup = true;
                    }
                    groupJustOpened = false;
                    i++;
                    continue;
                }

                // Non-breaking space / hyphen / optional hyphen
                if (next == '~')
                {
                    FlushHexBytes();
                    groupJustOpened = false;
                    if (!state.SkipGroup && !state.IsColorTable && !state.IsFontTable)
                    {
                        if (skipFallbackCount > 0) skipFallbackCount--;
                        else AppendChar('\u00A0');
                    }
                    i++;
                    continue;
                }
                // Non-breaking hyphen (\_ -> U+2011) and optional/soft hyphen (\- -> U+00AD)
                if (next == '_')
                {
                    FlushHexBytes();
                    groupJustOpened = false;
                    if (!state.SkipGroup && !state.IsColorTable && !state.IsFontTable)
                    {
                        if (skipFallbackCount > 0) skipFallbackCount--;
                        else AppendChar('\u2011');
                    }
                    i++;
                    continue;
                }
                if (next == '-')
                {
                    FlushHexBytes();
                    groupJustOpened = false;
                    if (!state.SkipGroup && !state.IsColorTable && !state.IsFontTable)
                    {
                        if (skipFallbackCount > 0) skipFallbackCount--;
                        else AppendChar('\u00AD');
                    }
                    i++;
                    continue;
                }

                // Escaped line break: \<CR> or \<LF> means \par
                if (next is '\r' or '\n')
                {
                    groupJustOpened = false;
                    if (!state.SkipGroup && !state.IsColorTable && !state.IsFontTable)
                    {
                        EmitParagraphBreak();
                    }
                    i++;
                    continue;
                }

                // Hex-escaped byte: \'hh
                if (next == '\'')
                {
                    groupJustOpened = false;
                    i++;
                    if (i + 1 < len && TryParseHexByte(rtf[i], rtf[i + 1], out var b))
                    {
                        i += 2;
                        if (!state.SkipGroup && !state.IsColorTable && !state.IsFontTable)
                        {
                            if (skipFallbackCount > 0)
                            {
                                skipFallbackCount--;
                            }
                            else
                            {
                                hexBytes.Add(b);
                            }
                        }
                    }
                    continue;
                }

                // Control word: ASCII letters followed by optional signed integer parameter
                if (IsAsciiLetter(next))
                {
                    var wordStart = i;
                    while (i < len && IsAsciiLetter(rtf[i]))
                    {
                        i++;
                    }
                    var word = rtf.Substring(wordStart, i - wordStart);

                    var hasParam = false;
                    var param = 0;
                    var paramOverflow = false;
                    if (i < len && (rtf[i] == '-' || IsAsciiDigit(rtf[i])))
                    {
                        hasParam = true;
                        var negative = false;
                        if (rtf[i] == '-')
                        {
                            negative = true;
                            i++;
                        }
                        long val = 0;
                        while (i < len && IsAsciiDigit(rtf[i]))
                        {
                            var digit = rtf[i] - '0';
                            if (val > (int.MaxValue - digit) / 10)
                            {
                                paramOverflow = true;
                            }
                            else
                            {
                                val = val * 10 + digit;
                            }
                            i++;
                        }
                        param = paramOverflow ? (negative ? int.MinValue : int.MaxValue) : (int)(negative ? -val : val);
                    }

                    // A single trailing space delimits the control word and is consumed.
                    if (i < len && rtf[i] == ' ')
                    {
                        i++;
                    }

                    // Safely skip raw RTF \bin<N> binary payloads before interpreting them as braces/text.
                    if (word == "bin")
                    {
                        if (paramOverflow || param < 0 || param > len - i)
                        {
                            break;
                        }
                        i += param;
                        continue;
                    }

                    var wasGroupStart = groupJustOpened;
                    groupJustOpened = false;

                    if (state.IsColorTable)
                    {
                        switch (word)
                        {
                            case "red":
                                colorR = Math.Clamp(param, 0, 255);
                                colorHasChannel = true;
                                break;
                            case "green":
                                colorG = Math.Clamp(param, 0, 255);
                                colorHasChannel = true;
                                break;
                            case "blue":
                                colorB = Math.Clamp(param, 0, 255);
                                colorHasChannel = true;
                                break;
                        }
                        continue;
                    }

                    if (state.IsFontTable)
                    {
                        if (word == "f" && hasParam && param >= 0)
                        {
                            CommitFontTableEntry();
                            fontEntryIndex = param;
                        }
                        else if (word == "fcharset" && hasParam)
                        {
                            fontEntryCodePage = CodePageFromRtfCharset(param);
                        }
                        else if (word == "cpg" && hasParam && param > 0)
                        {
                            fontEntryCodePage = param;
                        }
                        continue;
                    }

                    if (wasGroupStart && word == "colortbl")
                    {
                        FlushHexBytes();
                        state.IsColorTable = true;
                        colorHasChannel = false;
                        colorR = colorG = colorB = 0;
                        continue;
                    }

                    if (wasGroupStart && word == "fonttbl")
                    {
                        FlushHexBytes();
                        state.IsFontTable = true;
                        fontEntryIndex = -1;
                        fontEntryCodePage = 0;
                        continue;
                    }

                    if (wasGroupStart && IgnoredDestinationControls.Contains(word))
                    {
                        FlushHexBytes();
                        state.SkipGroup = true;
                        continue;
                    }

                    if (state.SkipGroup)
                    {
                        continue;
                    }

                    if (word == "ansicpg" && hasParam && param > 0)
                    {
                        documentCodePage = param;
                        continue;
                    }

                    if (word == "deff" && hasParam && param >= 0)
                    {
                        defaultFontIndex = param;
                        continue;
                    }

                    // Handle \uN Unicode code unit escape
                    if (word == "u" && hasParam)
                    {
                        FlushHexBytes();
                        var unit = unchecked((char)(short)param);
                        if (!TryAppendChar(unit))
                        {
                            break;
                        }
                        skipFallbackCount = state.UcSkipCount;
                        continue;
                    }

                    FlushHexBytes();

                    switch (word)
                    {
                        case "uc":
                            if (hasParam && param >= 0)
                            {
                                state.UcSkipCount = param;
                            }
                            break;
                        case "f":
                            if (hasParam && param >= 0)
                            {
                                state.FontIndex = param;
                            }
                            break;
                        case "plain":
                            state.Bold = false;
                            state.Italic = false;
                            state.Underline = false;
                            state.Strikethrough = false;
                            state.ForegroundIndex = 0;
                            state.BackgroundIndex = 0;
                            state.FontIndex = defaultFontIndex;
                            break;
                        case "b":
                            state.Bold = !hasParam || param != 0;
                            break;
                        case "i":
                            state.Italic = !hasParam || param != 0;
                            break;
                        case "ul":
                        case "uldb":
                        case "uld":
                        case "ulw":
                        case "uldash":
                        case "uldashd":
                        case "uldashdd":
                        case "ulth":
                        case "ulwave":
                            state.Underline = !hasParam || param != 0;
                            break;
                        case "ulnone":
                            state.Underline = false;
                            break;
                        case "strike":
                        case "striked":
                            state.Strikethrough = !hasParam || param != 0;
                            break;
                        case "cf":
                            state.ForegroundIndex = hasParam && param >= 0 ? param : 0;
                            break;
                        case "highlight":
                        case "chcbpat":
                        case "cb":
                            state.BackgroundIndex = hasParam && param >= 0 ? param : 0;
                            break;
                        case "par":
                        case "line":
                            EmitParagraphBreak();
                            break;
                        case "tab":
                            AppendChar('\t');
                            break;
                        case "emdash":
                            AppendChar('\u2014');
                            break;
                        case "endash":
                            AppendChar('\u2013');
                            break;
                        case "lquote":
                            AppendChar('\u2018');
                            break;
                        case "rquote":
                            AppendChar('\u2019');
                            break;
                        case "ldblquote":
                            AppendChar('\u201C');
                            break;
                        case "rdblquote":
                            AppendChar('\u201D');
                            break;
                        case "bullet":
                            AppendChar('\u2022');
                            break;
                    }
                    continue;
                }

                // Other control symbol — ignore.
                FlushHexBytes();
                groupJustOpened = false;
                i++;
                continue;
            }

            groupJustOpened = false;

            if (state.IsColorTable)
            {
                if (ch == ';')
                {
                    colorTable.Add(colorHasChannel ? PackRgb(colorR, colorG, colorB) : null);
                    colorHasChannel = false;
                    colorR = colorG = colorB = 0;
                }
                i++;
                continue;
            }

            if (state.IsFontTable)
            {
                if (ch == ';')
                {
                    CommitFontTableEntry();
                }
                i++;
                continue;
            }

            if (state.SkipGroup)
            {
                i++;
                continue;
            }

            FlushHexBytes();
            if (skipFallbackCount > 0)
            {
                skipFallbackCount--;
            }
            else if (!TryAppendChar(ch))
            {
                break;
            }
            i++;
        }

        FlushHexBytes();
        FlushCurrentRun();

        if (stripTrailingRichEditPar
            && lastActionWasPar
            && paragraphs.Count > 1
            && paragraphs[^1].Count == 0)
        {
            paragraphs.RemoveAt(paragraphs.Count - 1);
        }

        var built = new RichTextDocument(
            paragraphs.Select(p => new RichTextParagraph(p.ToArray())).ToArray());
        return RichTextDocumentHelpers.Normalize(built);
    }

    private static int CodePageFromRtfCharset(int charset) => charset switch
    {
        0 => 1252,   // ANSI (Western)
        128 => 932,  // Shift-JIS (Japanese)
        129 => 949,  // Hangul (Korean)
        130 => 1361, // Johab
        134 => 936,  // GB2312 / GBK (Simplified Chinese)
        136 => 950,  // Chinese Big5 (Traditional Chinese)
        161 => 1253, // Greek
        162 => 1254, // Turkish
        163 => 1258, // Vietnamese
        177 => 1255, // Hebrew
        178 => 1256, // Arabic / Persian
        186 => 1257, // Baltic
        204 => 1251, // Russian / Cyrillic
        222 => 874,  // Thai
        238 => 1250, // Eastern European
        _ => 0,
    };

    private static void AppendEscapedRtfText(StringBuilder sb, string text)
    {
        for (var i = 0; i < text.Length; i++)
        {
            var ch = text[i];
            switch (ch)
            {
                case '\\':
                    sb.Append(@"\\");
                    break;
                case '{':
                    sb.Append(@"\{");
                    break;
                case '}':
                    sb.Append(@"\}");
                    break;
                case '\t':
                    sb.Append(@"\tab ");
                    break;
                default:
                    if (ch >= 0x20 && ch <= 0x7E)
                    {
                        sb.Append(ch);
                    }
                    else
                    {
                        // RTF \u takes a signed 16-bit integer (matching UTF-16 code units,
                        // including surrogate pairs) followed by 1 ANSI replacement char ('?').
                        var signed = unchecked((short)ch);
                        sb.Append(@"\u").Append(signed.ToString(CultureInfo.InvariantCulture)).Append('?');
                    }
                    break;
            }
        }
    }

    private static int PackRgb(int r, int g, int b) =>
        unchecked((int)(0xFF00_0000u | ((uint)r << 16) | ((uint)g << 8) | (uint)b));

    private static bool IsAsciiLetter(char c) =>
        (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');

    private static bool IsAsciiDigit(char c) =>
        c >= '0' && c <= '9';

    private static bool TryParseHexByte(char hi, char lo, out byte value)
    {
        var h = HexValue(hi);
        var l = HexValue(lo);
        if (h < 0 || l < 0)
        {
            value = 0;
            return false;
        }
        value = (byte)((h << 4) | l);
        return true;
    }

    private static int HexValue(char c) => c switch
    {
        >= '0' and <= '9' => c - '0',
        >= 'a' and <= 'f' => c - 'a' + 10,
        >= 'A' and <= 'F' => c - 'A' + 10,
        _ => -1,
    };

    private static string DecodeAnsiBytes(List<byte> bytes, int codePage)
    {
        var arr = bytes.ToArray();
        if (codePage == 65001)
        {
            return Encoding.UTF8.GetString(arr);
        }

        if (OperatingSystem.IsWindows() && codePage > 0 && arr.Length > 0)
        {
            fixed (byte* pSrc = arr)
            {
                var wideLen = MultiByteToWideChar((uint)codePage, 0, pSrc, arr.Length, null, 0);
                if (wideLen > 0)
                {
                    var wide = new char[wideLen];
                    fixed (char* pDst = wide)
                    {
                        var written = MultiByteToWideChar((uint)codePage, 0, pSrc, arr.Length, pDst, wideLen);
                        if (written > 0)
                        {
                            return new string(wide, 0, written);
                        }
                    }
                }
            }
        }

        try
        {
            return Encoding.GetEncoding(codePage).GetString(arr);
        }
        catch
        {
            return Encoding.Latin1.GetString(arr);
        }
    }

    private struct GroupState
    {
        public bool Bold;
        public bool Italic;
        public bool Underline;
        public bool Strikethrough;
        public int ForegroundIndex;
        public int BackgroundIndex;
        public int FontIndex;
        public int UcSkipCount;
        public bool SkipGroup;
        public bool IsColorTable;
        public bool IsFontTable;

        public static GroupState Default => new()
        {
            FontIndex = -1,
            UcSkipCount = 1,
        };
    }
}
