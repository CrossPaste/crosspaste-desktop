using System.Net;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Text;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.AppCastHandlers;
using NetSparkleUpdater.Configurations;
using NetSparkleUpdater.Enums;
using NetSparkleUpdater.Interfaces;

namespace CrossPaste.Core;

/// <summary>
/// Filters Sparkle appcast items for Windows, matching CPU architecture (x64 vs ARM64),
/// allowlisting <c>.exe</c>/<c>.msi</c> installer URLs, enforcing strict SemVer comparison
/// against the running CrossPaste version, and rejecting unsigned items when signature
/// verification is required.
/// </summary>
public sealed class CrossPasteWindowsAppCastFilter : IAppCastFilter
{
    private readonly Architecture _targetArch;
    private readonly bool _requireSignature;
    private readonly WindowsUpdatePackageKind _packageKind;

    public CrossPasteWindowsAppCastFilter(
        Architecture? targetArch = null,
        bool requireSignature = true,
        WindowsUpdatePackageKind packageKind = WindowsUpdatePackageKind.Installer)
    {
        _targetArch = targetArch ?? RuntimeInformation.ProcessArchitecture;
        _requireSignature = requireSignature;
        _packageKind = packageKind;
    }

    public IEnumerable<AppCastItem> GetFilteredAppCastItems(SemVerLike installed, IEnumerable<AppCastItem> items)
    {
        var matches = new List<AppCastItem>();
        foreach (var item in items)
        {
            if (item is null)
            {
                continue;
            }

            if (!MatchesWindowsArchitecture(item, _targetArch))
            {
                continue;
            }

            if (WindowsInstallerLaunchSafety.TryResolveSupportedUpdateExtension(item.DownloadLink, _packageKind) is null)
            {
                continue;
            }

            if (_requireSignature && string.IsNullOrWhiteSpace(item.DownloadSignature))
            {
                continue;
            }

            var candidateVersion = ResolveComparableVersion(item);
            if (string.IsNullOrWhiteSpace(candidateVersion))
            {
                continue;
            }

            if (SemVerLike.Parse(candidateVersion).CompareTo(installed) <= 0)
            {
                continue;
            }

            matches.Add(item);
        }

        // Order descending by version so index 0 is always the newest compatible release.
        matches.Sort((a, b) =>
        {
            var va = SemVerLike.Parse(ResolveComparableVersion(a));
            var vb = SemVerLike.Parse(ResolveComparableVersion(b));
            return vb.CompareTo(va);
        });

        return matches;
    }

    internal static string ResolveComparableVersion(AppCastItem item) =>
        !string.IsNullOrWhiteSpace(item.Version)
            ? item.Version.Trim()
            : (item.ShortVersion ?? string.Empty).Trim();

    public static bool MatchesWindowsArchitecture(AppCastItem item, Architecture targetArch)
    {
        var os = (item.OperatingSystem ?? string.Empty).Trim().ToLowerInvariant();
        if (!string.IsNullOrEmpty(os) && !os.Contains("win", StringComparison.Ordinal))
        {
            return false;
        }

        var hint = $"{os} {item.DownloadLink ?? string.Empty}".ToLowerInvariant();
        var mentionsArm64 = hint.Contains("arm64", StringComparison.Ordinal)
            || hint.Contains("aarch64", StringComparison.Ordinal);
        var mentionsX64 = hint.Contains("x64", StringComparison.Ordinal)
            || hint.Contains("amd64", StringComparison.Ordinal)
            || hint.Contains("x86_64", StringComparison.Ordinal)
            || hint.Contains("win64", StringComparison.Ordinal);

        if (mentionsArm64 && !mentionsX64)
        {
            return targetArch == Architecture.Arm64;
        }

        if (mentionsX64 && !mentionsArm64)
        {
            return targetArch == Architecture.X64;
        }

        // Architecture-neutral Windows entry (e.g. sparkle:os="windows") matches any Windows arch.
        return true;
    }
}

