using System.Text;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class CardDisplayParityTests
{
    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void KotlinColorHexString_AlwaysOutputsEightDigitUppercaseRgba()
    {
        Assert.Equal("#FF8000FF", ColorFormatting.ToKotlinRgbaHexString(unchecked((int)0xFFFF_8000)));
        Assert.Equal("#1A2B3C80", ColorFormatting.ToKotlinRgbaHexString(unchecked((int)0x801A_2B3C)));
        Assert.Equal("#00000000", ColorFormatting.ToKotlinRgbaHexString(0));
        Assert.Equal("#FFFFFFFF", ColorFormatting.ToKotlinRgbaHexString(unchecked((int)0xFFFF_FFFF)));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void CardColorAccessibility_MatchesKotlinWcagLuminanceAndThemePolarity()
    {
        Assert.Equal(0.0, CardColorAccessibility.RelativeLuminance(0xFF00_0000u), precision: 4);
        Assert.Equal(1.0, CardColorAccessibility.RelativeLuminance(0xFFFF_FFFFu), precision: 4);
        Assert.True(CardColorAccessibility.IsDarkColor(0xFF1E_1E1Eu));
        Assert.False(CardColorAccessibility.IsDarkColor(0xFFF5_F5F5u));

        Assert.Equal(CardColorAccessibility.BlackArgb, CardColorAccessibility.BestTextColorArgb(0xFFFF_FFFFu));
        Assert.Equal(CardColorAccessibility.WhiteArgb, CardColorAccessibility.BestTextColorArgb(0xFF10_1010u));

        // Mid-luminance gray (~0.45 luminance): black has > 4.5:1 contrast.
        const uint midLightGray = 0xFFB4_B4B4u;
        var lum = CardColorAccessibility.RelativeLuminance(midLightGray);
        Assert.InRange(lum, 0.4, 0.6);
        Assert.Equal(CardColorAccessibility.BlackArgb, CardColorAccessibility.BestTextColorArgb(midLightGray));

        var light = ThemePaletteHelper.CreateFallbackPalette(isDark: false);
        var dark = ThemePaletteHelper.CreateFallbackPalette(isDark: true);

        // No background or alpha == 0 falls back to theme background + onBackground.
        var lightDefault = CardColorAccessibility.ResolveRichTextColors(null, light);
        Assert.Equal(light.Scheme.Background, lightDefault.BackgroundArgb);
        Assert.Equal(light.Scheme.OnBackground, lightDefault.TextArgb);

        var transparentBg = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0x00FF_0000), dark);
        Assert.Equal(dark.Scheme.Background, transparentBg.BackgroundArgb);
        Assert.Equal(dark.Scheme.OnBackground, transparentBg.TextArgb);

        // Dark code background in light theme inverts ink to light theme's Background.
        var darkInLight = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0xFF1E_1E1E), light);
        Assert.Equal(0xFF1E_1E1Eu, darkInLight.BackgroundArgb);
        Assert.Equal(light.Scheme.Background, darkInLight.TextArgb);

        // Same dark code background in dark theme uses dark theme's OnBackground.
        var darkInDark = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0xFF1E_1E1E), dark);
        Assert.Equal(0xFF1E_1E1Eu, darkInDark.BackgroundArgb);
        Assert.Equal(dark.Scheme.OnBackground, darkInDark.TextArgb);

        // Translucent extracted background is composited opaque over theme background.
        var translucent = CardColorAccessibility.ResolveRichTextColors(unchecked((int)0x8000_0000), light);
        Assert.Equal(0xFFu, (translucent.BackgroundArgb >> 24) & 0xFF);
        Assert.NotEqual(0xFF00_0000u, translucent.BackgroundArgb);
        Assert.NotEqual(light.Scheme.Background, translucent.BackgroundArgb);

        // BottomGradient preserves #8A8A8A8A on light/dark and boosts contrast on mid-gray (#808080).
        Assert.Equal(CardColorAccessibility.BottomGradientDefaultTextArgb,
            CardColorAccessibility.ResolveBottomGradientTextArgb(0xFFFF_FFFFu));
        Assert.Equal(CardColorAccessibility.BottomGradientDefaultTextArgb,
            CardColorAccessibility.ResolveBottomGradientTextArgb(0xFF1C_1B1Fu));
        Assert.NotEqual(CardColorAccessibility.BottomGradientDefaultTextArgb,
            CardColorAccessibility.ResolveBottomGradientTextArgb(0xFF80_8080u));

        // Translucent dark colors over light checkerboard resolve to bare dark text (>= 4.5:1 on both tiles).
        var lightTransparent = CardColorAccessibility.ResolveCheckerboardTextStyle(0x0000_0000, 0xFFFF_FFFFu);
        Assert.Equal(CardColorAccessibility.BlackArgb, lightTransparent.TextArgb);
        Assert.Null(lightTransparent.BadgeBackgroundArgb);

        var lightFaint = CardColorAccessibility.ResolveCheckerboardTextStyle(0x1A00_0000, 0xFFFF_FFFFu);
        Assert.Equal(CardColorAccessibility.BlackArgb, lightFaint.TextArgb);
        Assert.Null(lightFaint.BadgeBackgroundArgb);

        // Transparent color over dark checkerboard spans light and dark tiles where neither bare
        // black nor bare white reaches 4.5:1 across both tiles, so a solid pill backdrop is added.
        var darkTransparent = CardColorAccessibility.ResolveCheckerboardTextStyle(0x0000_0000, 0xFF1F_1F1Fu);
        Assert.Equal(0xFF1F_1F1Fu, darkTransparent.BadgeBackgroundArgb);
        Assert.Equal(CardColorAccessibility.WhiteArgb, darkTransparent.TextArgb);
        Assert.True(CardColorAccessibility.ContrastRatio(darkTransparent.TextArgb, 0xFF1F_1F1Fu) >= 4.5);

        // Opaque colors use direct WCAG text contrast without a pill backdrop.
        var opaqueDark = CardColorAccessibility.ResolveCheckerboardTextStyle(unchecked((int)0xFF00_0000), 0xFF1F_1F1Fu);
        Assert.Equal(CardColorAccessibility.WhiteArgb, opaqueDark.TextArgb);
        Assert.Null(opaqueDark.BadgeBackgroundArgb);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void PasteDetailLayoutMetrics_FitsWithinCompactSearchWindowHeights()
    {
        var minHost = PasteDetailLayoutMetrics.Compute(1280, SearchWindowMetrics.MinHeight);
        Assert.True(minHost.MaxHeight < SearchWindowMetrics.MinHeight);
        Assert.Equal(SearchWindowMetrics.MinHeight - PasteDetailLayoutMetrics.VerticalMargin, minHost.MaxHeight);
        Assert.InRange(minHost.ImagePreviewMaxHeight, PasteDetailLayoutMetrics.MinImagePreviewMaxHeight, PasteDetailLayoutMetrics.DefaultImagePreviewMaxHeight);
        Assert.InRange(minHost.ColorSwatchHeight, PasteDetailLayoutMetrics.MinColorSwatchHeight, PasteDetailLayoutMetrics.DefaultColorSwatchHeight);

        var defaultHost = PasteDetailLayoutMetrics.Compute(1280, SearchWindowMetrics.DefaultHeight);
        Assert.True(defaultHost.MaxHeight < SearchWindowMetrics.DefaultHeight);
        Assert.Equal(SearchWindowMetrics.DefaultHeight - PasteDetailLayoutMetrics.VerticalMargin, defaultHost.MaxHeight);

        var maxHost = PasteDetailLayoutMetrics.Compute(1280, SearchWindowMetrics.MaxHeight);
        Assert.True(maxHost.MaxHeight < SearchWindowMetrics.MaxHeight);

        var largeHost = PasteDetailLayoutMetrics.Compute(1920, 1080);
        Assert.Equal(PasteDetailLayoutMetrics.DefaultMaxHeight, largeHost.MaxHeight);
        Assert.Equal(PasteDetailLayoutMetrics.DefaultWidth, largeHost.Width);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SmartImageDisplayStrategy_MatchesKotlinThresholdsAndDecodeSizing()
    {
        var strategy = SmartImageDisplayStrategy.Default;

        // Long screenshot (> 3.0 aspect ratio AND > 2000 px height) -> FillWidth + TopCenter.
        var longShot = strategy.Compute(1080, 4000, 252, 192);
        Assert.Equal(SmartImageContentScale.FillWidth, longShot.ContentScale);
        Assert.Equal(SmartImageAlignment.TopCenter, longShot.Alignment);

        // Boundary cases fall back to Fit + Center.
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(500, 2000, 252, 192).ContentScale);
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(1000, 3000, 252, 192).ContentScale);

        // Similar aspect ratios (< 0.3 diff) -> Crop + Center.
        Assert.Equal(SmartImageContentScale.Crop, strategy.Compute(1920, 1080, 252, 192).ContentScale);
        Assert.Equal(SmartImageContentScale.Crop, strategy.Compute(512, 512, 252, 192).ContentScale);

        // Ultra-wide or regular portrait -> Fit + Center.
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(1920, 400, 252, 192).ContentScale);
        Assert.Equal(SmartImageContentScale.Fit, strategy.Compute(1170, 2532, 252, 192).ContentScale);

        // Decode pixel sizing respects DPI, defaults to Core's 2048 px cap, honors explicit caps,
        // and never upscales small images.
        Assert.Equal(2048, SmartImageDisplayStrategy.CardDecodeMaxCapPx);
        Assert.Equal(64, SmartImageDisplayStrategy.MinTopSliceTargetPx);
        Assert.Equal(683, strategy.ComputeDecodeMaxPixelSize(1920, 1080, 504, 384));
        Assert.Equal(1867, strategy.ComputeDecodeMaxPixelSize(1080, 4000, 504, 384));
        Assert.Equal(2048, strategy.ComputeDecodeMaxPixelSize(1080, 20000, 504, 384));
        Assert.Equal(4096, strategy.ComputeDecodeMaxPixelSize(1080, 20000, 504, 384, maxCap: 4096));
        Assert.Equal(64, strategy.ComputeDecodeMaxPixelSize(64, 64, 504, 384));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ImageCardDisplayHelper_FormatsBytesLabelsBadgesAndVideoExtensionsLikeKotlin()
    {
        Assert.Equal(string.Empty, ImageCardDisplayHelper.FormatBytes(0));
        Assert.Equal(string.Empty, ImageCardDisplayHelper.FormatBytes(-5));
        Assert.Equal("500 B", ImageCardDisplayHelper.FormatBytes(500));
        Assert.Equal("1 KB", ImageCardDisplayHelper.FormatBytes(1024));
        Assert.Equal("1.5 KB", ImageCardDisplayHelper.FormatBytes(1536));
        Assert.Equal("1 MB", ImageCardDisplayHelper.FormatBytes(1024 * 1024));
        Assert.Equal("1.7 MB", ImageCardDisplayHelper.FormatBytes(1_863_330));
        Assert.Equal("1 GB", ImageCardDisplayHelper.FormatBytes(1024L * 1024 * 1024));

        Assert.Equal("PNG", ImageCardDisplayHelper.FormatLabel(".png"));
        Assert.Equal("JPEG", ImageCardDisplayHelper.FormatLabel(" jpeg "));
        Assert.Null(ImageCardDisplayHelper.FormatLabel("  "));

        Assert.Equal("1920 × 1080", ImageCardDisplayHelper.ResolutionLabel(1920, 1080));
        Assert.Null(ImageCardDisplayHelper.ResolutionLabel(0, 1080));

        Assert.Equal("2", ImageCardDisplayHelper.CountBadgeLabel(2));
        Assert.Equal("99", ImageCardDisplayHelper.CountBadgeLabel(99));
        Assert.Equal("99+", ImageCardDisplayHelper.CountBadgeLabel(100));

        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\demo.mp4"));
        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\cam.mts"));
        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\disc.vob"));
        Assert.True(ImageCardDisplayHelper.IsVideoFile(@"C:\clips\clip.ogv"));
        // TypeScript .ts must NOT be classified as video.
        Assert.False(ImageCardDisplayHelper.IsVideoFile(@"C:\src\index.ts"));

        var labels = ImageCardDisplayHelper.BuildImageInfoLabels("In Downloads", ".png", 1920, 1080, 1536);
        Assert.Equal(["In Downloads", "PNG", "1920 × 1080", "1.5 KB"], labels);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void UrlMiddleEllipsisFormatter_StripsSchemeAndEllipsizesSingleAndMultiLine()
    {
        Assert.Equal("crosspaste.com/docs", UrlMiddleEllipsisFormatter.RemoveUrlScheme("https://crosspaste.com/docs"));
        Assert.Equal("example.org/a", UrlMiddleEllipsisFormatter.RemoveUrlScheme("http://example.org/a"));
        Assert.Equal("crosspaste.com/no-scheme", UrlMiddleEllipsisFormatter.RemoveUrlScheme("crosspaste.com/no-scheme"));

        // Deterministic fixed-width monospace measurer (7 epx per glyph).
        static TextLayoutMetrics FixedMeasure(string text, int maxLines, double width)
        {
            var charsPerLine = Math.Max(1, (int)Math.Floor(width / 7.0));
            var totalLines = Math.Max(1, (int)Math.Ceiling(text.Length / (double)charsPerLine));
            var overflow = totalLines > maxLines;
            var ends = new List<int>();
            for (var line = 1; line <= Math.Min(totalLines, maxLines); line++)
            {
                ends.Add(Math.Min(text.Length, line * charsPerLine));
            }
            return new TextLayoutMetrics(Math.Min(totalLines, maxLines), overflow, ends.ToArray());
        }

        var formatter = new UrlMiddleEllipsisFormatter();
        Assert.Equal("crosspaste.com/docs", formatter.Format("https://crosspaste.com/docs", 2, 236, FixedMeasure));

        var longUrl = "https://github.com/CrossPaste/crosspaste-native-desktop/pull/134/files#diff-abcdef123456";
        var oneLine = formatter.Format(longUrl, 1, 210, FixedMeasure);
        Assert.Contains("…", oneLine);
        Assert.StartsWith("github.com/", oneLine);
        Assert.EndsWith("3456", oneLine);

        var veryLong = "https://docs.crosspaste.com/en/guides/clipboard/synchronization/architecture/deep/nested/final-endpoint.html";
        var twoLine = formatter.Format(veryLong, 2, 210, FixedMeasure);
        var oneLineSame = formatter.Format(veryLong, 1, 210, FixedMeasure);
        Assert.Contains("…", twoLine);
        Assert.StartsWith("docs.crosspaste.com/", twoLine);
        Assert.EndsWith(".html", twoLine);
        Assert.True(twoLine.Length > oneLineSame.Length);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task FileCardDisplayInfoAndMetadataCache_ResolveSingleFolderMultiFileAndRefreshOnRecopy()
    {
        static string InFolder(string f) => $"In {f}";

        var singleFile = FileCardDisplayInfo.Resolve(
            fileCount: 1,
            primaryFileName: "report.pdf",
            primaryFilePath: @"C:\tmp\report.pdf",
            preview: "report.pdf",
            externalFolderName: "Downloads",
            fallbackSizeBytes: 0,
            metadata: new FileCardMetadata(IsDirectory: false, FileSizeBytes: 1536),
            folderLabel: "Folder",
            inFolderFormatter: InFolder);
        Assert.Equal("report.pdf", singleFile.Title);
        Assert.Equal("In Downloads · 1.5 KB", singleFile.Subtitle);

        var singleFolder = FileCardDisplayInfo.Resolve(
            fileCount: 1,
            primaryFileName: "Projects",
            primaryFilePath: @"C:\Projects",
            preview: "Projects",
            externalFolderName: "Desktop",
            fallbackSizeBytes: 4096,
            metadata: new FileCardMetadata(IsDirectory: true, FileSizeBytes: null),
            folderLabel: "Folder",
            inFolderFormatter: InFolder);
        Assert.Equal("Projects", singleFolder.Title);
        Assert.Equal("In Desktop · Folder", singleFolder.Subtitle);

        var multiFile = FileCardDisplayInfo.Resolve(
            fileCount: 3,
            primaryFileName: "a.txt",
            primaryFilePath: @"C:\tmp\a.txt",
            preview: "a.txt, b.txt, c.txt",
            externalFolderName: "Work",
            fallbackSizeBytes: 999,
            metadata: null,
            folderLabel: "Folder",
            inFolderFormatter: InFolder);
        Assert.Null(multiFile.Title);
        Assert.Equal("In Work · a.txt, b.txt, c.txt", multiFile.Subtitle);

        // Card-scoped cache refreshes when the same path is overwritten and re-copied as a new card ID.
        var tmpDir = Path.Combine(Path.GetTempPath(), $"crosspaste-win-meta-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tmpDir);
        try
        {
            var path = Path.Combine(tmpDir, "clip.mp4");
            var cache = new FileCardMetadataCache(maxEntries: 16);

            await File.WriteAllBytesAsync(path, new byte[1024]);
            var first = await cache.LoadAsync(cardId: 10, path);
            Assert.Equal(new FileCardMetadata(IsDirectory: false, FileSizeBytes: 1024), first);

            await File.WriteAllBytesAsync(path, new byte[8192]);
            var second = await cache.LoadAsync(cardId: 11, path);
            Assert.Equal(new FileCardMetadata(IsDirectory: false, FileSizeBytes: 8192), second);

            File.Delete(path);
            Directory.CreateDirectory(path);
            var third = await cache.LoadAsync(cardId: 12, path);
            Assert.Equal(new FileCardMetadata(IsDirectory: true, FileSizeBytes: null), third);
        }
        finally
        {
            try { Directory.Delete(tmpDir, recursive: true); } catch { }
        }
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void RichTextPreviewHelper_ParsesLargeRtfBoundedAndGuardsBinOverflow()
    {
        // Huge/malformed \binN must never overflow or crash.
        var intMaxRtf = @"{\rtf1\ansi \bin" + int.MaxValue + " Hello}";
        _ = RichTextPreviewHelper.ParseRtfPreview(intMaxRtf);

        var hugeOverflowRtf = @"{\rtf1\ansi \bin99999999999999999999999999 Hello}";
        _ = RichTextPreviewHelper.ParseRtfPreview(hugeOverflowRtf);

        var negativeBinRtf = @"{\rtf1\ansi \bin-5 Hello}";
        _ = RichTextPreviewHelper.ParseRtfPreview(negativeBinRtf);

        // ~1.8 MiB multi-paragraph RTF parses quickly into a bounded preview keeping early styled text.
        var sb = new StringBuilder(1_900_000);
        sb.Append(@"{\rtf1\ansi{\colortbl;\red37\green99\blue235;}");
        for (var i = 0; i < 20_000; i++)
        {
            sb.Append(@"\cf1 {\b Paragraph ").Append(i).Append(@"}: styled body content for preview.\par ");
        }
        sb.Append('}');

        var doc = RichTextPreviewHelper.ParseRtfPreview(sb.ToString());
        Assert.NotNull(doc);
        Assert.True(doc!.Paragraphs.Length <= RichTextPreviewHelper.PreviewMaxLines);
        var plain = RichTextPreviewHelper.ToPlainText(doc);
        Assert.Contains("Paragraph 0", plain);
        Assert.DoesNotContain("Paragraph 19999", plain);
        Assert.True(doc.Paragraphs[0].Runs[0].Style.Bold);
        Assert.Equal(unchecked((int)0xFF25_63EB), doc.Paragraphs[0].Runs[0].Style.ForegroundArgb);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void DisplayTextBounds_MatchesSharedFfiLimitsAndBoundsLargeInputs()
    {
        var limits = DisplayTextBounds.GetLimits();
        Assert.Equal((uint)DisplayTextBounds.CardRichTextMaxLines, limits.CardRichTextMaxLines);
        Assert.Equal((uint)DisplayTextBounds.CardRichTextMaxChars, limits.CardRichTextMaxChars);
        Assert.Equal((uint)DisplayTextBounds.DetailTextPreviewMaxChars, limits.DetailTextPreviewMaxChars);
        Assert.Equal((uint)DisplayTextBounds.DisplayLabelMaxChars, limits.DisplayLabelMaxChars);
        Assert.Equal((uint)DisplayTextBounds.DetailUrlLabelMaxChars, limits.DetailUrlLabelMaxChars);
        Assert.Equal((uint)DisplayTextBounds.UrlEllipsisMaxInputChars, limits.UrlEllipsisMaxInputChars);
        Assert.Equal(DisplayTextBounds.CardRichTextMaxLines, RichTextPreviewHelper.PreviewMaxLines);
        Assert.Equal(DisplayTextBounds.CardRichTextMaxChars, RichTextPreviewHelper.PreviewMaxChars);

        var hugeDetail = new string('a', DisplayTextBounds.DetailTextPreviewMaxChars + 256);
        var boundedDetail = DisplayTextBounds.BoundedDetailText(hugeDetail);
        Assert.True(boundedDetail.WasTruncated);
        Assert.Equal(DisplayTextBounds.DetailTextPreviewMaxChars + 1, boundedDetail.Text.Length);
        Assert.EndsWith("…", boundedDetail.Text, StringComparison.Ordinal);

        var hugeUrl = "https://example.com/start/" + new string('x', 100_000) + "/tail-segment";
        var formatter = new UrlMiddleEllipsisFormatter();
        var formatted = formatter.Format(
            hugeUrl,
            maxLines: 1,
            availableWidth: 210,
            measure: (text, maxLines, width) =>
            {
                var charsPerLine = Math.Max(1, (int)Math.Floor(width / 7.0));
                var overflow = text.Length > charsPerLine * maxLines;
                return new TextLayoutMetrics(1, overflow, [Math.Min(text.Length, charsPerLine)]);
            });
        Assert.StartsWith("example.com/", formatted, StringComparison.Ordinal);
        Assert.Contains("…", formatted, StringComparison.Ordinal);
        Assert.EndsWith("tail-segment", formatted, StringComparison.Ordinal);
        Assert.True(formatted.Length <= DisplayTextBounds.UrlEllipsisMaxInputChars);

        // Local O(maxChars) C# implementations must match Rust FFI 1:1 on scalar, surrogate-pair, and NUL cases.
        (string Input, int Cap)[] samples =
        [
            ("", 0),
            ("abc", 0),
            ("hello", 10),
            ("你好世界", 4),
            ("你好世界!", 4),
            ("😀😀😀", 2),
            ("a\0b\0cdef", 4),
            ("a\0b", 10),
        ];
        foreach (var (input, cap) in samples)
        {
            Assert.Equal(
                CrosspasteFfiMethods.SanitizeBoundedDisplayText(input, (uint)cap),
                DisplayTextBounds.SanitizeBounded(input, cap));
        }

        (string Input, int Cap)[] urlSamples =
        [
            ("example.com/short", 64),
            ("example.com/a\0b/tail", 64),
            ("example.com/start/" + string.Concat(Enumerable.Repeat("😀", 40)) + "/end\0tail", 24),
            ("abcdef", 4),
            ("abcdef", 3),
            ("abcdef", 0),
        ];
        foreach (var (input, cap) in urlSamples)
        {
            Assert.Equal(
                CrosspasteFfiMethods.ClampUrlInputForEllipsis(input, (uint)cap),
                DisplayTextBounds.ClampUrlInputForEllipsis(input, cap));
        }
    }

    [Fact]
    public void HistoryStoreAndSyncProgressBridge_ApplyMonotonicSnapshotsAndClearOnDetach()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        var store = new HistoryStore(dispatcher);
        var progressNotifications = 0;
        store.SyncProgressChanged += () => progressNotifications++;

        store.Attach(host);
        Assert.NotNull(host.LastSyncProgressListener);
        Assert.Null(store.GetSyncProgress(101));

        // Coalesce multiple updates into latest snapshot on UI drain.
        host.LastSyncProgressListener!.OnSnapshot(new SyncProgressSnapshot(
            Revision: 1,
            Items: [new PasteSyncProgressItem(PasteId: 101, Progress: 0.25f)]));
        host.LastSyncProgressListener!.OnSnapshot(new SyncProgressSnapshot(
            Revision: 2,
            Items: [new PasteSyncProgressItem(PasteId: 101, Progress: 0.75f)]));

        dispatcher.DrainAll();
        Assert.Equal(1, progressNotifications);
        var item = store.GetSyncProgress(101);
        Assert.NotNull(item);
        Assert.Equal(0.75, SyncProgressListenerBridge.ComputeProgressFraction(item)!.Value, precision: 4);

        // NaN / out-of-range clamping matches Kotlin PasteProgressbar.
        Assert.Null(SyncProgressListenerBridge.ComputeProgressFraction(new PasteSyncProgressItem(101, float.NaN)));
        Assert.Equal(1.0, SyncProgressListenerBridge.ComputeProgressFraction(new PasteSyncProgressItem(101, 1.5f))!.Value, precision: 4);
        Assert.Equal(0.0, SyncProgressListenerBridge.ComputeProgressFraction(new PasteSyncProgressItem(101, -0.2f))!.Value, precision: 4);

        // Older out-of-order revision is ignored.
        host.LastSyncProgressListener!.OnSnapshot(new SyncProgressSnapshot(
            Revision: 1,
            Items: [new PasteSyncProgressItem(PasteId: 101, Progress: 0.1f)]));
        dispatcher.DrainAll();
        Assert.Equal(0.75f, store.GetSyncProgress(101)!.Progress);

        // Detach cancels subscription and clears active progress.
        store.Detach();
        Assert.True(host.LastSyncProgressSubscription!.Cancelled);
        Assert.Null(store.GetSyncProgress(101));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ImageCardDisplayHelper_ComputesPreRotationExifTransformSizesAndSvgHelpers()
    {
        // EXIF-rotated 90°/270° (raw 1200x600 -> oriented 600x1200): BitmapTransform scales raw axes
        // BEFORE RespectExifOrientation rotates, so ScaledWidth/Height stay 160x80 while output is 80x160.
        var rotated = ImageCardDisplayHelper.ComputeExifTransformSizes(
            rawWidth: 1200,
            rawHeight: 600,
            orientedWidth: 600,
            orientedHeight: 1200,
            maxPixelSize: 160);
        Assert.True(rotated.NeedsScaling);
        Assert.Equal(160u, rotated.TransformScaledWidth);
        Assert.Equal(80u, rotated.TransformScaledHeight);
        Assert.Equal(80, rotated.OutputOrientedWidth);
        Assert.Equal(160, rotated.OutputOrientedHeight);

        // Unrotated landscape (raw 1200x600 == oriented 1200x600): both transform and output are 160x80.
        var unrotated = ImageCardDisplayHelper.ComputeExifTransformSizes(
            rawWidth: 1200,
            rawHeight: 600,
            orientedWidth: 1200,
            orientedHeight: 600,
            maxPixelSize: 160);
        Assert.True(unrotated.NeedsScaling);
        Assert.Equal(160u, unrotated.TransformScaledWidth);
        Assert.Equal(80u, unrotated.TransformScaledHeight);
        Assert.Equal(160, unrotated.OutputOrientedWidth);
        Assert.Equal(80, unrotated.OutputOrientedHeight);

        // Image already within maxPixelSize needs no scaling while preserving rotated output dimensions.
        var fits = ImageCardDisplayHelper.ComputeExifTransformSizes(
            rawWidth: 120,
            rawHeight: 60,
            orientedWidth: 60,
            orientedHeight: 120,
            maxPixelSize: 200);
        Assert.False(fits.NeedsScaling);
        Assert.Equal(120u, fits.TransformScaledWidth);
        Assert.Equal(60u, fits.TransformScaledHeight);
        Assert.Equal(60, fits.OutputOrientedWidth);
        Assert.Equal(120, fits.OutputOrientedHeight);

        // SVG detection.
        Assert.True(ImageCardDisplayHelper.IsSvgFile(@"C:\icons\logo.svg"));
        Assert.True(ImageCardDisplayHelper.IsSvgFile(@"C:\icons\LOGO.SVG"));
        Assert.False(ImageCardDisplayHelper.IsSvgFile(@"C:\icons\logo.png"));
        Assert.False(ImageCardDisplayHelper.IsSvgFile(null));

        // Animation frame delay clamping.
        Assert.Equal(100, ImageCardDisplayHelper.ClampAnimationFrameDelayMs(0));
        Assert.Equal(100, ImageCardDisplayHelper.ClampAnimationFrameDelayMs(-5));
        Assert.Equal(20, ImageCardDisplayHelper.ClampAnimationFrameDelayMs(10));
        Assert.Equal(20, ImageCardDisplayHelper.ClampAnimationFrameDelayMs(20));
        Assert.Equal(125, ImageCardDisplayHelper.ClampAnimationFrameDelayMs(125));

        // BGRA premultiplied canvas compositing (alpha blend + opaque replace + bounds clip).
        var canvas = new byte[2 * 2 * 4];
        // Fill pixel (1, 0) with opaque blue (B=255, G=0, R=0, A=255).
        canvas[4] = 255;
        canvas[7] = 255;
        // 50% premultiplied red 1x1 subframe (B=0, G=0, R=128, A=128).
        var halfRed = new byte[] { 0, 0, 128, 128 };
        ImageCardDisplayHelper.CompositePremultipliedBgraFrame(
            canvas, 2, 2, halfRed, 1, 1, offsetX: 1, offsetY: 0, alphaBlend: true);
        Assert.InRange(canvas[4], 126, 128); // blue attenuated ~50%
        Assert.Equal(128, canvas[6]);        // red added
        Assert.Equal(255, canvas[7]);        // alpha stays opaque

        // Opaque replace overwrites pixel (1, 0) directly and clips safely when offset is out of bounds.
        ImageCardDisplayHelper.CompositePremultipliedBgraFrame(
            canvas, 2, 2, halfRed, 1, 1, offsetX: 1, offsetY: 0, alphaBlend: false);
        Assert.Equal(0, canvas[4]);
        Assert.Equal(128, canvas[6]);
        Assert.Equal(128, canvas[7]);
        ImageCardDisplayHelper.CompositePremultipliedBgraFrame(
            canvas, 2, 2, halfRed, 1, 1, offsetX: -5, offsetY: 10, alphaBlend: true);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void RichTextPreviewHelper_EqualLengthContentChangesProduceDistinctDigestsAndCacheKeys()
    {
        const string boldHtml = "<b>Hello</b>";
        const string italicHtml = "<i>Hello</i>";
        Assert.Equal(boldHtml.Length, italicHtml.Length);

        var boldDigest = RichTextPreviewHelper.ComputeContentDigest(boldHtml, null);
        var italicDigest = RichTextPreviewHelper.ComputeContentDigest(italicHtml, null);
        Assert.NotEqual(boldDigest, italicDigest);
        Assert.Equal(boldDigest, RichTextPreviewHelper.ComputeContentDigest(boldHtml, null));
        Assert.Equal("0", RichTextPreviewHelper.ComputeContentDigest(null, null));

        var boldKey = RichTextPreviewHelper.ComputePreviewCacheKey(42, 12, boldHtml, null);
        var italicKey = RichTextPreviewHelper.ComputePreviewCacheKey(42, 12, italicHtml, null);
        Assert.NotEqual(boldKey, italicKey);

        const string boldRtf = @"{\rtf1 {\b Hi}}";
        const string italicRtf = @"{\rtf1 {\i Hi}}";
        Assert.Equal(boldRtf.Length, italicRtf.Length);
        Assert.NotEqual(
            RichTextPreviewHelper.ComputePreviewCacheKey(42, 15, null, boldRtf),
            RichTextPreviewHelper.ComputePreviewCacheKey(42, 15, null, italicRtf));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ImageCardDisplayHelper_AnimatedFrameSamplingCoversFullTimelineAndPreservesDuration()
    {
        // Short animation within budget: keeps every frame verbatim with clamped delays.
        var shortPlan = ImageCardDisplayHelper.BuildAnimatedFrameSamplingPlan([0, 10, 40, 80], maxKeptFrames: 120);
        Assert.Equal([0, 1, 2, 3], shortPlan.KeptFrameIndices);
        Assert.Equal([100, 20, 40, 80], shortPlan.MergedFrameDelaysMs);

        // Long 130-frame 33ms animation under 120-frame cap: covers 0..129 including final frame
        // and preserves the exact 4290 ms loop duration.
        var delays130 = Enumerable.Repeat(33, 130).ToArray();
        var cap120Plan = ImageCardDisplayHelper.BuildAnimatedFrameSamplingPlan(delays130, maxKeptFrames: 120);
        Assert.Equal(120, cap120Plan.KeptFrameIndices.Length);
        Assert.Equal(0, cap120Plan.KeptFrameIndices[0]);
        Assert.Equal(129, cap120Plan.KeptFrameIndices[^1]);
        Assert.Equal(130 * 33, cap120Plan.MergedFrameDelaysMs.Sum());
        for (var i = 1; i < cap120Plan.KeptFrameIndices.Length; i++)
        {
            Assert.True(cap120Plan.KeptFrameIndices[i] > cap120Plan.KeptFrameIndices[i - 1]);
        }

        // Tight memory budget (e.g. 32 frames at 512x512): still reaches final frame 129 and preserves total duration.
        var cap32Plan = ImageCardDisplayHelper.BuildAnimatedFrameSamplingPlan(delays130, maxKeptFrames: 32);
        Assert.Equal(32, cap32Plan.KeptFrameIndices.Length);
        Assert.Equal(0, cap32Plan.KeptFrameIndices[0]);
        Assert.Equal(129, cap32Plan.KeptFrameIndices[^1]);
        Assert.Equal(130 * 33, cap32Plan.MergedFrameDelaysMs.Sum());
        Assert.Equal(33, cap32Plan.MergedFrameDelaysMs[^1]);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ImageCardDisplayHelper_MetadataChipsSvgDimensionsAndInfoLabelTokensMatchKotlinAndMac()
    {
        // Metadata chips stay separated from externalFolderLabel so folder renders on its own top row.
        var chips = ImageCardDisplayHelper.BuildImageMetadataChips(".webp", 1200, 800, 2048);
        Assert.Equal(["WEBP", "1200 × 800", "2 KB"], chips);

        // SVG root width/height & viewBox header parsing matches macOS ImageMetadataCache.parseSVGDimensions.
        Assert.Equal((256, 128), ImageCardDisplayHelper.ParseSvgDimensions("""<svg width="256px" height="128px" xmlns="http://www.w3.org/2000/svg"></svg>"""));
        Assert.Equal((640, 480), ImageCardDisplayHelper.ParseSvgDimensions("""<svg viewBox="0 0 640 480"></svg>"""));
        Assert.Equal((100, 50), ImageCardDisplayHelper.ParseSvgDimensions("""<svg viewBox="-10,-20 100.4,49.6">"""));
        Assert.Null(ImageCardDisplayHelper.ParseSvgDimensions("not an svg"));
        Assert.Null(ImageCardDisplayHelper.ParseSvgDimensions("""<svg width="0" height="100"></svg>"""));

        // Kotlin ImageInfoLabel.kt + AppUIFont.imageResolutionTextStyle exact tokens.
        Assert.Equal(12.0, ImageCardDisplayHelper.ImageInfoLabelFontSize);
        Assert.Equal(6.0, ImageCardDisplayHelper.ImageInfoLabelCornerRadius);
        Assert.Equal(8.0, ImageCardDisplayHelper.ImageInfoLabelHorizontalPadding);
        Assert.Equal(4.0, ImageCardDisplayHelper.ImageInfoLabelVerticalPadding);
        Assert.Equal(0x8000_0000u, ImageCardDisplayHelper.ImageInfoLabelBackgroundArgb);
        Assert.Equal(0.90, ImageCardDisplayHelper.ImageInfoLabelTextAlpha);
        Assert.Equal(12.0, ImageCardDisplayHelper.ImageInfoLabelBottomMargin);

        // Text card auto-size adapts within Kotlin 15..16 sp on compact search window heights.
        Assert.Equal(15.0, ImageCardDisplayHelper.ResolveTextCardFontSize(new SearchWindowMetrics(250).CardContentHeight));
        Assert.Equal(16.0, ImageCardDisplayHelper.ResolveTextCardFontSize(new SearchWindowMetrics(332).CardContentHeight));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void FallbackCardHeaderStyleAndBadgeMetrics_MatchBetweenFfiAndManagedFallback()
    {
        foreach (var isDark in new[] { false, true })
        {
            var palette = ThemePaletteHelper.Resolve(isDark ? ThemeMode.Dark : ThemeMode.Light, isDark);
            foreach (var kind in Enum.GetValues<PasteKind>())
            {
                var ffi = ThemePaletteHelper.FallbackCardHeaderStyle(kind, isDark);
                var managed = ThemePaletteHelper.CreateFallbackCardHeaderStyle(kind, isDark);
                Assert.Equal(ffi, managed);
                Assert.Equal(ffi.BgBottom, ThemePaletteHelper.HeaderBackgroundArgb(palette, kind));
            }
        }

        var defaultIcon = SearchWindowMetrics.ComputeFallbackHeaderIconMetrics(SearchWindowMetrics.DefaultCardTitleHeight);
        Assert.Equal(defaultIcon, SearchWindowMetrics.CreateFallbackHeaderIconMetrics(SearchWindowMetrics.DefaultCardTitleHeight));
        Assert.Equal(69.0, defaultIcon.SlotWidth);
        Assert.Equal(60.0, defaultIcon.SlotHeight);
        Assert.True(defaultIcon.LeadingInset > 4.0);
        Assert.Equal(32.0, defaultIcon.GlyphSize);
        Assert.Equal(1.0, defaultIcon.BorderWidth);

        var compactH = new SearchWindowMetrics(250).CardTitleHeight;
        var compactIcon = SearchWindowMetrics.ComputeFallbackHeaderIconMetrics(compactH);
        Assert.Equal(compactIcon, SearchWindowMetrics.CreateFallbackHeaderIconMetrics(compactH));
        Assert.Equal(47.0, compactIcon.SlotWidth);
        Assert.Equal(22.0, compactIcon.GlyphSize);

        // Source-colored headers select higher-contrast ink and boost subtitle opacity to >= 4.5:1.
        foreach (var (bg, alpha) in new[] { (0xFF44_A5E5u, 0.85), (0xFF3D_60CCu, 0.78), (0xFF76_7676u, 0.78) })
        {
            var ffiColors = ThemePaletteHelper.SourceCardHeaderTextColors(bg, alpha);
            var managedColors = ThemePaletteHelper.CreateSourceCardHeaderTextColors(bg, alpha);
            Assert.Equal(ffiColors, managedColors);
            Assert.True(CardColorAccessibility.ContrastRatio(ffiColors.TitleColor, bg) >= 4.5);
            Assert.True(CardColorAccessibility.ContrastRatio(ffiColors.SubtitleColor, bg) >= 4.5);
        }
    }
}
