import AppKit
import CrossPasteFFI
import Foundation

/// Active inline formatting flags at the current selection or caret in an `NSTextView`.
public struct RichTextFormattingState: Equatable, Sendable {
    public var bold: Bool
    public var italic: Bool
    public var underline: Bool
    public var strikethrough: Bool

    public init(
        bold: Bool = false,
        italic: Bool = false,
        underline: Bool = false,
        strikethrough: Bool = false
    ) {
        self.bold = bold
        self.italic = italic
        self.underline = underline
        self.strikethrough = strikethrough
    }
}

public enum RichTextFormatToggle: Equatable, Sendable {
    case bold
    case italic
    case underline
    case strikethrough
}

/// WebView-free bidirectional adapter between Rust's ordered-run `RichTextDocument` and AppKit's
/// `NSAttributedString` / `NSTextView`.
///
/// Never invokes `NSAttributedString(data:options:[.documentType: .html])` (WebKit). Instead,
/// runs are appended sequentially into `NSMutableAttributedString` and read back by enumerating
/// effective attribute ranges per paragraph split on `\n`, completely avoiding UTF-8 / UTF-16
/// offset mismatches across Rust and AppKit.
public enum RichTextAttributedAdapter {
    private static let explicitForegroundKey = NSAttributedString.Key("com.crosspaste.explicitForegroundArgb")
    private static let explicitBackgroundKey = NSAttributedString.Key("com.crosspaste.explicitBackgroundArgb")

    /// Converts a shared `RichTextDocument` into an `NSMutableAttributedString` for `NSTextView`.
    ///
    /// Pass `alreadyNormalized: true` when `document` was produced by `parseHtmlToRichText` (or an
    /// already-normalized preview clamp) to avoid a redundant FFI round-trip on `@MainActor`.
    public static func toAttributedString(
        document: RichTextDocument,
        baseFont: NSFont,
        defaultTextColor: NSColor,
        lineHeightMultiple: CGFloat = 1.25,
        alreadyNormalized: Bool = false
    ) -> NSMutableAttributedString {
        let normalized = alreadyNormalized
            ? document
            : CrossPasteFFI.normalizeRichTextDocument(document: document)
        let result = NSMutableAttributedString()
        let paragraphStyle = makeParagraphStyle(lineHeightMultiple: lineHeightMultiple)
        let newlineAttrs: [NSAttributedString.Key: Any] = [
            .font: baseFont,
            .foregroundColor: defaultTextColor,
            .paragraphStyle: paragraphStyle,
        ]
        var styleAttrsCache: [RichTextStyle: [NSAttributedString.Key: Any]] = [:]

        result.beginEditing()
        defer { result.endEditing() }

        for (index, paragraph) in normalized.paragraphs.enumerated() {
            if index > 0 {
                result.append(NSAttributedString(string: "\n", attributes: newlineAttrs))
            }

            for run in paragraph.runs where !run.text.isEmpty {
                let attrs: [NSAttributedString.Key: Any]
                if let cached = styleAttrsCache[run.style] {
                    attrs = cached
                } else {
                    let built = attributes(
                        for: run.style,
                        baseFont: baseFont,
                        defaultTextColor: defaultTextColor,
                        paragraphStyle: paragraphStyle
                    )
                    styleAttrsCache[run.style] = built
                    attrs = built
                }
                result.append(NSAttributedString(string: run.text, attributes: attrs))
            }
        }

        return result
    }

