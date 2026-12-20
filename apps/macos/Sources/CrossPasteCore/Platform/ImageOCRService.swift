import CrossPasteFFI
import Foundation
import ImageIO
import Vision

// MARK: - Image OCR Service (macOS Vision framework)

/// Determines whether an image clipboard card can invoke macOS Apple Vision raster OCR.
public enum MacOSOCREligibility {
    /// Raster image extensions decodable by Apple ImageIO (`CGImageSource`) and Vision
    /// (`VNImageRequestHandler`). Vector formats such as `.svg` and non-image files are excluded.
    public static let supportedRasterExtensions: Set<String> = [
        "png", "jpg", "jpeg", "jfif", "gif", "webp", "bmp",
        "tif", "tiff", "heic", "heif", "ico", "avif", "jp2",
    ]

    public static func regularFileExists(atPath path: String) -> Bool {
        var isDirectory: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory)
            && !isDirectory.boolValue
    }

    public static func isSupportedRasterExtension(_ path: String?) -> Bool {
        guard let raw = path?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return false
        }
        let ext = (raw as NSString).pathExtension.lowercased()
        return supportedRasterExtensions.contains(ext)
    }

    /// Returns `true` when `path` points to an existing regular file on disk whose extension is a
    /// Vision-supported raster image format.
    public static func isEligibleImagePath(
        _ path: String?,
        fileExists: (String) -> Bool = regularFileExists(atPath:)
    ) -> Bool {
        guard let raw = path?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return false
        }
        guard isSupportedRasterExtension(raw) else {
            return false
        }
        return fileExists(raw)
    }

    /// Returns `true` when `card` should expose the `Extract text` context menu action:
    /// - Excludes non-image cards and still-loading placeholders.
    /// - For multi-image cards with resolved `batchFilePaths`, requires at least one existing
    ///   Vision-supported raster image file in the batch (mixed raster + SVG batches stay eligible;
    ///   pure-SVG or missing-file batches are excluded).
    /// - Otherwise verifies that `thumbnailPath` or `primaryFilePath` exists on disk and has a
    ///   Vision-supported raster extension.
    public static func canExtractText(
        card: PasteCardViewModel,
        batchFilePaths: [String]? = nil,
        fileExists: (String) -> Bool = regularFileExists(atPath:)
    ) -> Bool {
        guard !card.isLoading, card.kind == .image else {
            return false
        }

        if let batchFilePaths, !batchFilePaths.isEmpty {
            return batchFilePaths.contains { isEligibleImagePath($0, fileExists: fileExists) }
        }

        let candidates = [card.thumbnailPath, card.primaryFilePath].compactMap { $0 }
        return candidates.contains { isEligibleImagePath($0, fileExists: fileExists) }
    }
}

/// Language selection mode for macOS system Apple Vision OCR.
public enum MacOSOCRLanguageMode: String, Hashable, Sendable {
    case auto
    case custom
}

/// Complete macOS-local Apple Vision OCR configuration.
public struct MacOSOCRConfig: Equatable, Sendable {
    public var mode: MacOSOCRLanguageMode
    public var preferredLanguages: [String]
    public var usesLanguageCorrection: Bool

    public init(
        mode: MacOSOCRLanguageMode = .auto,
        preferredLanguages: [String] = [],
        usesLanguageCorrection: Bool = true
    ) {
        self.mode = mode
        self.preferredLanguages = preferredLanguages
        self.usesLanguageCorrection = usesLanguageCorrection
    }
}

/// Script compatibility buckets matching Apple Vision `VNRecognizeTextRequest` Revision 3 recognizers.
public enum VisionOCRScriptFamily: Hashable, Sendable {
    case english
    case latinCyrillic
    case chineseJapanese
    case korean
    case arabic
    case thai
    case devanagari
    case other(String)

    /// Whether Apple Vision's recognizer for this non-Latin script family reliably preserves
    /// English text when placed ahead of `en-*` with `automaticallyDetectsLanguage = false`.
    /// Devanagari (`hi-IN`, `mr-IN`) drops or corrupts English in fixed mode, and unknown future
    /// scripts conservatively fall back to automatic detection when paired with English.
    public var supportsCoexistingEnglish: Bool {
        switch self {
        case .chineseJapanese, .korean, .arabic, .thai:
            return true
        case .english, .latinCyrillic, .devanagari, .other:
            return false
        }
    }
}

