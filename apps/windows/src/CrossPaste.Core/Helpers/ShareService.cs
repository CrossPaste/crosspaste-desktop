using System.Text;
using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Desktop share targets matching Kotlin <c>DesktopAppShareService.appSharePlatformList</c> order
/// and styling (and macOS <c>SharePlatform</c>).
/// </summary>
public enum SharePlatform
{
    X,
    Weibo,
    Facebook,
    Reddit,
    LinkedIn,
    Telegram,
    Mail,
    Clipboard,
}

public sealed record SharePlatformSpec(
    SharePlatform Platform,
    string PlatformName,
    uint BadgeBackgroundArgb,
    uint? IconTintArgb,
    bool CopiesBeforeOpening,
    bool OpensExternalTarget);

public sealed record SharePayload(
    string Title,
    string Content,
    string ShareUrl)
{
    public string ShareText => $"{Content}\n{ShareUrl}";
}

/// <summary>
/// Pure share URL construction, strict RFC 3986 query encoding, and action execution matching
/// Kotlin <c>DesktopAppShareService.kt</c> and macOS <c>ShareService</c>.
/// </summary>
public static class ShareService
{
    public const int PlatformColumns = 4;
    public static readonly TimeSpan CopyBeforeOpenDelay = TimeSpan.FromSeconds(2);

    public static readonly IReadOnlyList<SharePlatformSpec> AllPlatforms =
    [
        new(SharePlatform.X, "X", 0xFFF2_F2F2u, 0xFF00_0000u, CopiesBeforeOpening: false, OpensExternalTarget: true),
        new(SharePlatform.Weibo, "Weibo", 0xFFFD_ECEEu, null, CopiesBeforeOpening: false, OpensExternalTarget: true),
        new(SharePlatform.Facebook, "Facebook", 0xFFE7_F3FFu, null, CopiesBeforeOpening: true, OpensExternalTarget: true),
        new(SharePlatform.Reddit, "Reddit", 0xFFFF_E9E0u, null, CopiesBeforeOpening: false, OpensExternalTarget: true),
        new(SharePlatform.LinkedIn, "LinkedIn", 0xFFF5_F5F5u, null, CopiesBeforeOpening: true, OpensExternalTarget: true),
        new(SharePlatform.Telegram, "Telegram", 0xFFE9_F6FBu, null, CopiesBeforeOpening: false, OpensExternalTarget: true),
        new(SharePlatform.Mail, "Mail", 0xFFE8_F0FEu, 0xFF42_85F4u, CopiesBeforeOpening: true, OpensExternalTarget: true),
        new(SharePlatform.Clipboard, "Clipboard", 0xFFF1_F3F4u, 0xFF5F_6368u, CopiesBeforeOpening: true, OpensExternalTarget: false),
    ];

    public static SharePlatformSpec GetSpec(SharePlatform platform) =>
        AllPlatforms[(int)platform];

    public static IReadOnlyList<IReadOnlyList<SharePlatformSpec>> PlatformRows(int columns = PlatformColumns)
    {
        var step = Math.Max(1, columns);
        var rows = new List<IReadOnlyList<SharePlatformSpec>>();
        for (var i = 0; i < AllPlatforms.Count; i += step)
        {
            var count = Math.Min(step, AllPlatforms.Count - i);
            var row = new SharePlatformSpec[count];
            for (var j = 0; j < count; j++)
            {
                row[j] = AllPlatforms[i + j];
            }
            rows.Add(row);
        }
        return rows;
    }

    public static SharePayload BuildPayload(string? localeCode, string title, string content)
    {
        var downloadUrl = CrossPasteWebUrlBuilder.DownloadUrl(localeCode);
        return new SharePayload(title, content, downloadUrl);
    }

    public static SharePayload BuildPayload(LocaleStore localeStore) =>
        BuildPayload(
            localeStore.Snapshot.Locale,
            localeStore.T("share_title"),
            localeStore.T("share_content"));

