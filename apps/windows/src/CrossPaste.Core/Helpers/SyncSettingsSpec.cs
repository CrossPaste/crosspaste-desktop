using System.Globalization;
using CrossPaste.FFI;

namespace CrossPaste.Core;

public enum SyncContentTypeKind
{
    Text,
    Url,
    Html,
    Rtf,
    Image,
    File,
    Color,
}

public sealed record SyncContentTypeItem(
    SyncContentTypeKind Kind,
    string LocalizationKey);

/// <summary>
/// 1:1 metadata and validation rules for Sync Settings matching Kotlin
/// <c>NetworkSettingsContentView.kt</c>, <c>DesktopNetworkSettingsContentView.kt</c>,
/// <c>PasteTypeExt.kt</c>, and macOS <c>SyncSettingsSpec</c>.
/// </summary>
public static class SyncSettingsSpec
{
    /// <summary>
    /// Minimum allowed <c>maxSyncFileSize</c> (MB), matching Kotlin <c>Counter(rule = { it &gt;= 0 })</c>.
    /// </summary>
    public const long MinSyncFileSizeMib = 0;

    /// <summary>
    /// Safe upper bound for UI-edited <c>maxSyncFileSize</c> (MB): fits cleanly in 32-bit export
    /// limits (<see cref="int.MaxValue"/>) and avoids 64-bit byte-conversion overflow in Rust's
    /// <c>max_sync_file_size.wrapping_mul(1024 * 1024)</c> (~2,048 TiB). Stored/CLI values above
    /// this bound still render verbatim until edited.
    /// </summary>
    public const long MaxSyncFileSizeMib = int.MaxValue;

    /// <summary>
    /// Maximum file-size filter limit (MB) supported by the Export page counter.
    /// </summary>
    public const int ExportMaxFileSizeLimitMib = 100_000;

    public const long MinCloudAutoUploadMaxSizeMib = 1;
    public const long MaxCloudAutoUploadMaxSizeMib = 100;
    public const long DefaultCloudAutoUploadMaxSizeMib = 25;

    /// <summary>
    /// Clamps a persisted <c>maxSyncFileSize</c> (MiB) into the valid Export counter range
    /// (<c>[0, ExportMaxFileSizeLimitMib]</c>) so inherited defaults never overflow 32-bit
    /// step arithmetic or wrap to negative/zero.
    /// </summary>
    public static int ClampExportLimitMib(long maxSyncFileSizeMib) =>
        (int)Math.Clamp(maxSyncFileSizeMib, 0L, ExportMaxFileSizeLimitMib);

    /// <summary>
    /// Exact order and localization keys from Kotlin <c>NetworkSettingsContentView.kt</c>.
    /// </summary>
    public static readonly IReadOnlyList<SyncContentTypeItem> ContentTypeItems =
    [
        new(SyncContentTypeKind.Text, "sync_text"),
        new(SyncContentTypeKind.Url, "sync_url"),
        new(SyncContentTypeKind.Html, "sync_html"),
        new(SyncContentTypeKind.Rtf, "sync_rtf"),
        new(SyncContentTypeKind.Image, "sync_image"),
        new(SyncContentTypeKind.File, "sync_file"),
        new(SyncContentTypeKind.Color, "sync_color"),
    ];

    /// <summary>
    /// Formats the sync listener port matching Kotlin
    /// <c>if (config.port &lt;= 0) copywriter.getText("unknown") else config.port.toString()</c>.
    /// </summary>
    public static string FormatPort(ushort port, string unknownLabel) =>
        port == 0 ? unknownLabel : port.ToString(CultureInfo.InvariantCulture);

    public static string FormatCidr(NetworkInterfaceViewModel info) =>
        $"{info.HostAddress}/{info.NetworkPrefixLength.ToString(CultureInfo.InvariantCulture)}";

    public static bool IsEnabled(SyncContentTypeKind kind, SettingsSnapshot snapshot) => kind switch
    {
        SyncContentTypeKind.Text => snapshot.EnableSyncText,
        SyncContentTypeKind.Url => snapshot.EnableSyncUrl,
        SyncContentTypeKind.Html => snapshot.EnableSyncHtml,
        SyncContentTypeKind.Rtf => snapshot.EnableSyncRtf,
        SyncContentTypeKind.Image => snapshot.EnableSyncImage,
        SyncContentTypeKind.File => snapshot.EnableSyncFile,
        SyncContentTypeKind.Color => snapshot.EnableSyncColor,
        _ => false,
    };