/// Resolved execution strategy for a macOS Apple Vision text recognition request.
public enum VisionOCRRequestStrategy: Equatable, Sendable {
    /// Automatic language detection (user chose Auto-detect or left Custom empty).
    case automatic
    /// Explicit recognition languages (`automaticallyDetectsLanguage = false`).
    /// For a single non-Latin script paired with English, non-Latin languages are placed first so
    /// Vision selects the script-capable recognizer (which also recognizes English).
    case preferred([String])
    /// Selected languages span incompatible Vision script families (e.g. Chinese + Korean, or
    /// Chinese + German); falls back to automatic detection so no selected language is dropped.
    case automaticMultiScriptFallback([String])
}

/// macOS-local Apple Vision OCR preferences stored in `UserDefaults`.
/// Keeps macOS Vision configuration isolated from the cross-platform `appConfig.json` `ocrLanguage`
/// field (which Kotlin Desktop uses for Tesseract `.traineddata` filenames), while transparently
/// reading any legacy Kotlin `ocrLanguage` value until the user edits OCR preferences on macOS.
public enum MacOSOCRPreferences {
    public static let languageModeKey = "crosspaste.macos.ocr.languageMode"
    public static let preferredLanguagesKey = "crosspaste.macos.ocr.preferredLanguages"
    public static let usesLanguageCorrectionKey = "crosspaste.macos.ocr.usesLanguageCorrection"

    public static func usesLanguageCorrection(in defaults: UserDefaults = .standard) -> Bool {
        if let stored = defaults.object(forKey: usesLanguageCorrectionKey) as? Bool {
            return stored
        }
        return true
    }

    public static func setUsesLanguageCorrection(_ enabled: Bool, in defaults: UserDefaults = .standard) {
        defaults.set(enabled, forKey: usesLanguageCorrectionKey)
    }

    public static func hasExplicitLanguagePreference(in defaults: UserDefaults = .standard) -> Bool {
        defaults.string(forKey: languageModeKey) != nil
    }

    /// Loads effective macOS Vision OCR configuration from `UserDefaults`, falling back to a
    /// read-only one-way migration of `legacyOcrLanguage` when no macOS preference has been saved.
    public static func load(
        legacyOcrLanguage: String = "",
        in defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) -> MacOSOCRConfig {
        let correction = usesLanguageCorrection(in: defaults)
        if let rawMode = defaults.string(forKey: languageModeKey),
           let mode = MacOSOCRLanguageMode(rawValue: rawMode)
        {
            let stored = defaults.stringArray(forKey: preferredLanguagesKey) ?? []
            let normalized = VisionOCRLanguageCatalog.normalizeLanguages(
                stored,
                supportedLanguages: supportedLanguages
            )
            return MacOSOCRConfig(
                mode: mode,
                preferredLanguages: normalized,
                usesLanguageCorrection: correction
            )
        }

        let migrated = VisionOCRLanguageCatalog.resolvePreferredLanguages(
            from: legacyOcrLanguage,
            supportedLanguages: supportedLanguages
        )
        return MacOSOCRConfig(
            mode: migrated.isEmpty ? .auto : .custom,
            preferredLanguages: migrated,
            usesLanguageCorrection: correction
        )
    }

    public static func saveMode(
        _ mode: MacOSOCRLanguageMode,
        preservingLanguages languages: [String],
        in defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) {
        let normalized = VisionOCRLanguageCatalog.normalizeLanguages(
            languages,
            supportedLanguages: supportedLanguages
        )
        defaults.set(mode.rawValue, forKey: languageModeKey)
        defaults.set(normalized, forKey: preferredLanguagesKey)
    }

    public static func savePreferredLanguages(
        _ languages: [String],
        in defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) {
        saveMode(
            .custom,
            preservingLanguages: languages,
            in: defaults,
            supportedLanguages: supportedLanguages
        )
    }
}

/// Dynamic Apple Vision recognition-language helper for macOS.
/// Queries system-supported BCP-47 languages directly from `VNRecognizeTextRequest` and
/// transparently normalizes legacy Kotlin Tesseract codes if present in migrated settings.
public enum VisionOCRLanguageCatalog {
    private static let legacyCodeMap: [String: String] = [
        "deu": "de-DE",
        "eng": "en-US",
        "spa": "es-ES",
        "fra": "fr-FR",
        "kor": "ko-KR",
        "jpn": "ja-JP",
        "por": "pt-BR",
        "chi_sim": "zh-Hans",
        "chi_tra": "zh-Hant",
    ]

    private static let latinCyrillicPrimaryCodes: Set<String> = [
        "fr", "it", "de", "es", "pt", "ru", "uk", "vi", "tr", "id",
        "cs", "da", "nl", "no", "nn", "nb", "ms", "pl", "ro", "sv", "fi",
    ]

