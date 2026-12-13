using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Geometry and animation constants for the three-position Appearance theme slider
/// (Light / System / Dark), matching Kotlin <c>ThemeSettingItem.kt</c> and macOS
/// <c>ThemeModeSlider</c>.
/// </summary>
public static class ThemeModeSliderMetrics
{
    public const double CellWidth = 46.0;
    public const double ThumbHeight = 28.0;
    public const double TrackPadding = 2.0;
    public const double TrackCornerRadius = 16.0;
    public const double ThumbCornerRadius = 14.0;
    public const int ModeCount = 3;
    public const double TrackWidth = CellWidth * ModeCount + TrackPadding * 2.0;
    public const double TrackHeight = ThumbHeight + TrackPadding * 2.0;
    public const int SlideDurationMs = 220;

    public static int IndexOf(ThemeMode mode) => mode switch
    {
        ThemeMode.Light => 0,
        ThemeMode.System => 1,
        ThemeMode.Dark => 2,
        _ => 1,
    };

    public static double ThumbOffsetX(ThemeMode mode) => IndexOf(mode) * CellWidth;
}

/// <summary>
/// Selectable UI font entry matching Kotlin <c>FontInfo</c> (<c>FontManager.kt</c>).
/// </summary>
public readonly record struct CrossPasteFontOption(
    string Id,
    string Uri,
    string Name,
    string? FamilyName)
{
    public static CrossPasteFontOption SystemDefault { get; } = new(
        Id: "default",
        Uri: string.Empty,
        Name: "Default",
        FamilyName: null);
}

/// <summary>
/// Parses and formats Kotlin-compatible <c>system:&lt;encoded-family&gt;</c> font URIs.
/// </summary>
public static class FontUriHelper
{
    private const string SystemSchemePrefix = "system:";

    public static string SystemFontUri(string? familyName)
    {
        var trimmed = familyName?.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            return string.Empty;
        }

        return SystemSchemePrefix + Uri.EscapeDataString(trimmed);
    }

    public static string? FamilyNameFromUri(string? uri)
    {
        var trimmed = uri?.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            return null;
        }

        if (trimmed.StartsWith(SystemSchemePrefix, StringComparison.OrdinalIgnoreCase))
        {
            var raw = trimmed[SystemSchemePrefix.Length..];
            string decoded;
            try
            {
                decoded = Uri.UnescapeDataString(raw).Trim();
            }
            catch (UriFormatException)
            {
                decoded = raw.Trim();
            }
            return string.IsNullOrEmpty(decoded) ? null : decoded;
        }

        // Ignore unsupported legacy schemes (e.g. JVM file:/resource: URIs) and fall back to default.
        if (trimmed.Contains(':'))
        {
            return null;
        }

        return trimmed;
    }

    public static string DisplayNameForUri(string? uri) =>
        FamilyNameFromUri(uri) ?? CrossPasteFontOption.SystemDefault.Name;

    public static CrossPasteFontOption ResolveOption(
        string? uri,
        IReadOnlyList<CrossPasteFontOption> availableFonts)
    {
        var trimmed = uri?.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            return CrossPasteFontOption.SystemDefault;
        }

        foreach (var option in availableFonts)
        {
            if (string.Equals(option.Uri, trimmed, StringComparison.Ordinal))
            {
                return option;
            }
        }

        var parsedFamily = FamilyNameFromUri(trimmed);
        if (!string.IsNullOrEmpty(parsedFamily))
        {
            foreach (var option in availableFonts)
            {
                if (string.Equals(option.FamilyName, parsedFamily, StringComparison.Ordinal))
                {
                    return option;
                }
            }

            foreach (var option in availableFonts)
            {
                if (string.Equals(option.FamilyName, parsedFamily, StringComparison.OrdinalIgnoreCase))
                {
                    return option;
                }
            }
        }

        return CrossPasteFontOption.SystemDefault;
    }

    public static List<CrossPasteFontOption> BuildSelectableFonts(IEnumerable<string> systemFamilies)
    {
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var sorted = new List<string>();
        foreach (var family in systemFamilies)
        {
            var trimmed = family?.Trim();
            if (string.IsNullOrEmpty(trimmed) || trimmed.StartsWith('@') || trimmed.StartsWith('.'))
            {
                continue;
            }
            if (seen.Add(trimmed))
            {
                sorted.Add(trimmed);
            }
        }

        sorted.Sort(StringComparer.CurrentCultureIgnoreCase);

        var options = new List<CrossPasteFontOption>(sorted.Count + 1)
        {
            CrossPasteFontOption.SystemDefault,
        };
        foreach (var family in sorted)
        {
            var uri = SystemFontUri(family);
            options.Add(new CrossPasteFontOption(
                Id: uri,
                Uri: uri,
                Name: family,
                FamilyName: family));
        }
        return options;
    }
}

/// <summary>
/// Helpers for Windows clipboard source exclusion candidate merging and executable resolution.
/// </summary>
public static class SourceExclusionHelper
{
    public static List<string> MergeCandidates(
        IEnumerable<string> historySources,
        IEnumerable<string> runningApps,
        IEnumerable<string> exclusions)
    {
        var excludedSet = new HashSet<string>(exclusions, StringComparer.Ordinal);
        var combined = new HashSet<string>(StringComparer.Ordinal);

        foreach (var src in historySources)
        {
            var trimmed = src?.Trim();
            if (!string.IsNullOrEmpty(trimmed) && !excludedSet.Contains(trimmed))
            {
                combined.Add(trimmed);
            }
        }

        foreach (var app in runningApps)
        {
            var trimmed = app?.Trim();
            if (!string.IsNullOrEmpty(trimmed) && !excludedSet.Contains(trimmed))
            {
                combined.Add(trimmed);
            }
        }

        var result = combined.ToList();
        result.Sort(StringComparer.CurrentCultureIgnoreCase);
        return result;
    }

    /// <summary>
    /// Resolves a picked Windows executable path (<c>.exe</c>) to its process source name,
    /// matching Kotlin <c>WinAppWindowManager.resolveAppSource</c> and <c>Win32Interop.GetWindowAppName</c>.
    /// </summary>
    public static string? ResolveExeSourceName(string? filePath)
    {
        var trimmed = filePath?.Trim();
        if (string.IsNullOrEmpty(trimmed))
        {
            return null;
        }

        if (!trimmed.EndsWith(".exe", StringComparison.OrdinalIgnoreCase))
        {
            return null;
        }

        var fileName = Path.GetFileNameWithoutExtension(trimmed);
        return string.IsNullOrWhiteSpace(fileName) ? null : fileName.Trim();
    }
}
