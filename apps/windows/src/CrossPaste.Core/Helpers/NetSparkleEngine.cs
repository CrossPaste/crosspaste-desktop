using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.Net;
using System.Net.Http.Headers;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.AppCastHandlers;
using NetSparkleUpdater.Configurations;
using NetSparkleUpdater.Enums;
using NetSparkleUpdater.Events;
using NetSparkleUpdater.Interfaces;
using NetSparkleUpdater.SignatureVerifiers;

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
/// Detects whether the current process is running with an MSIX / Microsoft Store package identity.
/// </summary>
public static class WindowsPackageIdentityDetector
{
    private const int ErrorSuccess = 0;
    private const int ErrorInsufficientBuffer = 122;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetCurrentPackageFullName(ref uint packageFullNameLength, char[]? packageFullName);

    public static bool IsPackagedStoreApp()
    {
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
/// Ed25519 signature verifier compatible with Sparkle 2 <c>appcast.xml</c> feeds:
/// - Does NOT require a separate <c>appcast.xml.signature</c> sidecar (<see cref="SecurityMode.OnlyVerifySoftwareDownloads"/>).
/// - Strictly requires a valid 32-byte Ed25519 public key AND a valid Ed25519 signature for every
///   downloaded binary, returning <see cref="ValidationResult.Invalid"/> (never <see cref="ValidationResult.Unchecked"/>)
///   when either is missing or malformed.
/// </summary>
public sealed class StrictEd25519SoftwareDownloadVerifier : ISignatureVerifier
{
    private readonly Ed25519Checker? _inner;
    private readonly bool _hasValidKey;

    public StrictEd25519SoftwareDownloadVerifier(string? base64PublicKey)
    {
        var trimmed = base64PublicKey?.Trim();
        if (IsValidBase64Ed25519PublicKey(trimmed))
        {
            var checker = new Ed25519Checker(
                SecurityMode.Strict,
                publicKey: trimmed,
                publicKeyFile: null,
                readFileBeingVerifiedInChunks: true);
            if (checker.HasValidKeyInformation())
            {
                _inner = checker;
                _hasValidKey = true;
            }
        }
    }

    public static bool IsValidBase64Ed25519PublicKey(string? base64Key)
    {
        if (string.IsNullOrWhiteSpace(base64Key))
        {
            return false;
        }

        try
        {
            var bytes = Convert.FromBase64String(base64Key.Trim());
            return bytes.Length == 32;
        }
        catch (FormatException)
        {
            return false;
        }
    }

    public SecurityMode SecurityMode
    {
        get => SecurityMode.OnlyVerifySoftwareDownloads;
        set { /* intentionally fixed so appcast XML parses without sidecar while binary verification stays strict */ }
    }

    public bool HasValidKeyInformation() => _hasValidKey && _inner is not null;

    public ValidationResult VerifySignature(string signature, byte[] dataToVerify)
    {
        if (!HasValidKeyInformation() || string.IsNullOrWhiteSpace(signature) || dataToVerify is null)
        {
            return ValidationResult.Invalid;
        }

        try
        {
            var result = _inner!.VerifySignature(signature.Trim(), dataToVerify);
            return result == ValidationResult.Valid ? ValidationResult.Valid : ValidationResult.Invalid;
        }
        catch
        {
            return ValidationResult.Invalid;
        }
    }

    public ValidationResult VerifySignatureOfFile(string signature, string binaryPath)
    {
        if (!HasValidKeyInformation() || string.IsNullOrWhiteSpace(signature) || string.IsNullOrWhiteSpace(binaryPath))
        {
            return ValidationResult.Invalid;
        }

        if (!File.Exists(binaryPath))
        {
            return ValidationResult.Invalid;
        }

        try
        {
            var result = _inner!.VerifySignatureOfFile(signature.Trim(), binaryPath);
            return result == ValidationResult.Valid ? ValidationResult.Valid : ValidationResult.Invalid;
        }
        catch
        {
            return ValidationResult.Invalid;
        }
    }

    public ValidationResult VerifySignatureOfString(string signature, string data)
    {
        if (data is null)
        {
            return ValidationResult.Invalid;
        }

        return VerifySignature(signature, Encoding.UTF8.GetBytes(data));
    }
}

/// <summary>
/// Helpers that strictly allowlist Windows installer extensions (<c>.exe</c>, <c>.msi</c>),
/// generate app-controlled local filenames free of untrusted appcast characters, and build
/// structured process start parameters without shell string interpolation.
/// </summary>
public static class WindowsInstallerLaunchSafety
{
    private static readonly Regex SafeInstallerFileNameRegex = new(
        @"^[A-Za-z0-9._-]+\.(exe|msi)$",
        RegexOptions.Compiled | RegexOptions.CultureInvariant);

    private static readonly Regex SafePortableZipFileNameRegex = new(
        @"^[A-Za-z0-9._-]+\.zip$",
        RegexOptions.Compiled | RegexOptions.CultureInvariant);

    // 100% static script with zero dynamic string interpolation. Every input is read from
    // ProcessStartInfo.Environment:
    // 1. Polls parent PID until it exits; aborts (exit 1) if still running after timeout.
    // 2. Launches verified .msi (with explicitly quoted path argument for spaces) or .exe
    //    and waits for installer exit.
    // 3. Relaunches CrossPaste from CROSSPASTE_UPDATE_RELAUNCH_PATH on successful exit (0).
    public const string StaticInstallerLauncherScript =
        "$p = 0; " +
        "$timeoutSec = 90; " +
        "if ([int]::TryParse($env:CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS, [ref]$timeoutSec) -and $timeoutSec -lt 1) { $timeoutSec = 1 }; " +
        "if ([int]::TryParse($env:CROSSPASTE_UPDATE_PARENT_PID, [ref]$p) -and $p -gt 0) { " +
        "  $deadline = [DateTime]::UtcNow.AddSeconds($timeoutSec); " +
        "  while ($true) { " +
        "    $proc = Get-Process -Id $p -ErrorAction SilentlyContinue; " +
        "    if ($null -eq $proc) { break }; " +
        "    if ([DateTime]::UtcNow -ge $deadline) { exit 1 }; " +
        "    Start-Sleep -Milliseconds 250 " +
        "  } " +
        "}; " +
        "$path = $env:CROSSPASTE_UPDATE_INSTALLER_PATH; " +
        "if ([string]::IsNullOrWhiteSpace($path) -or -not (Test-Path -LiteralPath $path -PathType Leaf)) { exit 1 }; " +
        "if ($env:CROSSPASTE_UPDATE_INSTALLER_KIND -eq 'msi') { " +
        "  $quotedPath = '\"' + $path.Replace('\"', '\"\"') + '\"'; " +
        "  $inst = Start-Process -FilePath 'msiexec.exe' -ArgumentList ('/i ' + $quotedPath) -PassThru -Wait " +
        "} else { " +
        "  $inst = Start-Process -FilePath $path -PassThru -Wait " +
        "}; " +
        "if ($null -eq $inst -or $inst.ExitCode -ne 0) { exit 1 }; " +
        "$relaunch = $env:CROSSPASTE_UPDATE_RELAUNCH_PATH; " +
        "if (-not [string]::IsNullOrWhiteSpace($relaunch) -and (Test-Path -LiteralPath $relaunch -PathType Leaf)) { " +
        "  Start-Process -FilePath $relaunch " +
        "}";

    /// <summary>
    /// Validates an HTTP(S) download URL and returns <c>".exe"</c> or <c>".msi"</c>, or <c>null</c>
    /// for unsupported extensions, directory/trailing-slash endpoints, or invalid URLs.
    /// </summary>
    public static string? TryResolveSupportedInstallerExtension(string? downloadUrl) =>
        TryResolveSupportedUpdateExtension(downloadUrl, WindowsUpdatePackageKind.Installer);

    /// <summary>
    /// Validates an HTTP(S) download URL against the allowed extensions for <paramref name="packageKind"/>
    /// (<c>.exe</c>/<c>.msi</c> for desktop installers, <c>.zip</c> for portable ZIP builds).
    /// </summary>
    public static string? TryResolveSupportedUpdateExtension(
        string? downloadUrl,
        WindowsUpdatePackageKind packageKind)
    {
        if (string.IsNullOrWhiteSpace(downloadUrl)
            || !Uri.TryCreate(downloadUrl.Trim(), UriKind.Absolute, out var uri)
            || (uri.Scheme != Uri.UriSchemeHttps && uri.Scheme != Uri.UriSchemeHttp))
        {
            return null;
        }

        var localPath = uri.LocalPath;
        if (string.IsNullOrWhiteSpace(localPath)
            || localPath.EndsWith('/')
            || localPath.EndsWith('\\'))
        {
            return null;
        }

        var fileName = Path.GetFileName(localPath);
        if (string.IsNullOrWhiteSpace(fileName))
        {
            return null;
        }

        var ext = Path.GetExtension(fileName);
        if (packageKind == WindowsUpdatePackageKind.PortableZip)
        {
            return string.Equals(ext, ".zip", StringComparison.OrdinalIgnoreCase) ? ".zip" : null;
        }

        if (string.Equals(ext, ".exe", StringComparison.OrdinalIgnoreCase))
        {
            return ".exe";
        }
        if (string.Equals(ext, ".msi", StringComparison.OrdinalIgnoreCase))
        {
            return ".msi";
        }

        return null;
    }

    /// <summary>
    /// Generates a deterministic, app-controlled alphanumeric filename for saving and verifying
    /// the downloaded update artifact so untrusted appcast filename characters never reach disk or OS launchers.
    /// </summary>
    public static string? BuildSafeInstallerFileName(string? version, string? downloadUrl, string? signature) =>
        BuildSafeUpdateFileName(version, downloadUrl, signature, WindowsUpdatePackageKind.Installer);

    public static string? BuildSafeUpdateFileName(
        string? version,
        string? downloadUrl,
        string? signature,
        WindowsUpdatePackageKind packageKind)
    {
        var ext = TryResolveSupportedUpdateExtension(downloadUrl, packageKind);
        if (ext is null)
        {
            return null;
        }

        var fingerprintInput = $"{version ?? string.Empty}|{downloadUrl ?? string.Empty}|{signature ?? string.Empty}";
        var hashBytes = SHA256.HashData(Encoding.UTF8.GetBytes(fingerprintInput));
        var shortHash = Convert.ToHexString(hashBytes.AsSpan(0, 8)).ToLowerInvariant();
        return $"CrossPaste-update-{shortHash}{ext}";
    }

    /// <summary>
    /// Verifies that <paramref name="downloadFilePath"/> resides directly inside <paramref name="allowedDownloadDirectory"/>
    /// with a strict safe filename and extension matching <paramref name="packageKind"/>.
    /// </summary>
    public static bool IsSafeUpdateFilePath(
        string? downloadFilePath,
        string? allowedDownloadDirectory,
        WindowsUpdatePackageKind packageKind,
        out string fullPath,
        out string relativeFileName)
    {
        fullPath = string.Empty;
        relativeFileName = string.Empty;

        if (string.IsNullOrWhiteSpace(downloadFilePath)
            || string.IsNullOrWhiteSpace(allowedDownloadDirectory))
        {
            return false;
        }

        string fullDir;
        try
        {
            fullPath = Path.GetFullPath(downloadFilePath);
            fullDir = Path.GetFullPath(allowedDownloadDirectory)
                .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar)
                + Path.DirectorySeparatorChar;
        }
        catch
        {
            fullPath = string.Empty;
            return false;
        }

        var comparison = OperatingSystem.IsWindows()
            ? StringComparison.OrdinalIgnoreCase
            : StringComparison.Ordinal;
        if (!fullPath.StartsWith(fullDir, comparison))
        {
            fullPath = string.Empty;
            return false;
        }

        relativeFileName = fullPath[fullDir.Length..];
        var regex = packageKind == WindowsUpdatePackageKind.PortableZip
            ? SafePortableZipFileNameRegex
            : SafeInstallerFileNameRegex;
        if (relativeFileName.IndexOfAny([Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar]) >= 0
            || !regex.IsMatch(relativeFileName))
        {
            fullPath = string.Empty;
            relativeFileName = string.Empty;
            return false;
        }

        return true;
    }

    /// <summary>
    /// Validates that <paramref name="downloadFilePath"/> resides inside <paramref name="allowedDownloadDirectory"/>
    /// with a strict safe filename and supported extension, then builds a structured <see cref="ProcessStartInfo"/>
    /// that launches the installer after parent PID exit without interpolating any path into a command string.
    /// </summary>
    public static ProcessStartInfo? BuildInstallerLaunchStartInfo(
        string? downloadFilePath,
        string? allowedDownloadDirectory,
        int parentProcessId,
        string? relaunchExecutablePath = null,
        int waitTimeoutSeconds = 90)
    {
        if (!IsSafeUpdateFilePath(
            downloadFilePath,
            allowedDownloadDirectory,
            WindowsUpdatePackageKind.Installer,
            out var fullPath,
            out var relative))
        {
            return null;
        }

        var ext = Path.GetExtension(relative);
        var kind = string.Equals(ext, ".msi", StringComparison.OrdinalIgnoreCase) ? "msi" : "exe";

        var psi = new ProcessStartInfo
        {
            FileName = "powershell.exe",
            UseShellExecute = false,
            CreateNoWindow = true,
            WindowStyle = ProcessWindowStyle.Hidden,
        };
        psi.ArgumentList.Add("-NoProfile");
        psi.ArgumentList.Add("-NonInteractive");
        psi.ArgumentList.Add("-WindowStyle");
        psi.ArgumentList.Add("Hidden");
        psi.ArgumentList.Add("-Command");
        psi.ArgumentList.Add(StaticInstallerLauncherScript);
        psi.Environment["CROSSPASTE_UPDATE_PARENT_PID"] = parentProcessId.ToString(CultureInfo.InvariantCulture);
        psi.Environment["CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS"] = Math.Max(1, waitTimeoutSeconds).ToString(CultureInfo.InvariantCulture);
        psi.Environment["CROSSPASTE_UPDATE_INSTALLER_PATH"] = fullPath;
        psi.Environment["CROSSPASTE_UPDATE_INSTALLER_KIND"] = kind;
        var resolvedRelaunch = string.IsNullOrWhiteSpace(relaunchExecutablePath)
            ? Environment.ProcessPath
            : relaunchExecutablePath.Trim();
        if (!string.IsNullOrWhiteSpace(resolvedRelaunch))
        {
            psi.Environment["CROSSPASTE_UPDATE_RELAUNCH_PATH"] = resolvedRelaunch;
        }
        return psi;
    }
}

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
/// Custom <see cref="SparkleUpdater"/> subclass that replaces NetSparkle's default <c>.cmd</c>
/// batch file generator with a strictly validated, non-interpolated structured process launch.
/// </summary>
internal sealed class CrossPasteSparkleUpdater : SparkleUpdater
{
    private readonly string _allowedDownloadDirectory;
    private readonly WindowsUpdatePackageKind _packageKind;
    private readonly string? _portableInstallRoot;

