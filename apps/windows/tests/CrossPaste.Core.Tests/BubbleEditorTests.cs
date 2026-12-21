using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class BubbleEditorTests
{
    // =========================================================================
    // Bubble Window Placement (1:1 with Kotlin BubbleWindowPlacementTest.kt)
    // =========================================================================

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void BubblePositionX_CentersOnItemWhenItFits()
    {
        Assert.Equal(360.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, 500));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void BubblePositionX_ClampsToBothEdgesOfSearchWindow()
    {
        Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, 0));
        Assert.Equal(900.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, 1280));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void BubblePositionX_CentersInSearchWindowWithoutItem()
    {
        Assert.Equal(500.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 480, null));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void BubblePositionX_OversizedBubbleAlignsLeftForAnyItemPosition()
    {
        double?[] centers = [null, 0, 640, 1280];
        foreach (var center in centers)
        {
            Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 1280, 1320, center));
            Assert.Equal(-1280.0, BubbleWindowMetrics.BubblePositionX(-1280, 1280, 1320, center));
        }
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void BubblePositionX_EqualOrZeroAvailableWidthKeepsClampRangeValid()
    {
        Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 480, 480, null));
        Assert.Equal(100.0, BubbleWindowMetrics.BubblePositionX(100, 0, 480, null));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ComputePlacement_PositionsTailFourDipsAboveCardStripAndTracksClampedEdges()
    {
        // 1920x1080 monitor at 100% DPI: Search Window at bottom height 332 -> Y = 748.
        var searchRect = new PixelRect(0, 748, 1920, 332);
        var workArea = new PixelRect(0, 0, 1920, 1040);

        var centered = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.0, itemCenterXDip: 960, workArea);
        Assert.Equal(480, centered.WindowRect.Width);
        Assert.Equal(372, centered.WindowRect.Height);
        Assert.Equal(720, centered.WindowRect.X);
        // Card strip top = 748 + 64 = 812; tail tip = 812 - 4 = 808; bubble top = 808 - 372 = 436.
        Assert.Equal(436, centered.WindowRect.Y);
        Assert.Equal(0.5, centered.TailCenterFraction, precision: 3);

        // Left-clamped card shifts tail left (clamped to 0.1 minimum).
        var leftClamped = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.0, itemCenterXDip: 30, workArea);
        Assert.Equal(0, leftClamped.WindowRect.X);
        Assert.Equal(0.1, leftClamped.TailCenterFraction, precision: 3);

        // Right-clamped card shifts tail right (clamped to 0.9 maximum).
        var rightClamped = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.0, itemCenterXDip: 1890, workArea);
        Assert.Equal(1440, rightClamped.WindowRect.X);
        Assert.Equal(0.9, rightClamped.TailCenterFraction, precision: 3);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ComputePlacement_ScalesWithDpiAndClampsWithinWorkArea()
    {
        // 150% DPI monitor (1920x1080 physical pixels -> 1280x720 DIP).
        var searchRect = new PixelRect(0, 582, 1920, 498);
        var workArea = new PixelRect(0, 0, 1920, 1020);

        var placement = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.5, itemCenterXDip: 640, workArea);
        Assert.Equal(720, placement.WindowRect.Width);   // 480 * 1.5
        Assert.Equal(558, placement.WindowRect.Height);  // 372 * 1.5
        Assert.Equal(600, placement.WindowRect.X);       // (960 - 360)
        // 582 - 558 - 6 + 96 = 114
        Assert.Equal(114, placement.WindowRect.Y);
        Assert.Equal(0.5, placement.TailCenterFraction, precision: 3);

        // Tail center stays inside rounded corners even for extreme fractions.
        Assert.Equal(24.0, BubbleWindowMetrics.ComputeTailCenterX(480, 12, 24, 0.0));
        Assert.Equal(456.0, BubbleWindowMetrics.ComputeTailCenterX(480, 12, 24, 1.0));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ToPhysicalLeftX_MirrorsRtlCardAnchorCoordinates()
    {
        Assert.Equal(120.0, BubbleWindowMetrics.ToPhysicalLeftX(120.0, 1920.0, isRightToLeft: false));
        // In RTL, logical X = 120 from the right edge corresponds to physical X = 1800 from the left edge.
        Assert.Equal(1800.0, BubbleWindowMetrics.ToPhysicalLeftX(120.0, 1920.0, isRightToLeft: true));

        var searchRect = new PixelRect(0, 748, 1920, 332);
        var workArea = new PixelRect(0, 0, 1920, 1040);
        var physicalX = BubbleWindowMetrics.ToPhysicalLeftX(120.0, 1920.0, isRightToLeft: true);
        var placement = BubbleWindowMetrics.ComputePlacement(searchRect, dpiScale: 1.0, itemCenterXDip: physicalX, workArea);
        // Clamped to physical right edge with tail pointing right toward the RTL card.
        Assert.Equal(1440, placement.WindowRect.X);
        Assert.True(placement.TailCenterFraction > 0.7);
    }

    // =========================================================================
    // EditHistoryStack (1:1 with Kotlin TextEditHistoryTest.kt + memory budget)
    // =========================================================================

    [Fact]
    public void EditHistoryStack_EnforcesMemoryBudgetForLargeSnapshots()
    {
        var history = new EditHistoryStack<string>(
            "aaaa",
            maxSize: 50,
            comparer: StringComparer.Ordinal,
            maxTotalWeight: 200,
            weightSelector: RichTextDocumentHelpers.EstimatePlainTextBytes);

        // Each 10-char string weighs 64 + 20 = 84 bytes, so at most 2 entries fit within 200 bytes.
        history.Push("0123456789");
        history.Push("abcdefghij");
        history.Push("klmnopqrst");

        Assert.Equal("klmnopqrst", history.Current);
        Assert.True(history.TotalWeight <= 200);
        Assert.Equal(2, history.Count);
        Assert.True(history.TryUndo(out var prev));
        Assert.Equal("abcdefghij", prev);
        Assert.False(history.CanUndo);
    }

    [Fact]
    public void TextDeltaHistory_SupportsUndoRedoOnMultiMegabyteTextWithinMemoryBudget()
    {
        // 8.5 MiB ASCII string (17 MiB in UTF-16) — two full snapshots would exceed 32 MiB,
        // but delta history retains full undo/redo using only a few hundred bytes.
        var large = new string('x', 8_500_000);
        var history = new TextDeltaHistory(large);

        Assert.False(history.CanUndo);
        Assert.True(history.Push(large + "!"));
        Assert.True(history.CanUndo);
        Assert.True(history.TotalDeltaBytes < 1024);

        Assert.True(history.Push(large + "!?"));
        Assert.Equal(2, history.StepCount);

        Assert.True(history.TryUndo(out var afterUndo1));
        Assert.Equal(large.Length + 1, afterUndo1.Length);
        Assert.EndsWith("!", afterUndo1, StringComparison.Ordinal);

        Assert.True(history.TryUndo(out var afterUndo2));
        Assert.Equal(large.Length, afterUndo2.Length);
        Assert.False(history.CanUndo);

        Assert.True(history.TryRedo(out var afterRedo));
        Assert.Equal(large.Length + 1, afterRedo.Length);
        Assert.EndsWith("!", afterRedo, StringComparison.Ordinal);

        // Branching edit discards redo entries.
        Assert.True(history.Push("prefix-" + afterRedo));
        Assert.False(history.CanRedo);
        Assert.StartsWith("prefix-", history.Current, StringComparison.Ordinal);
        Assert.True(history.TryUndo(out var revertedPrefix));
        Assert.Equal(afterRedo, revertedPrefix);
    }

    [Fact]
    public void TextDeltaHistory_EnforcesMaxStepsAndDeltaBudget()
    {
        var history = new TextDeltaHistory("v0", maxSteps: 3, maxDeltaBytes: 1024);
        history.Push("v1");
        history.Push("v2");
        history.Push("v3");
        history.Push("v4"); // evicts v0 -> v1 delta
        Assert.Equal(3, history.StepCount);
        Assert.True(history.TryUndo(out var u1));
        Assert.Equal("v3", u1);
        Assert.True(history.TryUndo(out var u2));
        Assert.Equal("v2", u2);
        Assert.True(history.TryUndo(out var u3));
        Assert.Equal("v1", u3);
        Assert.False(history.TryUndo(out _));

        // Delta byte budget evicts oldest deltas while keeping the newest edit undoable.
        var budgeted = new TextDeltaHistory("seed", maxSteps: 50, maxDeltaBytes: 120);
        budgeted.Push("seed-aaaaaaaaaa");
        budgeted.Push("seed-aaaaaaaaaa-b");
        Assert.True(budgeted.TotalDeltaBytes <= 120);
        Assert.True(budgeted.CanUndo);
        Assert.True(budgeted.TryUndo(out var prev));
        Assert.Equal("seed-aaaaaaaaaa", prev);
    }

    [Fact]
    public void EditHistoryStack_UndoRedoBoundedCapacityAndClearRedo()
    {
        var history = new EditHistoryStack<string>("v0", maxSize: 3, comparer: StringComparer.Ordinal);
        Assert.False(history.CanUndo);
        Assert.False(history.CanRedo);

        Assert.False(history.Push("v0")); // no-op duplicate
        Assert.False(history.CanUndo);

        Assert.True(history.Push("v1"));
        Assert.True(history.Push("v2"));
        Assert.True(history.Push("v3")); // evicts v0 because maxSize == 3
        Assert.Equal("v3", history.Current);

        Assert.True(history.TryUndo(out var u1));
        Assert.Equal("v2", u1);
        Assert.True(history.TryUndo(out var u2));
        Assert.Equal("v1", u2);
        Assert.False(history.TryUndo(out _));

        Assert.True(history.TryRedo(out var r1));
        Assert.Equal("v2", r1);
        Assert.True(history.CanRedo);

        history.ClearRedo();
        Assert.False(history.CanRedo);
        Assert.False(history.TryRedo(out _));

        Assert.True(history.Push("v2-branch"));
        Assert.Equal("v2-branch", history.Current);

        history.Reset("saved");
        Assert.Equal("saved", history.Current);
        Assert.False(history.CanUndo);
        Assert.False(history.CanRedo);
    }

    // =========================================================================
    // HTML Background & Ink Contrast (1:1 with PasteHtmlEditContentView.kt)
    // =========================================================================

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void HtmlEditorContrast_MatchesKotlinLogic()
    {
        var lightPalette = ThemePaletteHelper.Resolve(ThemeMode.Light, isSystemDark: false);
        var darkPalette = ThemePaletteHelper.Resolve(ThemeMode.Dark, isSystemDark: true);

        // Dark HTML background inside Light theme flips ink to light background token.
        var (darkBg, darkInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(
            unchecked((int)0xFF1E_1E1Eu),
            lightPalette);
        Assert.Equal(0xFF1E_1E1Eu, darkBg);
        Assert.Equal(lightPalette.Scheme.Background, darkInk);

        // Mid-tone gray (#A0A0A0) stays treated as a light background (BT.601 sRGB luma ~0.627),
        // preserving high-contrast dark ink in both Light and Dark themes.
        Assert.False(BubbleColorAccessibility.IsDarkColor(0xFFA0_A0A0u));
        var (midGrayBg, midGrayLightInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(
            unchecked((int)0xFFA0_A0A0u),
            lightPalette);
        Assert.Equal(0xFFA0_A0A0u, midGrayBg);
        Assert.Equal(lightPalette.Scheme.OnBackground, midGrayLightInk);

        var (midGrayDarkBg, midGrayDarkInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(
            unchecked((int)0xFFA0_A0A0u),
            darkPalette);
        Assert.Equal(0xFFA0_A0A0u, midGrayDarkBg);
        Assert.Equal(darkPalette.Scheme.Background, midGrayDarkInk);

        // Transparent / null background falls back to sectionCardBackground.
        var (transDarkBg, transDarkInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(0, darkPalette);
        Assert.Equal(darkPalette.Ui.SectionCardBackground, transDarkBg);
        Assert.NotEqual(darkPalette.Ui.ContentBackground, transDarkBg);
        Assert.Equal(darkPalette.Scheme.OnBackground, transDarkInk);

        var (nullLightBg, nullLightInk) = BubbleColorAccessibility.ResolveHtmlEditorColors(null, lightPalette);
        Assert.Equal(lightPalette.Ui.SectionCardBackground, nullLightBg);
        Assert.NotEqual(lightPalette.Ui.ContentBackground, nullLightBg);
        Assert.Equal(lightPalette.Scheme.OnBackground, nullLightInk);

        Assert.Equal("a\nb\nc\n", BubbleColorAccessibility.NormalizeLineEndingsToLf("a\r\nb\rc\r"));
        Assert.Equal(string.Empty, BubbleColorAccessibility.NormalizeLineEndingsToLf(null));
    }

    // =========================================================================
    // RichTextDocument Equality, Flattening, Reconstruction & Selection Logic
    // =========================================================================

    [Fact]
    public void RichTextDocumentComparer_ComparesDeeplyByValueNotArrayReference()
    {
        var bold = RichTextDocumentHelpers.PlainStyle with { Bold = true };
        var doc1 = new RichTextDocument([new RichTextParagraph([new RichTextRun("Hello", bold)])]);
        var doc2 = new RichTextDocument([new RichTextParagraph([new RichTextRun("Hello", bold)])]);
        var doc3 = new RichTextDocument([new RichTextParagraph([new RichTextRun("World", bold)])]);

        Assert.True(RichTextDocumentComparer.Instance.Equals(doc1, doc2));
        Assert.Equal(
            RichTextDocumentComparer.Instance.GetHashCode(doc1),
            RichTextDocumentComparer.Instance.GetHashCode(doc2));
        Assert.False(RichTextDocumentComparer.Instance.Equals(doc1, doc3));

        var history = new EditHistoryStack<RichTextDocument>(doc1, comparer: RichTextDocumentComparer.Instance);
        Assert.False(history.Push(doc2)); // structurally identical document must not push duplicate entry
        Assert.True(history.Push(doc3));
        Assert.True(history.CanUndo);
    }

    [Fact]
    public void RichTextFlattenAndBuild_RoundTripsLineBreaksEmojiCjkAndStyledRuns()
    {
        var blueBold = new RichTextStyle(true, false, false, false, unchecked((int)0xFF1A73E8u), null);
        var italicUnder = new RichTextStyle(false, true, true, false, null, null);
        var yellowStrike = new RichTextStyle(false, false, false, true, null, unchecked((int)0xFFFFEB3Bu));

        var doc = new RichTextDocument(
        [
            new RichTextParagraph(
            [
                new RichTextRun("免费核心功能", blueBold),
                new RichTextRun("：🎉👨‍👩‍👧‍👦 ", RichTextDocumentHelpers.PlainStyle),
                new RichTextRun("日本語テスト", italicUnder),
            ]),
            new RichTextParagraph(Array.Empty<RichTextRun>()), // empty line (<p><br></p>)
            new RichTextParagraph(
            [
                new RichTextRun("한국어 & 🚀", yellowStrike),
                new RichTextRun(" <b>literal</b>", RichTextDocumentHelpers.PlainStyle),
            ]),
        ]);

        var flattened = RichTextDocumentHelpers.FlattenForRichEdit(doc);
        Assert.Equal("免费核心功能：🎉👨‍👩‍👧‍👦 日本語テスト\r\r한국어 & 🚀 <b>literal</b>", flattened.TextWithCr);
        Assert.Equal(5, flattened.Spans.Length);
        // Verify exact UTF-16 slice alignment across CJK and multi-codepoint emoji ZWJ sequences.
        Assert.Equal("免费核心功能", flattened.TextWithCr.Substring(flattened.Spans[0].Start, flattened.Spans[0].Length));
        Assert.Equal("：🎉👨‍👩‍👧‍👦 ", flattened.TextWithCr.Substring(flattened.Spans[1].Start, flattened.Spans[1].Length));
        Assert.Equal("日本語テスト", flattened.TextWithCr.Substring(flattened.Spans[2].Start, flattened.Spans[2].Length));
        Assert.Equal("한국어 & 🚀", flattened.TextWithCr.Substring(flattened.Spans[3].Start, flattened.Spans[3].Length));
        Assert.Equal(" <b>literal</b>", flattened.TextWithCr.Substring(flattened.Spans[4].Start, flattened.Spans[4].Length));

        // Simulate reading back from WinUI RichEditBox (including paragraph separators and trailing EOP \r).
        var segments = new List<StyledTextSegment>
        {
            new("免费核心功能", blueBold),
            new("：🎉👨‍👩‍👧‍👦 ", RichTextDocumentHelpers.PlainStyle),
            new("日本語テスト\r\r", italicUnder),
            new("한국어 & 🚀", yellowStrike),
            new(" <b>literal</b>\r", RichTextDocumentHelpers.PlainStyle),
        };

        var rebuilt = RichTextDocumentHelpers.BuildFromStyledSegments(segments, stripTrailingRichEditEop: true);
        Assert.True(RichTextDocumentComparer.Instance.Equals(doc, rebuilt));
    }

    [Fact]
    public void ComputeSelectionFormattingState_IgnoresParagraphSeparatorsAcrossMultiParagraphSelection()
    {
        var bold = RichTextDocumentHelpers.PlainStyle with { Bold = true };
        var selected = new[]
        {
            new StyledTextSegment("One", bold),
            new StyledTextSegment("\r", RichTextDocumentHelpers.PlainStyle),
            new StyledTextSegment("Two", bold),
        };

        var state = RichTextDocumentHelpers.ComputeSelectionFormattingState(
            selected,
            new RichTextFormattingState());
        Assert.True(state.Bold);
        Assert.False(RichTextDocumentHelpers.NextToggleEnabled(state, RichTextFormatToggle.Bold));

        // Selection containing only a line break falls back to caret formatting state.
        var newlineOnly = new[] { new StyledTextSegment("\r", RichTextDocumentHelpers.PlainStyle) };
        var fallback = RichTextDocumentHelpers.ComputeSelectionFormattingState(
            newlineOnly,
            new RichTextFormattingState(Bold: true, Italic: true));
        Assert.True(fallback.Bold);
        Assert.True(fallback.Italic);
    }

    [Fact]
    public void ResolveExplicitColors_StripsDefaultInkAndTransparentOrDefaultBackground()
    {
        const uint defaultInk = 0xFF1F_1F1Fu;
        const uint editorBg = 0xFFFF_FFFFu;

        var (fgDefault, bgTransparent) = RichTextDocumentHelpers.ResolveExplicitColors(
            defaultInk,
            0x0000_0000u,
            defaultInk,
            editorBg);
        Assert.Null(fgDefault);
        Assert.Null(bgTransparent);

        var (fgCustom, bgSameAsEditor) = RichTextDocumentHelpers.ResolveExplicitColors(
            0xFF1A_73E8u,
            editorBg,
            defaultInk,
            editorBg);
        Assert.Equal(unchecked((int)0xFF1A_73E8u), fgCustom);
        Assert.Null(bgSameAsEditor);

        var (_, bgHighlight) = RichTextDocumentHelpers.ResolveExplicitColors(
            defaultInk,
            0xFFFF_EB3Bu,
            defaultInk,
            editorBg);
        Assert.Equal(unchecked((int)0xFFFF_EB3Bu), bgHighlight);
    }

    // =========================================================================
    // RTF 1.x Bulk Codec (Explicit Colors, Surrogate Pairs, msftedit Output)
    // =========================================================================

    [Fact]
    public void RichTextRtfCodec_PreservesExplicitColorsMatchingThemeDefault()
    {
        var explicitWhiteBg = RichTextDocumentHelpers.PlainStyle with
        {
            BackgroundArgb = unchecked((int)0xFFFF_FFFFu),
        };
        var explicitDarkInk = RichTextDocumentHelpers.PlainStyle with
        {
            ForegroundArgb = unchecked((int)0xFF1F_1F1Fu),
            Bold = true,
        };
        var doc = new RichTextDocument(
        [
            new RichTextParagraph(
            [
                new RichTextRun("auto ", RichTextDocumentHelpers.PlainStyle),
                new RichTextRun("white-bg", explicitWhiteBg),
                new RichTextRun(" ", RichTextDocumentHelpers.PlainStyle),
                new RichTextRun("dark-ink", explicitDarkInk),
            ]),
        ]);

        var rtf = RichTextRtfCodec.ToRtf(doc, "Segoe UI");
        Assert.DoesNotContain(@"\par}", rtf, StringComparison.Ordinal);
        var decoded = RichTextRtfCodec.FromRtf(rtf, stripTrailingRichEditPar: false);

        Assert.True(RichTextDocumentComparer.Instance.Equals(doc, decoded));
        var runs = decoded.Paragraphs[0].Runs;
        Assert.Null(runs[0].Style.ForegroundArgb);
        Assert.Null(runs[0].Style.BackgroundArgb);
        Assert.Equal(unchecked((int)0xFFFF_FFFFu), runs[1].Style.BackgroundArgb);
        Assert.Equal(unchecked((int)0xFF1F_1F1Fu), runs[3].Style.ForegroundArgb);
        Assert.True(runs[3].Style.Bold);
    }

    [Fact]
    public void RichTextRtfCodec_PreservesNonBreakingAndSoftHyphens()
    {
        // WinUI RichEditBox exports U+2011 as \_ and U+00AD as \-.
        const string rtf = @"{\rtf1\ansi\deff0{\fonttbl{\f0\fnil Segoe UI;}}\pard non\_breaking and soft\-hyphen\par}";
        var decoded = RichTextRtfCodec.FromRtf(rtf, stripTrailingRichEditPar: true);

        Assert.Single(decoded.Paragraphs);
        Assert.Equal("non\u2011breaking and soft\u00ADhyphen", decoded.Paragraphs[0].Runs[0].Text);

        // Also ensure \_ and \- count against Unicode fallback skip count after \uN.
        const string fallbackRtf = @"{\rtf1\ansi\uc1\pard \u20013\_\u25991\-\par}";
        var fallbackDecoded = RichTextRtfCodec.FromRtf(fallbackRtf, stripTrailingRichEditPar: true);
        Assert.Equal("中文", fallbackDecoded.Paragraphs[0].Runs[0].Text);
    }

    [Fact]
    public void RichTextRtfCodec_RoundTripsEmojiCjkEscapesSpacesAndMsfteditTrailingPar()
    {
        var accent = new RichTextStyle(true, true, true, true, unchecked((int)0xFF1A_73E8u), unchecked((int)0xFFFF_EB3Bu));
        var doc = new RichTextDocument(
        [
            new RichTextParagraph(
            [
                new RichTextRun("免费核心功能", accent),
                new RichTextRun(@" : {braces} \slash\ 🎉👨‍👩‍👧‍👦 ", RichTextDocumentHelpers.PlainStyle),
                new RichTextRun("日本語\tテスト", RichTextDocumentHelpers.PlainStyle with { Italic = true }),
            ]),
            new RichTextParagraph(Array.Empty<RichTextRun>()),
            new RichTextParagraph(
            [
                new RichTextRun("  leading & trailing spaces  ", RichTextDocumentHelpers.PlainStyle),
            ]),
        ]);

        var rtf = RichTextRtfCodec.ToRtf(doc, "Consolas");
        // Simulate WinUI RichEditBox appending a single trailing \par plus trailing NUL/whitespace.
        var msfteditRtf = rtf[..^1] + @"\par}" + "\r\n\0 ";
        var decoded = RichTextRtfCodec.FromRtf(msfteditRtf, stripTrailingRichEditPar: true);

        Assert.True(RichTextDocumentComparer.Instance.Equals(doc, decoded));

        // Simulate msftedit's \uc2 + \'hh double-byte ANSI fallback and ignorable destinations.
        const string msfteditChinese =
            @"{\rtf1\ansi\ansicpg936\deff0{\fonttbl{\f0\fnil SimSun;}}{\*\generator Msftedit 5.41.21.2510;}{\colortbl ;\red255\green255\blue255;}\pard\uc2\highlight1 \u20013\'d6\'d0\u25991\'ce\'c4\highlight0  ok\par}";
        var parsedChinese = RichTextRtfCodec.FromRtf(msfteditChinese, stripTrailingRichEditPar: true);
        Assert.Single(parsedChinese.Paragraphs);
        Assert.Equal(2, parsedChinese.Paragraphs[0].Runs.Length);
        Assert.Equal("中文", parsedChinese.Paragraphs[0].Runs[0].Text);
        Assert.Equal(unchecked((int)0xFFFF_FFFFu), parsedChinese.Paragraphs[0].Runs[0].Style.BackgroundArgb);
        Assert.Equal(" ok", parsedChinese.Paragraphs[0].Runs[1].Text);
        Assert.Null(parsedChinese.Paragraphs[0].Runs[1].Style.BackgroundArgb);

        // Simulate msftedit exporting GBK hex bytes under \f1\fcharset134 when document ansicpg is 1252.
        if (OperatingSystem.IsWindows())
        {
            const string msfteditFcharset134 =
                @"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0\fnil Segoe UI;}{\f1\froman\fcharset134 \'ce\'a2\'c8\'ed\'d1\'c5\'ba\'da;}}\pard\f0 ok \f1\'c3\'e2\'b7\'d1\par}";
            var parsedGbk = RichTextRtfCodec.FromRtf(msfteditFcharset134, stripTrailingRichEditPar: true);
            Assert.Single(parsedGbk.Paragraphs);
            Assert.Equal("ok 免费", parsedGbk.Paragraphs[0].Runs[0].Text);
        }

        // Trailing blank paragraph preserved when msftedit emits two \par markers.
        const string trailingBlank = @"{\rtf1\ansi\pard Line 1\par\par}";
        var parsedBlank = RichTextRtfCodec.FromRtf(trailingBlank, stripTrailingRichEditPar: true);
        Assert.Equal(2, parsedBlank.Paragraphs.Length);
        Assert.Equal("Line 1", parsedBlank.Paragraphs[0].Runs[0].Text);
        Assert.Empty(parsedBlank.Paragraphs[1].Runs);

        // Preview charLimit landing between a UTF-16 surrogate pair must not emit a lone high surrogate.
        const string emojiEscapeRtf = @"{\rtf1\ansi\uc1 A\u-10179?\u-8704?B}";
        var clampedBeforeEmoji = RichTextRtfCodec.FromRtf(emojiEscapeRtf, stripTrailingRichEditPar: false, maxChars: 2);
        Assert.Equal("A", clampedBeforeEmoji.Paragraphs[0].Runs[0].Text);
        var clampedWithEmoji = RichTextRtfCodec.FromRtf(emojiEscapeRtf, stripTrailingRichEditPar: false, maxChars: 3);
        Assert.Equal("A😀", clampedWithEmoji.Paragraphs[0].Runs[0].Text);

        // Entering a nested RTF group resets any pending \uN ANSI fallback skip count.
        const string groupAfterUnicode = @"{\rtf1\ansi\uc1 \u20013{\b word}}";
        var parsedGroup = RichTextRtfCodec.FromRtf(groupAfterUnicode, stripTrailingRichEditPar: false);
        Assert.Equal("中", parsedGroup.Paragraphs[0].Runs[0].Text);
        Assert.Equal("word", parsedGroup.Paragraphs[0].Runs[1].Text);
        Assert.True(parsedGroup.Paragraphs[0].Runs[1].Style.Bold);
    }

    [Fact]
    public void RichTextRtfCodec_HandlesThreeThousandStyledRunsQuickly()
    {
        var runs = new RichTextRun[3000];
        for (var i = 0; i < runs.Length; i++)
        {
            var style = (i % 3) switch
            {
                0 => RichTextDocumentHelpers.PlainStyle with { Bold = true, ForegroundArgb = unchecked((int)0xFF00_55CCu) },
                1 => RichTextDocumentHelpers.PlainStyle with { Italic = true, BackgroundArgb = unchecked((int)0xFFEE_EEAAu) },
                _ => RichTextDocumentHelpers.PlainStyle,
            };
            runs[i] = new RichTextRun($"tok{i} ", style);
        }

        var doc = new RichTextDocument([new RichTextParagraph(runs)]);
        var rtf = RichTextRtfCodec.ToRtf(doc, "Cascadia Code");
        var decoded = RichTextRtfCodec.FromRtf(rtf, stripTrailingRichEditPar: false);
        Assert.True(RichTextDocumentComparer.Instance.Equals(doc, decoded));
    }

    // =========================================================================
    // BubbleEditorStore Concurrency & Generation Guard Regressions
    // =========================================================================

    [Fact]
    public async Task StaleSaveCompletion_DoesNotCloseOrReportOutcomeForNewerSession()
    {
        var dispatcher = new ImmediateDispatcher();
        using var store = new BubbleEditorStore(dispatcher);

        var saveStarted = new ManualResetEventSlim(false);
        var allowSaveFinish = new ManualResetEventSlim(false);
        var host = new FakeHost
        {
            OnUpdatePasteTextContent = (pasteId, _, _) =>
            {
                if (pasteId == 1)
                {
                    saveStarted.Set();
                    allowSaveFinish.Wait(TimeSpan.FromSeconds(5));
                }
                return new PasteEditOutcome.Updated();
            }
        };

        var outcomes = new List<bool>();
        store.EditOutcomeReported += outcomes.Add;

        store.Open(1, host);
        await WaitUntilAsync(() => store.Session?.PasteId == 1);

        var sessionACompleted = false;
        store.SaveText(1, "edited A", "hash-1", _ => sessionACompleted = true);
        Assert.True(saveStarted.Wait(TimeSpan.FromSeconds(2)));

        // Close session A and open session B before A's save returns.
        store.Close();
        store.Open(2, host);
        Assert.True(store.IsOpen);

        allowSaveFinish.Set();
        await WaitUntilAsync(() => store.Session?.PasteId == 2);
        await Task.Delay(50);

        Assert.False(sessionACompleted);
        Assert.Empty(outcomes);
        Assert.True(store.IsOpen);
        Assert.Equal(2, store.Session?.PasteId);
    }

    [Fact]
    public async Task ReopeningSameItemBeforeSaveCompletes_ReadsCommittedHashAndSavesWithoutConflict()
    {
        var dispatcher = new ImmediateDispatcher();
        using var store = new BubbleEditorStore(dispatcher);

        var stateLock = new object();
        var currentText = "v1";
        var currentHash = "hash-v1";
        var pausedFirstSave = false;

        var firstSaveEntered = new ManualResetEventSlim(false);
        var allowFirstSaveCommit = new ManualResetEventSlim(false);

        var host = new FakeHost
        {
            OnLoadPasteForEdit = pasteId =>
            {
                lock (stateLock)
                {
                    return new PasteEditSession(
                        PasteId: pasteId,
                        Kind: PasteKind.Text,
                        OriginalContentHash: currentHash,
                        Text: currentText,
                        RichDocument: null,
                        HtmlBackgroundArgb: null);
                }
            },
            OnUpdatePasteTextContent = (_, newText, originalHash) =>
            {
                var shouldPause = false;
                lock (stateLock)
                {
                    if (!pausedFirstSave)
                    {
                        pausedFirstSave = true;
                        shouldPause = true;
                    }
                }

                if (shouldPause)
                {
                    firstSaveEntered.Set();
                    allowFirstSaveCommit.Wait(TimeSpan.FromSeconds(5));
                }

                lock (stateLock)
                {
                    if (!string.Equals(currentHash, originalHash, StringComparison.Ordinal))
                    {
                        return new PasteEditOutcome.Conflict();
                    }
                    currentText = newText;
                    currentHash = $"hash-{newText}";
                    return new PasteEditOutcome.Updated();
                }
            }
        };

        store.Open(1, host);
        await WaitUntilAsync(() => store.Session?.OriginalContentHash == "hash-v1");
        Assert.Equal("v1", store.Session?.Text);

        // Start saving v2, then immediately close and reopen the same item before v2 commits.
        store.SaveText(1, "v2", "hash-v1", _ => { });
        Assert.True(firstSaveEntered.Wait(TimeSpan.FromSeconds(2)));

        store.Close();
        store.Open(1, host);

        // Release v2 commit; strict FIFO queue guarantees reopened load sees v2 + hash-v2.
        allowFirstSaveCommit.Set();
        await WaitUntilAsync(() => store.Session is not null);

        Assert.Equal("v2", store.Session!.Text);
        Assert.Equal("hash-v2", store.Session.OriginalContentHash);

        var secondSaveTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        store.SaveText(1, "v3", store.Session.OriginalContentHash, saved => secondSaveTcs.TrySetResult(saved));
        var secondSaved = await secondSaveTcs.Task.WaitAsync(TimeSpan.FromSeconds(2));
        Assert.True(secondSaved);
    }

    [Fact]
    public async Task AttachAndDetach_AllowViewsToOpenBubbleWithoutPassingHost()
    {
        var dispatcher = new ImmediateDispatcher();
        using var store = new BubbleEditorStore(dispatcher);
        using var host = new FakeHost();

        Assert.False(store.IsAttached);

        // Opening before Attach is a safe no-op.
        store.Open(42);
        Assert.False(store.IsOpen);

        store.Attach(host);
        Assert.True(store.IsAttached);

        store.Open(42);
        await WaitUntilAsync(() => store.Session?.PasteId == 42);
        Assert.True(store.IsOpen);
        Assert.Equal(42, store.Session!.PasteId);

        store.Detach();
        Assert.False(store.IsAttached);
        Assert.False(store.IsOpen);
        Assert.Null(store.Session);
    }

    [Fact]
    public void RichTextRtfCodec_AutoForegroundRgb_RendersUncoloredRunsAndPreservesExplicitThemeColor()
    {
        const uint darkInkArgb = 0xFFE6_E1E5u;
        const int explicitThemeInk = unchecked((int)darkInkArgb);
        const int explicitBlue = unchecked((int)0xFF25_63EBu);

        var doc = new RichTextDocument([
            new RichTextParagraph([
                new RichTextRun("Uncolored ", new RichTextStyle(true, false, false, false, null, null)),
                new RichTextRun("ExplicitInk ", new RichTextStyle(false, false, false, false, explicitThemeInk, null)),
                new RichTextRun("Blue", new RichTextStyle(false, false, false, false, explicitBlue, null)),
            ]),
        ]);

        var autoRgb = RichTextRtfCodec.ResolveAutoForegroundRgb(doc, darkInkArgb);
        Assert.NotEqual(darkInkArgb & 0x00FF_FFFFu, autoRgb);

        var rtf = RichTextRtfCodec.ToRtf(doc, "Segoe UI", autoForegroundRgb: autoRgb);
        Assert.DoesNotContain(@"\cf0", rtf);

        var roundTripped = RichTextRtfCodec.FromRtf(rtf, stripTrailingRichEditPar: false, autoForegroundRgb: autoRgb);
        Assert.Single(roundTripped.Paragraphs);
        var runs = roundTripped.Paragraphs[0].Runs;
        Assert.Equal(3, runs.Length);
        Assert.Null(runs[0].Style.ForegroundArgb);
        Assert.True(runs[0].Style.Bold);
        Assert.Equal(explicitThemeInk, runs[1].Style.ForegroundArgb);
        Assert.Equal(explicitBlue, runs[2].Style.ForegroundArgb);
    }

    [Fact]
    public void RichTextRtfCodec_StripAutoForegroundFromRtf_ResetsTemporaryInkWithoutTouchingExplicitColorsOrLiterals()
    {
        const uint tempInkRgb = 0x00FA_FAFAu;
        const string msftRtf =
            @"{\rtf1\ansi\ansicpg936\deff0"
            + @"{\colortbl ;\red250\green250\blue250;\red37\green99\blue235;\red0\green0\blue0;\red1\green2\blue3;\red4\green5\blue6;\red7\green8\blue9;\red10\green11\blue12;\red13\green14\blue15;\red16\green17\blue18;\red19\green20\blue21;}"
            + @"\viewkind4\uc1\pard\f0\fs22\cf1\b AutoText\b0  \cf2 BlueText \cf10 TenthColor \\cf1 literal\par}";

        var sanitized = RichTextRtfCodec.StripAutoForegroundFromRtf(msftRtf, tempInkRgb);

        Assert.Contains(@"\cf0\b AutoText", sanitized);
        Assert.Contains(@"\cf2 BlueText", sanitized);
        Assert.Contains(@"\cf10 TenthColor", sanitized);
        Assert.Contains(@"\\cf1 literal", sanitized);
        Assert.DoesNotContain(@"\cf1\b", sanitized);

        // Verify parsed result keeps explicit colors and maps stripped auto color to null.
        var parsed = RichTextRtfCodec.FromRtf(sanitized, stripTrailingRichEditPar: true);
        var runs = parsed.Paragraphs[0].Runs;
        Assert.Null(runs[0].Style.ForegroundArgb);
        Assert.Equal("AutoText", runs[0].Text);
        Assert.Equal(unchecked((int)0xFF25_63EBu), runs[2].Style.ForegroundArgb);
        Assert.Equal(unchecked((int)0xFF13_1415u), runs[3].Style.ForegroundArgb);
    }

    private static async Task WaitUntilAsync(Func<bool> condition, int timeoutMs = 2000)
    {
        var deadline = Environment.TickCount64 + timeoutMs;
        while (!condition())
        {
            if (Environment.TickCount64 >= deadline)
            {
                throw new TimeoutException("Condition was not satisfied within timeout.");
            }
            await Task.Delay(15);
        }
    }

    private sealed class ImmediateDispatcher : IUiDispatcher
    {
        public bool TryEnqueue(Action action)
        {
            action();
            return true;
        }
    }
}