    /// Reads an `NSAttributedString` (typically `NSTextView.textStorage`) back into a normalized
    /// `RichTextDocument`.
    public static func fromAttributedString(
        _ attributed: NSAttributedString,
        defaultTextColor: NSColor
    ) -> RichTextDocument {
        let fullString = attributed.string as NSString
        let totalLength = fullString.length
        if totalLength == 0 {
            return CrossPasteFFI.normalizeRichTextDocument(
                document: RichTextDocument(paragraphs: [RichTextParagraph(runs: [])])
            )
        }

        let defaultArgb = srgbArgb(from: defaultTextColor)
        var paragraphs: [RichTextParagraph] = []
        var location = 0

        while location <= totalLength {
            let searchRange = NSRange(location: location, length: totalLength - location)
            let newlineRange = fullString.range(of: "\n", options: [], range: searchRange)
            let lineRange: NSRange
            let nextLocation: Int
            if newlineRange.location == NSNotFound {
                lineRange = searchRange
                nextLocation = totalLength + 1
            } else {
                lineRange = NSRange(location: location, length: newlineRange.location - location)
                nextLocation = newlineRange.location + newlineRange.length
            }

            var runs: [RichTextRun] = []
            if lineRange.length > 0 {
                attributed.enumerateAttributes(in: lineRange, options: []) { attrs, subrange, _ in
                    let text = fullString.substring(with: subrange)
                    guard !text.isEmpty else { return }
                    let style = extractStyle(from: attrs, defaultForegroundArgb: defaultArgb)
                    runs.append(RichTextRun(text: text, style: style))
                }
            }
            paragraphs.append(RichTextParagraph(runs: runs))
            location = nextLocation
        }

        return CrossPasteFFI.normalizeRichTextDocument(
            document: RichTextDocument(paragraphs: paragraphs)
        )
    }

    /// Computes default typing attributes matching `baseFont` and `defaultTextColor`.
    public static func defaultTypingAttributes(
        baseFont: NSFont,
        defaultTextColor: NSColor,
        lineHeightMultiple: CGFloat = 1.25
    ) -> [NSAttributedString.Key: Any] {
        [
            .font: baseFont,
            .foregroundColor: defaultTextColor,
            .paragraphStyle: makeParagraphStyle(lineHeightMultiple: lineHeightMultiple),
        ]
    }

    /// Inspects the active formatting flags for an `NSTextView`'s selection or caret typing attributes.
    @MainActor
    public static func activeFormattingState(for textView: NSTextView) -> RichTextFormattingState {
        let range = textView.selectedRange()
        guard let storage = textView.textStorage else {
            return formattingState(from: textView.typingAttributes)
        }

        if range.length == 0 {
            return formattingState(from: textView.typingAttributes)
        }

        let clampedRange = NSIntersectionRange(range, NSRange(location: 0, length: storage.length))
        guard clampedRange.length > 0 else {
            return formattingState(from: textView.typingAttributes)
        }

        var allBold = true
        var allItalic = true
        var allUnderline = true
        var allStrike = true
        var sawAny = false
        let fullString = storage.string as NSString

        storage.enumerateAttributes(in: clampedRange, options: []) { attrs, subrange, _ in
            let text = fullString.substring(with: subrange)
            // Skip pure paragraph-separator runs (`\n`/`\r`) whose default attributes must not
            // turn all-bold/all-italic multi-paragraph selections into mixed formatting.
            guard text.contains(where: { $0 != "\n" && $0 != "\r" }) else { return }
            sawAny = true
            let state = formattingState(from: attrs)
            if !state.bold { allBold = false }
            if !state.italic { allItalic = false }
            if !state.underline { allUnderline = false }
            if !state.strikethrough { allStrike = false }
        }

        guard sawAny else {
            return formattingState(from: textView.typingAttributes)
        }
        return RichTextFormattingState(
            bold: allBold,
            italic: allItalic,
            underline: allUnderline,
            strikethrough: allStrike
        )
    }

    /// Toggles bold, italic, underline, or strikethrough on the active selection (or caret typing
    /// attributes if selection is empty). Returns `true` if the backing text storage was modified.
    @MainActor
    @discardableResult
    public static func toggleFormatting(
        _ toggle: RichTextFormatToggle,
        in textView: NSTextView,
        baseFont: NSFont
    ) -> Bool {
        let currentState = activeFormattingState(for: textView)
        let enable: Bool
        switch toggle {
        case .bold: enable = !currentState.bold
        case .italic: enable = !currentState.italic
        case .underline: enable = !currentState.underline
        case .strikethrough: enable = !currentState.strikethrough
        }

        let range = textView.selectedRange()
        if range.length == 0 {
            var typing = textView.typingAttributes
            applyToggle(toggle, enabled: enable, to: &typing, fallbackFont: baseFont)
            textView.typingAttributes = typing
            return false
        }

        guard let storage = textView.textStorage else { return false }
        let clampedRange = NSIntersectionRange(range, NSRange(location: 0, length: storage.length))
        guard clampedRange.length > 0 else { return false }

        storage.beginEditing()
        storage.enumerateAttributes(in: clampedRange, options: []) { existing, subrange, _ in
            var updated = existing
            applyToggle(toggle, enabled: enable, to: &updated, fallbackFont: baseFont)
            storage.setAttributes(updated, range: subrange)
        }
        storage.endEditing()

        var typing = textView.typingAttributes
        applyToggle(toggle, enabled: enable, to: &typing, fallbackFont: baseFont)
        textView.typingAttributes = typing
        return true
    }

