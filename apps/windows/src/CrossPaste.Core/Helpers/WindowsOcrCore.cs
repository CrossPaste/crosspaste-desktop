using System.Text;
using System.Text.Json;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Language selection mode for Windows native <c>Windows.Media.Ocr</c> recognition.
/// </summary>
public enum WindowsOcrLanguageMode
{
    /// <summary>Uses the Windows user profile language (<c>TryCreateFromUserProfileLanguages</c>).</summary>
    Auto,

    /// <summary>Uses a specific installed Windows OCR language pack (<c>TryCreateFromLanguage</c>).</summary>
    Custom,
}

/// <summary>
/// Metadata for one installed Windows OCR recognizer language pack.
/// </summary>
public sealed record WindowsOcrLanguageInfo(
    string LanguageTag,
    string DisplayName,
    string NativeName);

/// <summary>
/// Effective Windows-local OCR configuration.
/// When <see cref="Mode"/> is <see cref="WindowsOcrLanguageMode.Custom"/> and the previously saved
/// language pack is no longer installed on Windows, <see cref="SelectedLanguageTag"/> is
/// <see langword="null"/> and <see cref="MissingLanguageTag"/> preserves the saved tag so the UI
/// can report the missing pack and active fallback instead of silently highlighting another entry.
/// </summary>
public sealed record WindowsOcrConfig(
    WindowsOcrLanguageMode Mode,
    string? SelectedLanguageTag,
    string? MissingLanguageTag = null)
{
    public static WindowsOcrConfig DefaultAuto => new(WindowsOcrLanguageMode.Auto, null, null);
}

/// <summary>
/// Determines whether a clipboard card can invoke Windows native raster OCR.
/// </summary>
public static class WindowsOcrEligibility
{
    /// <summary>
    /// Returns <see langword="true"/> when the card should offer the "Extract text" context menu
    /// action. Single-image <c>.svg</c> cards and pure-<c>.svg</c> multi-image batches are excluded
    /// because Windows WIC <c>BitmapDecoder</c> only decodes raster formats; mixed raster + SVG
    /// batches remain eligible so text can still be extracted from raster members.
    /// </summary>
    public static bool CanExtractText(
        PasteCardViewModel card,
        IReadOnlyList<string>? batchFilePaths = null)
    {
        if (card.IsLoading || card.Kind != PasteKind.Image)
        {
            return false;
        }

        var hasImageReference = !string.IsNullOrEmpty(card.ThumbnailPath)
            || !string.IsNullOrEmpty(card.PrimaryFilePath)
            || (card.FileCount ?? 0) > 0
            || (batchFilePaths is not null && batchFilePaths.Count > 0);
        if (!hasImageReference)
        {
            return false;
        }

        if (batchFilePaths is not null && batchFilePaths.Count > 0)
        {
            for (var i = 0; i < batchFilePaths.Count; i++)
            {
                var path = batchFilePaths[i];
                if (!string.IsNullOrWhiteSpace(path) && !ImageCardDisplayHelper.IsSvgFile(path))
                {
                    return true;
                }
            }
            return false;
        }

        if ((card.FileCount ?? 1) <= 1)
        {
            var candidate = card.ThumbnailPath ?? card.PrimaryFilePath ?? card.PrimaryFileName;
            if (ImageCardDisplayHelper.IsSvgFile(candidate))
            {
                return false;
            }
        }

        return true;
    }
}

/// <summary>
/// Pure-logic language catalog and legacy Kotlin Tesseract code mapper for Windows native
/// <c>Windows.Media.Ocr</c>.
/// </summary>
public static class WindowsOcrLanguageCatalog
{
    private static readonly Dictionary<string, string> LegacyCodeMap = new(StringComparer.OrdinalIgnoreCase)
    {
        ["deu"] = "de",
        ["eng"] = "en",
        ["spa"] = "es",
        ["fas"] = "fa",
        ["fra"] = "fr",
        ["kor"] = "ko",
        ["jpn"] = "ja",
        ["por"] = "pt",
        ["chi_sim"] = "zh-Hans",
        ["chi_tra"] = "zh-Hant",
    };

    private static readonly HashSet<string> NonLatinPrimarySubtags = new(StringComparer.OrdinalIgnoreCase)
    {
        "zh", "yue", "ja", "ko", "ar", "fa", "he", "th", "hi", "mr", "ru", "uk", "el",
    };