/// <summary>
/// Minimal NativeAOT-safe assembly accessor providing app identity and version without reflection.
/// </summary>
internal sealed class StaticAssemblyAccessor : IAssemblyAccessor
{
    public StaticAssemblyAccessor(string version)
    {
        AssemblyVersion = string.IsNullOrWhiteSpace(version) ? "3.0.1" : version.Trim();
    }

    public string AssemblyCompany => "CrossPaste";
    public string AssemblyCopyright => "Copyright CrossPaste";
    public string AssemblyDescription => "CrossPaste";
    public string AssemblyTitle => "CrossPaste";
    public string AssemblyProduct => "CrossPaste";
    public string AssemblyVersion { get; }
}

/// <summary>
/// In-memory NetSparkle configuration that avoids registry/filesystem side effects and
/// keeps version resolution synchronized with Rust <see cref="SettingsSnapshot.AppVersion"/>.
/// </summary>
internal sealed class InMemorySparkleConfiguration : Configuration
{
    public InMemorySparkleConfiguration(string currentVersion)
        : base(new StaticAssemblyAccessor(currentVersion))
    {
        CheckForUpdate = true;
    }

    public override void Reload()
    {
        CheckForUpdate = true;
    }

    public override void SetVersionToSkip(string version)
    {
        LastVersionSkipped = version;
    }

    public override void TouchCheckTime()
    {
        LastCheckTime = DateTime.UtcNow;
    }

    public override void TouchProfileTime()
    {
        LastConfigUpdate = DateTime.UtcNow;
    }
}

/// <summary>
/// Proxy-aware <see cref="IAppCastDataDownloader"/> honoring CrossPaste's manual HTTP/SOCKS5 proxy settings.
/// </summary>
internal sealed class CrossPasteAppCastDataDownloader : IAppCastDataDownloader
{
    private const int MaxAppCastBytes = 1024 * 1024;
    private readonly SettingsSnapshot _settings;
    private readonly TimeSpan _timeout;
    private readonly CancellationToken _cancellationToken;

    public CrossPasteAppCastDataDownloader(
        SettingsSnapshot settings,
        TimeSpan timeout,
        CancellationToken cancellationToken)
    {
        _settings = settings;
        _timeout = timeout;
        _cancellationToken = cancellationToken;
    }

    public string DownloadAndGetAppCastData(string url) =>
        DownloadAndGetAppCastDataAsync(url).GetAwaiter().GetResult();

    public async Task<string> DownloadAndGetAppCastDataAsync(string url)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out var uri))
        {
            return string.Empty;
        }

        var proxyResolution = UpdateCheckStore.ResolveManualProxy(_settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            return string.Empty;
        }

        using var cts = CancellationTokenSource.CreateLinkedTokenSource(_cancellationToken);
        cts.CancelAfter(_timeout);

        using var handler = CreateHttpHandler(proxyResolution, _timeout);
        using var client = new HttpClient(handler, disposeHandler: false)
        {
            Timeout = Timeout.InfiniteTimeSpan,
        };
        client.DefaultRequestHeaders.CacheControl = new CacheControlHeaderValue
        {
            NoCache = true,
            NoStore = true,
        };

        try
        {
            using var response = await client.GetAsync(
                uri,
                HttpCompletionOption.ResponseHeadersRead,
                cts.Token).ConfigureAwait(false);
            if (!response.IsSuccessStatusCode)
            {
                return string.Empty;
            }

            if (response.Content.Headers.ContentLength is long contentLength && contentLength > MaxAppCastBytes)
            {
                return string.Empty;
            }

            await using var stream = await response.Content.ReadAsStreamAsync(cts.Token).ConfigureAwait(false);
            using var memory = new MemoryStream();
            var buffer = new byte[4096];
            int read;
            while ((read = await stream.ReadAsync(buffer, cts.Token).ConfigureAwait(false)) > 0)
            {
                if (memory.Length + read > MaxAppCastBytes)
                {
                    return string.Empty;
                }
                memory.Write(buffer, 0, read);
            }

            return Encoding.UTF8.GetString(memory.ToArray());
        }
        catch
        {
            return string.Empty;
        }
    }

    public Encoding GetAppCastEncoding() => Encoding.UTF8;

    internal static SocketsHttpHandler CreateHttpHandler(
        ManualProxyResolution proxyResolution,
        TimeSpan connectTimeoutCap)
    {
        var connectTimeout = connectTimeoutCap < TimeSpan.FromSeconds(15)
            ? connectTimeoutCap
            : TimeSpan.FromSeconds(15);

        var handler = new SocketsHttpHandler
        {
            ConnectTimeout = connectTimeout,
            AllowAutoRedirect = true,
            AutomaticDecompression = DecompressionMethods.GZip | DecompressionMethods.Deflate,
        };

        if (proxyResolution.Status == ManualProxyResolutionStatus.Valid
            && proxyResolution.ProxyUri is Uri proxyUri)
        {
            handler.UseProxy = true;
            handler.Proxy = new WebProxy(proxyUri);
        }

        return handler;
    }
}

