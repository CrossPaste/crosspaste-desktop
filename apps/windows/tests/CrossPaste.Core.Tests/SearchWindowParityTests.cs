using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class SearchWindowParityTests
{
    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SourceIconCropper_SideCardRequestSize_MatchesKotlinFormula()
    {
        // trimFactor = 0.85, cropFactor = 0.76 -> product = 0.646
        // 120 / 0.646 = 185.758 -> 186
        Assert.Equal(186, SourceIconCropper.SideCardRequestSize(120));
        Assert.Equal(1, SourceIconCropper.SideCardRequestSize(0));
        Assert.Equal(1, SourceIconCropper.SideCardRequestSize(-10));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SourceIconCropper_DetectSymmetricTrim_TrimsUniformTransparentPadding()
    {
        const int size = 100;
        var pixels = new byte[size * size * 4];
        // Opaque 80x80 inner square => 10px transparent padding on all 4 sides.
        // marginPx = round(100 * 0.025) = 3, appliedTrim = 10 - 3 = 7 (>= minTrimPx 2).
        for (var y = 10; y < 90; y++)
        {
            for (var x = 10; x < 90; x++)
            {
                var off = (y * size + x) * 4;
                pixels[off] = 200;
                pixels[off + 1] = 100;
                pixels[off + 2] = 50;
                pixels[off + 3] = 255;
            }
        }

        Assert.Equal(7, SourceIconCropper.DetectSymmetricTrim(pixels, size, size));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SourceIconCropper_SideCardCropRect_CropsTop12Bottom12Right12Left0()
    {
        // 100x100 with trim = 0 => left=0, top=12, right=88, bottom=88 => 88x76
        var rect = SourceIconCropper.SideCardCropRect(100, 100, trim: 0);
        Assert.NotNull(rect);
        Assert.Equal(new PixelRect(0, 12, 88, 76), rect.Value);

        // With trim = 10 => trimmed 80x80 => left=10, top=10+10=20, right=90-10=80, bottom=90-10=80 => 70x60
        var trimmed = SourceIconCropper.SideCardCropRect(100, 100, trim: 10);
        Assert.NotNull(trimmed);
        Assert.Equal(new PixelRect(10, 20, 70, 60), trimmed.Value);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SourceIconCropper_SideCardDisplaySize_FillsTitleHeightAndCapsWideIcons()
    {
        // Standard cropped icon (88x76, aspect ~1.158) fills titleHeight=60 -> width ~69.47 <= maxWidth 113.4
        var (w1, h1) = SourceIconCropper.SideCardDisplaySize(88, 76, titleHeight: 60, maxWidth: 113.4);
        Assert.Equal(60.0, h1, precision: 3);
        Assert.Equal(60.0 * (88.0 / 76.0), w1, precision: 3);

        // Panoramic icon (400x100, aspect 4.0) is capped at maxWidth=113.4 -> height scales down proportionally
        var (w2, h2) = SourceIconCropper.SideCardDisplaySize(400, 100, titleHeight: 60, maxWidth: 113.4);
        Assert.Equal(113.4, w2, precision: 3);
        Assert.Equal(113.4 * 0.25, h2, precision: 3);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SourceIconCropper_CropPixels_CopiesExpectedSubRegion()
    {
        const int w = 4;
        const int h = 4;
        var pixels = new byte[w * h * 4];
        // Mark (2, 1) with distinct BGRA bytes
        var targetOff = (1 * w + 2) * 4;
        pixels[targetOff] = 11;
        pixels[targetOff + 1] = 22;
        pixels[targetOff + 2] = 33;
        pixels[targetOff + 3] = 255;

        var cropped = SourceIconCropper.CropPixels(pixels, w, h, new PixelRect(2, 1, 2, 2));
        Assert.Equal(2 * 2 * 4, cropped.Length);
        Assert.Equal((byte)11, cropped[0]);
        Assert.Equal((byte)22, cropped[1]);
        Assert.Equal((byte)33, cropped[2]);
        Assert.Equal((byte)255, cropped[3]);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void IconColorExtractor_ExtractsBlueDominantColorFromBgraIcon()
    {
        const int size = 32;
        var pixels = new byte[size * size * 4];
        // Solid blue (R=35, G=110, B=210, A=255) in BGRA order
        for (var i = 0; i < pixels.Length; i += 4)
        {
            pixels[i] = 210;     // B
            pixels[i + 1] = 110; // G
            pixels[i + 2] = 35;  // R
            pixels[i + 3] = 255; // A
        }

        var argb = IconColorExtractor.ExtractDominantColorArgb(pixels, size, size, isBgra: true, isPremultiplied: true);
        Assert.NotNull(argb);
        var val = argb.Value;
        Assert.Equal(0xFFu, (val >> 24) & 0xFF);
        var r = (int)((val >> 16) & 0xFF);
        var g = (int)((val >> 8) & 0xFF);
        var b = (int)(val & 0xFF);
        // Dominant channel remains blue after HSV enhancement
        Assert.True(b > g && g > r, $"Expected blue-dominant color, got RGB({r},{g},{b})");
    }

    [Fact]
    public void TypeFilterMenuPosition_OpensDirectlyBelowSearchFieldTrailingEdgeAtDefaultHeight()
    {
        var menuHeight = SearchWindowMetrics.TypeFilterMenuHeight(SearchWindowMetrics.FilterTypeChoices.Length);
        Assert.Equal(264.0, menuHeight);

        var (x, y) = SearchWindowMetrics.TypeFilterMenuPosition(
            searchLeft: 660,
            searchTop: 12,
            searchRight: 1260,
            searchBottom: 52,
            rootWidth: 1920,
            rootHeight: SearchWindowMetrics.DefaultHeight,
            menuWidth: 148,
            menuHeight: menuHeight,
            isRightToLeft: false);

        // Trailing-edge aligned: 1260 - 148 = 1112; directly below search field: 52 + 4 = 56
        Assert.Equal(1112.0, x);
        Assert.Equal(56.0, y);
        Assert.True(y + menuHeight <= SearchWindowMetrics.DefaultHeight);
    }

    [Fact]
    public void TypeFilterMenuPosition_FlipsAboveSearchFieldWhenWindowIsCompact()
    {
        var menuHeight = SearchWindowMetrics.TypeFilterMenuHeight(SearchWindowMetrics.FilterTypeChoices.Length);
        var (x, y) = SearchWindowMetrics.TypeFilterMenuPosition(
            searchLeft: 660,
            searchTop: 12,
            searchRight: 1260,
            searchBottom: 52,
            rootWidth: 1920,
            rootHeight: SearchWindowMetrics.MinHeight,
            menuWidth: 148,
            menuHeight: menuHeight,
            isRightToLeft: false);

        Assert.Equal(1112.0, x);
        // Flips above search field: 12 - 264 - 4 = -256
        Assert.Equal(-256.0, y);
    }

    [Fact]
    public void HistoryStore_OpenTypeMenu_ResetsHighlightToSelectedKindInsteadOfCancelledIndex()
    {
        var dispatcher = new ManualUiDispatcher();
        using var store = new HistoryStore(dispatcher);

        // SelectedKind is null ("All", index 0). Simulate moving highlight to Text (index 1) then cancelling.
        store.OpenTypeMenu();
        Assert.True(store.IsTypeMenuOpen);
        Assert.Equal(0, store.HighlightedTypeIndex);

        store.HighlightedTypeIndex = 1;
        store.IsTypeMenuOpen = false;

        // Re-opening must initialize highlight back to active SelectedKind (0), not cancelled 1.
        store.OpenTypeMenu();
        Assert.True(store.IsTypeMenuOpen);
        Assert.Equal(0, store.HighlightedTypeIndex);

        // After selecting Image (index 5), moving to File (index 6) and cancelling, re-opening lands on Image (5).
        var imageIndex = Array.IndexOf(SearchWindowMetrics.FilterTypeChoices, PasteKind.Image);
        Assert.True(imageIndex > 0);
        store.SetSelectedKind(PasteKind.Image);
        store.OpenTypeMenu();
        Assert.Equal(imageIndex, store.HighlightedTypeIndex);

        store.HighlightedTypeIndex = imageIndex + 1;
        store.IsTypeMenuOpen = false;
        store.OpenTypeMenu();
        Assert.Equal(imageIndex, store.HighlightedTypeIndex);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void BottomDockedPixelRect_AvoidsBottomLeftRightAndTopTaskbarsWhenCoverTaskbarIsFalse()
    {
        var monitor = new PixelRect(0, 0, 1920, 1080);

        // Bottom taskbar (48px tall): search window docks directly above it at full width.
        var bottomWork = new PixelRect(0, 0, 1920, 1032);
        var aboveBottom = SearchWindowMetrics.BottomDockedPixelRect(
            monitor, bottomWork, dpiScale: 1.0, searchWindowHeight: 332, coverTaskbar: false);
        Assert.Equal(new PixelRect(0, 1032 - 332, 1920, 332), aboveBottom);

        // Left taskbar (64px wide): search window shifts right by taskbar width and narrows accordingly.
        var leftWork = new PixelRect(64, 0, 1856, 1080);
        var avoidLeft = SearchWindowMetrics.BottomDockedPixelRect(
            monitor, leftWork, dpiScale: 1.0, searchWindowHeight: 332, coverTaskbar: false);
        Assert.Equal(new PixelRect(64, 1080 - 332, 1856, 332), avoidLeft);

        // Right taskbar (64px wide): search window stops before right taskbar.
        var rightWork = new PixelRect(0, 0, 1856, 1080);
        var avoidRight = SearchWindowMetrics.BottomDockedPixelRect(
            monitor, rightWork, dpiScale: 1.0, searchWindowHeight: 332, coverTaskbar: false);
        Assert.Equal(new PixelRect(0, 1080 - 332, 1856, 332), avoidRight);

        // Top taskbar (48px tall): bottom-docked full width is unaffected.
        var topWork = new PixelRect(0, 48, 1920, 1032);
        var withTopTaskbar = SearchWindowMetrics.BottomDockedPixelRect(
            monitor, topWork, dpiScale: 1.0, searchWindowHeight: 332, coverTaskbar: false);
        Assert.Equal(new PixelRect(0, 1080 - 332, 1920, 332), withTopTaskbar);

        // High DPI (150%) on secondary monitor with negative X and bottom taskbar.
        var secondaryMonitor = new PixelRect(-2560, 0, 2560, 1440);
        var secondaryWork = new PixelRect(-2560, 0, 2560, 1368);
        var scaled = SearchWindowMetrics.BottomDockedPixelRect(
            secondaryMonitor, secondaryWork, dpiScale: 1.5, searchWindowHeight: 332, coverTaskbar: false);
        Assert.Equal(new PixelRect(-2560, 1368 - 498, 2560, 498), scaled);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void BottomDockedPixelRect_CoversTaskbarWhenCoverTaskbarIsTrue()
    {
        var monitor = new PixelRect(0, 0, 1920, 1080);
        var bottomWork = new PixelRect(0, 0, 1920, 1032);
        var leftWork = new PixelRect(64, 0, 1856, 1080);

        var coverBottom = SearchWindowMetrics.BottomDockedPixelRect(
            monitor, bottomWork, dpiScale: 1.0, searchWindowHeight: 332, coverTaskbar: true);
        Assert.Equal(new PixelRect(0, 1080 - 332, 1920, 332), coverBottom);

        var coverLeft = SearchWindowMetrics.BottomDockedPixelRect(
            monitor, leftWork, dpiScale: 1.0, searchWindowHeight: 332, coverTaskbar: true);
        Assert.Equal(new PixelRect(0, 1080 - 332, 1920, 332), coverLeft);
    }

    [Fact]
    public void HorizontalScrollbarMetrics_ComputesThumbWidthOffsetAndReverseMapping()
    {
        // Non-scrollable when content fits inside viewport.
        var fits = HorizontalScrollbarMetrics.Calculate(
            contentOffsetX: 0, viewportWidth: 1000, contentWidth: 1000, trackWidth: 992);
        Assert.False(fits.IsScrollable);
        Assert.Equal(0.0, fits.ThumbWidth);

        // Scrollable: viewport 1000, content 4000 -> proportional thumb = 25% of track (250).
        var mid = HorizontalScrollbarMetrics.Calculate(
            contentOffsetX: 1500, viewportWidth: 1000, contentWidth: 4000, trackWidth: 1000);
        Assert.True(mid.IsScrollable);
        Assert.Equal(3000.0, mid.MaxScrollOffset, precision: 3);
        Assert.Equal(250.0, mid.ThumbWidth, precision: 3);
        Assert.Equal(375.0, mid.ThumbOffsetX, precision: 3);

        // Very long strip enforces MinThumbWidth (16).
        var huge = HorizontalScrollbarMetrics.Calculate(
            contentOffsetX: 0, viewportWidth: 500, contentWidth: 100_000, trackWidth: 1000);
        Assert.True(huge.IsScrollable);
        Assert.Equal(HorizontalScrollbarMetrics.MinThumbWidth, huge.ThumbWidth, precision: 3);

        // Reverse drag mapping clamps cleanly to [0, maxScrollOffset].
        Assert.Equal(0.0, HorizontalScrollbarMetrics.ContentOffsetXForThumbOffset(-20, 250, 1000, 3000), precision: 3);
        Assert.Equal(1500.0, HorizontalScrollbarMetrics.ContentOffsetXForThumbOffset(375, 250, 1000, 3000), precision: 3);
        Assert.Equal(3000.0, HorizontalScrollbarMetrics.ContentOffsetXForThumbOffset(900, 250, 1000, 3000), precision: 3);

        // Visibility respects Windows AutoHideScrollBars accessibility setting.
        Assert.False(HorizontalScrollbarMetrics.ShouldShowThumb(
            isScrollable: false, autoHideScrollBars: false, isTemporarilyVisible: true, isHovered: true, isDragging: true));
        Assert.True(HorizontalScrollbarMetrics.ShouldShowThumb(
            isScrollable: true, autoHideScrollBars: false, isTemporarilyVisible: false, isHovered: false, isDragging: false));
        Assert.False(HorizontalScrollbarMetrics.ShouldShowThumb(
            isScrollable: true, autoHideScrollBars: true, isTemporarilyVisible: false, isHovered: false, isDragging: false));
        Assert.True(HorizontalScrollbarMetrics.ShouldShowThumb(
            isScrollable: true, autoHideScrollBars: true, isTemporarilyVisible: true, isHovered: false, isDragging: false));
        Assert.True(HorizontalScrollbarMetrics.ShouldShowThumb(
            isScrollable: true, autoHideScrollBars: true, isTemporarilyVisible: false, isHovered: true, isDragging: false));
        Assert.True(HorizontalScrollbarMetrics.ShouldShowThumb(
            isScrollable: true, autoHideScrollBars: true, isTemporarilyVisible: false, isHovered: false, isDragging: true));
    }

    [Fact]
    public void ShouldDismissSearchWindowOnDeactivate_DismissesForExternalAppsDesktopAndManagementWindow()
    {
        const nint searchHwnd = 0x1000;
        const nint mgmtHwnd = 0x2000;
        const nint popupHwnd = 0x3000;
        const nint externalHwnd = 0x9000;

        // Clicking desktop (0) or external app dismisses the visible search window.
        Assert.True(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true, isQuitting: false, isBubbleVisible: false, isDetailDialogOpen: false,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: 0, isTargetOwnedByCurrentProcess: false));
        Assert.True(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true, isQuitting: false, isBubbleVisible: false, isDetailDialogOpen: false,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: externalHwnd, isTargetOwnedByCurrentProcess: false));

        // Clicking the Management Window also dismisses the Search Window.
        Assert.True(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true, isQuitting: false, isBubbleVisible: false, isDetailDialogOpen: false,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: mgmtHwnd, isTargetOwnedByCurrentProcess: true));

        // In-process popups/flyouts, same window, open Bubble Editor, open detail dialog, or height preview do NOT dismiss.
        Assert.False(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true, isQuitting: false, isBubbleVisible: false, isDetailDialogOpen: false,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: popupHwnd, isTargetOwnedByCurrentProcess: true));
        Assert.False(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true, isQuitting: false, isBubbleVisible: false, isDetailDialogOpen: false,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: searchHwnd, isTargetOwnedByCurrentProcess: true));
        Assert.False(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true, isQuitting: false, isBubbleVisible: true, isDetailDialogOpen: false,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: externalHwnd, isTargetOwnedByCurrentProcess: false));
        Assert.False(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: true, isQuitting: false, isBubbleVisible: false, isDetailDialogOpen: true,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: externalHwnd, isTargetOwnedByCurrentProcess: false));
        Assert.False(SearchWindowMetrics.ShouldDismissSearchWindowOnDeactivate(
            isPanelVisible: false, isQuitting: false, isBubbleVisible: false, isDetailDialogOpen: false,
            searchHwnd, mgmtHwnd, effectiveTargetHwnd: externalHwnd, isTargetOwnedByCurrentProcess: false));
    }

    [Fact]
    public void ThemeModeSliderMetrics_MatchesKotlinAndMacGeometry()
    {
        Assert.Equal(46.0, ThemeModeSliderMetrics.CellWidth);
        Assert.Equal(28.0, ThemeModeSliderMetrics.ThumbHeight);
        Assert.Equal(2.0, ThemeModeSliderMetrics.TrackPadding);
        Assert.Equal(142.0, ThemeModeSliderMetrics.TrackWidth);
        Assert.Equal(32.0, ThemeModeSliderMetrics.TrackHeight);

        Assert.Equal(0, ThemeModeSliderMetrics.IndexOf(ThemeMode.Light));
        Assert.Equal(1, ThemeModeSliderMetrics.IndexOf(ThemeMode.System));
        Assert.Equal(2, ThemeModeSliderMetrics.IndexOf(ThemeMode.Dark));

        Assert.Equal(0.0, ThemeModeSliderMetrics.ThumbOffsetX(ThemeMode.Light));
        Assert.Equal(46.0, ThemeModeSliderMetrics.ThumbOffsetX(ThemeMode.System));
        Assert.Equal(92.0, ThemeModeSliderMetrics.ThumbOffsetX(ThemeMode.Dark));
    }

    [Fact]
    public void PreviousAppFocusTracker_IgnoresTaskbarTrayOverflowAndOwnWindowsButKeepsBrowser()
    {
        const nint browserHwnd = 0x1001;
        const nint trayHwnd = 0x2001;
        const nint secondaryTrayHwnd = 0x2002;
        const nint win10OverflowHwnd = 0x2003;
        const nint win11OverflowHwnd = 0x2004;
        const nint trayChildHwnd = 0x2005;
        const nint ownSearchHwnd = 0x3001;
        const nint hiddenHwnd = 0x4001;
        const nint minimizedHwnd = 0x4002;

        var browserInfo = new ForegroundWindowInfo(browserHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "Chrome_WidgetWin_1");
        var trayInfo = new ForegroundWindowInfo(trayHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "Shell_TrayWnd");
        var secondaryTrayInfo = new ForegroundWindowInfo(secondaryTrayHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "Shell_SecondaryTrayWnd");
        var win10OverflowInfo = new ForegroundWindowInfo(win10OverflowHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "NotifyIconOverflowWindow");
        var win11OverflowInfo = new ForegroundWindowInfo(win11OverflowHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "TopLevelWindowForOverflowXamlIsland");
        var trayChildInfo = new ForegroundWindowInfo(trayChildHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "Windows.UI.Input.InputSite.WindowClass", RootClassName: "Shell_TrayWnd");
        var ownInfo = new ForegroundWindowInfo(ownSearchHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: true, ClassName: "WinUIDesktopWin32WindowClass");
        var hiddenInfo = new ForegroundWindowInfo(hiddenHwnd, IsWindow: true, IsVisible: false, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "Notepad");
        var minimizedInfo = new ForegroundWindowInfo(minimizedHwnd, IsWindow: true, IsVisible: true, IsIconic: true, IsOwnedByCurrentProcess: false, ClassName: "Notepad");

        var tracker = new PreviousAppFocusTracker();

        // User focuses browser input box.
        Assert.True(tracker.RecordForeground(browserInfo));
        Assert.Equal(browserHwnd, tracker.LastTargetHwnd);

        // User clicks taskbar / system tray / overflow flyout / CrossPaste's own window.
        Assert.False(tracker.RecordForeground(trayInfo));
        Assert.False(tracker.RecordForeground(secondaryTrayInfo));
        Assert.False(tracker.RecordForeground(win10OverflowInfo));
        Assert.False(tracker.RecordForeground(win11OverflowInfo));
        Assert.False(tracker.RecordForeground(trayChildInfo));
        Assert.False(tracker.RecordForeground(ownInfo));
        Assert.False(tracker.RecordForeground(hiddenInfo));
        Assert.False(tracker.RecordForeground(minimizedInfo));

        // Recorded paste target remains the browser.
        Assert.Equal(browserHwnd, tracker.LastTargetHwnd);

        // Opening Search Window while taskbar holds foreground resolves back to the browser.
        var resolved = tracker.ResolveTargetForPanelOpen(
            trayInfo,
            hwnd => hwnd == browserHwnd ? browserInfo : default);
        Assert.Equal(browserHwnd, resolved);
    }

    [Fact]
    public void PreviousAppFocusTracker_AcceptsFileExplorerAndClearsClosedTargetOnPanelOpen()
    {
        const nint explorerFileWindowHwnd = 0x5001;
        const nint editorHwnd = 0x5002;
        const nint trayHwnd = 0x5003;

        var fileExplorerInfo = new ForegroundWindowInfo(explorerFileWindowHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "CabinetWClass");
        var editorInfo = new ForegroundWindowInfo(editorHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "Notepad");
        var trayInfo = new ForegroundWindowInfo(trayHwnd, IsWindow: true, IsVisible: true, IsIconic: false, IsOwnedByCurrentProcess: false, ClassName: "Shell_TrayWnd");

        var tracker = new PreviousAppFocusTracker();

        // Real File Explorer windows (CabinetWClass) remain valid paste targets.
        Assert.True(tracker.RecordForeground(fileExplorerInfo));
        Assert.Equal(explorerFileWindowHwnd, tracker.LastTargetHwnd);

        // Opening via global shortcut while another eligible window is live updates the target immediately.
        var resolvedEditor = tracker.ResolveTargetForPanelOpen(
            editorInfo,
            _ => fileExplorerInfo);
        Assert.Equal(editorHwnd, resolvedEditor);
        Assert.Equal(editorHwnd, tracker.LastTargetHwnd);

        // If the previously recorded target window was closed before clicking the tray icon, return 0.
        var closedEditorInfo = editorInfo with { IsWindow = false, IsVisible = false };
        var resolvedAfterClose = tracker.ResolveTargetForPanelOpen(
            trayInfo,
            _ => closedEditorInfo);
        Assert.Equal(0, resolvedAfterClose);
        Assert.Equal(0, tracker.LastTargetHwnd);
    }

    [Fact]
    public void PreviousAppFocusTracker_IsTargetForeground_RequiresExactHandleOrSharedRootOwner()
    {
        const uint ownPid = 100;
        const uint browserPid = 200;
        const uint explorerPid = 300;
        const nint browserMainHwnd = 0x1100;
        const nint browserOwnedDialogHwnd = 0x1101;
        const nint secondBrowserWindowHwnd = 0x1200;
        const nint fileExplorerDirAHwnd = 0x2100;
        const nint fileExplorerDirBHwnd = 0x2200;
        const nint taskbarHwnd = 0x2300;
        const nint ownHwnd = 0x3100;

        // Exact handle match.
        Assert.True(PreviousAppFocusTracker.IsTargetForeground(
            browserMainHwnd, browserMainHwnd, browserPid,
            browserMainHwnd, browserMainHwnd, browserPid,
            ownPid, "Chrome_WidgetWin_1"));

        // Owned dialog sharing the target's GA_ROOTOWNER in the same process is accepted.
        Assert.True(PreviousAppFocusTracker.IsTargetForeground(
            browserMainHwnd, browserMainHwnd, browserPid,
            browserOwnedDialogHwnd, browserMainHwnd, browserPid,
            ownPid, "#32770"));

        // Independent sibling top-level window of the same process (e.g. second File Explorer
        // folder window or second browser window) has its own GA_ROOTOWNER and MUST be rejected.
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            fileExplorerDirAHwnd, fileExplorerDirAHwnd, explorerPid,
            fileExplorerDirBHwnd, fileExplorerDirBHwnd, explorerPid,
            ownPid, "CabinetWClass"));
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            browserMainHwnd, browserMainHwnd, browserPid,
            secondBrowserWindowHwnd, secondBrowserWindowHwnd, browserPid,
            ownPid, "Chrome_WidgetWin_1"));

        // Cross-process window claiming the same root owner must still be rejected.
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            browserMainHwnd, browserMainHwnd, browserPid,
            browserOwnedDialogHwnd, browserMainHwnd, explorerPid,
            ownPid, "#32770"));

        // Taskbar and its child windows never satisfy target focus even if sharing explorer PID.
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            fileExplorerDirAHwnd, fileExplorerDirAHwnd, explorerPid,
            taskbarHwnd, taskbarHwnd, explorerPid,
            ownPid, "Shell_TrayWnd"));
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            fileExplorerDirAHwnd, fileExplorerDirAHwnd, explorerPid,
            0x2301, fileExplorerDirAHwnd, explorerPid,
            ownPid, "MSTaskSwWClass", "Shell_TrayWnd"));

        // Own process, zero root owner, or zero handles never satisfy target focus.
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            browserMainHwnd, browserMainHwnd, browserPid,
            ownHwnd, ownHwnd, ownPid,
            ownPid, "WinUIDesktopWin32WindowClass"));
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            browserMainHwnd, 0, browserPid,
            browserOwnedDialogHwnd, 0, browserPid,
            ownPid, "#32770"));
        Assert.False(PreviousAppFocusTracker.IsTargetForeground(
            0, 0, 0,
            browserMainHwnd, browserMainHwnd, browserPid,
            ownPid, "Chrome_WidgetWin_1"));
    }

    [Fact]
    public void AnimatedSegmentedControlMetrics_MatchesKotlinAndMacTokens()
    {
        Assert.Equal(12.0, AnimatedSegmentedControlMetrics.TrackCornerRadius);
        Assert.Equal(4.0, AnimatedSegmentedControlMetrics.TrackPadding);
        Assert.Equal(8.0, AnimatedSegmentedControlMetrics.IndicatorCornerRadius);
        Assert.Equal(16.0, AnimatedSegmentedControlMetrics.ItemHorizontalPadding);
        Assert.Equal(8.0, AnimatedSegmentedControlMetrics.ItemVerticalPadding);
        Assert.Equal(12.0, AnimatedSegmentedControlMetrics.LabelFontSize);
        Assert.Equal(0.08, AnimatedSegmentedControlMetrics.HoverFillOpacity);

        Assert.True(AnimatedSegmentedControlMetrics.UsesGeometricSlide(animationsEnabled: true));
        Assert.False(AnimatedSegmentedControlMetrics.UsesGeometricSlide(animationsEnabled: false));
        Assert.Equal(AnimatedSegmentedControlMetrics.SlideDurationMs, AnimatedSegmentedControlMetrics.EffectiveAnimationDurationMs(true));
        Assert.Equal(0, AnimatedSegmentedControlMetrics.EffectiveAnimationDurationMs(false));
    }

    [Fact]
    public void AnimatedSegmentedControlMetrics_ComputesVariableWidthIndicatorGeometry()
    {
        // Variable segment widths such as "All" (48) vs "Tagged" (76) or "HTTP" (62) vs "SOCKS" (72).
        double[] widths = [48.0, 76.0, 64.0];

        var first = AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry(widths, 0, 32.0);
        Assert.Equal(new SegmentedIndicatorGeometry(OffsetX: 0.0, Width: 48.0, Height: 32.0), first);

        var second = AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry(widths, 1, 32.0);
        Assert.Equal(new SegmentedIndicatorGeometry(OffsetX: 48.0, Width: 76.0, Height: 32.0), second);

        var third = AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry(widths, 2, 32.0);
        Assert.Equal(new SegmentedIndicatorGeometry(OffsetX: 124.0, Width: 64.0, Height: 32.0), third);

        // Invalid indices and empty/null lists safely yield null.
        Assert.Null(AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry(null, 0, 32.0));
        Assert.Null(AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry([], 0, 32.0));
        Assert.Null(AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry(widths, -1, 32.0));
        Assert.Null(AnimatedSegmentedControlMetrics.ComputeIndicatorGeometry(widths, 3, 32.0));

        // Index clamping handles empty and out-of-range inputs cleanly.
        Assert.Equal(-1, AnimatedSegmentedControlMetrics.ClampSelectedIndex(0, 0));
        Assert.Equal(0, AnimatedSegmentedControlMetrics.ClampSelectedIndex(-5, 2));
        Assert.Equal(1, AnimatedSegmentedControlMetrics.ClampSelectedIndex(9, 2));
    }

    [Fact]
    public void CardStripViewportAnchor_MatchesKotlinPrependAnchoringAndFilterReset()
    {
        long[] prev = [10, 9, 8];
        long[] prependedOne = [11, 10, 9, 8];
        long[] prependedTwo = [12, 11, 10, 9, 8];
        long[] appended = [10, 9, 8, 7];
        long[] deletedFirst = [9, 8];

        // Query/filter change always resets to 0.
        Assert.Equal(0.0, CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            prev, deletedFirst, generationChanged: true, currentHorizontalOffset: 800, cardSize: 252));

        // Prepending while pinned at start keeps scroll pinned at 0.
        Assert.Equal(0.0, CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            prev, prependedOne, generationChanged: false, currentHorizontalOffset: 0, cardSize: 252));

        // Prepending while scrolled away preserves exact visible card anchor (+N * stride).
        Assert.Equal(500.0 + 268.0, CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            prev, prependedOne, generationChanged: false, currentHorizontalOffset: 500, cardSize: 252));
        Assert.Equal(500.0 + 2 * 268.0, CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            prev, prependedTwo, generationChanged: false, currentHorizontalOffset: 500, cardSize: 252));

        // Appending older pages or deleting the first item does not trigger prepend shift.
        Assert.Null(CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            prev, appended, generationChanged: false, currentHorizontalOffset: 500, cardSize: 252));
        Assert.Null(CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            prev, deletedFirst, generationChanged: false, currentHorizontalOffset: 500, cardSize: 252));
    }

    [Fact]
    public void ToStartViewMetricsAndTagChipLipDepth_MatchKotlinAndMac()
    {
        Assert.Equal(36.0, SearchWindowMetrics.ToStartButtonSize);
        Assert.Equal(20.0, SearchWindowMetrics.ToStartIconSize);
        Assert.Equal(32.0, SearchWindowMetrics.ToStartEndMargin);
        Assert.Equal(48.0, SearchWindowMetrics.ToStartBottomMargin);
        Assert.Equal(0.5, SearchWindowMetrics.ToStartIdleOpacity);
        Assert.Equal(1.0, SearchWindowMetrics.ToStartHoverOpacity);

        // 1920px viewport with 268px stride => 7 visible cards => threshold 21 cards (5628px).
        Assert.False(CardStripViewportAnchor.ShouldShowToStart(horizontalOffset: 20 * 268.0, viewportWidth: 1920, cardSize: 252));
        Assert.True(CardStripViewportAnchor.ShouldShowToStart(horizontalOffset: 21 * 268.0, viewportWidth: 1920, cardSize: 252));

        Assert.Equal(0.0, TagChipPalette.LipDepth(TagChipEdge.Rest));
        Assert.Equal(1.0, TagChipPalette.LipDepth(TagChipEdge.Hovered));
        Assert.Equal(1.0, TagChipPalette.LipDepth(TagChipEdge.Selected));
    }

    [Fact]
    public void HistoryStore_ClearFilters_ResetsSearchKindAndTagInSingleGeneration()
    {
        var dispatcher = new ManualUiDispatcher();
        var store = new HistoryStore(dispatcher);
        Assert.False(store.HasActiveFilters);

        store.UpdateSearchText("hello");
        store.SetSelectedKind(PasteKind.Image);
        store.ToggleTagFilter(7);
        Assert.True(store.HasActiveFilters);
        var genBefore = store.CurrentGeneration;

        store.ClearFilters();
        Assert.False(store.HasActiveFilters);
        Assert.Equal(string.Empty, store.SearchText);
        Assert.Null(store.SelectedKind);
        Assert.Null(store.SelectedTagId);
        Assert.Equal(genBefore + 1, store.CurrentGeneration);
    }

    private static PasteCardViewModel MakeParityCard(long id, string preview) =>
        new(
            Id: id,
            CreatedAtMs: 1_700_000_000_000 + id,
            Kind: PasteKind.Text,
            Preview: preview,
            Title: null,
            SourceApp: "Notepad",
            SourceIconPath: null,
            ThumbnailPath: null,
            ColorArgb: null,
            FileCount: null,
            CharCount: (uint)preview.Length,
            UrlTitle: null,
            UrlRaw: null,
            PrimaryFileName: null,
            PrimaryFilePath: null,
            ExternalFolderName: null,
            IsRefFiles: false,
            ImageWidth: null,
            ImageHeight: null,
            RichBackgroundArgb: null,
            RichPreviewHtml: null,
            RichPreviewRtf: null,
            SizeBytes: preview.Length,
            Favorite: false,
            IsRemote: false,
            IsLoading: false);

    [Fact]
    public async Task HistoryStore_LoadMoreError_PausesAutoRetryAndPreservesErrorUntilExplicitRetryOrQueryChange()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        var cursor = new HistoryCursor(CreatedAtMs: 1_700_000_000_002, Id: 2);
        var queryCalls = 0;
        var shouldFail = true;
        host.OnQueryPage = query =>
        {
            queryCalls++;
            if (shouldFail)
            {
                throw new InvalidOperationException("simulated history page read failure");
            }
            return new HistorySnapshot(
                Revision: 2,
                QueryGeneration: query.Generation,
                Items: [MakeParityCard(1, "older")],
                NextCursor: null,
                HasMore: false);
        };

        using var store = new HistoryStore(dispatcher);
        store.Attach(host);
        dispatcher.DrainAll();

        var observedErrors = new List<string>();
        store.StateChanged += () =>
        {
            // Simulate MainWindow.OnHistoryStateChanged running CheckAutoPagination before reading LastError.
            _ = store.LoadMoreAsync(allowRetryFailedCursor: false);
            if (!string.IsNullOrEmpty(store.LastError))
            {
                observedErrors.Add(store.LastError);
            }
        };

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: store.CurrentGeneration,
            Items: [MakeParityCard(3, "newest"), MakeParityCard(2, "second")],
            NextCursor: cursor,
            HasMore: true));
        dispatcher.DrainAll();

        // First auto-load was triggered by the snapshot notification above and failed.
        var deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsLoadingMore && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();

        Assert.Equal(1, queryCalls);
        Assert.True(store.IsAutoLoadMorePaused);
        Assert.Contains("simulated history page read failure", store.LastError);
        Assert.NotEmpty(observedErrors);

        // Subsequent auto-pagination checks on the same cursor remain paused without retrying.
        await store.LoadMoreAsync(allowRetryFailedCursor: false);
        dispatcher.DrainAll();
        Assert.Equal(1, queryCalls);
        Assert.True(store.IsAutoLoadMorePaused);

        // An explicit retry clears the pause and loads the next page cleanly.
        shouldFail = false;
        await store.LoadMoreAsync(allowRetryFailedCursor: true);
        deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsLoadingMore && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();

        Assert.Equal(2, queryCalls);
        Assert.False(store.IsAutoLoadMorePaused);
        Assert.Null(store.LastError);
        Assert.Equal(3, store.Items.Count);
        Assert.Equal(1, store.Items[2].Id);
    }

    [Fact]
    public void HistoryStore_ApplyLiveSnapshot_ResetsSelectionOnGenerationChangeAndPreservesWithinGeneration()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var store = new HistoryStore(dispatcher);
        store.Attach(host);
        dispatcher.DrainAll();

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: store.CurrentGeneration,
            Items: [MakeParityCard(10, "a"), MakeParityCard(9, "b"), MakeParityCard(8, "c")],
            NextCursor: null,
            HasMore: false));
        dispatcher.DrainAll();

        // Select a card further down the strip.
        store.ClickCard(8, isShiftPressed: false);
        Assert.Equal(8, store.SelectedPasteId);
        Assert.Equal(8, store.PrimaryScrollTargetPasteId);

        // Same-generation live refresh preserves the selected ID even when a new card prepends.
        host.LastListener.OnSnapshot(new HistorySnapshot(
            Revision: 2,
            QueryGeneration: store.CurrentGeneration,
            Items: [MakeParityCard(11, "new"), MakeParityCard(10, "a"), MakeParityCard(9, "b"), MakeParityCard(8, "c")],
            NextCursor: null,
            HasMore: false));
        dispatcher.DrainAll();

        Assert.Equal(8, store.SelectedPasteId);
        Assert.Equal(8, store.PrimaryScrollTargetPasteId);

        // Query/filter change (new generation) resets selection to the first match even if old selection still matches.
        store.UpdateSearchText("match");
        host.LastListener.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: store.CurrentGeneration,
            Items: [MakeParityCard(9, "match b"), MakeParityCard(8, "match c")],
            NextCursor: null,
            HasMore: false));
        dispatcher.DrainAll();

        Assert.Equal(9, store.SelectedPasteId);
        Assert.Equal(9, store.PrimaryScrollTargetPasteId);
    }

    [Fact]
    public void HistoryStore_DeletingSelectedCardSelectsAdjacentNeighborWithoutRequestingScrollJump()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var store = new HistoryStore(dispatcher);
        store.Attach(host);
        dispatcher.DrainAll();

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: store.CurrentGeneration,
            Items: [MakeParityCard(10, "a"), MakeParityCard(9, "b"), MakeParityCard(8, "c"), MakeParityCard(7, "d")],
            NextCursor: null,
            HasMore: false));
        dispatcher.DrainAll();

        // Select card 8 (index 2).
        store.ClickCard(8, isShiftPressed: false);
        var tokenBeforeDelete = store.SelectionScrollToken;

        // Delete card 8 -> card 7 slides into index 2 and becomes selected; SelectionScrollToken stays unchanged.
        host.LastListener.OnSnapshot(new HistorySnapshot(
            Revision: 2,
            QueryGeneration: store.CurrentGeneration,
            Items: [MakeParityCard(10, "a"), MakeParityCard(9, "b"), MakeParityCard(7, "d")],
            NextCursor: null,
            HasMore: false));
        dispatcher.DrainAll();

        Assert.Equal(7, store.SelectedPasteId);
        Assert.Equal(tokenBeforeDelete, store.SelectionScrollToken);

        // Delete the trailing selected card 7 (index 2) -> falls back to new last card 9 (index 1).
        host.LastListener.OnSnapshot(new HistorySnapshot(
            Revision: 3,
            QueryGeneration: store.CurrentGeneration,
            Items: [MakeParityCard(10, "a"), MakeParityCard(9, "b")],
            NextCursor: null,
            HasMore: false));
        dispatcher.DrainAll();

        Assert.Equal(9, store.SelectedPasteId);
        Assert.Equal(tokenBeforeDelete, store.SelectionScrollToken);

        // Explicit arrow navigation increments SelectionScrollToken so the strip scrolls if needed.
        store.MoveSelection(-1);
        Assert.Equal(10, store.SelectedPasteId);
        Assert.Equal(tokenBeforeDelete + 1, store.SelectionScrollToken);
    }

    [Fact]
    public void CardStripViewportAnchor_ComputeRemovalSlideShifts_OnlyShiftsCardsAfterDeletedSlot()
    {
        var stride = 252.0 + SearchWindowMetrics.Padding;

        // Deleting card 30 (index 2) shifts only cards after index 2 (40, 50) by +1 stride.
        var shifts = CardStripViewportAnchor.ComputeRemovalSlideShifts(
            previousIds: [10, 20, 30, 40, 50],
            nextIds: [10, 20, 40, 50],
            generationChanged: false,
            cardSize: 252);
        Assert.False(shifts.ContainsKey(10));
        Assert.False(shifts.ContainsKey(20));
        Assert.Equal(stride, shifts[40]);
        Assert.Equal(stride, shifts[50]);

        // Newly refilled trailing card (60) entering from the right also slides by +1 stride.
        var refilled = CardStripViewportAnchor.ComputeRemovalSlideShifts(
            previousIds: [10, 20, 30],
            nextIds: [10, 30, 60],
            generationChanged: false,
            cardSize: 252);
        Assert.False(refilled.ContainsKey(10));
        Assert.Equal(stride, refilled[30]);
        Assert.Equal(stride, refilled[60]);

        // Prepends and query/filter changes never produce removal slide shifts.
        Assert.Empty(CardStripViewportAnchor.ComputeRemovalSlideShifts(
            previousIds: [10, 20],
            nextIds: [99, 10, 20],
            generationChanged: false,
            cardSize: 252));
        Assert.Empty(CardStripViewportAnchor.ComputeRemovalSlideShifts(
            previousIds: [10, 20, 30],
            nextIds: [10, 30],
            generationChanged: true,
            cardSize: 252));
    }

    [Fact]
    public async Task HistoryStore_DeletingSelectedCardOnSecondPagePreservesLoadedPagesAndSelectsAdjacentNeighbor()
    {
        var dispatcher = new ManualUiDispatcher();
        // 8 descending rows: IDs 8 down to 1 with pageLimit = 3 (page 1 = [8,7,6], page 2 = [5,4,3], page 3 = [2,1]).
        var dbRows = Enumerable.Range(1, 8)
            .Reverse()
            .Select(id => MakeParityCard(id, $"item {id}"))
            .ToList();

        HistorySnapshot QueryRows(HistoryQuery query, ulong revision)
        {
            IEnumerable<PasteCardViewModel> filtered = dbRows;
            if (query.After is HistoryCursor cursor)
            {
                filtered = filtered.Where(item =>
                    item.CreatedAtMs < cursor.CreatedAtMs
                    || (item.CreatedAtMs == cursor.CreatedAtMs && item.Id < cursor.Id));
            }
            var list = filtered.ToList();
            var limit = (int)query.Limit;
            var pageItems = list.Take(limit).ToArray();
            var hasMore = list.Count > limit;
            var nextCursor = hasMore && pageItems.Length > 0
                ? new HistoryCursor(pageItems[^1].CreatedAtMs, pageItems[^1].Id)
                : null;
            return new HistorySnapshot(revision, query.Generation, pageItems, nextCursor, hasMore);
        }

        var host = new FakeHost
        {
            OnQueryPage = query => QueryRows(query, revision: 1),
        };
        using var store = new HistoryStore(dispatcher, pageLimit: 3);
        store.Attach(host);
        dispatcher.DrainAll();

        // Deliver initial page 1 ([8, 7, 6]).
        host.LastListener!.OnSnapshot(QueryRows(
            new HistoryQuery(store.CurrentGeneration, string.Empty, Array.Empty<PasteKind>(), null, null, 3, null),
            revision: 1));
        dispatcher.DrainAll();
        Assert.Equal([8L, 7L, 6L], store.Items.Select(i => i.Id).ToArray());

        // Load page 2 ([5, 4, 3]) -> total [8, 7, 6, 5, 4, 3].
        await store.LoadMoreAsync();
        var deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsLoadingMore && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();
        Assert.Equal([8L, 7L, 6L, 5L, 4L, 3L], store.Items.Select(i => i.Id).ToArray());

        // Select card 4 (index 4, on page 2) and delete it.
        store.ClickCard(4, isShiftPressed: false);
        var tokenBeforeDelete = store.SelectionScrollToken;
        dbRows.RemoveAll(card => card.Id == 4);

        // Live subscription emits page 1 ([8, 7, 6]); extra pages must NOT be truncated back to page 1.
        host.LastListener.OnSnapshot(QueryRows(
            new HistoryQuery(store.CurrentGeneration, string.Empty, Array.Empty<PasteKind>(), null, null, 3, null),
            revision: 2));
        dispatcher.DrainAll();
        Assert.Equal(6, store.Items.Count);

        // Wait for the background tail refresh to reconcile page 2 -> [8, 7, 6, 5, 3, 2].
        deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsRefreshingTail && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();

        Assert.Equal([8L, 7L, 6L, 5L, 3L, 2L], store.Items.Select(i => i.Id).ToArray());
        Assert.Equal(3L, store.SelectedPasteId);
        Assert.Equal(tokenBeforeDelete, store.SelectionScrollToken);
        Assert.True(store.HasMore);

        // Now delete card 7 (index 1, on page 1) while page 2 is loaded -> contiguous [8, 6, 5, 3, 2, 1].
        store.ClickCard(7, isShiftPressed: false);
        var tokenBeforePage1Delete = store.SelectionScrollToken;
        dbRows.RemoveAll(card => card.Id == 7);

        host.LastListener.OnSnapshot(QueryRows(
            new HistoryQuery(store.CurrentGeneration, string.Empty, Array.Empty<PasteKind>(), null, null, 3, null),
            revision: 3));
        dispatcher.DrainAll();

        // Adjacent neighbor 6 is selected immediately and extra pages remain contiguous.
        Assert.Equal(6L, store.SelectedPasteId);
        Assert.Equal(tokenBeforePage1Delete, store.SelectionScrollToken);
        Assert.Equal([8L, 6L, 5L, 3L, 2L], store.Items.Select(i => i.Id).ToArray());

        deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsRefreshingTail && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();

        Assert.Equal([8L, 6L, 5L, 3L, 2L], store.Items.Select(i => i.Id).ToArray());
        Assert.Equal(6L, store.SelectedPasteId);
        Assert.Equal(tokenBeforePage1Delete, store.SelectionScrollToken);
        Assert.True(store.HasMore);

        // Subsequent LoadMoreAsync uses the reconciled cursor after ID 2 and appends remaining ID 1.
        await store.LoadMoreAsync();
        deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsLoadingMore && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();

        Assert.Equal([8L, 6L, 5L, 3L, 2L, 1L], store.Items.Select(i => i.Id).ToArray());
        Assert.Equal(6L, store.SelectedPasteId);
        Assert.False(store.HasMore);
    }

    [Fact]
    public async Task HistoryStore_TailRefreshFailureOnLastPageSurfacesRetryableErrorAndRecoversOnManualRetry()
    {
        var dispatcher = new ManualUiDispatcher();
        // 6 descending rows with pageLimit = 3 -> page 1 = [6,5,4], last page 2 = [3,2,1] (HasMore = false).
        var dbRows = Enumerable.Range(1, 6)
            .Reverse()
            .Select(id => MakeParityCard(id, $"item {id}"))
            .ToList();
        var failTailQuery = false;
        var queryCalls = 0;

        HistorySnapshot QueryRows(HistoryQuery query, ulong revision)
        {
            IEnumerable<PasteCardViewModel> filtered = dbRows;
            if (query.After is HistoryCursor cursor)
            {
                filtered = filtered.Where(item =>
                    item.CreatedAtMs < cursor.CreatedAtMs
                    || (item.CreatedAtMs == cursor.CreatedAtMs && item.Id < cursor.Id));
            }
            var list = filtered.ToList();
            var limit = (int)query.Limit;
            var pageItems = list.Take(limit).ToArray();
            var hasMore = list.Count > limit;
            var nextCursor = hasMore && pageItems.Length > 0
                ? new HistoryCursor(pageItems[^1].CreatedAtMs, pageItems[^1].Id)
                : null;
            return new HistorySnapshot(revision, query.Generation, pageItems, nextCursor, hasMore);
        }

        var host = new FakeHost
        {
            OnQueryPage = query =>
            {
                queryCalls++;
                if (failTailQuery)
                {
                    throw new InvalidOperationException("simulated tail refresh failure");
                }
                return QueryRows(query, revision: 1);
            },
        };
        using var store = new HistoryStore(dispatcher, pageLimit: 3);
        store.Attach(host);
        dispatcher.DrainAll();

        // Load page 1 ([6, 5, 4]) and final page 2 ([3, 2, 1]) so HasMore becomes false and NextCursor is null.
        host.LastListener!.OnSnapshot(QueryRows(
            new HistoryQuery(store.CurrentGeneration, string.Empty, Array.Empty<PasteKind>(), null, null, 3, null),
            revision: 1));
        dispatcher.DrainAll();

        await store.LoadMoreAsync();
        var deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsLoadingMore && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();
        Assert.Equal([6L, 5L, 4L, 3L, 2L, 1L], store.Items.Select(i => i.Id).ToArray());
        Assert.False(store.HasMore);
        Assert.Null(store.NextCursor);

        // Select card 2 (index 4, on the exhausted last page), delete it, and simulate tail-refresh failure.
        store.ClickCard(2, isShiftPressed: false);
        var tokenBeforeDelete = store.SelectionScrollToken;
        dbRows.RemoveAll(card => card.Id == 2);
        failTailQuery = true;

        host.LastListener.OnSnapshot(QueryRows(
            new HistoryQuery(store.CurrentGeneration, string.Empty, Array.Empty<PasteKind>(), null, null, 3, null),
            revision: 2));
        deadline = DateTime.UtcNow.AddSeconds(5);
        while ((store.IsRefreshingTail || string.IsNullOrEmpty(store.LastError)) && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();

        // Failure must surface LastError and IsAutoLoadMorePaused so MainWindow displays the Retry banner.
        Assert.Contains("simulated tail refresh failure", store.LastError);
        Assert.True(store.IsAutoLoadMorePaused);
        Assert.False(store.HasMore);

        // Passive auto-pagination must NOT tight-loop retry the failed tail refresh.
        var callsAfterFailure = queryCalls;
        await store.LoadMoreAsync(allowRetryFailedCursor: false);
        dispatcher.DrainAll();
        Assert.Equal(callsAfterFailure, queryCalls);
        Assert.True(store.IsAutoLoadMorePaused);

        // Explicit Retry (even with HasMore == false and NextCursor == null) re-runs the tail refresh and recovers.
        failTailQuery = false;
        await store.LoadMoreAsync(allowRetryFailedCursor: true);
        deadline = DateTime.UtcNow.AddSeconds(5);
        while (store.IsRefreshingTail && DateTime.UtcNow < deadline)
        {
            dispatcher.DrainAll();
            await Task.Delay(10);
        }
        dispatcher.DrainAll();

        Assert.Null(store.LastError);
        Assert.False(store.IsAutoLoadMorePaused);
        Assert.Equal([6L, 5L, 4L, 3L, 1L], store.Items.Select(i => i.Id).ToArray());
        Assert.Equal(1L, store.SelectedPasteId);
        Assert.Equal(tokenBeforeDelete, store.SelectionScrollToken);
        Assert.False(store.HasMore);
    }
}