    /// <summary>
    /// Maps a requested BCP-47 language tag (or legacy Kotlin Tesseract code such as
    /// <c>chi_sim</c> / <c>eng</c>) onto an installed Windows OCR language tag.
    /// </summary>
    public static string? ResolveInstalledLanguageTag(
        string? requestedTag,
        IReadOnlyList<string> installedTags)
    {
        if (string.IsNullOrWhiteSpace(requestedTag) || installedTags.Count == 0)
        {
            return null;
        }

        var rawTrimmed = requestedTag.Trim();
        var mapped = LegacyCodeMap.TryGetValue(rawTrimmed, out var mappedValue)
            ? mappedValue
            : rawTrimmed.Replace('_', '-');

        // 1. Exact case-insensitive match.
        foreach (var installed in installedTags)
        {
            if (string.Equals(installed, mapped, StringComparison.OrdinalIgnoreCase))
            {
                return installed;
            }
        }

        // 2. Prefix match on subtag boundary (e.g. "zh-Hans" -> "zh-Hans-CN", "en" -> "en-US").
        var prefix = mapped + "-";
        foreach (var installed in installedTags)
        {
            if (installed.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
            {
                return installed;
            }
        }

        // 3. Reverse prefix match (e.g. "ja-JP" -> installed "ja").
        foreach (var installed in installedTags)
        {
            if (mapped.StartsWith(installed + "-", StringComparison.OrdinalIgnoreCase))
            {
                return installed;
            }
        }

        // 4. Primary subtag fallback only when no explicit script subtag was requested
        // (avoids silently mapping zh-Hans to zh-Hant-TW).
        var parts = mapped.Split('-', StringSplitOptions.RemoveEmptyEntries);
        var hasExplicitScript = parts.Length >= 2 && parts[1].Length == 4;
        if (parts.Length >= 1 && !hasExplicitScript)
        {
            var primary = parts[0];
            foreach (var installed in installedTags)
            {
                var installedPrimary = installed.Split('-', StringSplitOptions.RemoveEmptyEntries).FirstOrDefault();
                if (string.Equals(installedPrimary, primary, StringComparison.OrdinalIgnoreCase))
                {
                    return installed;
                }
            }
        }

        return null;
    }

    /// <summary>
    /// Performs one-way read-only migration of Kotlin's <c>+</c>-delimited <c>ocrLanguage</c>
    /// setting (e.g. <c>"eng+chi_sim"</c>) into a single installed Windows OCR language tag.
    /// When both English and a non-Latin/CJK pack are present, prefers the non-Latin pack because
    /// Windows CJK OCR engines also recognize English/ASCII while <c>en-*</c> drops CJK text.
    /// </summary>
    public static string? MigrateLegacyOcrLanguage(
        string? legacyOcrLanguage,
        IReadOnlyList<string> installedTags)
    {
        if (string.IsNullOrWhiteSpace(legacyOcrLanguage) || installedTags.Count == 0)
        {
            return null;
        }

        var resolved = new List<string>();
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var rawToken in legacyOcrLanguage.Split('+', StringSplitOptions.RemoveEmptyEntries))
        {
            var match = ResolveInstalledLanguageTag(rawToken, installedTags);
            if (match is not null && seen.Add(match))
            {
                resolved.Add(match);
            }
        }

        if (resolved.Count == 0)
        {
            return null;
        }

        foreach (var tag in resolved)
        {
            var primary = tag.Split('-', StringSplitOptions.RemoveEmptyEntries).FirstOrDefault() ?? string.Empty;
            if (NonLatinPrimarySubtags.Contains(primary))
            {
                return tag;
            }
        }

        return resolved[0];
    }

    /// <summary>
    /// Resolves the effective installed language tag for a recognition call, returning
    /// <see langword="null"/> when Auto mode should be used (including when a previously saved
    /// custom language pack is no longer installed on Windows).
    /// </summary>
    public static string? ResolveEffectiveLanguageTag(
        WindowsOcrConfig config,
        IReadOnlyList<string> installedTags)
    {
        if (config.Mode != WindowsOcrLanguageMode.Custom)
        {
            return null;
        }

        return ResolveInstalledLanguageTag(config.SelectedLanguageTag, installedTags);
    }
}

/// <summary>
/// Windows-local OCR preferences persisted independently from cross-platform <c>appConfig.json</c>
/// (which Kotlin Desktop uses for Tesseract <c>.traineddata</c> filenames), mirroring macOS
/// <c>MacOSOCRPreferences</c>. Uses AOT-safe manual JSON serialization.
/// </summary>
public sealed class WindowsOcrPreferencesStore
{
    public static WindowsOcrPreferencesStore Default { get; } = new(DefaultFilePath());

    private readonly string _filePath;
    private readonly object _gate = new();

    public WindowsOcrPreferencesStore(string filePath)
    {
        _filePath = filePath;
    }

    public string FilePath => _filePath;

