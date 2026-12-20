@testable import CrossPasteCore
import CrossPasteFFI
import SwiftUI
import XCTest

final class CrossPasteThemeTests: XCTestCase {
    func testLightAndDarkPalettesMatchKotlinTokens() {
        let light = CrossPasteTheme.light
        XCTAssertFalse(light.isDark)
        XCTAssertEqual(light.palette.ui.contentBackground, 0xFFF6_F7F8)
        XCTAssertEqual(light.palette.ui.sectionCardBackground, 0xFFFF_FFFF)
        XCTAssertEqual(light.palette.ui.sidebarBackground, 0xFFFF_FFFF)
        XCTAssertEqual(light.palette.ui.sectionCardBorder, 0xFFE5_E7EB)
        XCTAssertEqual(light.palette.scheme.onSurface, 0xFF1A_1A1A)
        XCTAssertEqual(light.palette.iconColors.indigo.bgColor, 0xFFE0_E7FF)
        XCTAssertEqual(light.palette.iconColors.indigo.color, 0xFF63_66F1)

        let dark = CrossPasteTheme.dark
        XCTAssertTrue(dark.isDark)
        XCTAssertEqual(dark.palette.ui.contentBackground, 0xFF0A_0A0A)
        XCTAssertEqual(dark.palette.ui.sidebarBackground, 0xFF17_1717)
        XCTAssertEqual(dark.palette.ui.sectionCardBackground, 0xFF1F_1F1F)
        XCTAssertEqual(dark.palette.ui.sectionCardBorder, 0xFF37_4151)
        XCTAssertEqual(dark.palette.scheme.onSurface, 0xFFFA_FAFA)
    }

    func testResolveThemeRespectsModeAndSystemAppearance() {
        XCTAssertFalse(CrossPasteTheme.resolve(themeMode: .light, systemColorScheme: .dark).isDark)
        XCTAssertTrue(CrossPasteTheme.resolve(themeMode: .dark, systemColorScheme: .light).isDark)
        XCTAssertFalse(CrossPasteTheme.resolve(themeMode: .system, systemColorScheme: .light).isDark)
        XCTAssertTrue(CrossPasteTheme.resolve(themeMode: .system, systemColorScheme: .dark).isDark)
    }

    func testSettingsDimensionsMatchKotlinAppUISize() {
        XCTAssertEqual(CrossPasteUISize.sectionCardCornerRadius, 16)
        XCTAssertEqual(CrossPasteUISize.settingDividerLeadingInset, 48)
        XCTAssertEqual(CrossPasteUISize.settingRowMinHeight, 60)
        XCTAssertEqual(CrossPasteUISize.smallSettingRowMinHeight, 48)
        XCTAssertEqual(CrossPasteUISize.iconBadgeSize(isSmall: false), 36)
        XCTAssertEqual(CrossPasteUISize.iconGlyphSize(isSmall: false), 18)
        XCTAssertEqual(CrossPasteUISize.iconBadgeCornerRadius(isSmall: false), 10)
        XCTAssertEqual(CrossPasteUISize.iconBadgeSize(isSmall: true), 32)
        XCTAssertEqual(CrossPasteUISize.iconGlyphSize(isSmall: true), 16)
        XCTAssertEqual(CrossPasteUISize.iconBadgeCornerRadius(isSmall: true), 8)
    }