    /// <summary>
    /// Strict ASCII RFC 3986 unreserved percent-encoding over UTF-8 bytes so query parameter
    /// delimiters (<c>&amp;</c>, <c>=</c>, <c>+</c>, <c>?</c>, <c>#</c>), spaces, CJK, and emoji
    /// are always encoded cleanly.
    /// </summary>
    public static string EncodeQueryValue(string value)
    {
        if (string.IsNullOrEmpty(value))
        {
            return string.Empty;
        }

        var bytes = Encoding.UTF8.GetBytes(value);
        var sb = new StringBuilder(bytes.Length * 2);
        foreach (var b in bytes)
        {
            if (IsRfc3986Unreserved(b))
            {
                sb.Append((char)b);
            }
            else
            {
                sb.Append('%');
                sb.Append(HexChar(b >> 4));
                sb.Append(HexChar(b & 0x0F));
            }
        }
        return sb.ToString();
    }

    public static string? BuildShareUrl(SharePlatform platform, SharePayload payload) => platform switch
    {
        SharePlatform.X =>
            $"https://x.com/intent/post?text={EncodeQueryValue(payload.ShareText)}",
        SharePlatform.Weibo =>
            $"https://service.weibo.com/share/share.php?title={EncodeQueryValue(payload.ShareText)}",
        SharePlatform.Facebook =>
            $"https://www.facebook.com/sharer/sharer.php?u={EncodeQueryValue(payload.ShareUrl)}",
        SharePlatform.Reddit =>
            $"https://www.reddit.com/submit?title={EncodeQueryValue(payload.Title)}&url={EncodeQueryValue(payload.ShareUrl)}",
        SharePlatform.LinkedIn =>
            $"https://www.linkedin.com/sharing/share-offsite/?mini=true&url={EncodeQueryValue(payload.ShareUrl)}",
        SharePlatform.Telegram =>
            // Telegram's `/share/url` endpoint requires `url`; omitting it redirects to telegram.org.
            $"https://t.me/share/url?url={EncodeQueryValue(payload.ShareUrl)}&text={EncodeQueryValue(payload.Content)}",
        SharePlatform.Mail =>
            "mailto:",
        SharePlatform.Clipboard =>
            null,
        _ => null,
    };

    public static async Task PerformActionAsync(
        SharePlatform platform,
        SharePayload payload,
        string copySuccessfulTitle,
        string failedToOpenLinkTitle,
        string failedToOpenEmailTitle,
        Func<string, bool> copyLocalOnlyText,
        Action<string, string?, NotificationMessageType> notify,
        Func<string, bool> openUrl,
        TimeSpan? delayOverride = null,
        Func<TimeSpan, CancellationToken, Task>? delayAsync = null,
        CancellationToken cancellationToken = default)
    {
        var spec = GetSpec(platform);
        var didCopy = false;
        if (spec.CopiesBeforeOpening)
        {
            didCopy = copyLocalOnlyText(payload.ShareText);
            if (didCopy)
            {
                notify(copySuccessfulTitle, null, NotificationMessageType.Success);
            }
        }

        var targetUrl = BuildShareUrl(platform, payload);
        if (targetUrl is null)
        {
            return;
        }

        var effectiveDelay = delayOverride ?? CopyBeforeOpenDelay;
        if (didCopy && effectiveDelay > TimeSpan.Zero)
        {
            var wait = delayAsync ?? ((d, ct) => Task.Delay(d, ct));
            try
            {
                await wait(effectiveDelay, cancellationToken).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return;
            }
        }

        if (cancellationToken.IsCancellationRequested)
        {
            return;
        }

        if (!openUrl(targetUrl))
        {
            if (platform == SharePlatform.Mail)
            {
                notify(failedToOpenEmailTitle, null, NotificationMessageType.Error);
            }
            else
            {
                notify(failedToOpenLinkTitle, targetUrl, NotificationMessageType.Error);
            }
        }
    }

