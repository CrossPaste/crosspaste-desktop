import AppKit
import Foundation
import SwiftUI

/// Represents a selectable UI font entry, matching Kotlin `FontInfo` (`FontManager.kt`).
public struct CrossPasteFontOption: Equatable, Hashable, Identifiable, Sendable {
    public let id: String
    public let uri: String
    public let name: String
    public let familyName: String?

    public init(id: String, uri: String, name: String, familyName: String?) {
        self.id = id
        self.uri = uri
        self.name = name
        self.familyName = familyName
    }

    public static let systemDefault = CrossPasteFontOption(
        id: "default",
        uri: "",
        name: "Default",
        familyName: nil
    )
}

/// Resolves, caches, and enumerates macOS system fonts using Kotlin-compatible `system:` font URIs.
public enum CrossPasteFontResolver {
    private static let systemSchemePrefix = "system:"

    private struct FontCacheKey: Hashable {
        let familyName: String
        let sizeTenths: Int
        let weightRaw: CGFloat
    }

    private final class FontCache: @unchecked Sendable {
        private let lock = NSLock()
        private var storage: [FontCacheKey: NSFont] = [:]

        func get(_ key: FontCacheKey) -> NSFont? {
            lock.lock()
            defer { lock.unlock() }
            return storage[key]
        }

        func set(_ font: NSFont, for key: FontCacheKey) {
            lock.lock()
            defer { lock.unlock() }
            if storage.count > 256 {
                storage.removeAll(keepingCapacity: true)
            }
            storage[key] = font
        }
    }

    private static let cache = FontCache()

    /// Builds a Kotlin-compatible `system:<encoded-family>` URI (matching `URI("system", name, null)`).
    public static func systemFontURI(forFamily familyName: String) -> String {
        let trimmed = familyName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return "" }
        let encoded = trimmed.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? trimmed
        return systemSchemePrefix + encoded
    }

    /// Parses a persisted config `font` URI back into a macOS font family name, or `nil` for system default.
    public static func familyName(fromURI uri: String) -> String? {
        let trimmed = uri.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }

        if trimmed.lowercased().hasPrefix(systemSchemePrefix) {
            let rawPart = String(trimmed.dropFirst(systemSchemePrefix.count))
            let decoded = (rawPart.removingPercentEncoding ?? rawPart)
                .trimmingCharacters(in: .whitespacesAndNewlines)
            return decoded.isEmpty ? nil : decoded
        }

        // Ignore unsupported schemes (e.g. legacy JVM `file:` / `resource:` font URIs) and fall back to default.
        if trimmed.contains(":") {
            return nil
        }

        return trimmed
    }

    /// Resolves the active `CrossPasteFontOption` for a persisted `font` URI.
    public static func resolveOption(
        forURI uri: String,
        availableFonts: [CrossPasteFontOption]
    ) -> CrossPasteFontOption {
        let trimmed = uri.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return .systemDefault }

        if let exact = availableFonts.first(where: { $0.uri == trimmed }) {
            return exact
        }

        if let parsedFamily = familyName(fromURI: trimmed) {
            if let byFamily = availableFonts.first(where: { $0.familyName == parsedFamily }) {
                return byFamily
            }
            if let caseInsensitive = availableFonts.first(where: {
                $0.familyName?.caseInsensitiveCompare(parsedFamily) == .orderedSame
            }) {
                return caseInsensitive
            }
        }

        return .systemDefault
    }

    /// Returns user-facing display label for a persisted `font` URI without requiring full font enumeration.
    public static func displayName(forURI uri: String) -> String {
        familyName(fromURI: uri) ?? CrossPasteFontOption.systemDefault.name
    }

    /// Enumerates usable macOS system font families (excluding private `.` prefixed system fonts).
    public static func availableSystemFontFamilies() -> [String] {
        NSFontManager.shared.availableFontFamilies
            .filter { !$0.isEmpty && !$0.hasPrefix(".") }
            .sorted { $0.localizedCaseInsensitiveCompare($1) == .orderedAscending }
    }

    /// Builds the full selectable font list starting with `Default`, followed by sorted system fonts.
    public static func selectableFonts() -> [CrossPasteFontOption] {
        var options: [CrossPasteFontOption] = [.systemDefault]
        let families = availableSystemFontFamilies()
        options.reserveCapacity(families.count + 1)
        for family in families {
            let uri = systemFontURI(forFamily: family)
            options.append(
                CrossPasteFontOption(
                    id: uri,
                    uri: uri,
                    name: family,
                    familyName: family
                )
            )
        }
        return options
    }

    /// Maps SwiftUI `Font.Weight` to AppKit `NSFont.Weight`.
    public static func nsFontWeight(from weight: Font.Weight) -> NSFont.Weight {
        switch weight {
        case .ultraLight: return .ultraLight
        case .thin: return .thin
        case .light: return .light
        case .regular: return .regular
        case .medium: return .medium
        case .semibold: return .semibold
        case .bold: return .bold
        case .heavy: return .heavy
        case .black: return .black
        default: return .regular
        }
    }

    /// Resolves an AppKit `NSFont` for the optional custom family, falling back cleanly to the system font.
    public static func nsFont(
        familyName: String?,
        size: CGFloat,
        weight: NSFont.Weight = .regular
    ) -> NSFont {
        guard let familyName, !familyName.isEmpty else {
            return NSFont.systemFont(ofSize: size, weight: weight)
        }

        let key = FontCacheKey(
            familyName: familyName,
            sizeTenths: Int((size * 10).rounded()),
            weightRaw: weight.rawValue
        )
        if let cached = cache.get(key) {
            return cached
        }

        let descriptor = NSFontDescriptor(fontAttributes: [
            .family: familyName,
            .traits: [NSFontDescriptor.TraitKey.weight: weight],
        ])
        let resolved: NSFont
        if let matched = NSFont(descriptor: descriptor, size: size),
           matched.familyName?.caseInsensitiveCompare(familyName) == .orderedSame
        {
            resolved = matched
        } else if let byManager = NSFontManager.shared.font(
            withFamily: familyName,
            traits: weight >= .semibold ? .boldFontMask : [],
            weight: appKitIntegerWeight(for: weight),
            size: size
        ) {
            resolved = byManager
        } else {
            resolved = NSFont.systemFont(ofSize: size, weight: weight)
        }

        cache.set(resolved, for: key)
        return resolved
    }

    /// Resolves a SwiftUI `Font` for the optional custom family, preserving system font when nil.
    public static func swiftUIFont(
        familyName: String?,
        size: CGFloat,
        weight: Font.Weight = .regular
    ) -> Font {
        guard let familyName, !familyName.isEmpty else {
            return .system(size: size, weight: weight)
        }
        return Font(nsFont(familyName: familyName, size: size, weight: nsFontWeight(from: weight)))
    }

    private static func appKitIntegerWeight(for weight: NSFont.Weight) -> Int {
        switch weight {
        case .ultraLight, .thin: return 2
        case .light: return 3
        case .regular: return 5
        case .medium: return 6
        case .semibold: return 8
        case .bold: return 9
        case .heavy, .black: return 11
        default: return 5
        }
    }
}

