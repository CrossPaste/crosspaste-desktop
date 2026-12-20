import AppKit
import CoreGraphics
import CrossPasteFFI
import Foundation

/// 1:1 geometry, timing, and fullscreen-detection helpers for the Floating Paste Panel and its
/// edge-docked button, ported from Kotlin `DesktopAppSize.kt`, `DesktopAppWindowManager.kt`,
/// `PastePanelButtonContent.kt`, `PastePanelContent.kt`, and `MacosApi.swift`.
public enum PastePanelMetrics {
    public static let buttonWindowTitle = "CrossPaste Paste Panel Button"
    public static let panelWindowTitle = "CrossPaste Paste Panel"

    public static let panelSize = NSSize(width: 300, height: 420)
    public static let rowHeight: CGFloat = 44
    public static let panelCornerRadius: CGFloat = CrossPasteUISize.small2X // 12 pt
    public static let panelGap: CGFloat = CrossPasteUISize.medium // 16 pt
    public static let edgeInset: CGFloat = CrossPasteUISize.medium // 16 pt
    public static let normalButtonSize: CGFloat = CrossPasteUISize.xxxxLarge // 48 pt
    public static let smallButtonSize: CGFloat = CrossPasteUISize.xxxLarge // 36 pt
    public static let buttonIdleAlpha: CGFloat = 0.6
    public static let buttonGlyphFraction: CGFloat = 0.55
    public static let buttonDragThreshold: CGFloat = 4.0
    public static let acrylicTintAlpha: CGFloat = 0.6
    public static let rowIconSize: CGFloat = CrossPasteUISize.xLarge // 24 pt
    public static let rowHorizontalPadding: CGFloat = CrossPasteUISize.medium // 16 pt
    public static let rowIconTextSpacing: CGFloat = CrossPasteUISize.small2X // 12 pt

    public static let pageSize: UInt32 = 50
    public static let loadMoreThreshold: Int = 5
    public static let repeatPressGuardNanoseconds: UInt64 = 500_000_000 // 500 ms
    public static let fullscreenPollIntervalNanoseconds: UInt64 = 500_000_000 // 500 ms
    public static let scrollbarLingerNanoseconds: UInt64 = 1_000_000_000 // 1000 ms

    private static func toUiRect(_ rect: NSRect) -> UiLayoutRect {
        UiLayoutRect(
            x: Double(rect.minX),
            y: Double(rect.minY),
            width: Double(rect.width),
            height: Double(rect.height)
        )
    }

    private static func fromUiRect(_ rect: UiLayoutRect) -> NSRect {
        NSRect(x: rect.x, y: rect.y, width: rect.width, height: rect.height)
    }

    public static func buttonSize(for setting: PastePanelButtonSize) -> CGFloat {
        CGFloat(CrossPasteFFI.pastePanelButtonSize(setting: setting))
    }

    /// Initial button frame docked to the right edge of `usableFrame`, vertically centered,
    /// matching Kotlin `DesktopAppSize.getPastePanelButtonWindowState`.
    public static func defaultButtonFrame(in usableFrame: NSRect, size: CGFloat) -> NSRect {
        fromUiRect(
            CrossPasteFFI.pastePanelDefaultButtonRect(
                usable: toUiRect(usableFrame),
                buttonSize: Double(size),
                edgeInset: Double(edgeInset),
                clampToUsable: false
            )
        )
    }

    /// Resizes the button while keeping its top-left corner anchored in AppKit coordinates
    /// (matching Kotlin `DesktopAppWindowManager.resizePastePanelButton`).
    public static func resizedButtonFrame(from currentFrame: NSRect, newSize: CGFloat) -> NSRect {
        fromUiRect(
            CrossPasteFFI.pastePanelResizedButtonRect(
                current: toUiRect(currentFrame),
                newSize: Double(newSize),
                yAxisUp: true
            )
        )
    }