    public static SettingsPatch CreatePatch(SyncContentTypeKind kind, bool enabled) => kind switch
    {
        SyncContentTypeKind.Text => new SettingsPatch(EnableSyncText: enabled),
        SyncContentTypeKind.Url => new SettingsPatch(EnableSyncUrl: enabled),
        SyncContentTypeKind.Html => new SettingsPatch(EnableSyncHtml: enabled),
        SyncContentTypeKind.Rtf => new SettingsPatch(EnableSyncRtf: enabled),
        SyncContentTypeKind.Image => new SettingsPatch(EnableSyncImage: enabled),
        SyncContentTypeKind.File => new SettingsPatch(EnableSyncFile: enabled),
        SyncContentTypeKind.Color => new SettingsPatch(EnableSyncColor: enabled),
        _ => new SettingsPatch(),
    };

    public static bool IsRecordEnabled(SyncContentTypeKind kind, SettingsSnapshot snapshot) => kind switch
    {
        SyncContentTypeKind.Text => snapshot.EnableRecordText,
        SyncContentTypeKind.Url => snapshot.EnableRecordUrl,
        SyncContentTypeKind.Html => snapshot.EnableRecordHtml,
        SyncContentTypeKind.Rtf => snapshot.EnableRecordRtf,
        SyncContentTypeKind.Image => snapshot.EnableRecordImage,
        SyncContentTypeKind.File => snapshot.EnableRecordFile,
        SyncContentTypeKind.Color => snapshot.EnableRecordColor,
        _ => false,
    };

    public static SettingsPatch CreateRecordPatch(SyncContentTypeKind kind, bool enabled) => kind switch
    {
        SyncContentTypeKind.Text => new SettingsPatch(EnableRecordText: enabled),
        SyncContentTypeKind.Url => new SettingsPatch(EnableRecordUrl: enabled),
        SyncContentTypeKind.Html => new SettingsPatch(EnableRecordHtml: enabled),
        SyncContentTypeKind.Rtf => new SettingsPatch(EnableRecordRtf: enabled),
        SyncContentTypeKind.Image => new SettingsPatch(EnableRecordImage: enabled),
        SyncContentTypeKind.File => new SettingsPatch(EnableRecordFile: enabled),
        SyncContentTypeKind.Color => new SettingsPatch(EnableRecordColor: enabled),
        _ => new SettingsPatch(),
    };

    /// <summary>
    /// Parses a whole-string integer counter draft and validates it against <paramref name="min"/>
    /// and optional <paramref name="max"/> without overflowing <see cref="long"/>.
    /// Rejects leading/trailing whitespace or partial numeric input matching macOS
    /// <c>CrossPasteCounterControl</c>.
    /// </summary>
    public static bool TryParseCounterValue(
        string? text,
        long min,
        long? max,
        out long value)
    {
        value = 0;
        if (string.IsNullOrEmpty(text))
        {
            return false;
        }

        if (!long.TryParse(
                text,
                NumberStyles.AllowLeadingSign,
                CultureInfo.InvariantCulture,
                out var parsed))
        {
            return false;
        }

        if (parsed < min)
        {
            return false;
        }

        if (max.HasValue && parsed > max.Value)
        {
            return false;
        }

        value = parsed;
        return true;
    }

    /// <summary>
    /// Overflow-safe ±step helper matching macOS <c>CrossPasteCounterControl</c>.
    /// </summary>
    public static long StepCounterValue(long current, long delta, long min, long? max = null)
    {
        long candidate;
        if (delta >= 0)
        {
            candidate = current > long.MaxValue - delta ? long.MaxValue : current + delta;
        }
        else
        {
            candidate = current < long.MinValue - delta ? long.MinValue : current + delta;
        }

        if (candidate < min)
        {
            candidate = min;
        }

        if (max.HasValue && candidate > max.Value)
        {
            candidate = max.Value;
        }

        return candidate;
    }

    public static bool CanDecrement(long current, long min) => current > min;

    public static bool CanIncrement(long current, long? max) =>
        max.HasValue ? current < max.Value : current < long.MaxValue;
}