    public static string DefaultFilePath()
    {
        var localAppData = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (string.IsNullOrWhiteSpace(localAppData))
        {
            localAppData = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
        }

        return Path.Combine(localAppData, "CrossPaste", "windows_ocr_prefs.json");
    }

    public bool HasExplicitPreference()
    {
        lock (_gate)
        {
            return TryReadStoredLocked() is not null;
        }
    }

    /// <summary>
    /// Loads Windows-local OCR preferences, falling back to a one-way read-only migration of
    /// <paramref name="legacyOcrLanguage"/> when no explicit Windows preference has been saved yet.
    /// </summary>
    public WindowsOcrConfig Load(
        string? legacyOcrLanguage,
        IReadOnlyList<string> installedTags)
    {
        WindowsOcrConfig? stored;
        lock (_gate)
        {
            stored = TryReadStoredLocked();
        }

        if (stored is not null)
        {
            var normalizedTag = WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag(
                stored.SelectedLanguageTag,
                installedTags);
            var missingTag = stored.Mode == WindowsOcrLanguageMode.Custom
                && !string.IsNullOrWhiteSpace(stored.SelectedLanguageTag)
                && normalizedTag is null
                ? stored.SelectedLanguageTag
                : null;
            return new WindowsOcrConfig(stored.Mode, normalizedTag, missingTag);
        }

        var migrated = WindowsOcrLanguageCatalog.MigrateLegacyOcrLanguage(legacyOcrLanguage, installedTags);
        return migrated is not null
            ? new WindowsOcrConfig(WindowsOcrLanguageMode.Custom, migrated, null)
            : WindowsOcrConfig.DefaultAuto;
    }

    public void Save(WindowsOcrConfig config)
    {
        lock (_gate)
        {
            var dir = Path.GetDirectoryName(_filePath);
            if (!string.IsNullOrEmpty(dir))
            {
                Directory.CreateDirectory(dir);
            }

            var modeText = config.Mode == WindowsOcrLanguageMode.Custom ? "custom" : "auto";
            using var buffer = new MemoryStream();
            using (var writer = new Utf8JsonWriter(buffer, new JsonWriterOptions { Indented = true }))
            {
                writer.WriteStartObject();
                writer.WriteString("mode", modeText);
                if (!string.IsNullOrWhiteSpace(config.SelectedLanguageTag))
                {
                    writer.WriteString("selectedLanguageTag", config.SelectedLanguageTag.Trim());
                }
                else
                {
                    writer.WriteNull("selectedLanguageTag");
                }
                writer.WriteEndObject();
            }

            var tempPath = $"{_filePath}.{Guid.NewGuid():N}.tmp";
            try
            {
                File.WriteAllBytes(tempPath, buffer.ToArray());
                File.Move(tempPath, _filePath, overwrite: true);
            }
            finally
            {
                if (File.Exists(tempPath))
                {
                    try
                    {
                        File.Delete(tempPath);
                    }
                    catch
                    {
                        // Ignore cleanup failure.
                    }
                }
            }
        }
    }

    public void SaveAuto(string? preservedLanguageTag = null) =>
        Save(new WindowsOcrConfig(WindowsOcrLanguageMode.Auto, preservedLanguageTag));

    public void SaveCustomLanguage(string? languageTag) =>
        Save(new WindowsOcrConfig(WindowsOcrLanguageMode.Custom, languageTag));

    public bool TrySave(WindowsOcrConfig config, out string? errorMessage)
    {
        try
        {
            Save(config);
            errorMessage = null;
            return true;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or NotSupportedException or ArgumentException)
        {
            errorMessage = ex.Message;
            return false;
        }
    }

    public bool TrySaveAuto(string? preservedLanguageTag, out string? errorMessage) =>
        TrySave(new WindowsOcrConfig(WindowsOcrLanguageMode.Auto, preservedLanguageTag), out errorMessage);

    public bool TrySaveCustomLanguage(string? languageTag, out string? errorMessage) =>
        TrySave(new WindowsOcrConfig(WindowsOcrLanguageMode.Custom, languageTag), out errorMessage);