    public CrossPasteSparkleUpdater(
        string appcastUrl,
        ISignatureVerifier signatureVerifier,
        string allowedDownloadDirectory,
        WindowsUpdatePackageKind packageKind = WindowsUpdatePackageKind.Installer,
        string? portableInstallRoot = null)
        : base(appcastUrl, signatureVerifier, referenceAssembly: null, factory: null)
    {
        _allowedDownloadDirectory = allowedDownloadDirectory;
        _packageKind = packageKind;
        _portableInstallRoot = portableInstallRoot;
    }

    public Func<Task<bool>>? TryBeginExitForUpdateAsync { get; set; }
    public Action? OnAbortExitForUpdate { get; set; }
    public bool InstallerLaunchSucceeded { get; private set; }
    public bool ExitDeferredByApp { get; private set; }

    protected override async Task RunDownloadedInstaller(string downloadFilePath)
    {
        InstallerLaunchSucceeded = false;
        ExitDeferredByApp = false;

        if (!File.Exists(downloadFilePath))
        {
            return;
        }

        string? stagingDirToCleanOnAbort = null;
        ProcessStartInfo? psi;
        if (_packageKind == WindowsUpdatePackageKind.PortableZip)
        {
            if (string.IsNullOrWhiteSpace(_portableInstallRoot)
                || !WindowsInstallerLaunchSafety.IsSafeUpdateFilePath(
                    downloadFilePath,
                    _allowedDownloadDirectory,
                    WindowsUpdatePackageKind.PortableZip,
                    out var safeZipPath,
                    out _))
            {
                return;
            }

            var runToken = Guid.NewGuid().ToString("N");
            var stagingDir = Path.Combine(_allowedDownloadDirectory, $"portable-staging-{runToken}");
            var backupDir = Path.Combine(_allowedDownloadDirectory, $"portable-backup-{runToken}");
            if (!WindowsPortableZipUpdater.ExtractAndValidatePortableZip(safeZipPath, stagingDir, out _))
            {
                return;
            }

            psi = WindowsPortableZipUpdater.BuildPortableZipApplyStartInfo(
                stagingDir: stagingDir,
                installRoot: _portableInstallRoot,
                backupDir: backupDir,
                parentProcessId: Environment.ProcessId,
                zipPathToClean: safeZipPath,
                logPath: Path.Combine(_allowedDownloadDirectory, WindowsPortableZipUpdater.ApplyLogFileName),
                failureMarkerPath: Path.Combine(_allowedDownloadDirectory, WindowsPortableZipUpdater.ApplyFailureMarkerFileName));
            if (psi is null)
            {
                WindowsPortableZipUpdater.TryDeleteDirectory(stagingDir);
                return;
            }

            stagingDirToCleanOnAbort = stagingDir;
        }
        else
        {
            psi = WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
                downloadFilePath,
                _allowedDownloadDirectory,
                Environment.ProcessId);
            if (psi is null)
            {
                return;
            }
        }