    // MARK: - Internal Helpers

    private static func makeParagraphStyle(lineHeightMultiple: CGFloat) -> NSParagraphStyle {
        let style = NSMutableParagraphStyle()
        style.lineHeightMultiple = lineHeightMultiple
        return style
    }

    private static func attributes(
        for style: RichTextStyle,
        baseFont: NSFont,
        defaultTextColor: NSColor,
        paragraphStyle: NSParagraphStyle
    ) -> [NSAttributedString.Key: Any] {
        let font = fontWithTraits(baseFont: baseFont, bold: style.bold, italic: style.italic)
        var attrs: [NSAttributedString.Key: Any] = [
            .font: font,
            .paragraphStyle: paragraphStyle,
        ]

        if style.underline {
            attrs[.underlineStyle] = NSUnderlineStyle.single.rawValue
        }
        if style.strikethrough {
            attrs[.strikethroughStyle] = NSUnderlineStyle.single.rawValue
        }

        if let fg = style.foregroundArgb {
            attrs[.foregroundColor] = NSColor(argb: UInt32(bitPattern: fg))
            attrs[explicitForegroundKey] = NSNumber(value: fg)
        } else {
            attrs[.foregroundColor] = defaultTextColor
        }

        if let bg = style.backgroundArgb {
            attrs[.backgroundColor] = NSColor(argb: UInt32(bitPattern: bg))
            attrs[explicitBackgroundKey] = NSNumber(value: bg)
        }

        return attrs
    }

    private static func formattingState(from attrs: [NSAttributedString.Key: Any]) -> RichTextFormattingState {
        let font = attrs[.font] as? NSFont
        let traits = font?.fontDescriptor.symbolicTraits ?? []
        let underline = (attrs[.underlineStyle] as? Int ?? 0) != 0
        let strike = (attrs[.strikethroughStyle] as? Int ?? 0) != 0
        return RichTextFormattingState(
            bold: traits.contains(.bold),
            italic: traits.contains(.italic),
            underline: underline,
            strikethrough: strike
        )
    }

    private static func extractStyle(
        from attrs: [NSAttributedString.Key: Any],
        defaultForegroundArgb: Int32?
    ) -> RichTextStyle {
        let flags = formattingState(from: attrs)

        let foregroundArgb: Int32?
        if let explicit = attrs[explicitForegroundKey] as? NSNumber {
            foregroundArgb = explicit.int32Value
        } else if let color = attrs[.foregroundColor] as? NSColor,
                  let argb = srgbArgb(from: color),
                  argb != defaultForegroundArgb,
                  ((UInt32(bitPattern: argb) >> 24) & 0xFF) > 0
        {
            foregroundArgb = argb
        } else {
            foregroundArgb = nil
        }

        let backgroundArgb: Int32?
        if let explicit = attrs[explicitBackgroundKey] as? NSNumber {
            backgroundArgb = explicit.int32Value
        } else if let color = attrs[.backgroundColor] as? NSColor,
                  let argb = srgbArgb(from: color),
                  ((UInt32(bitPattern: argb) >> 24) & 0xFF) > 0
        {
            backgroundArgb = argb
        } else {
            backgroundArgb = nil
        }

        return RichTextStyle(
            bold: flags.bold,
            italic: flags.italic,
            underline: flags.underline,
            strikethrough: flags.strikethrough,
            foregroundArgb: foregroundArgb,
            backgroundArgb: backgroundArgb
        )
    }