    private static bool IsRfc3986Unreserved(byte b) =>
        (b >= (byte)'A' && b <= (byte)'Z')
        || (b >= (byte)'a' && b <= (byte)'z')
        || (b >= (byte)'0' && b <= (byte)'9')
        || b == (byte)'-'
        || b == (byte)'.'
        || b == (byte)'_'
        || b == (byte)'~';

    private static char HexChar(int nibble) =>
        (char)(nibble < 10 ? '0' + nibble : 'A' + (nibble - 10));
}

/// <summary>
/// Coordinates in-flight delayed share actions so they are deterministically cancelled when
/// leaving the Share route, hiding/closing the Main Window, or triggering another share action.
/// </summary>
public sealed class ShareActionCoordinator : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly object _gate = new();
    private CancellationTokenSource? _pendingCts;
    private ulong _pendingToken;

    public ShareActionCoordinator(IUiDispatcher dispatcher)
    {
        _dispatcher = dispatcher;
    }

    public bool HasPendingAction
    {
        get
        {
            lock (_gate)
            {
                return _pendingCts is not null;
            }
        }
    }

    public void CancelPending()
    {
        CancellationTokenSource? toCancel;
        lock (_gate)
        {
            _pendingToken++;
            toCancel = _pendingCts;
            _pendingCts = null;
        }

        if (toCancel is not null)
        {
            try
            {
                toCancel.Cancel();
            }
            catch
            {
                // Ignore already-disposed races.
            }
            finally
            {
                toCancel.Dispose();
            }
        }
    }

    public Task StartAsync(
        SharePlatform platform,
        SharePayload payload,
        string copySuccessfulTitle,
        string failedToOpenLinkTitle,
        string failedToOpenEmailTitle,
        Func<string, bool> copyLocalOnlyText,
        Action<string, string?, NotificationMessageType> notify,
        Func<string, bool> openUrl,
        TimeSpan? delayOverride = null,
        Func<TimeSpan, CancellationToken, Task>? delayAsync = null)
    {
        CancelPending();

        var cts = new CancellationTokenSource();
        ulong token;
        lock (_gate)
        {
            token = ++_pendingToken;
            _pendingCts = cts;
        }

        return RunAsync(
            token,
            cts,
            platform,
            payload,
            copySuccessfulTitle,
            failedToOpenLinkTitle,
            failedToOpenEmailTitle,
            copyLocalOnlyText,
            notify,
            openUrl,
            delayOverride,
            delayAsync);
    }

    private async Task RunAsync(
        ulong token,
        CancellationTokenSource cts,
        SharePlatform platform,
        SharePayload payload,
        string copySuccessfulTitle,
        string failedToOpenLinkTitle,
        string failedToOpenEmailTitle,
        Func<string, bool> copyLocalOnlyText,
        Action<string, string?, NotificationMessageType> notify,
        Func<string, bool> openUrl,
        TimeSpan? delayOverride,
        Func<TimeSpan, CancellationToken, Task>? delayAsync)
    {
        try
        {
            await ShareService.PerformActionAsync(
                platform: platform,
                payload: payload,
                copySuccessfulTitle: copySuccessfulTitle,
                failedToOpenLinkTitle: failedToOpenLinkTitle,
                failedToOpenEmailTitle: failedToOpenEmailTitle,
                copyLocalOnlyText: copyLocalOnlyText,
                notify: (title, message, type) => _dispatcher.TryEnqueue(() => notify(title, message, type)),
                openUrl: url =>
                {
                    if (cts.IsCancellationRequested)
                    {
                        return true;
                    }
                    return openUrl(url);
                },
                delayOverride: delayOverride,
                delayAsync: delayAsync,
                cancellationToken: cts.Token).ConfigureAwait(false);
        }
        finally
        {
            var shouldDispose = false;
            lock (_gate)
            {
                if (_pendingToken == token && ReferenceEquals(_pendingCts, cts))
                {
                    _pendingCts = null;
                    shouldDispose = true;
                }
            }

            if (shouldDispose)
            {
                cts.Dispose();
            }
        }
    }

    public void Dispose()
    {
        CancelPending();
    }
}