        // Atomically reserve application exit on the UI thread AFTER Ed25519 signature
        // verification (and portable ZIP extraction/layout validation) succeeds and
        // IMMEDIATELY BEFORE launching the update process.
        if (TryBeginExitForUpdateAsync is not null)
        {
            var reserved = await TryBeginExitForUpdateAsync().ConfigureAwait(false);
            if (!reserved)
            {
                if (stagingDirToCleanOnAbort is not null)
                {
                    WindowsPortableZipUpdater.TryDeleteDirectory(stagingDirToCleanOnAbort);
                }
                ExitDeferredByApp = true;
                return;
            }
        }

        try
        {
            using var proc = Process.Start(psi);
            if (proc is null)
            {
                if (stagingDirToCleanOnAbort is not null)
                {
                    WindowsPortableZipUpdater.TryDeleteDirectory(stagingDirToCleanOnAbort);
                }
                OnAbortExitForUpdate?.Invoke();
                return;
            }
        }
        catch
        {
            if (stagingDirToCleanOnAbort is not null)
            {
                WindowsPortableZipUpdater.TryDeleteDirectory(stagingDirToCleanOnAbort);
            }
            OnAbortExitForUpdate?.Invoke();
            return;
        }

        InstallerLaunchSucceeded = true;
        await QuitApplication().ConfigureAwait(false);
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

/// <summary>
/// Proxy-aware streaming <see cref="IUpdateDownloader"/> for NetSparkleUpdater installer downloads.
/// </summary>
internal sealed class CrossPasteUpdateFileDownloader : IUpdateDownloader, IDisposable
{
    private readonly SettingsSnapshot _settings;
    private readonly TimeSpan _timeout;
    private readonly WindowsUpdatePackageKind _packageKind;
    private readonly object _gate = new();
    private CancellationTokenSource? _activeCts;
    private bool _cancelRequested;
    private bool _disposed;
    private volatile bool _isDownloading;
    private volatile bool _hasStartedDownload;

