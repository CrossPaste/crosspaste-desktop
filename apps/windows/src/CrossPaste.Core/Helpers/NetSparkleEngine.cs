using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.Enums;

namespace CrossPaste.Core;

/// <summary>
/// Active Windows distribution / update channel.
/// </summary>
public enum WindowsUpdateChannel
{
    /// <summary>Unpackaged desktop installer build with a configured Ed25519 key managed by NetSparkleUpdater.</summary>
    Sparkle,
    /// <summary>Writable portable ZIP build (<c>bin\CrossPaste.exe</c> + <c>app\bin\crosspaste-cli.exe</c>) with Ed25519-verified in-place ZIP self-update.</summary>
    PortableZip,
    /// <summary>Microsoft Store (MSIX) packaged app — updates are managed by the Store.</summary>
    Store,
    /// <summary>Unpackaged build without an Ed25519 key (or read-only portable dir) — metadata check + browser download.</summary>
    ManualFallback,
}

/// <summary>
/// Headless in-app download/install progress phase for <see cref="UpdateCheckStore"/>.
/// </summary>
public enum UpdateInstallPhase
{
    Idle,
    Checking,
    Available,
    Downloading,
    Verifying,
    ReadyToInstall,
    Installing,
    Failed,
}

/// <summary>
/// Result of attempting to launch a verified downloaded Windows installer.
/// </summary>
public enum SparkleInstallResult
{
    Launched,
    DeferredByApp,
    Failed,
}

/// <summary>
/// Signed update item discovered from a Sparkle appcast feed.
/// </summary>
public sealed record SparkleUpdateCandidate(
    string Version,
    string Tag,
    string DownloadUrl,
    string ReleaseUrl,
    string Signature,
    AppCastItem? RawItem = null);

public sealed record SparkleCheckOutcome(
    bool Succeeded,
    bool HasUpdate,
    SparkleUpdateCandidate? Candidate);

public sealed record SparkleDownloadOutcome(
    bool Succeeded,
    bool Canceled,
    bool SignatureInvalid,
    string? DownloadedFilePath,
    string? ErrorMessage);

/// <summary>
/// Abstraction over <see cref="NetSparkleUpdater.SparkleUpdater"/> so <see cref="UpdateCheckStore"/>
/// can be deterministically tested without hitting real installers or Windows APIs.
/// </summary>
public interface INetSparkleUpdateDriver : IDisposable
{
    WindowsUpdateChannel Channel { get; }
    bool IsSparkleActive { get; }

    Task<SparkleCheckOutcome> CheckForUpdatesAsync(
        SettingsSnapshot settings,
        string appcastUrl,
        string releasesFallbackUrl,
        CancellationToken cancellationToken);

    Task<SparkleDownloadOutcome> DownloadUpdateAsync(
        SettingsSnapshot settings,
        SparkleUpdateCandidate candidate,
        Action<int>? onProgressPercent,
        CancellationToken cancellationToken);

    Task<SparkleInstallResult> InstallUpdateAsync(
        SparkleUpdateCandidate candidate,
        string downloadedFilePath,
        Func<Task<bool>> tryBeginExitForUpdateAsync,
        Action? onAbortExitForUpdate,
        Func<Task> closeApplicationAsync,
        CancellationToken cancellationToken,
        SettingsSnapshot? currentSettings = null);

    void CancelDownload();

    /// <summary>
    /// Returns <c>false</c> when live settings conflict with safe in-place update application
    /// (for example, when a portable ZIP install's storage or large-file receive path points inside
    /// the mirrored <c>bin\</c> or <c>app\bin\</c> subtrees).
    /// </summary>
    bool CanApplyUpdateWithSettings(SettingsSnapshot settings) => true;

    /// <summary>
    /// Consumes and clears any failure marker left behind by a rolled-back portable ZIP apply script.
    /// </summary>
    string? ConsumePreviousApplyFailure() => null;
}

/// <summary>
/// Detects whether the current process is running with an MSIX / Microsoft Store package identity
/// or from a Microsoft Store MSIX package carrying the read-only <c>packaging-channel.txt</c> marker.
/// </summary>
public static class WindowsPackageIdentityDetector
{
    public const string PackagingChannelMarkerFileName = "packaging-channel.txt";