    private static let cachedSystemLanguages: [String] = {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        return (try? request.supportedRecognitionLanguages()) ?? []
    }()

    /// Returns all BCP-47 language codes supported by macOS Apple Vision (`.accurate`).
    public static func systemSupportedLanguages() -> [String] {
        cachedSystemLanguages
    }

    /// Classifies an Apple Vision BCP-47 code into its script recognizer compatibility bucket.
    public static func scriptFamily(for languageCode: String) -> VisionOCRScriptFamily {
        let primary = String(languageCode.split(whereSeparator: { $0 == "-" || $0 == "_" }).first ?? "")
            .lowercased()
        switch primary {
        case "en":
            return .english
        case "zh", "yue", "ja":
            return .chineseJapanese
        case "ko":
            return .korean
        case "ar", "ars":
            return .arabic
        case "th":
            return .thai
        case "hi", "mr":
            return .devanagari
        default:
            if latinCyrillicPrimaryCodes.contains(primary) {
                return .latinCyrillic
            }
            return .other(primary)
        }
    }

    /// Normalizes a list of language tokens (BCP-47 or legacy Tesseract codes) against system-supported
    /// Apple Vision languages, preserving order and deduplicating.
    public static func normalizeLanguages(
        _ tokens: [String],
        supportedLanguages: [String]? = nil
    ) -> [String] {
        let supported = supportedLanguages ?? cachedSystemLanguages
        var canonicalByLower: [String: String] = [:]
        for code in supported {
            canonicalByLower[code.lowercased()] = code
        }

        var seen = Set<String>()
        var result: [String] = []
        for token in tokens {
            let trimmed = token.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { continue }
            let mapped = legacyCodeMap[trimmed.lowercased()] ?? trimmed
            if let canonical = canonicalByLower[mapped.lowercased()],
               seen.insert(canonical).inserted
            {
                result.append(canonical)
            }
        }
        return result
    }

    /// Resolves `+`-delimited `ocrLanguage` config into ordered, deduplicated Apple Vision
    /// BCP-47 codes supported by the current macOS system. Returns `[]` when empty or when
    /// no supported preferred languages are present.
    public static func resolvePreferredLanguages(
        from raw: String,
        supportedLanguages: [String]? = nil
    ) -> [String] {
        let tokens = raw.split(separator: "+").map(String.init)
        return normalizeLanguages(tokens, supportedLanguages: supportedLanguages)
    }

    /// Computes the safe Apple Vision request strategy for the selected mode and preferred languages.
    ///
    /// Apple Vision locks `.accurate` recognition to the script family of `recognitionLanguages[0]`
    /// whenever `automaticallyDetectsLanguage == false`. Putting English ahead of a non-Latin language
    /// (e.g. `["en-US", "zh-Hans"]`) causes Vision to drop non-Latin text silently, while combining
    /// incompatible script families (e.g. Chinese + Korean, or Chinese + German) cannot be covered
    /// simultaneously without automatic detection.
    public static func resolveRequestStrategy(
        mode: MacOSOCRLanguageMode,
        preferredLanguages: [String],
        supportedLanguages: [String]? = nil
    ) -> VisionOCRRequestStrategy {
        guard mode == .custom else { return .automatic }
        let normalized = normalizeLanguages(
            preferredLanguages,
            supportedLanguages: supportedLanguages
        )
        guard !normalized.isEmpty else { return .automatic }

        var english: [String] = []
        var latinCyrillic: [String] = []
        var nonLatin: [String] = []
        var nonLatinFamilies = Set<VisionOCRScriptFamily>()

        for code in normalized {
            let family = scriptFamily(for: code)
            switch family {
            case .english:
                english.append(code)
            case .latinCyrillic:
                latinCyrillic.append(code)
            default:
                nonLatin.append(code)
                nonLatinFamilies.insert(family)
            }
        }

        if nonLatin.isEmpty {
            // Pure English / Latin / Cyrillic list: Vision handles them together in exact priority order.
            return .preferred(normalized)
        }

        if latinCyrillic.isEmpty,
           nonLatinFamilies.count == 1,
           let family = nonLatinFamilies.first,
           english.isEmpty || family.supportsCoexistingEnglish
        {
            // Single non-Latin script family (alone, or paired with English when Vision's recognizer
            // reliably co-recognizes English): place non-Latin languages ahead of English while
            // preserving relative priority within each group.
            return .preferred(nonLatin + english)
        }

        // Multiple incompatible script families (e.g. Chinese + Korean, or Chinese + German):
        // fall back to system automatic language detection so none of the selected languages are lost.
        return .automaticMultiScriptFallback(normalized)
    }