    private WindowsOcrConfig? TryReadStoredLocked()
    {
        if (!File.Exists(_filePath))
        {
            return null;
        }

        try
        {
            var json = File.ReadAllBytes(_filePath);
            using var doc = JsonDocument.Parse(json);
            if (doc.RootElement.ValueKind != JsonValueKind.Object)
            {
                return null;
            }

            if (!doc.RootElement.TryGetProperty("mode", out var modeProp)
                || modeProp.ValueKind != JsonValueKind.String)
            {
                return null;
            }

            var rawMode = modeProp.GetString();
            WindowsOcrLanguageMode mode;
            if (string.Equals(rawMode, "auto", StringComparison.OrdinalIgnoreCase))
            {
                mode = WindowsOcrLanguageMode.Auto;
            }
            else if (string.Equals(rawMode, "custom", StringComparison.OrdinalIgnoreCase))
            {
                mode = WindowsOcrLanguageMode.Custom;
            }
            else
            {
                return null;
            }

            string? selectedTag = null;
            if (doc.RootElement.TryGetProperty("selectedLanguageTag", out var tagProp)
                && tagProp.ValueKind == JsonValueKind.String)
            {
                var candidate = tagProp.GetString()?.Trim();
                if (!string.IsNullOrEmpty(candidate))
                {
                    selectedTag = candidate;
                }
            }

            return new WindowsOcrConfig(mode, selectedTag);
        }
        catch
        {
            return null;
        }
    }
}

/// <summary>
/// Text reconstruction and image dimension helpers for <c>Windows.Media.Ocr</c>.
/// Fixes Windows OCR's per-character spacing in Chinese/Japanese output while preserving natural
/// word spacing for Latin/European/Korean text (matching Kotlin <c>DesktopOCRModule.shouldAddSpace</c>).
/// </summary>
public static class WindowsOcrTextFormatter
{
    public static string FormatLine(IReadOnlyList<string> words)
    {
        if (words.Count == 0)
        {
            return string.Empty;
        }

        var sb = new StringBuilder();
        string? previous = null;
        for (var i = 0; i < words.Count; i++)
        {
            var word = words[i];
            if (string.IsNullOrEmpty(word))
            {
                continue;
            }

            if (previous is not null && ShouldInsertSpace(previous, word))
            {
                sb.Append(' ');
            }

            sb.Append(word);
            previous = word;
        }

        return sb.ToString().Trim();
    }

    public static bool ShouldInsertSpace(string previousWord, string nextWord)
    {
        if (string.IsNullOrEmpty(previousWord) || string.IsNullOrEmpty(nextWord))
        {
            return false;
        }

        var lastChar = previousWord[^1];
        var nextChar = nextWord[0];
        return !(IsCjkNoSpaceChar(lastChar)
            || IsCjkNoSpaceChar(nextChar)
            || IsCjkPunctuation(lastChar)
            || IsCjkPunctuation(nextChar));
    }

    public static string JoinLines(IEnumerable<string> lines)
    {
        var nonEmpty = new List<string>();
        foreach (var line in lines)
        {
            var trimmed = line?.Trim();
            if (!string.IsNullOrEmpty(trimmed))
            {
                nonEmpty.Add(trimmed);
            }
        }

        return string.Join("\n", nonEmpty);
    }

    public static string JoinImageResults(IEnumerable<string> imageResults) =>
        JoinLines(imageResults);

    /// <summary>
    /// Computes aspect-preserving scaled pixel dimensions that fit within
    /// <paramref name="maxDimension"/> (matching <c>OcrEngine.MaxImageDimension</c>).
    /// </summary>
    public static (uint Width, uint Height) ComputeScaledDimensions(
        uint width,
        uint height,
        uint maxDimension)
    {
        if (width == 0 || height == 0 || maxDimension == 0)
        {
            return (width, height);
        }

        var longest = Math.Max(width, height);
        if (longest <= maxDimension)
        {
            return (width, height);
        }

        var scale = (double)maxDimension / longest;
        var scaledW = Math.Clamp((uint)Math.Floor(width * scale), 1u, maxDimension);
        var scaledH = Math.Clamp((uint)Math.Floor(height * scale), 1u, maxDimension);
        return (scaledW, scaledH);
    }

    private static bool IsCjkNoSpaceChar(char c) =>
        (c >= '\u4E00' && c <= '\u9FFF')       // CJK Unified Ideographs
        || (c >= '\u3400' && c <= '\u4DBF')    // CJK Unified Ideographs Extension A
        || (c >= '\uF900' && c <= '\uFAFF')    // CJK Compatibility Ideographs
        || (c >= '\u3040' && c <= '\u309F')    // Hiragana
        || (c >= '\u30A0' && c <= '\u30FF')    // Katakana
        || (c >= '\u31F0' && c <= '\u31FF');   // Katakana Phonetic Extensions

    private static bool IsCjkPunctuation(char c) =>
        c is '，' or '。' or '！' or '？' or '、' or '：' or '；'
            or '（' or '）' or '【' or '】' or '《' or '》'
            or '「' or '」' or '『' or '』' or '〈' or '〉'
            or '〔' or '〕' or '—' or '…' or '·' or '～' or '　';
}