public sealed partial class NetSparkleUpdateDriver
{
    public async Task<SparkleCheckOutcome> CheckForUpdatesAsync(
        SettingsSnapshot settings,
        string appcastUrl,
        string releasesFallbackUrl,
        CancellationToken cancellationToken)
    {
        if (!IsSparkleActive)
        {
            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }

        // Refuse in-place portable self-update if the user relocated storage or large-file receive
        // directories inside the app-owned `bin\` or `app\bin\` subtrees (fall back to manual update).
        if (HasStorageInsideManagedSubtrees(settings))
        {
            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }

        var effectiveUrl = _appcastUrlOverride
            ?? (Channel == WindowsUpdateChannel.PortableZip
                ? WindowsPortableZipUpdater.ResolvePortableAppcastUrl(appcastUrl)
                : appcastUrl);
        if (string.IsNullOrWhiteSpace(effectiveUrl))
        {
            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }

        using var sparkle = CreateSparkleUpdater(
            settings,
            effectiveUrl,
            cancellationToken,
            out var fileDownloader);

        try
        {
            var info = await sparkle.CheckForUpdatesQuietly(ignoreSkippedVersions: true).ConfigureAwait(false);
            if (info is null)
            {
                return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
            }

            if (info.Status == UpdateStatus.UpdateAvailable && info.Updates is { Count: > 0 })
            {
                var latest = info.Updates[0];
                var shortVersion = (latest.ShortVersion ?? string.Empty).Trim();
                var tag = (latest.Version ?? string.Empty).Trim();
                var currentShort = (settings.AppVersion ?? string.Empty).Trim().TrimStart('v', 'V');
                var version = string.IsNullOrWhiteSpace(shortVersion)
                    ? tag
                    : (string.Equals(shortVersion.TrimStart('v', 'V'), currentShort, StringComparison.OrdinalIgnoreCase)
                       && !string.IsNullOrWhiteSpace(tag)
                        ? tag
                        : shortVersion);
                var effectiveTag = string.IsNullOrWhiteSpace(tag) ? version : tag;
                var releaseUrl = UpdateCheckStore.TryValidateHttpUrl(
                    latest.ReleaseNotesLink,
                    out var validatedReleaseUrl)
                    ? validatedReleaseUrl
                    : releasesFallbackUrl;
                var candidate = new SparkleUpdateCandidate(
                    Version: version,
                    Tag: effectiveTag,
                    DownloadUrl: latest.DownloadLink ?? string.Empty,
                    ReleaseUrl: releaseUrl,
                    Signature: latest.DownloadSignature ?? string.Empty,
                    RawItem: latest);
                return new SparkleCheckOutcome(Succeeded: true, HasUpdate: true, Candidate: candidate);
            }

            if (info.Status == UpdateStatus.UpdateNotAvailable)
            {
                return new SparkleCheckOutcome(Succeeded: true, HasUpdate: false, Candidate: null);
            }

            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }
        catch
        {
            return new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null);
        }
        finally
        {
            fileDownloader.Dispose();
        }
    }
}