    public CrossPasteUpdateFileDownloader(
        SettingsSnapshot settings,
        TimeSpan? timeout = null,
        WindowsUpdatePackageKind packageKind = WindowsUpdatePackageKind.Installer)
    {
        _settings = settings;
        _timeout = timeout ?? TimeSpan.FromMinutes(15);
        _packageKind = packageKind;
    }

    public bool IsDownloading => _isDownloading;
    public bool HasStartedDownload => _hasStartedDownload;

    public event DownloadFromPathToPathEvent? DownloadStarted;
    public event DownloadProgressEvent? DownloadProgressChanged;
    public event AsyncCompletedEventHandler? DownloadFileCompleted;

    public async Task DownloadFile(Uri? uri, string downloadFilePath)
    {
        _hasStartedDownload = true;
        if (uri is null || string.IsNullOrWhiteSpace(downloadFilePath))
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                new ArgumentException("Invalid download URL or target path."),
                cancelled: false,
                userState: null));
            return;
        }

        var proxyResolution = UpdateCheckStore.ResolveManualProxy(_settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                new InvalidOperationException("Invalid manual proxy configuration."),
                cancelled: false,
                userState: null));
            return;
        }

        CancellationTokenSource? previousCts = null;
        CancellationTokenSource? cts = null;
        bool alreadyCanceled;
        lock (_gate)
        {
            alreadyCanceled = _disposed || _cancelRequested;
            if (!alreadyCanceled)
            {
                previousCts = _activeCts;
                cts = new CancellationTokenSource(_timeout);
                _activeCts = cts;
                _isDownloading = true;
            }
        }

        if (alreadyCanceled || cts is null)
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: true, userState: null));
            return;
        }

        try
        {
            previousCts?.Cancel();
        }
        catch
        {
            // Ignore cancel races on a superseded download.
        }

        try
        {
            var directory = Path.GetDirectoryName(downloadFilePath);
            if (!string.IsNullOrEmpty(directory))
            {
                Directory.CreateDirectory(directory);
            }

            DownloadStarted?.Invoke(this, uri.ToString(), downloadFilePath);

            using var handler = CrossPasteAppCastDataDownloader.CreateHttpHandler(proxyResolution, TimeSpan.FromSeconds(15));
            using var client = new HttpClient(handler, disposeHandler: false)
            {
                Timeout = Timeout.InfiniteTimeSpan,
            };

            using var response = await client.GetAsync(
                uri,
                HttpCompletionOption.ResponseHeadersRead,
                cts.Token).ConfigureAwait(false);
            response.EnsureSuccessStatusCode();

            var totalBytes = response.Content.Headers.ContentLength ?? -1L;
            long receivedBytes = 0;
            var lastReportedPercent = -1;

            await using (var remoteStream = await response.Content.ReadAsStreamAsync(cts.Token).ConfigureAwait(false))
            await using (var fileStream = new FileStream(
                downloadFilePath,
                FileMode.Create,
                FileAccess.Write,
                FileShare.None,
                bufferSize: 81920,
                useAsync: true))
            {
                var buffer = new byte[81920];
                int bytesRead;
                while ((bytesRead = await remoteStream.ReadAsync(buffer, cts.Token).ConfigureAwait(false)) > 0)
                {
                    await fileStream.WriteAsync(buffer.AsMemory(0, bytesRead), cts.Token).ConfigureAwait(false);
                    receivedBytes += bytesRead;

                    var percent = totalBytes > 0
                        ? (int)Math.Clamp((receivedBytes * 100L) / totalBytes, 0, 100)
                        : 0;
                    if (percent != lastReportedPercent)
                    {
                        lastReportedPercent = percent;
                        DownloadProgressChanged?.Invoke(
                            this,
                            new ItemDownloadProgressEventArgs(percent, null, receivedBytes, totalBytes));
                    }
                }
            }

            lock (_gate)
            {
                _isDownloading = false;
            }
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: false, userState: null));
        }
        catch (OperationCanceledException)
        {
            bool canceledByCaller;
            lock (_gate)
            {
                canceledByCaller = _cancelRequested || _disposed;
                _isDownloading = false;
            }
            TryDeleteFile(downloadFilePath);
            if (canceledByCaller)
            {
                DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: true, userState: null));
            }
            else
            {
                DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                    new TimeoutException("Update download timed out."),
                    cancelled: false,
                    userState: null));
            }
        }
        catch (Exception ex)
        {
            lock (_gate)
            {
                _isDownloading = false;
            }
            TryDeleteFile(downloadFilePath);
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(ex, cancelled: false, userState: null));
        }
        finally
        {
            lock (_gate)
            {
                _isDownloading = false;
                if (ReferenceEquals(_activeCts, cts))
                {
                    _activeCts = null;
                }
            }
            cts.Dispose();
        }
    }

    public void CancelDownload()
    {
        CancellationTokenSource? cts;
        lock (_gate)
        {
            _cancelRequested = true;
            cts = _activeCts;
        }

        try
        {
            cts?.Cancel();
        }
        catch
        {
            // Ignore disposal races.
        }
    }

    public Task<string?> RetrieveDestinationFileNameAsync(AppCastItem item)
    {
        var version = string.IsNullOrWhiteSpace(item.ShortVersion) ? item.Version : item.ShortVersion;
        return Task.FromResult(WindowsInstallerLaunchSafety.BuildSafeUpdateFileName(
            version,
            item.DownloadLink,
            item.DownloadSignature,
            _packageKind));
    }

    public void Dispose()
    {
        CancellationTokenSource? cts;
        lock (_gate)
        {
            _disposed = true;
            _cancelRequested = true;
            cts = _activeCts;
        }

        try
        {
            cts?.Cancel();
        }
        catch
        {
            // Ignore disposal races.
        }
    }

    private static void TryDeleteFile(string path)
    {
        try
        {
            if (File.Exists(path))
            {
                File.Delete(path);
            }
        }
        catch
        {
            // Best-effort cleanup.
        }
    }
}