/// Builds and presents the native macOS font selection `NSMenu` anchored to the Font setting row.
@MainActor
public enum FontMenuPresenter {
    private final class MenuTarget: NSObject {
        let onSelect: (String) -> Void

        init(onSelect: @escaping (String) -> Void) {
            self.onSelect = onSelect
        }

        @objc func handleSelect(_ sender: NSMenuItem) {
            guard let uri = sender.representedObject as? String else { return }
            onSelect(uri)
        }
    }

    public static func buildMenu(
        fonts: [CrossPasteFontOption],
        currentFontURI: String,
        onSelect: @escaping (String) -> Void
    ) -> (menu: NSMenu, target: AnyObject) {
        let target = MenuTarget(onSelect: onSelect)
        let menu = NSMenu()
        menu.autoenablesItems = false
        let resolvedCurrent = CrossPasteFontResolver.resolveOption(
            forURI: currentFontURI,
            availableFonts: fonts
        )

        for option in fonts {
            let item = NSMenuItem(
                title: option.name,
                action: #selector(MenuTarget.handleSelect(_:)),
                keyEquivalent: ""
            )
            item.target = target
            item.representedObject = option.uri
            item.state = option.id == resolvedCurrent.id ? .on : .off
            let previewFont = CrossPasteFontResolver.nsFont(
                familyName: option.familyName,
                size: 13,
                weight: .regular
            )
            item.attributedTitle = NSAttributedString(
                string: option.name,
                attributes: [.font: previewFont]
            )
            menu.addItem(item)
        }
        return (menu, target)
    }

    public static func present(
        from anchorView: NSView?,
        fonts: [CrossPasteFontOption],
        currentFontURI: String,
        isRTL: Bool,
        onSelect: @escaping (String) -> Void
    ) {
        let (menu, target) = buildMenu(
            fonts: fonts,
            currentFontURI: currentFontURI,
            onSelect: onSelect
        )
        withExtendedLifetime(target) {
            if let anchorView, anchorView.window != nil {
                menu.update()
                let origin = LanguageMenuPresenter.popupOrigin(
                    anchorBounds: anchorView.bounds,
                    isFlipped: anchorView.isFlipped,
                    menuWidth: menu.size.width,
                    isRTL: isRTL
                )
                menu.popUp(positioning: nil, at: origin, in: anchorView)
            } else {
                menu.popUp(positioning: nil, at: NSEvent.mouseLocation, in: nil)
            }
        }
    }
}

private struct CrossPasteFontFamilyKey: EnvironmentKey {
    static let defaultValue: String? = nil
}

public extension EnvironmentValues {
    var crossPasteFontFamily: String? {
        get { self[CrossPasteFontFamilyKey.self] }
        set { self[CrossPasteFontFamilyKey.self] = newValue }
    }
}

private struct CrossPasteFontModifier: ViewModifier {
    @Environment(\.crossPasteFontFamily) private var fontFamily
    let size: CGFloat
    let weight: Font.Weight

    func body(content: Content) -> some View {
        content.font(
            CrossPasteFontResolver.swiftUIFont(
                familyName: fontFamily,
                size: size,
                weight: weight
            )
        )
    }
}

public extension View {
    /// Applies the user-selected CrossPaste UI font family (falling back to the system font when default).
    func crossPasteFont(size: CGFloat, weight: Font.Weight = .regular) -> some View {
        modifier(CrossPasteFontModifier(size: size, weight: weight))
    }
}
