using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Inline markdown segment parsed from a bundled changelog line (matching Kotlin
/// <c>ChangeLogContentView.kt</c> and <c>crosspaste_ui_core::changelog</c>).
/// </summary>
public abstract record ChangelogInlineSegment
{
    public sealed record Text(string Value) : ChangelogInlineSegment;
    public sealed record Bold(string Value) : ChangelogInlineSegment;
    public sealed record Link(string Url, string Display) : ChangelogInlineSegment;
}

/// <summary>
/// Thin C# adapter over <c>crosspaste_ui_core::changelog::parse_changelog_inline</c>.
/// </summary>
public static class ChangelogInlineParser
{
    public static IReadOnlyList<ChangelogInlineSegment> Parse(string text)
    {
        if (string.IsNullOrEmpty(text))
        {
            return Array.Empty<ChangelogInlineSegment>();
        }

        var raw = CrosspasteFfiMethods.ParseChangelogInline(text);
        var result = new ChangelogInlineSegment[raw.Length];
        for (var i = 0; i < raw.Length; i++)
        {
            result[i] = raw[i] switch
            {
                UiChangelogInlineSegment.Text t => new ChangelogInlineSegment.Text(t.Value),
                UiChangelogInlineSegment.Bold b => new ChangelogInlineSegment.Bold(b.Value),
                UiChangelogInlineSegment.Link l => new ChangelogInlineSegment.Link(l.Url, l.Display),
                _ => new ChangelogInlineSegment.Text(string.Empty),
            };
        }

        return result;
    }
}

/// <summary>
/// Thin C# adapter over <c>crosspaste_ui_core::changelog::select_changelog_entries</c>.
/// </summary>
public static class ChangelogEntrySelector
{
    public static (ChangelogEntry? Primary, IReadOnlyList<ChangelogEntry> Remaining) Select(
        IReadOnlyList<ChangelogEntry> entries,
        string currentVersion)
    {
        if (entries.Count == 0)
        {
            return (null, Array.Empty<ChangelogEntry>());
        }

        var array = entries as ChangelogEntry[] ?? entries.ToArray();
        var selection = CrosspasteFfiMethods.SelectChangelogEntries(array, currentVersion);
        return (selection.Primary, selection.Remaining);
    }
}