    private const int ErrorSuccess = 0;
    private const int ErrorInsufficientBuffer = 122;
    private const int MaxChannelMarkerBytes = 64;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetCurrentPackageFullName(ref uint packageFullNameLength, char[]? packageFullName);

    public static bool HasStoreChannelMarker(string? baseDirectory)
    {
        if (string.IsNullOrWhiteSpace(baseDirectory))
        {
            return false;
        }

        string fullBase;
        try
        {
            fullBase = Path.GetFullPath(baseDirectory.Trim())
                .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch
        {
            return false;
        }

        if (ReadsStoreChannelMarker(Path.Combine(fullBase, PackagingChannelMarkerFileName)))
        {
            return true;
        }

        if (string.Equals(Path.GetFileName(fullBase), "bin", StringComparison.OrdinalIgnoreCase))
        {
            var parent = Path.GetDirectoryName(fullBase);
            if (!string.IsNullOrWhiteSpace(parent)
                && ReadsStoreChannelMarker(Path.Combine(parent, PackagingChannelMarkerFileName)))
            {
                return true;
            }
        }

        return false;
    }

    private static bool ReadsStoreChannelMarker(string markerPath)
    {
        try
        {
            if (!File.Exists(markerPath))
            {
                return false;
            }

            using var stream = new FileStream(markerPath, FileMode.Open, FileAccess.Read, FileShare.ReadWrite);
            var buffer = new byte[MaxChannelMarkerBytes];
            var read = stream.Read(buffer, 0, buffer.Length);
            if (read <= 0)
            {
                return false;
            }

            var value = Encoding.UTF8.GetString(buffer, 0, read).Trim();
            return string.Equals(value, "msstore", StringComparison.OrdinalIgnoreCase)
                || string.Equals(value, "msix", StringComparison.OrdinalIgnoreCase)
                || string.Equals(value, "store", StringComparison.OrdinalIgnoreCase);
        }
        catch
        {
            return false;
        }
    }

    public static bool IsPackagedStoreApp(string? baseDirectory = null)
    {
        if (HasStoreChannelMarker(baseDirectory ?? AppContext.BaseDirectory))
        {
            return true;
        }

        if (!OperatingSystem.IsWindows())
        {
            return false;
        }

        try
        {
            uint length = 0;
            var result = GetCurrentPackageFullName(ref length, null);
            return result == ErrorInsufficientBuffer || (result == ErrorSuccess && length > 0);
        }
        catch
        {
            return false;
        }
    }
}

/// <summary>
/// Production <see cref="INetSparkleUpdateDriver"/> powered by <see cref="NetSparkleUpdater.SparkleUpdater"/> 3.x.
/// </summary>
public sealed partial class NetSparkleUpdateDriver : INetSparkleUpdateDriver
{
    private readonly string? _publicEd25519Key;
    private readonly string? _appcastUrlOverride;
    private readonly string? _installedVersionOverride;
    private readonly Architecture _targetArchitecture;
    private readonly string _downloadDirectory;
    private readonly string? _portableInstallRoot;
    private readonly TimeSpan _checkTimeout;
    private readonly TimeSpan? _downloadTimeout;
    private readonly object _downloadGate = new();
    private SparkleUpdater? _activeDownloadUpdater;
    private CancellationTokenSource? _activeDownloadCts;