    /// Computes the panel frame beside `buttonFrame`: to its left when that fits inside
    /// `usableFrame`, otherwise to its right; top-aligned with `buttonFrame` and clamped so
    /// the entire panel stays within `usableFrame`.
    ///
    /// Exact AppKit (Y-up) equivalent of Kotlin `pastePanelPositionBeside`.
    public static func panelFrameBeside(
        buttonFrame: NSRect,
        usableFrame: NSRect,
        panelSize: NSSize = PastePanelMetrics.panelSize,
        gap: CGFloat = PastePanelMetrics.panelGap
    ) -> NSRect {
        fromUiRect(
            CrossPasteFFI.pastePanelRectBeside(
                button: toUiRect(buttonFrame),
                usable: toUiRect(usableFrame),
                panelWidth: Double(panelSize.width),
                panelHeight: Double(panelSize.height),
                gap: Double(gap),
                yAxisUp: true
            )
        )
    }

    /// Returns `true` when the center of `frame` lies inside any display frame, matching Kotlin
    /// `DesktopAppSize.isOnAnyDisplay`.
    public static func isFrameOnAnyDisplay(_ frame: NSRect, displayFrames: [NSRect]) -> Bool {
        CrossPasteFFI.isRectCenterOnAnyDisplay(
            rect: toUiRect(frame),
            displays: displayFrames.map(toUiRect)
        )
    }

    /// Finds the screen frame whose bounds contain `frame`'s center, if any.
    public static func screenContaining(frame: NSRect, screens: [NSScreen]) -> NSScreen? {
        let center = NSPoint(x: frame.midX, y: frame.midY)
        return screens.first { $0.frame.contains(center) }
    }

    /// Converts an AppKit global screen rect (bottom-left origin of primary display, Y up) to
    /// CoreGraphics global display coordinates (top-left origin of primary display, Y down).
    public static func cgRect(fromAppKitRect rect: NSRect, primaryScreenHeight: CGFloat) -> CGRect {
        CGRect(
            x: rect.minX,
            y: primaryScreenHeight - rect.maxY,
            width: rect.width,
            height: rect.height
        )
    }

    /// Pure representation of an entry returned by `CGWindowListCopyWindowInfo`.
    public struct WindowLayerEntry: Equatable, Sendable {
        public let layer: Int
        public let ownerPid: Int32
        public let bounds: CGRect

        public init(layer: Int, ownerPid: Int32, bounds: CGRect) {
            self.layer = layer
            self.ownerPid = ownerPid
            self.bounds = bounds
        }
    }

    /// Pure fullscreen window predicate matching Kotlin `MacosApi.swift:isFullScreenAppOnDisplay`.
    public static func hasFullscreenWindow(
        windowEntries: [WindowLayerEntry],
        displayBounds: CGRect,
        ownPid: Int32
    ) -> Bool {
        windowEntries.contains { entry in
            entry.layer == 0
                && entry.ownerPid != ownPid
                && entry.bounds == displayBounds
        }
    }

    /// Probes CoreGraphics to determine whether another app's ordinary window fills the display
    /// hosting `appKitFrame` (e.g., macOS native fullscreen space or fullscreen video).
    /// Bounds checks require no Screen Recording permission.
    public static func isFullScreenAppOnDisplay(
        appKitFrame: NSRect,
        primaryScreenHeight: CGFloat,
        ownPid: Int32 = ProcessInfo.processInfo.processIdentifier
    ) -> Bool {
        let cgBounds = cgRect(fromAppKitRect: appKitFrame, primaryScreenHeight: primaryScreenHeight)
        var display: CGDirectDisplayID = 0
        var count: UInt32 = 0
        let center = CGPoint(x: cgBounds.midX, y: cgBounds.midY)
        guard CGGetDisplaysWithPoint(center, 1, &display, &count) == .success, count > 0 else {
            return false
        }
        let displayBounds = CGDisplayBounds(display)

        let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
        guard let rawWindows = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
            return false
        }
        let entries: [WindowLayerEntry] = rawWindows.compactMap { info in
            guard let layer = info[kCGWindowLayer as String] as? Int,
                  let ownerPid = info[kCGWindowOwnerPID as String] as? Int32,
                  let boundsDict = info[kCGWindowBounds as String] as? NSDictionary,
                  let bounds = CGRect(dictionaryRepresentation: boundsDict)
            else {
                return nil
            }
            return WindowLayerEntry(layer: layer, ownerPid: ownerPid, bounds: bounds)
        }
        return hasFullscreenWindow(
            windowEntries: entries,
            displayBounds: displayBounds,
            ownPid: ownPid
        )
    }
}