    func testSearchWindowMetricsColorsDelegateToSharedThemePalette() {
        for isDark in [false, true] {
            let palette = CrossPasteTheme.resolve(isDark: isDark).palette
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .text, isDark: isDark)),
                palette.pasteTypeSideBar.text
            )
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .image, isDark: isDark)),
                palette.pasteTypeSideBar.image
            )
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .file, isDark: isDark)),
                palette.pasteTypeSideBar.file
            )
            XCTAssertEqual(
                UInt32(bitPattern: SearchWindowMetrics.headerBackgroundArgb(for: .unknown, isDark: isDark)),
                isDark ? 0xFF20_252F : 0xFFEB_EEF3
            )

            let unknownStyle = SearchWindowMetrics.fallbackCardHeaderStyle(for: .unknown, isDark: isDark)
            XCTAssertEqual(unknownStyle.bgBottom, isDark ? 0xFF20_252F : 0xFFEB_EEF3)
            XCTAssertEqual(SearchWindowMetrics.fallbackHeaderIcon(for: .unknown), .contentPaste)
            XCTAssertEqual(SearchWindowMetrics.fallbackHeaderIcon(for: .text), .title)

            let defaultIcon = SearchWindowMetrics.fallbackHeaderIconMetrics(forTitleHeight: 60)
            XCTAssertEqual(defaultIcon.slotWidth, 69)
            XCTAssertEqual(defaultIcon.slotHeight, 60)
            XCTAssertGreaterThan(defaultIcon.leadingInset, 4.0)
            XCTAssertEqual(defaultIcon.glyphSize, 32)
            XCTAssertEqual(defaultIcon.borderWidth, 1.0)

            let textIcon = SearchWindowMetrics.defaultTypeIconColors(for: .text, isDark: isDark)
            XCTAssertEqual(UInt32(bitPattern: textIcon.foregroundArgb), palette.pasteTypeIcons.text.color)
            XCTAssertEqual(UInt32(bitPattern: textIcon.backgroundArgb), palette.pasteTypeIcons.text.bgColor)

            let unknownIcon = SearchWindowMetrics.defaultTypeIconColors(for: .unknown, isDark: isDark)
            XCTAssertEqual(UInt32(bitPattern: unknownIcon.foregroundArgb), isDark ? 0xFFCB_D5E1 : 0xFF47_5569)
            XCTAssertEqual(UInt32(bitPattern: unknownIcon.backgroundArgb), isDark ? 0xFF33_3E4F : 0xFFF1_F5F9)
        }
    }

    @MainActor
    func testLanguageMenuPresenterMarksCurrentLocaleAndInvokesSelection() {
        _ = NSApplication.shared
        let locales = CrossPasteFFI.supportedLocales()
        var selectedCode: String?
        let (menu, target) = LanguageMenuPresenter.buildMenu(
            locales: locales,
            currentLocale: "zh"
        ) { code in
            selectedCode = code
        }

        XCTAssertEqual(menu.items.count, locales.count)
        let checked = menu.items.filter { $0.state == .on }
        XCTAssertEqual(checked.count, 1)
        XCTAssertEqual(checked.first?.representedObject as? String, "zh")

        let englishIndex = menu.items.firstIndex { ($0.representedObject as? String) == "en" }
        XCTAssertNotNil(englishIndex)
        withExtendedLifetime(target) {
            if let englishIndex {
                menu.performActionForItem(at: englishIndex)
            }
        }
        XCTAssertEqual(selectedCode, "en")
    }

    @MainActor
    func testLanguageMenuPopupOriginAlignsToTrailingBottomEdge() {
        let bounds = NSRect(x: 0, y: 0, width: 408, height: 60)

        let ltrUnflipped = LanguageMenuPresenter.popupOrigin(
            anchorBounds: bounds,
            isFlipped: false,
            menuWidth: 120,
            isRTL: false
        )
        XCTAssertEqual(ltrUnflipped, NSPoint(x: 280, y: 0))

        let ltrFlipped = LanguageMenuPresenter.popupOrigin(
            anchorBounds: bounds,
            isFlipped: true,
            menuWidth: 120,
            isRTL: false
        )
        XCTAssertEqual(ltrFlipped, NSPoint(x: 280, y: 60))

        let rtlUnflipped = LanguageMenuPresenter.popupOrigin(
            anchorBounds: bounds,
            isFlipped: false,
            menuWidth: 120,
            isRTL: true
        )
        XCTAssertEqual(rtlUnflipped, NSPoint(x: 8, y: 0))
    }

    func testFontURIRoundTripMatchesKotlinSystemScheme() {
        XCTAssertEqual(CrossPasteFontResolver.systemFontURI(forFamily: "Helvetica Neue"), "system:Helvetica%20Neue")
        XCTAssertEqual(CrossPasteFontResolver.systemFontURI(forFamily: ""), "")

        XCTAssertNil(CrossPasteFontResolver.familyName(fromURI: ""))
        XCTAssertEqual(CrossPasteFontResolver.familyName(fromURI: "system:Helvetica%20Neue"), "Helvetica Neue")
        XCTAssertEqual(CrossPasteFontResolver.familyName(fromURI: "system:PingFang%20SC"), "PingFang SC")
        XCTAssertEqual(CrossPasteFontResolver.familyName(fromURI: "Menlo"), "Menlo")
        XCTAssertNil(CrossPasteFontResolver.familyName(fromURI: "file:///tmp/custom.ttf"))
        XCTAssertNil(CrossPasteFontResolver.familyName(fromURI: "resource:fonts/app.ttf"))

        XCTAssertEqual(CrossPasteFontResolver.displayName(forURI: ""), "Default")
        XCTAssertEqual(CrossPasteFontResolver.displayName(forURI: "system:Helvetica%20Neue"), "Helvetica Neue")
    }

    func testSelectableFontsStartsWithDefaultAndExcludesPrivateFonts() {
        let fonts = CrossPasteFontResolver.selectableFonts()
        XCTAssertGreaterThan(fonts.count, 1)
        XCTAssertEqual(fonts.first, .systemDefault)
        XCTAssertTrue(fonts.dropFirst().allSatisfy { !($0.familyName?.hasPrefix(".") ?? true) })

        let resolved = CrossPasteFontResolver.resolveOption(
            forURI: "system:helvetica%20neue",
            availableFonts: fonts
        )
        if fonts.contains(where: { $0.familyName == "Helvetica Neue" }) {
            XCTAssertEqual(resolved.familyName, "Helvetica Neue")
        }

        let unknown = CrossPasteFontResolver.resolveOption(
            forURI: "system:NonExistentCrossPasteFontXYZ",
            availableFonts: fonts
        )
        XCTAssertEqual(unknown, .systemDefault)
    }

    func testResolveThemePropagatesFontFamily() {
        let withFont = CrossPasteTheme.resolve(
            themeMode: .dark,
            systemColorScheme: .light,
            fontURI: "system:Helvetica%20Neue"
        )
        XCTAssertTrue(withFont.isDark)
        XCTAssertEqual(withFont.fontFamily, "Helvetica Neue")

        let defaultFont = CrossPasteTheme.resolve(
            themeMode: .light,
            systemColorScheme: .dark,
            fontURI: ""
        )
        XCTAssertFalse(defaultFont.isDark)
        XCTAssertNil(defaultFont.fontFamily)
    }

    @MainActor
    func testFontMenuPresenterMarksCurrentFontAndInvokesSelection() {
        _ = NSApplication.shared
        let options = [
            CrossPasteFontOption.systemDefault,
            CrossPasteFontOption(
                id: "system:Helvetica%20Neue",
                uri: "system:Helvetica%20Neue",
                name: "Helvetica Neue",
                familyName: "Helvetica Neue"
            ),
            CrossPasteFontOption(
                id: "system:Menlo",
                uri: "system:Menlo",
                name: "Menlo",
                familyName: "Menlo"
            ),
        ]

        var selectedURI: String?
        let (menu, target) = FontMenuPresenter.buildMenu(
            fonts: options,
            currentFontURI: "system:Helvetica%20Neue"
        ) { uri in
            selectedURI = uri
        }

        XCTAssertEqual(menu.items.count, options.count)
        let checked = menu.items.filter { $0.state == .on }
        XCTAssertEqual(checked.count, 1)
        XCTAssertEqual(checked.first?.representedObject as? String, "system:Helvetica%20Neue")
        XCTAssertNotNil(menu.items[1].attributedTitle)

        withExtendedLifetime(target) {
            menu.performActionForItem(at: 2)
        }
        XCTAssertEqual(selectedURI, "system:Menlo")
    }

    @MainActor
    func testSettingsStoreUpdatesFontAndPastePanelSettings() {
        let store = SettingsStore(allowOfflineMutations: true)
        XCTAssertEqual(store.snapshot.font, "")
        XCTAssertFalse(store.snapshot.showPastePanelButton)
        XCTAssertEqual(store.snapshot.pastePanelButtonSize, .normal)

        XCTAssertTrue(
            store.update(
                SettingsPatch(
                    font: "system:Helvetica%20Neue",
                    showPastePanelButton: true,
                    pastePanelButtonSize: .small
                )
            )
        )

        XCTAssertEqual(store.snapshot.font, "system:Helvetica%20Neue")
        XCTAssertTrue(store.snapshot.showPastePanelButton)
        XCTAssertEqual(store.snapshot.pastePanelButtonSize, .small)
    }

    @MainActor
    func testThemeModeSliderThumbAlignsInLTRAndRTL() {
        _ = NSApplication.shared
        let theme = CrossPasteTheme.light
        let expectedPrimary = NSColor(argb: theme.palette.scheme.primary)
            .usingColorSpace(.sRGB)!
        let expectedTrack = NSColor(argb: theme.palette.scheme.surfaceContainerHighest)
            .usingColorSpace(.sRGB)!

        func colorDistance(_ a: NSColor, _ b: NSColor) -> CGFloat {
            let dr = a.redComponent - b.redComponent
            let dg = a.greenComponent - b.greenComponent
            let db = a.blueComponent - b.blueComponent
            return sqrt(dr * dr + dg * dg + db * db)
        }

        func sampleIsCloserToPrimary(_ cgImage: CGImage, x: Int, y: Int) -> Bool {
            guard let rep = NSBitmapImageRep(cgImage: cgImage).colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else {
                return false
            }
            return colorDistance(rep, expectedPrimary) < colorDistance(rep, expectedTrack)
        }

        // Cell centers in a 142x32 slider (trackPadding=2, cellWidth=46): x = 25, 71, 117; sample near top edge (y = 5) away from the centered icon.
        let cellSampleXs = [25, 71, 117]
        let modes: [ThemeMode] = [.light, .system, .dark]

        for direction in [SwiftUI.LayoutDirection.leftToRight, SwiftUI.LayoutDirection.rightToLeft] {
            for (index, mode) in modes.enumerated() {
                let view = ThemeModeSlider(selectedMode: mode) { _ in }
                    .environment(\.crossPasteTheme, theme)
                    .environment(\.layoutDirection, direction)
                let renderer = ImageRenderer(content: view)
                renderer.scale = 1.0
                guard let cgImage = renderer.cgImage else {
                    XCTFail("Failed to render ThemeModeSlider for \(mode) in \(direction)")
                    continue
                }
                let expectedCell = direction == .leftToRight ? index : (modes.count - 1 - index)
                for (cellIdx, sampleX) in cellSampleXs.enumerated() {
                    let isPrimary = sampleIsCloserToPrimary(cgImage, x: sampleX, y: 5)
                    XCTAssertEqual(
                        isPrimary,
                        cellIdx == expectedCell,
                        "Expected thumb at cell \(expectedCell) for \(mode) in \(direction), checked cell \(cellIdx)"
                    )
                }
            }
        }
    }

    @MainActor
    func testContinuousIntegerStepSliderStepsByOneAndPersistsOnArrowKey() throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(settingsStore.update(SettingsPatch(searchWindowHeight: 320)))

        var previewedHeights: [CGFloat] = []
        let hostingView = NSHostingView(
            rootView: AppearanceSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                onPreviewSearchWindowHeight: { previewedHeights.append($0) },
                onEndSearchWindowHeightPreview: {}
            )
            .environment(\.crossPasteTheme, .light)
            .frame(width: 440, height: 600)
        )
        hostingView.layoutSubtreeIfNeeded()

        func findSlider(in view: NSView) -> ContinuousIntegerStepSlider? {
            if let slider = view as? ContinuousIntegerStepSlider {
                return slider
            }
            for subview in view.subviews {
                if let found = findSlider(in: subview) {
                    return found
                }
            }
            return nil
        }

        let slider = try XCTUnwrap(findSlider(in: hostingView))
        XCTAssertEqual(slider.numberOfTickMarks, 0)
        XCTAssertFalse(slider.allowsTickMarkValuesOnly)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 320)

        let rightArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 124
            )
        )
        slider.keyDown(with: rightArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 321)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 321)
        XCTAssertEqual(previewedHeights.last, 321)

        let leftArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 123
            )
        )
        slider.keyDown(with: leftArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 320)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 320)
    }

    @MainActor
    func testNativeHeightSliderMirrorsInRTLEnvironment() throws {
        _ = NSApplication.shared
        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        XCTAssertTrue(settingsStore.update(SettingsPatch(searchWindowHeight: 320)))

        let hostingView = NSHostingView(
            rootView: AppearanceSettingsView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                onPreviewSearchWindowHeight: { _ in },
                onEndSearchWindowHeightPreview: {}
            )
            .environment(\.crossPasteTheme, .light)
            .environment(\.layoutDirection, SwiftUI.LayoutDirection.rightToLeft)
            .frame(width: 440, height: 600)
        )
        hostingView.layoutSubtreeIfNeeded()

        func findSlider(in view: NSView) -> ContinuousIntegerStepSlider? {
            if let slider = view as? ContinuousIntegerStepSlider {
                return slider
            }
            for subview in view.subviews {
                if let found = findSlider(in: subview) {
                    return found
                }
            }
            return nil
        }

        let slider = try XCTUnwrap(findSlider(in: hostingView))
        XCTAssertEqual(slider.userInterfaceLayoutDirection, .rightToLeft)

        let rightArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 124
            )
        )
        slider.keyDown(with: rightArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 319)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 319)

        let leftArrow = try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown,
                location: .zero,
                modifierFlags: [],
                timestamp: 0,
                windowNumber: 0,
                context: nil,
                characters: "",
                charactersIgnoringModifiers: "",
                isARepeat: false,
                keyCode: 123
            )
        )
        slider.keyDown(with: leftArrow)
        XCTAssertEqual(Int(slider.doubleValue.rounded()), 320)
        XCTAssertEqual(settingsStore.snapshot.searchWindowHeight, 320)
    }

    @MainActor
    func testIMESearchFieldAppliesAndUpdatesCustomFontFromEnvironment() throws {
        _ = NSApplication.shared

        func findTextField(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField {
                return field
            }
            for subview in view.subviews {
                if let found = findTextField(in: subview) {
                    return found
                }
            }
            return nil
        }

        let hostingView = NSHostingView(
            rootView: AnyView(
                IMESearchField(
                    text: .constant(""),
                    placeholder: "Search",
                    focusToken: 0,
                    onCommand: { _ in }
                )
                .environment(\.crossPasteFontFamily, "Menlo")
                .frame(width: 240, height: 28)
            )
        )
        hostingView.layoutSubtreeIfNeeded()

        let field = try XCTUnwrap(findTextField(in: hostingView))
        XCTAssertEqual(field.font?.familyName, "Menlo")

        hostingView.rootView = AnyView(
            IMESearchField(
                text: .constant(""),
                placeholder: "Search",
                focusToken: 0,
                onCommand: { _ in }
            )
            .environment(\.crossPasteFontFamily, nil)
            .frame(width: 240, height: 28)
        )
        hostingView.layoutSubtreeIfNeeded()
        XCTAssertEqual(field.font, NSFont.systemFont(ofSize: 15, weight: .regular))
    }

    func testDialogPortFieldSanitizesDigitsWithoutRewritingOutOfRangePorts() {
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput(""), "")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("abc"), "")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("13a12b9"), "13129")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("65535"), "65535")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("70000"), "70000")
        XCTAssertEqual(CrossPasteDialogPortField.sanitizePortInput("999999"), "99999")
    }

    @MainActor
    func testDeviceOverflowMenuBuildsDestructiveRedRemoveItemAndInvokesActions() throws {
        var edited = false
        var removed = false
        let errorColor = NSColor(argb: CrossPasteTheme.light.palette.scheme.error)
        let (menu, target) = DeviceOverflowMenuPresenter.buildMenu(
            editNicknameTitle: "添加备注",
            removeDeviceTitle: "移除设备",
            errorColor: errorColor,
            onEditNickname: { edited = true },
            onRemoveDevice: { removed = true }
        )

        try withExtendedLifetime(target) {
            XCTAssertEqual(menu.items.count, 3)
            XCTAssertEqual(menu.items[0].title, "添加备注")
            XCTAssertTrue(menu.items[1].isSeparatorItem)
            XCTAssertEqual(menu.items[2].title, "移除设备")

            let attrTitle = menu.items[2].attributedTitle
            XCTAssertEqual(attrTitle?.string, "移除设备")
            let appliedColor = attrTitle?.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
            XCTAssertEqual(appliedColor, errorColor)
            XCTAssertEqual(menu.items[2].image?.isTemplate, false)

            // Highlighting the destructive item switches to an attributed title without foregroundColor
            // (so AppKit renders native highlighted text instead of hiding it) and a template icon.
            let delegate = try XCTUnwrap(menu.delegate)
            delegate.menu?(menu, willHighlight: menu.items[2])
            let highlightedTitle = try XCTUnwrap(menu.items[2].attributedTitle)
            XCTAssertEqual(highlightedTitle.string, "移除设备")
            XCTAssertNil(highlightedTitle.attribute(.foregroundColor, at: 0, effectiveRange: nil))
            XCTAssertEqual(
                highlightedTitle.attribute(.font, at: 0, effectiveRange: nil) as? NSFont,
                NSFont.menuFont(ofSize: 0)
            )
            XCTAssertEqual(menu.items[2].title, "移除设备")
            XCTAssertEqual(menu.items[2].image?.isTemplate, true)

            // Moving highlight to another item restores destructive red styling.
            delegate.menu?(menu, willHighlight: menu.items[0])
            let restoredColor = menu.items[2].attributedTitle?
                .attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
            XCTAssertEqual(restoredColor, errorColor)
            XCTAssertEqual(menu.items[2].image?.isTemplate, false)

            // Closing while highlighted also restores destructive red styling.
            delegate.menu?(menu, willHighlight: menu.items[2])
            let rehighlightedTitle = try XCTUnwrap(menu.items[2].attributedTitle)
            XCTAssertEqual(rehighlightedTitle.string, "移除设备")
            XCTAssertNil(rehighlightedTitle.attribute(.foregroundColor, at: 0, effectiveRange: nil))
            delegate.menuDidClose?(menu)
            let closedColor = menu.items[2].attributedTitle?
                .attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
            XCTAssertEqual(closedColor, errorColor)
            XCTAssertEqual(menu.items[2].image?.isTemplate, false)

            menu.performActionForItem(at: 0)
            menu.performActionForItem(at: 2)
        }
        XCTAssertTrue(edited)
        XCTAssertTrue(removed)
        // `menu` retains its delegate via item `representedObject` (as used by `menu(for:)`).
        XCTAssertNotNil(menu.delegate)
    }

    func testTagChipPaletteMatchesKotlinEditableTagChipLightAndDark() {
        func relativeLuminance(_ argb: UInt32) -> Double {
            func linearize(_ c: Double) -> Double {
                c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
            }
            let r = linearize(Double((argb >> 16) & 0xFF) / 255.0)
            let g = linearize(Double((argb >> 8) & 0xFF) / 255.0)
            let b = linearize(Double(argb & 0xFF) / 255.0)
            return 0.2126 * r + 0.7152 * g + 0.0722 * b
        }

        func contrastRatio(_ c1: UInt32, _ c2: UInt32) -> Double {
            let l1 = relativeLuminance(c1)
            let l2 = relativeLuminance(c2)
            return (max(l1, l2) + 0.05) / (min(l1, l2) + 0.05)
        }

        let orange: Int64 = 0xFFFF_9500
        let lightOrange = TagChipPalette.resolve(tagColor: orange, theme: .light)
        // Opaque fills flattened over light surface (#FFFFFF) so chips stay legible on glass.
        XCTAssertEqual((lightOrange.containerArgb >> 24) & 0xFF, 0xFF)
        XCTAssertEqual((lightOrange.selectedContainerArgb >> 24) & 0xFF, 0xFF)
        XCTAssertEqual(lightOrange.accentArgb, 0xFFFF_9500)
        // Compose Desktop Oklab lerp(#FF9500, Black, 0.5) -> #633700.
        XCTAssertEqual(lightOrange.contentArgb, 0xFF63_3700)
        // Selected container is visibly stronger than resting container.
        XCTAssertLessThan(lightOrange.selectedContainerArgb & 0xFF, lightOrange.containerArgb & 0xFF)
        XCTAssertEqual((lightOrange.restBorderArgb >> 24) & 0xFF, UInt32((0.40 * 255.0).rounded()))
        XCTAssertEqual((lightOrange.closeIconArgb >> 24) & 0xFF, UInt32((0.75 * 255.0).rounded()))

        let darkOrange = TagChipPalette.resolve(tagColor: orange, theme: .dark)
        // Opaque fills flattened over dark surface (#0A0A0A).
        XCTAssertEqual((darkOrange.containerArgb >> 24) & 0xFF, 0xFF)
        XCTAssertEqual((darkOrange.selectedContainerArgb >> 24) & 0xFF, 0xFF)
        // Compose Desktop Oklab lerp(#FF9500, White, 0.35) -> #FFBC7D.
        XCTAssertEqual(darkOrange.contentArgb, 0xFFFF_BC7D)
        XCTAssertEqual((darkOrange.restBorderArgb >> 24) & 0xFF, UInt32((0.45 * 255.0).rounded()))

        // Verify additional default swatches against Compose Desktop 1.12.2 Oklab lerp outputs
        // and confirm high WCAG contrast on the selected yellow tag in light theme (~7.07:1).
        let yellowLight = TagChipPalette.resolve(tagColor: 0xFFFF_CC00, theme: .light)
        XCTAssertEqual(yellowLight.contentArgb, 0xFF63_4E00)
        XCTAssertGreaterThan(contrastRatio(yellowLight.contentArgb, yellowLight.selectedContainerArgb), 6.5)

        let yellowDark = TagChipPalette.resolve(tagColor: 0xFFFF_CC00, theme: .dark)
        XCTAssertEqual(yellowDark.contentArgb, 0xFFFF_DF86)

        XCTAssertEqual(TagChipPalette.resolve(tagColor: 0xFF00_7AFF, theme: .light).contentArgb, 0xFF00_2B63)
        XCTAssertEqual(TagChipPalette.resolve(tagColor: 0xFF00_7AFF, theme: .dark).contentArgb, 0xFF70_ACFF)
        XCTAssertEqual(TagChipPalette.resolve(tagColor: 0xFFFF_3B30, theme: .light).contentArgb, 0xFF63_110C)
        XCTAssertEqual(TagChipPalette.resolve(tagColor: 0xFFFF_3B30, theme: .dark).contentArgb, 0xFFFF_8D7D)

        XCTAssertEqual(TagChipEdge.rest.borderWidth, 1.0)
        XCTAssertEqual(TagChipEdge.hovered.borderWidth, 1.5)
        XCTAssertEqual(TagChipEdge.selected.borderWidth, 2.0)
        XCTAssertEqual(TagChipEdge.rest.lipDepth, 0.0)
        XCTAssertEqual(TagChipEdge.hovered.lipDepth, 1.0)
        XCTAssertEqual(TagChipEdge.selected.lipDepth, 1.0)
    }

    func testSearchTopBarColumnWidthsMatchKotlinOnWideDisplaysAndShrinkCleanlyOnNarrow() {
        let wide2560 = SearchWindowMetrics.topBarColumnWidths(forWindowWidth: 2560)
        XCTAssertEqual(wide2560.searchWidth, 800, accuracy: 0.5)
        XCTAssertEqual(wide2560.sideWidth, 880, accuracy: 0.5)

        let standard1440 = SearchWindowMetrics.topBarColumnWidths(forWindowWidth: 1440)
        XCTAssertEqual(standard1440.searchWidth, 600, accuracy: 0.5)
        XCTAssertEqual(standard1440.sideWidth, 420, accuracy: 0.5)

        let narrow1024 = SearchWindowMetrics.topBarColumnWidths(forWindowWidth: 1024)
        XCTAssertLessThan(narrow1024.searchWidth, 600)
        XCTAssertGreaterThanOrEqual(narrow1024.sideWidth, 260)
        XCTAssertEqual(narrow1024.sideWidth * 2 + narrow1024.searchWidth, 1024, accuracy: 0.5)
    }

    @MainActor
    func testNarrowSearchTopBarPreservesTagBarViewportWithLongGermanCopy() {
        func collectScrollViews(in view: NSView) -> [NSScrollView] {
            var result: [NSScrollView] = []
            if let sv = view as? NSScrollView {
                result.append(sv)
            }
            for subview in view.subviews {
                result.append(contentsOf: collectScrollViews(in: subview))
            }
            return result
        }

        let localeStore = LocaleStore(initialLocale: "de")
        let store = HistoryStore(pageSize: 10, localeStore: localeStore)
        let panel = CrossPastePanel(
            contentRect: NSRect(x: 0, y: 0, width: 1024, height: SearchWindowMetrics.defaultHeight)
        )
        let hosting = NSHostingView(
            rootView: HistoryPanelView(
                store: store,
                focusToken: 1,
                previousAppName: "Visual Studio Code",
                onSelectPaste: { _, _ in },
                onClose: {}
            )
        )
        hosting.sizingOptions = []
        panel.installHostedView(hosting)
        panel.orderFrontRegardless()
        defer { panel.orderOut(nil) }
        panel.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()

        let scrollViews = collectScrollViews(in: hosting)
        let topBarScrollViews = scrollViews.filter { sv in
            let frameInHosting = sv.convert(sv.bounds, to: hosting)
            let isInTopBar = hosting.isFlipped
                ? frameInHosting.minY < SearchWindowMetrics.topBarHeight
                : frameInHosting.maxY >= hosting.bounds.height - SearchWindowMetrics.topBarHeight - 2
            return isInTopBar
        }
        let tagBarScrollView = topBarScrollViews.first
        XCTAssertNotNil(tagBarScrollView, "Expected tag bar NSScrollView inside top bar (found \(scrollViews.count) scroll views)")
        XCTAssertGreaterThanOrEqual(
            tagBarScrollView?.contentView.bounds.width ?? 0,
            150,
            "Tag bar scroll viewport must stay wide enough for tags and '+' on a 1024 pt German window"
        )
    }

    @MainActor
    func testNarrowSearchTopBarKeepsSyncUnavailableIndicatorUnclippedAt800And720Width() throws {
        func collectScrollViews(in view: NSView) -> [NSScrollView] {
            var result: [NSScrollView] = []
            if let sv = view as? NSScrollView {
                result.append(sv)
            }
            for subview in view.subviews {
                result.append(contentsOf: collectScrollViews(in: subview))
            }
            return result
        }

        // Light-mode warning icon color (#D97706) is unique to the sync-unavailable indicator
        // inside the top bar, so sampling the rendered bitmap verifies true post-clip visibility.
        let targetR = 0xD9
        let targetG = 0x77
        let targetB = 0x06

        for width in [CGFloat(800), CGFloat(720)] {
            let localeStore = LocaleStore(initialLocale: "de")
            let store = HistoryStore(pageSize: 10, localeStore: localeStore)
            store.updateThemeMode(.light)
            store.updateSyncStatus(.unavailable(reason: "offline"))

            let panel = CrossPastePanel(
                contentRect: NSRect(x: 0, y: 0, width: width, height: SearchWindowMetrics.defaultHeight)
            )
            panel.applyAcrylicBackdrop(isDark: false)
            let hosting = NSHostingView(
                rootView: HistoryPanelView(
                    store: store,
                    focusToken: 1,
                    previousAppName: "Visual Studio Code",
                    onSelectPaste: { _, _ in },
                    onClose: {}
                )
            )
            hosting.sizingOptions = []
            panel.installHostedView(hosting)
            panel.orderFrontRegardless()
            defer { panel.orderOut(nil) }
            panel.layoutIfNeeded()
            hosting.layoutSubtreeIfNeeded()
            panel.displayIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))

            let bitmap = try XCTUnwrap(hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds))
            hosting.cacheDisplay(in: hosting.bounds, to: bitmap)

            let scaleX = CGFloat(bitmap.pixelsWide) / hosting.bounds.width
            let scaleY = CGFloat(bitmap.pixelsHigh) / hosting.bounds.height
            let layout = SearchWindowMetrics.topBarColumnWidths(forWindowWidth: width)
            let leftColumnMaxPx = Int((layout.sideWidth * scaleX).rounded(.up))
            let topBarMaxPy = min(bitmap.pixelsHigh, Int((SearchWindowMetrics.topBarHeight * scaleY).rounded(.up)))

            var minX = Int.max
            var maxX = Int.min
            var minY = Int.max
            var maxY = Int.min
            var opaqueCount = 0
            // Match either the warning circle background (#FEF3C7) or icon stroke (#D97706).
            for y in 0..<topBarMaxPy {
                for x in 0..<min(bitmap.pixelsWide, leftColumnMaxPx) {
                    guard let c = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), c.alphaComponent > 0.5 else { continue }
                    opaqueCount += 1
                    let r = Int((c.redComponent * 255).rounded())
                    let g = Int((c.greenComponent * 255).rounded())
                    let b = Int((c.blueComponent * 255).rounded())
                    let isWarningIcon = abs(r - targetR) <= 35 && abs(g - targetG) <= 35 && abs(b - targetB) <= 35
                    let isWarningContainer = abs(r - 0xFE) <= 12 && abs(g - 0xF3) <= 12 && abs(b - 0xC7) <= 12
                    if isWarningIcon || isWarningContainer {
                        minX = min(minX, x)
                        maxX = max(maxX, x)
                        minY = min(minY, y)
                        maxY = max(maxY, y)
                    }
                }
            }

            guard minX <= maxX, minY <= maxY else {
                XCTFail("Warning indicator must be visible in left column at \(width) pt (opaquePx=\(opaqueCount), size=\(bitmap.pixelsWide)x\(bitmap.pixelsHigh))")
                continue
            }
            let renderedIconWidthPt = CGFloat(maxX - minX + 1) / scaleX
            let renderedIconHeightPt = CGFloat(maxY - minY + 1) / scaleY
            let renderedRightEdgePt = CGFloat(maxX + 1) / scaleX

            XCTAssertGreaterThanOrEqual(
                renderedIconWidthPt,
                11,
                "Warning indicator width must remain unclipped at \(width) pt (got \(renderedIconWidthPt))"
            )
            XCTAssertGreaterThanOrEqual(
                renderedIconHeightPt,
                8,
                "Warning indicator height must remain unclipped at \(width) pt (got \(renderedIconHeightPt))"
            )
            XCTAssertLessThanOrEqual(
                renderedRightEdgePt,
                layout.sideWidth - 6,
                "Warning indicator must have clear margin before left-column clip edge at \(width) pt"
            )

            let topBarScrollViews = collectScrollViews(in: hosting).filter { sv in
                let frameInHosting = sv.convert(sv.bounds, to: hosting)
                return hosting.isFlipped
                    ? frameInHosting.minY < SearchWindowMetrics.topBarHeight
                    : frameInHosting.maxY >= hosting.bounds.height - SearchWindowMetrics.topBarHeight - 2
            }
            let tagBarScrollView = try XCTUnwrap(topBarScrollViews.first)
            XCTAssertGreaterThanOrEqual(
                tagBarScrollView.contentView.bounds.width,
                100,
                "Tag bar viewport must remain usable at \(width) pt"
            )
        }
    }

    @MainActor
    func testCrossPastePanelInstallsRuntimeBackdropWithoutSDKLockIn() {
        let panel = CrossPastePanel(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        )
        panel.applyAcrylicBackdrop(isDark: false)
        XCTAssertEqual(panel.appearance?.name, .vibrantLight)

        let backdrop = panel.contentView?.subviews.first {
            $0.identifier == NSUserInterfaceItemIdentifier("CrossPasteBackgroundLayer")
        }
        XCTAssertNotNil(backdrop)

        #if arch(arm64)
        if #available(macOS 26.0, *) {
            XCTAssertEqual(NSStringFromClass(type(of: backdrop!)), "NSGlassEffectContainerView")
            let glassView = backdrop?.subviews.first {
                NSStringFromClass(type(of: $0)) == "NSGlassEffectView"
            }
            XCTAssertNotNil(glassView)
            XCTAssertEqual(glassView?.value(forKey: "cornerRadius") as? CGFloat, 0)
        }
        #endif
    }

    @MainActor
    func testOpenTypeFilterMenuTracksThemeModeAndAppearanceChanges() {
        let store = HistoryStore(pageSize: 10)
        let lifecycle = AppLifecycleController()
        let controller = FloatingPanelController(store: store, lifecycle: lifecycle)

        controller.updateThemeMode(.light)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)

        let parentPanel = CrossPastePanel(
            contentRect: NSRect(x: 0, y: 0, width: 1200, height: SearchWindowMetrics.defaultHeight)
        )
        parentPanel.applyAcrylicBackdrop(isDark: false)
        let presenter = TypeFilterMenuPresenter()
        presenter.present(
            store: store,
            searchFieldFrame: CGRect(x: 300, y: 12, width: 600, height: 40),
            in: parentPanel,
            isDark: false,
            onSelect: { _ in },
            onDismiss: {}
        )
        defer { presenter.dismiss(notify: false) }

        XCTAssertTrue(presenter.isPresented)
        XCTAssertEqual(presenter.presentedPanelAppearanceName, .aqua)

        presenter.updateAppearance(isDark: true)
        XCTAssertEqual(presenter.presentedPanelAppearanceName, .darkAqua)

        presenter.updateAppearance(isDark: false)
        XCTAssertEqual(presenter.presentedPanelAppearanceName, .aqua)
    }

    func testSearchTopBarIconMappingAndTagChipHeightMatchKotlin() {
        XCTAssertEqual(SearchWindowMetrics.tagChipHeight, 32)
        XCTAssertGreaterThan(SearchWindowMetrics.tagAddChipMinWidth, SearchWindowMetrics.tagChipHeight)
        XCTAssertEqual(SearchWindowMetrics.icon(for: nil), .category)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .text), .title)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .unknown), .title)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .image), .image)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .file), .docs)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .url), .link)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .color), .palette)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .html), .code)
        XCTAssertEqual(SearchWindowMetrics.icon(for: .rtf), .article)
    }

    @MainActor
    func testSearchPanelBackdropUpdatesVibrantAppearanceWithThemeMode() {
        let store = HistoryStore(pageSize: 10)
        let lifecycle = AppLifecycleController()
        let controller = FloatingPanelController(store: store, lifecycle: lifecycle)

        controller.updateThemeMode(.light)
        XCTAssertEqual(store.themeMode, .light)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantLight)

        controller.updateThemeMode(.dark)
        XCTAssertEqual(store.themeMode, .dark)
        XCTAssertEqual(controller.panelAppearanceName, .vibrantDark)

        let lightAqua = NSAppearance(named: .aqua)
        let darkAqua = NSAppearance(named: .darkAqua)
        XCTAssertFalse(FloatingPanelController.resolveIsDark(themeMode: .light, systemAppearance: darkAqua))
        XCTAssertTrue(FloatingPanelController.resolveIsDark(themeMode: .dark, systemAppearance: lightAqua))
        XCTAssertFalse(FloatingPanelController.resolveIsDark(themeMode: .system, systemAppearance: lightAqua))
        XCTAssertTrue(FloatingPanelController.resolveIsDark(themeMode: .system, systemAppearance: darkAqua))
    }

    @MainActor
    func testIMESearchFieldAppliesThemedTextAndPlaceholderColors() throws {
        func findTextField(in view: NSView) -> NSTextField? {
            if let field = view as? NSTextField { return field }
            for subview in view.subviews {
                if let found = findTextField(in: subview) { return found }
            }
            return nil
        }

        let textColor = NSColor(argb: CrossPasteTheme.light.palette.scheme.onSurface)
        let placeholderColor = textColor.withAlphaComponent(0.5)
        let hostView = NSHostingView(
            rootView: IMESearchField(
                text: .constant(""),
                placeholder: "搜索剪贴板",
                focusToken: 0,
                isFocused: false,
                textColor: textColor,
                placeholderColor: placeholderColor,
                cursorColor: NSColor(argb: CrossPasteTheme.light.palette.scheme.primary),
                onCommand: { _ in }
            )
        )
        hostView.frame = NSRect(x: 0, y: 0, width: 320, height: 40)
        hostView.layoutSubtreeIfNeeded()

        let field = try XCTUnwrap(findTextField(in: hostView))
        XCTAssertEqual(field.textColor, textColor)
        let attributed = try XCTUnwrap(field.placeholderAttributedString)
        XCTAssertEqual(attributed.string, "搜索剪贴板")
        let appliedColor = attributed.attribute(.foregroundColor, at: 0, effectiveRange: nil) as? NSColor
        XCTAssertEqual(appliedColor, placeholderColor)
    }

    @MainActor
    func testSystemAppearanceObserverDetectsGlobalDomainWhenAppAppearanceIsOverridden() {
        let app = NSApplication.shared
        let previousAppearance = app.appearance
        defer { app.appearance = previousAppearance }

        app.appearance = NSAppearance(named: .aqua)
        XCTAssertTrue(
            SystemAppearanceObserver.detectSystemIsDark(
                app: app,
                globalDomainDefaults: ["AppleInterfaceStyle": "Dark"]
            )
        )
        XCTAssertFalse(
            SystemAppearanceObserver.detectSystemIsDark(
                app: app,
                globalDomainDefaults: [:]
            )
        )

        app.appearance = NSAppearance(named: .darkAqua)
        XCTAssertFalse(
            SystemAppearanceObserver.detectSystemIsDark(
                app: app,
                globalDomainDefaults: [:]
            )
        )
        XCTAssertTrue(
            SystemAppearanceObserver.detectSystemIsDark(
                app: app,
                globalDomainDefaults: ["AppleInterfaceStyle": "Dark"]
            )
        )
    }

    @MainActor
    func testMainWindowSwitchesFromLightToSystemImmediatelyWhenSystemIsDark() throws {
        let app = NSApplication.shared
        let previousAppearance = app.appearance
        defer { app.appearance = previousAppearance }

        let localeStore = LocaleStore()
        let settingsStore = SettingsStore(allowOfflineMutations: true)
        let devicesStore = DevicesStore()
        let notificationStore = NotificationStore()
        let router = MainWindowRouter(initialRoute: .appearanceSettings)
        let systemAppearance = SystemAppearanceObserver(initialIsSystemDark: true, observeSystem: false)

        // Start in Light mode while OS is Dark.
        XCTAssertTrue(settingsStore.update(SettingsPatch(themeMode: .light)))

        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: MainWindowMetrics.defaultWidth, height: 480),
            styleMask: [.titled, .closable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        let hosting = NSHostingView(
            rootView: MainWindowView(
                localeStore: localeStore,
                settingsStore: settingsStore,
                devicesStore: devicesStore,
                notificationStore: notificationStore,
                router: router,
                systemAppearance: systemAppearance,
                alwaysOnTop: false,
                onToggleAlwaysOnTop: {},
                onPreviewSearchWindowHeight: { _ in },
                onEndSearchWindowHeightPreview: {},
                onQuit: {}
            )
        )
        hosting.sizingOptions = []
        hosting.frame = NSRect(origin: .zero, size: window.frame.size)
        window.contentView = hosting
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(window.appearance?.name, .aqua)

        // Switch from Light -> Follow System while OS is Dark: must immediately turn dark,
        // never staying stuck on `.light` due to SwiftUI `.preferredColorScheme(nil)`.
        XCTAssertTrue(settingsStore.update(SettingsPatch(themeMode: .system)))
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(window.appearance?.name, .darkAqua)

        let bitmap = try XCTUnwrap(hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds))
        hosting.cacheDisplay(in: hosting.bounds, to: bitmap)
        // Sample inside the sidebar column near the top (free of rows/controls): dark sidebar is #171717.
        let sampleX = Int((40.0 / hosting.bounds.width) * CGFloat(bitmap.pixelsWide))
        let sampleY = Int((20.0 / hosting.bounds.height) * CGFloat(bitmap.pixelsHigh))
        let pixel = try XCTUnwrap(bitmap.colorAt(x: sampleX, y: sampleY)?.usingColorSpace(.sRGB))
        XCTAssertLessThan(
            pixel.redComponent,
            0.25,
            "Expected dark sidebar pixel after Light -> System while OS is Dark, got r=\(pixel.redComponent)"
        )

        // Live OS toggle Dark -> Light while in `.system` must immediately switch back to light.
        systemAppearance.setSystemDark(false)
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(window.appearance?.name, .aqua)

        // Live OS toggle Light -> Dark while in `.system` must immediately switch back to dark.
        systemAppearance.setSystemDark(true)
        window.layoutIfNeeded()
        hosting.layoutSubtreeIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertEqual(window.appearance?.name, .darkAqua)
    }

    @MainActor
    func testSecondaryPanelsSwitchFromLightToSystemImmediatelyWhenSystemIsDark() {
        let app = NSApplication.shared
        let previousAppearance = app.appearance
        defer { app.appearance = previousAppearance }

        let systemAppearance = SystemAppearanceObserver(initialIsSystemDark: true, observeSystem: false)

        // 1. Search Window (`HistoryPanelView`)
        let historyStore = HistoryStore(pageSize: 10)
        historyStore.updateThemeMode(.light)
        let searchWin = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 900, height: SearchWindowMetrics.defaultHeight),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let searchHost = NSHostingView(
            rootView: HistoryPanelView(
                store: historyStore,
                systemAppearance: systemAppearance,
                focusToken: 1,
                onSelectPaste: { _, _ in },
                onClose: {}
            )
        )
        searchHost.sizingOptions = []
        searchWin.contentView = searchHost
        searchWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(searchWin.appearance?.name, .aqua)

        historyStore.updateThemeMode(.system)
        searchWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(searchWin.appearance?.name, .darkAqua)

        // 2. Bubble Editor (`BubbleEditorRootView`)
        let bubbleStore = BubbleEditorStore()
        bubbleStore.themeMode = .light
        let bubbleWin = NSWindow(
            contentRect: NSRect(origin: .zero, size: BubbleWindowMetrics.windowSize),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let bubbleHost = NSHostingView(
            rootView: BubbleEditorRootView(
                store: bubbleStore,
                localeStore: LocaleStore(),
                systemAppearance: systemAppearance,
                onClose: {}
            )
        )
        bubbleHost.sizingOptions = []
        bubbleWin.contentView = bubbleHost
        bubbleWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(bubbleWin.appearance?.name, .aqua)

        bubbleStore.themeMode = .system
        bubbleWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(bubbleWin.appearance?.name, .darkAqua)

        // 3. Quick Paste Panel (`PastePanelContentView`)
        let pastePanelStore = PastePanelStore(
            localeStore: LocaleStore(),
            notificationStore: NotificationStore()
        )
        pastePanelStore.updateThemeMode(.light)
        let pastePanelWin = NSWindow(
            contentRect: NSRect(origin: .zero, size: PastePanelMetrics.panelSize),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let pastePanelHost = NSHostingView(
            rootView: PastePanelContentView(
                store: pastePanelStore,
                localeStore: LocaleStore(),
                notificationStore: NotificationStore(),
                systemAppearance: systemAppearance
            )
        )
        pastePanelHost.sizingOptions = []
        pastePanelWin.contentView = pastePanelHost
        pastePanelWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(pastePanelWin.appearance?.name, .aqua)

        pastePanelStore.updateThemeMode(.system)
        pastePanelWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(pastePanelWin.appearance?.name, .darkAqua)

        // 4. Type Filter Menu (`TypeFilterMenuContentView`)
        historyStore.updateThemeMode(.light)
        let menuWin = NSWindow(
            contentRect: NSRect(origin: .zero, size: TypeFilterMenuPresenter.menuSize()),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        let menuHost = NSHostingView(
            rootView: TypeFilterMenuContentView(
                store: historyStore,
                systemAppearance: systemAppearance,
                onSelect: { _ in }
            )
        )
        menuHost.sizingOptions = []
        menuWin.contentView = menuHost
        menuWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(menuWin.appearance?.name, .aqua)

        historyStore.updateThemeMode(.system)
        menuWin.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(menuWin.appearance?.name, .darkAqua)
    }
}
