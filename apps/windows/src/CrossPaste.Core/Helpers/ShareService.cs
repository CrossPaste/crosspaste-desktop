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

    public static readonly IReadOnlyList<SharePlatformSpec> AllPlatforms = Array.ConvertAll(
        CrosspasteFfiMethods.AllSharePlatformSpecs(),
        spec => new SharePlatformSpec(
            Platform: FromFfi(spec.Platform),
            PlatformName: spec.Name,
            BadgeBackgroundArgb: spec.BadgeBackgroundArgb,
            IconTintArgb: spec.IconTintArgb,
            CopiesBeforeOpening: spec.CopiesBeforeOpening,
            OpensExternalTarget: spec.OpensExternalTarget));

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
        var built = CrosspasteFfiMethods.BuildSharePayload(localeCode ?? string.Empty, title, content);
        return new SharePayload(built.Title, built.Content, built.ShareUrl);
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
    public static string EncodeQueryValue(string value) =>
        string.IsNullOrEmpty(value)
            ? string.Empty
            : CrosspasteFfiMethods.EncodeRfc3986QueryValue(value);

    public static string? BuildShareUrl(SharePlatform platform, SharePayload payload) =>
        CrosspasteFfiMethods.BuildShareUrl(
            ToFfi(platform),
            new UiSharePayload(payload.Title, payload.Content, payload.ShareUrl, payload.ShareText));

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

    private static UiSharePlatform ToFfi(SharePlatform platform) => platform switch
    {
        SharePlatform.X => UiSharePlatform.X,
        SharePlatform.Weibo => UiSharePlatform.Weibo,
        SharePlatform.Facebook => UiSharePlatform.Facebook,
        SharePlatform.Reddit => UiSharePlatform.Reddit,
        SharePlatform.LinkedIn => UiSharePlatform.LinkedIn,
        SharePlatform.Telegram => UiSharePlatform.Telegram,
        SharePlatform.Mail => UiSharePlatform.Mail,
        SharePlatform.Clipboard => UiSharePlatform.Clipboard,
        _ => throw new ArgumentOutOfRangeException(nameof(platform), platform, "Unknown SharePlatform"),
    };

    private static SharePlatform FromFfi(UiSharePlatform platform) => platform switch
    {
        UiSharePlatform.X => SharePlatform.X,
        UiSharePlatform.Weibo => SharePlatform.Weibo,
        UiSharePlatform.Facebook => SharePlatform.Facebook,
        UiSharePlatform.Reddit => SharePlatform.Reddit,
        UiSharePlatform.LinkedIn => SharePlatform.LinkedIn,
        UiSharePlatform.Telegram => SharePlatform.Telegram,
        UiSharePlatform.Mail => SharePlatform.Mail,
        UiSharePlatform.Clipboard => SharePlatform.Clipboard,
        _ => throw new ArgumentOutOfRangeException(nameof(platform), platform, "Unknown UiSharePlatform"),
    };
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