/// Formats single-line row titles for `PastePanelContentView`, matching Kotlin `PastePanelContent.kt`.
public enum PastePanelRowFormatter {
    public static func rowTitle(
        for card: PasteCardViewModel,
        localizedTypeName: String
    ) -> String {
        CrossPasteFFI.formatPastePanelRowTitle(
            title: card.title,
            preview: card.preview,
            isLoading: card.isLoading,
            localizedTypeName: localizedTypeName
        )
    }

    public static func collapseWhitespace(_ text: String) -> String {
        CrossPasteFFI.collapseWhitespace(input: text)
    }
}

/// Ordered items in the floating button's right-click context menu, matching Kotlin
/// `PastePanelButtonWindow.kt`.
public enum PastePanelButtonMenuEntry: Equatable, Sendable {
    case showMain
    case settings
    case shortcutKeys
    case separator
    case hidePastePanelButton
    case quit

    public static let orderedEntries: [PastePanelButtonMenuEntry] = [
        .showMain,
        .settings,
        .shortcutKeys,
        .separator,
        .hidePastePanelButton,
        .separator,
        .quit,
    ]

    public var localizationKey: String? {
        switch self {
        case .showMain: return "show_main"
        case .settings: return "settings"
        case .shortcutKeys: return "shortcut_keys"
        case .separator: return nil
        case .hidePastePanelButton: return "hide_paste_panel_button"
        case .quit: return "quit"
        }
    }
}

/// Ordered items in the macOS system tray right-click menu, matching Kotlin `TrayView.kt`
/// and `MenuHelper.kt`.
public enum TrayMenuEntry: Equatable, Sendable {
    case devices
    case settings
    case `extension`
    case shortcutKeys
    case about
    case checkForUpdates
    case faq
    case separator
    case quit

    public static let macOSOrderedEntries: [TrayMenuEntry] = [
        .devices,
        .settings,
        .extension,
        .shortcutKeys,
        .about,
        .checkForUpdates,
        .faq,
        .separator,
        .quit,
    ]

    public var localizationKey: String? {
        switch self {
        case .devices: return "devices"
        case .settings: return "settings"
        case .extension: return "extension"
        case .shortcutKeys: return "shortcut_keys"
        case .about: return "about"
        case .checkForUpdates: return "check_for_updates"
        case .faq: return "faq"
        case .separator: return nil
        case .quit: return "quit"
        }
    }

    public var mainWindowRoute: MainWindowRoute? {
        switch self {
        case .devices: return .devices
        case .settings: return .settings
        case .extension: return .extension
        case .shortcutKeys: return .shortcutKeys
        case .about: return .about
        case .checkForUpdates, .faq, .separator, .quit: return nil
        }
    }
}

/// Builds locale-aware CrossPaste website URLs matching Kotlin `CrossPasteWebService.kt`.
public enum CrossPasteWebURLBuilder {
    public static let homeURL = "https://crosspaste.com"
    public static let releasesURL = "https://github.com/CrossPaste/crosspaste-desktop/releases"

    /// Mirrors `CrossPasteWebService.resolveLocalePath` against `https://crosspaste.com/api/meta.json`:
    /// Simplified Chinese (`zh`) maps to `/`, Japanese (`ja`) to `/ja/`, Spanish (`es`) to `/es/`,
    /// and all other locales fall back to `/en/`.
    public static func webURL(localeCode: String, path: String = "") -> URL? {
        URL(string: CrossPasteFFI.crosspasteWebUrl(localeCode: localeCode, path: path))
    }

    public static func faqURL(localeCode: String) -> URL? {
        URL(string: CrossPasteFFI.crosspasteFaqUrl(localeCode: localeCode))
    }

    public static func downloadURL(localeCode: String) -> URL? {
        URL(string: CrossPasteFFI.crosspasteDownloadUrl(localeCode: localeCode))
    }

    public static func tutorialURL(localeCode: String) -> URL? {
        URL(string: CrossPasteFFI.crosspasteTutorialUrl(localeCode: localeCode))
    }
}