    public NetSparkleUpdateDriver(
        bool? isPackagedStoreAppOverride = null,
        string? publicEd25519KeyOverride = null,
        string? appcastUrlOverride = null,
        Architecture? targetArchitecture = null,
        string? downloadDirectory = null,
        TimeSpan? checkTimeout = null,
        string? baseDirectoryOverride = null,
        bool? isPortableDirWritableOverride = null,
        bool allowEnvironmentOverrides = true,
        string? installedVersionOverride = null,
        TimeSpan? downloadTimeout = null)
    {
        _targetArchitecture = targetArchitecture ?? RuntimeInformation.ProcessArchitecture;
        _appcastUrlOverride = NormalizeOptional(appcastUrlOverride)
            ?? (allowEnvironmentOverrides
                ? NormalizeOptional(Environment.GetEnvironmentVariable("CROSSPASTE_SPARKLE_APPCAST_URL"))
                : null);
        _installedVersionOverride = NormalizeOptional(installedVersionOverride);
        var effectiveBaseDir = string.IsNullOrWhiteSpace(baseDirectoryOverride)
            ? AppContext.BaseDirectory
            : baseDirectoryOverride;
        _publicEd25519Key = ResolvePublicEd25519Key(
            publicEd25519KeyOverride,
            effectiveBaseDir,
            allowEnvironmentOverrides);
        _downloadDirectory = string.IsNullOrWhiteSpace(downloadDirectory)
            ? Path.Combine(Path.GetTempPath(), "CrossPaste", "updates")
            : downloadDirectory;
        _checkTimeout = checkTimeout ?? TimeSpan.FromSeconds(15);
        _downloadTimeout = downloadTimeout;

        var isStore = isPackagedStoreAppOverride ?? WindowsPackageIdentityDetector.IsPackagedStoreApp(effectiveBaseDir);
        var hasValidKey = StrictEd25519SoftwareDownloadVerifier.IsValidBase64Ed25519PublicKey(_publicEd25519Key);
        var portableLayout = isStore
            ? default
            : WindowsPortableZipUpdater.TryDetectPortableLayout(effectiveBaseDir);

        if (isStore)
        {
            Channel = WindowsUpdateChannel.Store;
        }
        else if (portableLayout.IsPortableLayout)
        {
            var canSelfUpdate = !portableLayout.IsFilesystemRoot
                && portableLayout.InstallRoot is not null
                && hasValidKey
                && (isPortableDirWritableOverride
                    ?? WindowsPortableZipUpdater.IsDirectoryWritable(portableLayout.InstallRoot));
            if (canSelfUpdate)
            {
                _portableInstallRoot = portableLayout.InstallRoot;
                Channel = WindowsUpdateChannel.PortableZip;
            }
            else
            {
                // Portable layouts at a drive root (e.g. E:\), without write permission, or without
                // an Ed25519 key stay on ManualFallback and must never run the desktop installer.
                Channel = WindowsUpdateChannel.ManualFallback;
            }
        }
        else if (hasValidKey)
        {
            Channel = WindowsUpdateChannel.Sparkle;
        }
        else
        {
            Channel = WindowsUpdateChannel.ManualFallback;
        }
    }

    public WindowsUpdateChannel Channel { get; }
    public bool IsSparkleActive => Channel is WindowsUpdateChannel.Sparkle or WindowsUpdateChannel.PortableZip;
    public WindowsUpdatePackageKind PackageKind =>
        Channel == WindowsUpdateChannel.PortableZip
            ? WindowsUpdatePackageKind.PortableZip
            : WindowsUpdatePackageKind.Installer;
    public string? PortableInstallRoot => _portableInstallRoot;

    public bool CanApplyUpdateWithSettings(SettingsSnapshot settings) =>
        !HasStorageInsideManagedSubtrees(settings);

    public string? ConsumePreviousApplyFailure() =>
        Channel == WindowsUpdateChannel.PortableZip
            ? WindowsPortableZipUpdater.ConsumePreviousApplyFailure(_downloadDirectory)
            : null;

    public void Dispose()
    {
        CancelDownload();
    }

    private bool HasStorageInsideManagedSubtrees(SettingsSnapshot settings) =>
        Channel == WindowsUpdateChannel.PortableZip
        && (WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(settings.EffectiveStoragePath, _portableInstallRoot)
            || WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(settings.StoragePath, _portableInstallRoot)
            || WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(settings.ResolvedLargeFileDestinationPath, _portableInstallRoot)
            || WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(settings.LargeFileDestinationPath, _portableInstallRoot));