    /// Returns a human-readable localized name for an Apple Vision language code.
    public static func displayName(for languageCode: String, localeCode: String) -> String {
        let locale = Locale(identifier: localeCode)
        if let localized = locale.localizedString(forIdentifier: languageCode),
           !localized.isEmpty,
           localized.caseInsensitiveCompare(languageCode) != .orderedSame
        {
            return localized
        }
        // Fallback for non-standard region codes returned by Vision (e.g. "vi-VT").
        let primary = String(languageCode.split(whereSeparator: { $0 == "-" || $0 == "_" }).first ?? "")
        if !primary.isEmpty,
           let byLanguage = locale.localizedString(forLanguageCode: primary),
           !byLanguage.isEmpty
        {
            return byLanguage
        }
        return languageCode
    }
}

public enum ImageOCRService {
    /// Creates the system Apple Vision text recognition request for `config`.
    public static func makeRecognitionRequest(
        config: MacOSOCRConfig,
        supportedLanguages: [String]? = nil
    ) -> VNRecognizeTextRequest {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = config.usesLanguageCorrection
        let strategy = VisionOCRLanguageCatalog.resolveRequestStrategy(
            mode: config.mode,
            preferredLanguages: config.preferredLanguages,
            supportedLanguages: supportedLanguages
        )
        switch strategy {
        case .automatic, .automaticMultiScriptFallback:
            request.automaticallyDetectsLanguage = true
        case let .preferred(languages):
            request.automaticallyDetectsLanguage = false
            request.recognitionLanguages = languages
        }
        return request
    }

    /// Convenience overload reading macOS preferences (with read-only legacy Kotlin migration).
    public static func makeRecognitionRequest(
        legacyOcrLanguage: String = "",
        defaults: UserDefaults = .standard,
        supportedLanguages: [String]? = nil
    ) -> VNRecognizeTextRequest {
        let config = MacOSOCRPreferences.load(
            legacyOcrLanguage: legacyOcrLanguage,
            in: defaults,
            supportedLanguages: supportedLanguages
        )
        return makeRecognitionRequest(config: config, supportedLanguages: supportedLanguages)
    }

    private static func recognizeTextSync(atPath path: String, config: MacOSOCRConfig) throws -> String {
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil)
        else {
            throw NSError(
                domain: "CrossPaste.OCR",
                code: 1,
                userInfo: [NSLocalizedDescriptionKey: "Unable to read image for OCR."]
            )
        }

        let request = makeRecognitionRequest(config: config)
        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try handler.perform([request])
        let lines = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
        return lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    public static func recognizeText(
        atPath path: String,
        config: MacOSOCRConfig,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        DispatchQueue.global(qos: .userInitiated).async {
            do {
                let text = try recognizeTextSync(atPath: path, config: config)
                Task { @MainActor in
                    completion(.success(text))
                }
            } catch {
                Task { @MainActor in
                    completion(.failure(error))
                }
            }
        }
    }

    /// Runs OCR sequentially across all image paths in a paste card and joins non-empty results
    /// with `\n` (matching Kotlin `ExtractTextMenuContributor.extractText`).
    public static func recognizeText(
        atPaths paths: [String],
        config: MacOSOCRConfig,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        DispatchQueue.global(qos: .userInitiated).async {
            var parts: [String] = []
            var anySucceeded = false
            var firstError: Error?

            for path in paths {
                do {
                    let recognized = try recognizeTextSync(atPath: path, config: config)
                    anySucceeded = true
                    if !recognized.isEmpty {
                        parts.append(recognized)
                    }
                } catch {
                    if firstError == nil {
                        firstError = error
                    }
                }
            }

            if !anySucceeded, let firstError {
                Task { @MainActor in
                    completion(.failure(firstError))
                }
            } else {
                let combined = parts.joined(separator: "\n")
                Task { @MainActor in
                    completion(.success(combined))
                }
            }
        }
    }

    public static func recognizeText(
        atPath path: String,
        legacyOcrLanguage: String = "",
        defaults: UserDefaults = .standard,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        let config = MacOSOCRPreferences.load(
            legacyOcrLanguage: legacyOcrLanguage,
            in: defaults
        )
        recognizeText(atPath: path, config: config, completion: completion)
    }

    public static func recognizeText(
        atPaths paths: [String],
        legacyOcrLanguage: String = "",
        defaults: UserDefaults = .standard,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        let config = MacOSOCRPreferences.load(
            legacyOcrLanguage: legacyOcrLanguage,
            in: defaults
        )
        recognizeText(atPaths: paths, config: config, completion: completion)
    }
}