/// <summary>
/// Production <see cref="INetSparkleUpdateDriver"/> powered by <see cref="NetSparkleUpdater.SparkleUpdater"/> 3.x.
/// </summary>
public sealed class NetSparkleUpdateDriver : INetSparkleUpdateDriver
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

        var isStore = isPackagedStoreAppOverride ?? WindowsPackageIdentityDetector.IsPackagedStoreApp();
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

    public async Task<SparkleDownloadOutcome> DownloadUpdateAsync(
        SettingsSnapshot settings,
        SparkleUpdateCandidate candidate,
        Action<int>? onProgressPercent,
        CancellationToken cancellationToken)
    {
        if (cancellationToken.IsCancellationRequested)
        {
            return new SparkleDownloadOutcome(false, true, false, null, null);
        }

        if (!IsSparkleActive || HasStorageInsideManagedSubtrees(settings))
        {
            return new SparkleDownloadOutcome(false, false, false, null, "Sparkle updater is not active.");
        }

        var safeFileName = WindowsInstallerLaunchSafety.BuildSafeUpdateFileName(
            candidate.Version,
            candidate.DownloadUrl,
            candidate.Signature,
            PackageKind);
        if (safeFileName is null)
        {
            return new SparkleDownloadOutcome(false, false, false, null, "Unsupported Windows update URL or file type.");
        }

        var item = candidate.RawItem ?? new AppCastItem
        {
            Version = candidate.Tag,
            ShortVersion = candidate.Version,
            DownloadLink = candidate.DownloadUrl,
            DownloadSignature = candidate.Signature,
            OperatingSystem = "windows",
        };

        Directory.CreateDirectory(_downloadDirectory);

        var tcs = new TaskCompletionSource<SparkleDownloadOutcome>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var linkedCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);

        using var sparkle = CreateSparkleUpdater(
            settings,
            _appcastUrlOverride ?? candidate.DownloadUrl,
            linkedCts.Token,
            out var fileDownloader);

        sparkle.TmpDownloadFilePath = _downloadDirectory;
        sparkle.TmpDownloadFileNameWithExtension = safeFileName;
        sparkle.UserInteractionMode = UserInteractionMode.DownloadNoInstall;

        lock (_downloadGate)
        {
            _activeDownloadUpdater = sparkle;
            _activeDownloadCts = linkedCts;
        }

        using var cancelRegistration = linkedCts.Token.Register(() =>
        {
            try
            {
                fileDownloader.CancelDownload();
                sparkle.CancelFileDownload();
            }
            catch
            {
                // Ignore cancel races.
            }

            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: true,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: null));
        });

        var downloadStarted = 0;
        sparkle.DownloadStarted += (_, _) =>
        {
            Volatile.Write(ref downloadStarted, 1);
        };
        sparkle.DownloadMadeProgress += (_, _, args) =>
        {
            Volatile.Write(ref downloadStarted, 1);
            onProgressPercent?.Invoke(Math.Clamp(args.ProgressPercentage, 0, 100));
        };
        sparkle.DownloadFinished += (_, path) =>
        {
            onProgressPercent?.Invoke(100);
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: true,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: path,
                ErrorMessage: null));
        };
        sparkle.DownloadCanceled += (_, _) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: true,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: null));
        };
        sparkle.DownloadedFileIsCorrupt += (_, path) =>
        {
            TryDeleteUntrustedDownload(path);
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: true,
                DownloadedFilePath: null,
                ErrorMessage: "Downloaded update failed Ed25519 signature verification."));
        };
        sparkle.DownloadedFileThrewWhileCheckingSignature += (_, path) =>
        {
            TryDeleteUntrustedDownload(path);
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: true,
                DownloadedFilePath: null,
                ErrorMessage: "Error validating Ed25519 signature of downloaded update."));
        };
        sparkle.DownloadHadError += (_, _, ex) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: ex?.Message ?? "Download failed."));
        };

        try
        {
            await sparkle.InitAndBeginDownload(item).ConfigureAwait(false);
            // Guard against NetSparkle returning early without ever invoking DownloadFile
            // or emitting a terminal event (for example, when cached-file or URL path setup fails).
            // Never use IsDownloading here because it clears before synchronous Ed25519 verification.
            if (!tcs.Task.IsCompleted
                && !fileDownloader.HasStartedDownload
                && Volatile.Read(ref downloadStarted) == 0)
            {
                tcs.TrySetResult(new SparkleDownloadOutcome(
                    Succeeded: false,
                    Canceled: linkedCts.IsCancellationRequested,
                    SignatureInvalid: false,
                    DownloadedFilePath: null,
                    ErrorMessage: "Download could not be started."));
            }
            return await tcs.Task.ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return new SparkleDownloadOutcome(false, true, false, null, null);
        }
        catch (Exception ex)
        {
            return new SparkleDownloadOutcome(false, false, false, null, ex.Message);
        }
        finally
        {
            lock (_downloadGate)
            {
                if (ReferenceEquals(_activeDownloadUpdater, sparkle))
                {
                    _activeDownloadUpdater = null;
                }
                if (ReferenceEquals(_activeDownloadCts, linkedCts))
                {
                    _activeDownloadCts = null;
                }
            }
            fileDownloader.Dispose();
        }
    }

    public async Task<SparkleInstallResult> InstallUpdateAsync(
        SparkleUpdateCandidate candidate,
        string downloadedFilePath,
        Func<Task<bool>> tryBeginExitForUpdateAsync,
        Action? onAbortExitForUpdate,
        Func<Task> closeApplicationAsync,
        CancellationToken cancellationToken,
        SettingsSnapshot? currentSettings = null)
    {
        if (!IsSparkleActive
            || (currentSettings is not null && !CanApplyUpdateWithSettings(currentSettings))
            || string.IsNullOrWhiteSpace(downloadedFilePath)
            || !File.Exists(downloadedFilePath)
            || !WindowsInstallerLaunchSafety.IsSafeUpdateFilePath(
                downloadedFilePath,
                _downloadDirectory,
                PackageKind,
                out _,
                out _))
        {
            return SparkleInstallResult.Failed;
        }

        // Always re-verify the Ed25519 signature immediately before extracting or executing the
        // downloaded artifact so post-download tampering on disk can never be applied.
        var preInstallVerifier = new StrictEd25519SoftwareDownloadVerifier(_publicEd25519Key);
        if (preInstallVerifier.VerifySignatureOfFile(candidate.Signature, downloadedFilePath) != ValidationResult.Valid)
        {
            return SparkleInstallResult.Failed;
        }

        var item = candidate.RawItem ?? new AppCastItem
        {
            Version = candidate.Tag,
            ShortVersion = candidate.Version,
            DownloadLink = candidate.DownloadUrl,
            DownloadSignature = candidate.Signature,
            OperatingSystem = "windows",
        };

        var failed = false;
        using var sparkle = CreateSparkleUpdater(
            SettingsStore.DefaultSnapshot(),
            _appcastUrlOverride ?? candidate.DownloadUrl,
            cancellationToken,
            out var fileDownloader);

        try
        {
            sparkle.TryBeginExitForUpdateAsync = tryBeginExitForUpdateAsync;
            sparkle.OnAbortExitForUpdate = onAbortExitForUpdate;
            sparkle.InstallUpdateFailed += (_, _) => failed = true;
            sparkle.DownloadedFileThrewWhileCheckingSignature += (_, _) => failed = true;
            sparkle.CloseApplicationAsync += async () =>
            {
                await closeApplicationAsync().ConfigureAwait(false);
            };

            await sparkle.InstallUpdate(item, downloadedFilePath).ConfigureAwait(false);

            if (sparkle.ExitDeferredByApp)
            {
                return SparkleInstallResult.DeferredByApp;
            }

            return !failed && sparkle.InstallerLaunchSucceeded
                ? SparkleInstallResult.Launched
                : SparkleInstallResult.Failed;
        }
        catch
        {
            return SparkleInstallResult.Failed;
        }
        finally
        {
            fileDownloader.Dispose();
        }
    }

    public void CancelDownload()
    {
        lock (_downloadGate)
        {
            try
            {
                _activeDownloadCts?.Cancel();
            }
            catch
            {
                // Ignore races.
            }

            try
            {
                _activeDownloadUpdater?.CancelFileDownload();
            }
            catch
            {
                // Ignore races.
            }
        }
    }

    public void Dispose()
    {
        CancelDownload();
    }

    private void TryDeleteUntrustedDownload(string? path)
    {
        if (!WindowsInstallerLaunchSafety.IsSafeUpdateFilePath(
                path,
                _downloadDirectory,
                PackageKind,
                out var safePath,
                out _))
        {
            return;
        }

        try
        {
            if (File.Exists(safePath))
            {
                File.Delete(safePath);
            }
        }
        catch
        {
            // Best-effort cleanup of untrusted download artifact.
        }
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