    private CrossPasteSparkleUpdater CreateSparkleUpdater(
        SettingsSnapshot settings,
        string appcastUrl,
        CancellationToken cancellationToken,
        out CrossPasteUpdateFileDownloader fileDownloader)
    {
        var verifier = new StrictEd25519SoftwareDownloadVerifier(_publicEd25519Key);
        var dataDownloader = new CrossPasteAppCastDataDownloader(settings, _checkTimeout, cancellationToken);
        fileDownloader = new CrossPasteUpdateFileDownloader(settings, timeout: _downloadTimeout, packageKind: PackageKind);

        var installedVersion = ResolveInstalledVersion(
            settings.AppVersion,
            _installedVersionOverride,
            TryReadRunningProcessFileVersion());

        var sparkle = new CrossPasteSparkleUpdater(
            appcastUrl,
            verifier,
            _downloadDirectory,
            packageKind: PackageKind,
            portableInstallRoot: _portableInstallRoot)
        {
            UIFactory = null,
            Configuration = new InMemorySparkleConfiguration(installedVersion),
            AppCastDataDownloader = dataDownloader,
            UpdateDownloader = fileDownloader,
            CheckServerFileName = false,
            UseNotificationToast = false,
            UserInteractionMode = UserInteractionMode.DownloadNoInstall,
        };
        sparkle.AppCastHelper.AppCastFilter = new CrossPasteWindowsAppCastFilter(
            targetArch: _targetArchitecture,
            requireSignature: true,
            packageKind: PackageKind);
        return sparkle;
    }

    /// <summary>
    /// Resolves the installed version for NetSparkle comparison: prefers an explicit override,
    /// then the running binary's 4-part <c>FileVersion</c> (e.g. <c>3.0.0.2</c>) when its 3-part
    /// prefix matches <paramref name="appVersion"/> (e.g. <c>3.0.0</c>), and falls back to
    /// <paramref name="appVersion"/> otherwise (matching macOS Sparkle 2's <c>CFBundleVersion</c>
    /// revision semantics so revision-only updates such as <c>3.0.0.2 -> 3.0.0.3</c> are detected
    /// without re-offering already-installed builds).
    /// </summary>
    public static string ResolveInstalledVersion(
        string? appVersion,
        string? installedVersionOverride,
        string? processFileVersion)
    {
        var explicitOverride = NormalizeOptional(installedVersionOverride);
        if (explicitOverride is not null)
        {
            return explicitOverride;
        }

        var normalizedApp = (appVersion ?? string.Empty).Trim().TrimStart('v', 'V');
        if (string.IsNullOrEmpty(normalizedApp))
        {
            normalizedApp = "3.0.1";
        }

        if (Regex.IsMatch(normalizedApp, @"^\d+\.\d+\.\d+\.\d+$"))
        {
            return normalizedApp;
        }

        var normalizedFile = (processFileVersion ?? string.Empty).Trim().TrimStart('v', 'V');
        if (Regex.IsMatch(normalizedFile, @"^\d+\.\d+\.\d+\.\d+$")
            && normalizedFile.StartsWith(normalizedApp + ".", StringComparison.Ordinal))
        {
            return normalizedFile;
        }

        return normalizedApp;
    }

    private static string? TryReadRunningProcessFileVersion()
    {
        try
        {
            var processPath = Environment.ProcessPath;
            if (!string.IsNullOrWhiteSpace(processPath) && File.Exists(processPath))
            {
                var fvi = FileVersionInfo.GetVersionInfo(processPath);
                if (!string.IsNullOrWhiteSpace(fvi.FileVersion))
                {
                    return fvi.FileVersion.Trim();
                }
            }
        }
        catch
        {
            // Ignore inaccessible process version metadata.
        }

        return null;
    }

    private static string? ResolvePublicEd25519Key(
        string? explicitOverride,
        string baseDirectory,
        bool allowEnvironmentOverrides)
    {
        var direct = NormalizeOptional(explicitOverride);
        if (direct is not null)
        {
            return direct;
        }

        if (allowEnvironmentOverrides)
        {
            var fromEnv = NormalizeOptional(Environment.GetEnvironmentVariable("CROSSPASTE_SPARKLE_PUBLIC_ED_KEY"));
            if (fromEnv is not null)
            {
                return fromEnv;
            }
        }

        try
        {
            var pubKeyPath = Path.Combine(baseDirectory, "NetSparkle_Ed25519.pub");
            if (File.Exists(pubKeyPath))
            {
                return NormalizeOptional(File.ReadAllText(pubKeyPath));
            }
        }
        catch
        {
            // Ignore unreadable key file.
        }

        return null;
    }

    private static string? NormalizeOptional(string? value)
    {
        if (string.IsNullOrWhiteSpace(value))
        {
            return null;
        }

        return value.Trim();
    }
}
