using System.Diagnostics;
using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.Enums;
using NetSparkleUpdater.Interfaces;

namespace CrossPaste.Core;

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

public sealed partial class NetSparkleUpdateDriver
{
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
}