    private static func applyToggle(
        _ toggle: RichTextFormatToggle,
        enabled: Bool,
        to attrs: inout [NSAttributedString.Key: Any],
        fallbackFont: NSFont
    ) {
        let currentFont = (attrs[.font] as? NSFont) ?? fallbackFont
        let currentTraits = currentFont.fontDescriptor.symbolicTraits
        switch toggle {
        case .bold:
            attrs[.font] = fontWithTraits(
                baseFont: currentFont,
                bold: enabled,
                italic: currentTraits.contains(.italic)
            )
        case .italic:
            attrs[.font] = fontWithTraits(
                baseFont: currentFont,
                bold: currentTraits.contains(.bold),
                italic: enabled
            )
        case .underline:
            if enabled {
                attrs[.underlineStyle] = NSUnderlineStyle.single.rawValue
            } else {
                attrs.removeValue(forKey: .underlineStyle)
            }
        case .strikethrough:
            if enabled {
                attrs[.strikethroughStyle] = NSUnderlineStyle.single.rawValue
            } else {
                attrs.removeValue(forKey: .strikethroughStyle)
            }
        }
    }

    /// Resolves an `NSFont` carrying the requested bold and italic symbolic traits while preserving
    /// the original font's family and point size whenever possible. If the chosen UI font lacks a
    /// bold or italic variant (e.g. Monaco), falls back to a system font that carries the requested
    /// traits so both rendering and `fromAttributedString` round-tripping remain lossless.
    public static func fontWithTraits(baseFont: NSFont, bold: Bool, italic: Bool) -> NSFont {
        if let converted = convertFont(baseFont, bold: bold, italic: italic) {
            return converted
        }

        if baseFont.isFixedPitch {
            let mono = NSFont.monospacedSystemFont(
                ofSize: baseFont.pointSize,
                weight: bold ? .bold : .regular
            )
            if let converted = convertFont(mono, bold: bold, italic: italic) {
                return converted
            }
        }

        let system = NSFont.systemFont(
            ofSize: baseFont.pointSize,
            weight: bold ? .bold : .regular
        )
        if let converted = convertFont(system, bold: bold, italic: italic) {
            return converted
        }

        var desired: NSFontDescriptor.SymbolicTraits = []
        if bold { desired.insert(.bold) }
        if italic { desired.insert(.italic) }
        let fallbackDescriptor = NSFontDescriptor(fontAttributes: [.family: "Helvetica Neue"])
            .withSymbolicTraits(desired)
        if let fallback = NSFont(descriptor: fallbackDescriptor, size: baseFont.pointSize),
           matchesRequestedTraits(fallback, bold: bold, italic: italic)
        {
            return fallback
        }

        return system
    }

    private static func convertFont(_ source: NSFont, bold: Bool, italic: Bool) -> NSFont? {
        let manager = NSFontManager.shared
        var font = source

        font = bold
            ? manager.convert(font, toHaveTrait: .boldFontMask)
            : manager.convert(font, toNotHaveTrait: .boldFontMask)
        font = italic
            ? manager.convert(font, toHaveTrait: .italicFontMask)
            : manager.convert(font, toNotHaveTrait: .italicFontMask)

        if matchesRequestedTraits(font, bold: bold, italic: italic) {
            return font
        }

        var desired = source.fontDescriptor.symbolicTraits
        if bold { desired.insert(.bold) } else { desired.remove(.bold) }
        if italic { desired.insert(.italic) } else { desired.remove(.italic) }
        let descriptor = source.fontDescriptor.withSymbolicTraits(desired)
        if let converted = NSFont(descriptor: descriptor, size: source.pointSize),
           matchesRequestedTraits(converted, bold: bold, italic: italic)
        {
            return converted
        }
        return nil
    }

    private static func matchesRequestedTraits(_ font: NSFont, bold: Bool, italic: Bool) -> Bool {
        let traits = font.fontDescriptor.symbolicTraits
        return traits.contains(.bold) == bold && traits.contains(.italic) == italic
    }

    public static func srgbArgb(from color: NSColor) -> Int32? {
        guard let rgb = color.usingColorSpace(.sRGB) else { return nil }
        let a = UInt32((min(max(rgb.alphaComponent, 0), 1) * 255.0).rounded())
        let r = UInt32((min(max(rgb.redComponent, 0), 1) * 255.0).rounded())
        let g = UInt32((min(max(rgb.greenComponent, 0), 1) * 255.0).rounded())
        let b = UInt32((min(max(rgb.blueComponent, 0), 1) * 255.0).rounded())
        return Int32(bitPattern: (a << 24) | (r << 16) | (g << 8) | b)
    }
}
