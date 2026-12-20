using System.Diagnostics;
using System.Globalization;
using System.IO.Compression;

namespace CrossPaste.Core;

/// <summary>
/// Target package format for Windows NetSparkle update feeds and local verification.
/// </summary>
public enum WindowsUpdatePackageKind
{
    /// <summary>Desktop installer binary (<c>.exe</c> / <c>.msi</c>) from <c>appcast-windows.xml</c>.</summary>
    Installer,

    /// <summary>Portable ZIP archive (<c>.zip</c>) from <c>appcast-windows-portable.xml</c>.</summary>
    PortableZip,
}

/// <summary>
/// Result of inspecting an unpackaged application directory for the portable ZIP layout.
/// Distinguishes layout recognition from whether in-place self-update is permitted so
/// drive-root or read-only portable installs always route to <see cref="WindowsUpdateChannel.ManualFallback"/>
/// rather than falling through to the desktop installer channel.
/// </summary>
public readonly record struct PortableLayoutDetection(
    bool IsPortableLayout,
    string? InstallRoot,
    bool IsFilesystemRoot);

/// <summary>
/// Helpers for native Windows portable ZIP self-update:
/// - Detects portable ZIP installations (<c>&lt;root&gt;\bin\CrossPaste.exe</c> + <c>&lt;root&gt;\app\bin\crosspaste-cli.exe</c>)
///   and verifies directory writability so read-only folders fall back safely to <see cref="WindowsUpdateChannel.ManualFallback"/>.
/// - Derives <c>appcast-windows-portable.xml</c> from the configured installer appcast URL.
/// - Safely extracts and validates Ed25519-verified portable ZIPs (zip-slip, symlink, zip-bomb, and layout checks)
///   BEFORE exiting the running app.
/// - Launches a 100% static Windows PowerShell 5.1-compatible <c>robocopy /MIR</c> apply script with backup and
///   automatic rollback, passing every path via <see cref="ProcessStartInfo.Environment"/> without string interpolation.
/// </summary>
public static class WindowsPortableZipUpdater
{
    public const string DefaultPortableAppcastUrl = "https://oss.crosspaste.com/site/appcast-windows-portable.xml";
    public const string ApplyFailureMarkerFileName = "portable-apply.failed";
    public const string ApplyLogFileName = "portable-apply.log";

    public const int MaxZipEntries = 20_000;
    public const long MaxTotalExtractedBytes = 1024L * 1024L * 1024L;

    private static readonly string[] RequiredStagedRelativePaths =
    [
        "bin/CrossPaste.exe",
        "bin/crosspaste_ffi.dll",
        "app/bin/crosspaste-cli.exe",
        "LICENSE",
    ];

    private static readonly HashSet<string> ForbiddenZipEntriesLower = new(StringComparer.Ordinal)
    {
        "crosspaste.exe",
        "bin/bin/crosspaste-cli.exe",
        "netsparkle_ed25519.pub",
    };

    // 100% static Windows PowerShell 5.1-compatible script with zero dynamic string interpolation.
    // Every path and numeric parameter is read from ProcessStartInfo.Environment:
    // 1. Waits for parent PID to exit; aborts without touching install dir on timeout.
    // 2. Re-verifies staged bin\CrossPaste.exe and app\bin\crosspaste-cli.exe exist.
    // 3. Backs up ONLY app-owned targets (bin\, app\bin\, and LICENSE) into a writable backup dir.
    // 4. Mirrors ONLY staged bin\ -> dst\bin\ and staged app\bin\ -> dst\app\bin\, plus single-file
    //    LICENSE copy. Never mirrors $dst root, so user data subdirectories (e.g. dst\data\) and
    //    arbitrary user files in $dst or $dst\app\ are never touched or deleted.
    // 5. On any apply failure, rolls back bin\, app\bin\, and LICENSE from backup, writes failure
    //    marker, and relaunches previous build.
    // 6. On success, cleans up backup/staging/zip/marker and relaunches updated bin\CrossPaste.exe.
    public const string StaticPortableZipApplyScript =
        "$ErrorActionPreference = 'Continue'; " +
        "function Write-CpLog([string]$msg) { " +
        "  $logPath = $env:CROSSPASTE_UPDATE_LOG; " +
        "  if (-not [string]::IsNullOrWhiteSpace($logPath)) { " +
        "    try { Add-Content -LiteralPath $logPath -Value ('[cp-up] ' + $msg) -Encoding UTF8 } catch {} " +
        "  } " +
        "}; " +
        "function Write-CpMarker([string]$msg) { " +
        "  Write-CpLog ('FAILED: ' + $msg); " +
        "  $m = $env:CROSSPASTE_UPDATE_MARKER; " +
        "  if (-not [string]::IsNullOrWhiteSpace($m)) { " +
        "    try { Set-Content -LiteralPath $m -Value $msg -Encoding UTF8 } catch {} " +
        "  } " +
        "}; " +
        "function Start-CpRelaunch([string]$targetExe, [string]$workDir) { " +
        "  if (-not [string]::IsNullOrWhiteSpace($targetExe) -and (Test-Path -LiteralPath $targetExe -PathType Leaf)) { " +
        "    try { " +
        "      if (-not [string]::IsNullOrWhiteSpace($workDir) -and (Test-Path -LiteralPath $workDir -PathType Container)) { " +
        "        Start-Process -FilePath $targetExe -WorkingDirectory $workDir " +
        "      } else { " +
        "        Start-Process -FilePath $targetExe " +
        "      } " +
        "    } catch {} " +
        "  } " +
        "}; " +
        "$src = if ($null -ne $env:CROSSPASTE_UPDATE_SRC) { $env:CROSSPASTE_UPDATE_SRC.Trim().TrimEnd('\\', '/') } else { '' }; " +
        "$dst = if ($null -ne $env:CROSSPASTE_UPDATE_DST) { $env:CROSSPASTE_UPDATE_DST.Trim().TrimEnd('\\', '/') } else { '' }; " +
        "$bak = if ($null -ne $env:CROSSPASTE_UPDATE_BAK) { $env:CROSSPASTE_UPDATE_BAK.Trim().TrimEnd('\\', '/') } else { '' }; " +
        "$exe = if ($null -ne $env:CROSSPASTE_UPDATE_EXE) { $env:CROSSPASTE_UPDATE_EXE.Trim() } else { '' }; " +
        "$cli = if ($null -ne $env:CROSSPASTE_UPDATE_CLI) { $env:CROSSPASTE_UPDATE_CLI.Trim() } else { '' }; " +
        "$srcExe = if ($null -ne $env:CROSSPASTE_UPDATE_SRC_EXE) { $env:CROSSPASTE_UPDATE_SRC_EXE.Trim() } else { '' }; " +
        "$srcCli = if ($null -ne $env:CROSSPASTE_UPDATE_SRC_CLI) { $env:CROSSPASTE_UPDATE_SRC_CLI.Trim() } else { '' }; " +
        "$zip = if ($null -ne $env:CROSSPASTE_UPDATE_ZIP) { $env:CROSSPASTE_UPDATE_ZIP.Trim() } else { '' }; " +
        "$relaunch = if ($null -ne $env:CROSSPASTE_UPDATE_RELAUNCH_PATH) { $env:CROSSPASTE_UPDATE_RELAUNCH_PATH.Trim() } else { '' }; " +
        "Write-CpLog '=== portable apply-update started ==='; " +
        "if ([string]::IsNullOrWhiteSpace($src) -or [string]::IsNullOrWhiteSpace($dst) -or [string]::IsNullOrWhiteSpace($bak) -or $dst.Length -le 3) { " +
        "  Write-CpMarker 'apply-update failed: invalid update paths (install untouched)'; " +
        "  exit 1 " +
        "}; " +
        "$p = 0; $timeoutSec = 90; " +
        "if ([int]::TryParse($env:CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS, [ref]$timeoutSec) -and $timeoutSec -lt 1) { $timeoutSec = 1 }; " +
        "if ([int]::TryParse($env:CROSSPASTE_UPDATE_PARENT_PID, [ref]$p) -and $p -gt 0) { " +
        "  $deadline = [DateTime]::UtcNow.AddSeconds($timeoutSec); " +
        "  while ($true) { " +
        "    $proc = Get-Process -Id $p -ErrorAction SilentlyContinue; " +
        "    if ($null -eq $proc) { break }; " +
        "    if ([DateTime]::UtcNow -ge $deadline) { " +
        "      Write-CpMarker 'apply-update failed: parent process did not exit in time (install untouched)'; " +
        "      exit 1 " +
        "    }; " +
        "    Start-Sleep -Milliseconds 250 " +
        "  } " +
        "}; " +
        "$srcBin = Join-Path $src 'bin'; " +
        "$srcAppBin = Join-Path $src 'app\\bin'; " +
        "$srcLic = Join-Path $src 'LICENSE'; " +
        "$dstBin = Join-Path $dst 'bin'; " +
        "$dstAppBin = Join-Path $dst 'app\\bin'; " +
        "$dstLic = Join-Path $dst 'LICENSE'; " +
        "$bakBin = Join-Path $bak 'bin'; " +
        "$bakAppBin = Join-Path $bak 'app\\bin'; " +
        "$bakLic = Join-Path $bak 'LICENSE'; " +
        "if ([string]::IsNullOrWhiteSpace($srcExe) -or -not (Test-Path -LiteralPath $srcExe -PathType Leaf) -or [string]::IsNullOrWhiteSpace($srcCli) -or -not (Test-Path -LiteralPath $srcCli -PathType Leaf) -or -not (Test-Path -LiteralPath $srcBin -PathType Container) -or -not (Test-Path -LiteralPath $srcAppBin -PathType Container)) { " +
        "  Write-CpMarker 'apply-update failed: staging incomplete (install untouched)'; " +
        "  Start-CpRelaunch $relaunch $dst; " +
        "  exit 1 " +
        "}; " +
        "if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "New-Item -ItemType Directory -Force -Path $bak | Out-Null; " +
        "& robocopy.exe $dstBin $bakBin /E /R:2 /W:1 /NP /NFL /NDL | Out-Null; " +
        "$bkBin = $LASTEXITCODE; " +
        "& robocopy.exe $dstAppBin $bakAppBin /E /R:2 /W:1 /NP /NFL /NDL | Out-Null; " +
        "$bkAppBin = $LASTEXITCODE; " +
        "$hadDstLic = Test-Path -LiteralPath $dstLic -PathType Leaf; " +
        "$bkLicFailed = $false; " +
        "if ($hadDstLic) { try { Copy-Item -LiteralPath $dstLic -Destination $bakLic -Force -ErrorAction Stop } catch { $bkLicFailed = $true } }; " +
        "Write-CpLog ('backup exit bin=' + $bkBin + ' appbin=' + $bkAppBin + ' licFailed=' + $bkLicFailed); " +
        "if ($bkBin -ge 8 -or $bkAppBin -ge 8 -or $bkLicFailed) { " +
        "  Write-CpMarker ('apply-update failed: backup bin=' + $bkBin + ' appbin=' + $bkAppBin + ' (install untouched)'); " +
        "  if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "  if (Test-Path -LiteralPath $src) { Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "  Start-CpRelaunch $relaunch $dst; " +
        "  exit 1 " +
        "}; " +
        "& robocopy.exe $srcBin $dstBin /MIR /R:5 /W:2 /NP /NFL /NDL | Out-Null; " +
        "$rcBin = $LASTEXITCODE; " +
        "$rcAppBin = 0; " +
        "if ($rcBin -lt 8) { " +
        "  & robocopy.exe $srcAppBin $dstAppBin /MIR /R:5 /W:2 /NP /NFL /NDL | Out-Null; " +
        "  $rcAppBin = $LASTEXITCODE " +
        "}; " +
        "$licFailed = $false; " +
        "if ($rcBin -lt 8 -and $rcAppBin -lt 8 -and (Test-Path -LiteralPath $srcLic -PathType Leaf)) { " +
        "  try { Copy-Item -LiteralPath $srcLic -Destination $dstLic -Force -ErrorAction Stop } catch { $licFailed = $true } " +
        "}; " +
        "Write-CpLog ('apply exit bin=' + $rcBin + ' appbin=' + $rcAppBin + ' licFailed=' + $licFailed); " +
        "$exeOk = (-not [string]::IsNullOrWhiteSpace($exe)) -and (Test-Path -LiteralPath $exe -PathType Leaf); " +
        "$cliOk = (-not [string]::IsNullOrWhiteSpace($cli)) -and (Test-Path -LiteralPath $cli -PathType Leaf); " +
        "if ($rcBin -ge 8 -or $rcAppBin -ge 8 -or $licFailed -or -not $exeOk -or -not $cliOk) { " +
        "  Write-CpLog 'apply failed or binaries missing, restoring app-owned paths from backup'; " +
        "  & robocopy.exe $bakBin $dstBin /MIR /R:5 /W:2 /NP /NFL /NDL | Out-Null; " +
        "  $rbBin = $LASTEXITCODE; " +
        "  & robocopy.exe $bakAppBin $dstAppBin /MIR /R:5 /W:2 /NP /NFL /NDL | Out-Null; " +
        "  $rbAppBin = $LASTEXITCODE; " +
        "  $rbLicFailed = $false; " +
        "  try { " +
        "    if ($hadDstLic) { Copy-Item -LiteralPath $bakLic -Destination $dstLic -Force -ErrorAction Stop } " +
        "    elseif (Test-Path -LiteralPath $dstLic -PathType Leaf) { Remove-Item -LiteralPath $dstLic -Force -ErrorAction Stop } " +
        "  } catch { $rbLicFailed = $true }; " +
        "  Write-CpLog ('rollback exit bin=' + $rbBin + ' appbin=' + $rbAppBin + ' licFailed=' + $rbLicFailed); " +
        "  if (Test-Path -LiteralPath $src) { Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "  if ($rbBin -ge 8 -or $rbAppBin -ge 8 -or $rbLicFailed) { " +
        "    Write-CpMarker ('apply-update failed: apply bin=' + $rcBin + ' appbin=' + $rcAppBin + ' AND rollback bin=' + $rbBin + ' appbin=' + $rbAppBin + ' - install may be broken') " +
        "  } else { " +
        "    if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "    Write-CpMarker ('apply-update failed: apply bin=' + $rcBin + ' appbin=' + $rcAppBin + ', rolled back ok') " +
        "  }; " +
        "  Start-CpRelaunch $relaunch $dst; " +
        "  exit 1 " +
        "}; " +
        "if (Test-Path -LiteralPath $bak) { Remove-Item -LiteralPath $bak -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "if (Test-Path -LiteralPath $src) { Remove-Item -LiteralPath $src -Recurse -Force -ErrorAction SilentlyContinue }; " +
        "if (-not [string]::IsNullOrWhiteSpace($zip) -and (Test-Path -LiteralPath $zip -PathType Leaf)) { Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue }; " +
        "$marker = $env:CROSSPASTE_UPDATE_MARKER; " +
        "if (-not [string]::IsNullOrWhiteSpace($marker) -and (Test-Path -LiteralPath $marker -PathType Leaf)) { Remove-Item -LiteralPath $marker -Force -ErrorAction SilentlyContinue }; " +
        "Write-CpLog '=== done: success ==='; " +
        "Start-CpRelaunch $relaunch $dst; " +
        "exit 0";

    /// <summary>
    /// Detects whether <paramref name="baseDirectory"/> matches the CrossPaste Windows portable ZIP layout
    /// (<c>&lt;installRoot&gt;\bin\CrossPaste.exe</c> + <c>&lt;installRoot&gt;\app\bin\crosspaste-cli.exe</c>),
    /// including when extracted at a filesystem/drive root (e.g. <c>E:\</c>), so callers can keep drive-root
    /// portable installs on <see cref="WindowsUpdateChannel.ManualFallback"/> instead of the desktop installer.
    /// </summary>
    public static PortableLayoutDetection TryDetectPortableLayout(string? baseDirectory)
    {
        if (string.IsNullOrWhiteSpace(baseDirectory))
        {
            return default;
        }

        string fullBase;
        try
        {
            fullBase = Path.GetFullPath(baseDirectory.Trim())
                .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch
        {
            return default;
        }

        if (!string.Equals(Path.GetFileName(fullBase), "bin", StringComparison.OrdinalIgnoreCase))
        {
            return default;
        }

        var rawParent = Path.GetDirectoryName(fullBase);
        if (string.IsNullOrWhiteSpace(rawParent))
        {
            return default;
        }

        var isRoot = IsFilesystemRoot(rawParent);
        // Preserve trailing separator for Windows drive roots (`E:\`) so Path.Combine never
        // resolves a drive-relative path (`E:app\bin\...`).
        var parentForCombine = isRoot
            ? rawParent
            : rawParent.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);

        // Never treat MSIX WindowsApps or Inno Setup installs as portable ZIP directories.
        if (parentForCombine.Contains($"{Path.DirectorySeparatorChar}WindowsApps{Path.DirectorySeparatorChar}", StringComparison.OrdinalIgnoreCase)
            || parentForCombine.EndsWith($"{Path.DirectorySeparatorChar}WindowsApps", StringComparison.OrdinalIgnoreCase)
            || File.Exists(Path.Combine(parentForCombine, "unins000.exe"))
            || File.Exists(Path.Combine(fullBase, "unins000.exe")))
        {
            return default;
        }

        var guiExe = Path.Combine(fullBase, "CrossPaste.exe");
        var cliExe = Path.Combine(parentForCombine, "app", "bin", "crosspaste-cli.exe");
        if (!File.Exists(guiExe) || !File.Exists(cliExe))
        {
            return default;
        }

        return new PortableLayoutDetection(
            IsPortableLayout: true,
            InstallRoot: isRoot ? null : parentForCombine,
            IsFilesystemRoot: isRoot);
    }

    /// <summary>
    /// Detects a self-updatable (non-drive-root) portable ZIP install root, or returns <c>null</c>.
    /// </summary>
    public static string? TryDetectPortableInstallRoot(string? baseDirectory)
    {
        var detection = TryDetectPortableLayout(baseDirectory);
        return detection.IsPortableLayout && !detection.IsFilesystemRoot
            ? detection.InstallRoot
            : null;
    }

    /// <summary>
    /// Returns <c>true</c> if <paramref name="candidatePath"/> lies inside or equals the app-owned
    /// portable subdirectories (<c>bin\</c> or <c>app\bin\</c>) that in-place updates mirror.
    /// </summary>
    public static bool IsPathInsideManagedSubtrees(string? candidatePath, string? installRoot)
    {
        if (string.IsNullOrWhiteSpace(candidatePath) || string.IsNullOrWhiteSpace(installRoot))
        {
            return false;
        }

        string fullCandidate;
        string fullRoot;
        try
        {
            fullCandidate = Path.GetFullPath(candidatePath.Trim())
                .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            fullRoot = Path.GetFullPath(installRoot.Trim())
                .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch
        {
            return false;
        }

        var comparison = OperatingSystem.IsWindows()
            ? StringComparison.OrdinalIgnoreCase
            : StringComparison.Ordinal;

        string[] managedDirs =
        [
            Path.Combine(fullRoot, "bin"),
            Path.Combine(fullRoot, "app", "bin"),
        ];

        foreach (var managed in managedDirs)
        {
            if (string.Equals(fullCandidate, managed, comparison)
                || fullCandidate.StartsWith(managed + Path.DirectorySeparatorChar, comparison))
            {
                return true;
            }
        }

        return false;
    }

    /// <summary>
    /// Probes actual filesystem write permission on the portable install directory (and its <c>bin</c> / <c>app\bin</c>
    /// subdirectories) by creating and removing a temporary zero-byte file.
    /// </summary>
    public static bool IsDirectoryWritable(string? installRoot)
    {
        if (string.IsNullOrWhiteSpace(installRoot) || IsFilesystemRoot(installRoot) || !Directory.Exists(installRoot))
        {
            return false;
        }

        string[] dirsToProbe =
        [
            installRoot,
            Path.Combine(installRoot, "bin"),
            Path.Combine(installRoot, "app", "bin"),
        ];

        foreach (var dir in dirsToProbe)
        {
            if (!Directory.Exists(dir))
            {
                return false;
            }

            var probeFile = Path.Combine(dir, $".crosspaste-write-probe-{Guid.NewGuid():N}.tmp");
            try
            {
                using (File.Create(probeFile))
                {
                }
            }
            catch
            {
                return false;
            }
            finally
            {
                try
                {
                    if (File.Exists(probeFile))
                    {
                        File.Delete(probeFile);
                    }
                }
                catch
                {
                    // Best-effort probe cleanup.
                }
            }
        }

        return true;
    }

    /// <summary>
    /// Derives the portable ZIP appcast URL from the configured Windows installer appcast URL
    /// (for example <c>.../site/appcast-windows.xml</c> -> <c>.../site/appcast-windows-portable.xml</c>).
    /// </summary>
    public static string ResolvePortableAppcastUrl(string? installerAppcastUrl)
    {
        if (string.IsNullOrWhiteSpace(installerAppcastUrl))
        {
            return DefaultPortableAppcastUrl;
        }

        var trimmed = installerAppcastUrl.Trim();
        if (!Uri.TryCreate(trimmed, UriKind.Absolute, out var uri)
            || (uri.Scheme != Uri.UriSchemeHttps && uri.Scheme != Uri.UriSchemeHttp))
        {
            return DefaultPortableAppcastUrl;
        }

        var builder = new UriBuilder(uri);
        var path = builder.Path;
        var lastSlash = path.LastIndexOf('/');
        var prefix = lastSlash >= 0 ? path[..(lastSlash + 1)] : "/";
        builder.Path = prefix + "appcast-windows-portable.xml";
        return builder.Uri.ToString();
    }

    /// <summary>
    /// Extracts a verified portable ZIP into <paramref name="stagingDir"/> while enforcing zip-slip,
    /// symlink, zip-bomb, forbidden-entry, and required Kotlin-compatible portable layout checks.
    /// On failure, removes <paramref name="stagingDir"/> before returning <c>false</c>.
    /// </summary>
    public static bool ExtractAndValidatePortableZip(
        string zipPath,
        string stagingDir,
        out string? errorMessage)
    {
        errorMessage = null;

        if (string.IsNullOrWhiteSpace(zipPath) || !File.Exists(zipPath))
        {
            errorMessage = "Portable update archive does not exist.";
            return false;
        }

        if (string.IsNullOrWhiteSpace(stagingDir))
        {
            errorMessage = "Staging directory path is empty.";
            return false;
        }

        var fullStagingDir = Path.GetFullPath(stagingDir)
            .TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        if (IsFilesystemRoot(fullStagingDir))
        {
            errorMessage = "Staging directory cannot be a filesystem root.";
            return false;
        }

        var stagingPrefix = fullStagingDir + Path.DirectorySeparatorChar;
        var pathComparison = OperatingSystem.IsWindows()
            ? StringComparison.OrdinalIgnoreCase
            : StringComparison.Ordinal;

        try
        {
            if (Directory.Exists(fullStagingDir))
            {
                Directory.Delete(fullStagingDir, recursive: true);
            }
            Directory.CreateDirectory(fullStagingDir);

            using var archive = ZipFile.OpenRead(zipPath);
            if (archive.Entries.Count == 0 || archive.Entries.Count > MaxZipEntries)
            {
                errorMessage = $"Portable update archive entry count ({archive.Entries.Count}) is outside allowed bounds.";
                TryDeleteDirectory(fullStagingDir);
                return false;
            }

            long totalExtractedBytes = 0;
            var buffer = new byte[64 * 1024];

            foreach (var entry in archive.Entries)
            {
                var rawName = entry.FullName;
                if (string.IsNullOrEmpty(rawName))
                {
                    errorMessage = "Portable update archive contains an empty entry name.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                var normalized = rawName.Replace('\\', '/');
                if (normalized.StartsWith('/')
                    || (normalized.Length >= 2 && char.IsLetter(normalized[0]) && normalized[1] == ':')
                    || normalized.Split('/').Any(seg => seg == ".."))
                {
                    errorMessage = $"Portable update archive contains unsafe path entry '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                // Reject Unix symlink entries (0120000).
                var unixFileType = (entry.ExternalAttributes >> 16) & 0xF000;
                if (unixFileType == 0xA000)
                {
                    errorMessage = $"Portable update archive contains forbidden symlink entry '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                var relativeOsPath = normalized.Replace('/', Path.DirectorySeparatorChar);
                var destPath = Path.GetFullPath(Path.Combine(fullStagingDir, relativeOsPath));
                if (!destPath.StartsWith(stagingPrefix, pathComparison))
                {
                    errorMessage = $"Portable update archive entry escapes staging directory: '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                if (normalized.EndsWith('/'))
                {
                    Directory.CreateDirectory(destPath);
                    continue;
                }

                var lower = normalized.ToLowerInvariant();
                if (ForbiddenZipEntriesLower.Contains(lower) || lower.EndsWith(".pdb", StringComparison.Ordinal))
                {
                    errorMessage = $"Portable update archive contains forbidden entry '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                // Restrict archive payload strictly to app-owned subtrees (`bin/`, `app/bin/`, and root `LICENSE`)
                // so scoped in-place updates never silently skip or overwrite files outside app-owned paths.
                if (!lower.StartsWith("bin/", StringComparison.Ordinal)
                    && !lower.StartsWith("app/bin/", StringComparison.Ordinal)
                    && !string.Equals(lower, "license", StringComparison.Ordinal))
                {
                    errorMessage = $"Portable update archive contains entry outside app-owned paths: '{rawName}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }

                var parentDir = Path.GetDirectoryName(destPath);
                if (!string.IsNullOrEmpty(parentDir))
                {
                    Directory.CreateDirectory(parentDir);
                }

                using var entryStream = entry.Open();
                using var outStream = new FileStream(destPath, FileMode.Create, FileAccess.Write, FileShare.None);
                int read;
                while ((read = entryStream.Read(buffer, 0, buffer.Length)) > 0)
                {
                    totalExtractedBytes += read;
                    if (totalExtractedBytes > MaxTotalExtractedBytes)
                    {
                        errorMessage = "Portable update archive exceeded maximum uncompressed size limit.";
                        outStream.Dispose();
                        TryDeleteDirectory(fullStagingDir);
                        return false;
                    }
                    outStream.Write(buffer, 0, read);
                }
            }

            foreach (var required in RequiredStagedRelativePaths)
            {
                var requiredPath = Path.Combine(fullStagingDir, required.Replace('/', Path.DirectorySeparatorChar));
                if (!File.Exists(requiredPath))
                {
                    errorMessage = $"Portable update archive is missing required file '{required}'.";
                    TryDeleteDirectory(fullStagingDir);
                    return false;
                }
            }

            return true;
        }
        catch (Exception ex)
        {
            errorMessage = $"Failed to extract portable update archive: {ex.Message}";
            TryDeleteDirectory(fullStagingDir);
            return false;
        }
    }

    /// <summary>
    /// Builds a structured <see cref="ProcessStartInfo"/> that launches <see cref="StaticPortableZipApplyScript"/>
    /// with all paths passed via environment variables (no shell string interpolation).
    /// </summary>
    public static ProcessStartInfo? BuildPortableZipApplyStartInfo(
        string stagingDir,
        string installRoot,
        string backupDir,
        int parentProcessId,
        string? zipPathToClean = null,
        string? logPath = null,
        string? failureMarkerPath = null,
        string? relaunchExecutablePath = null,
        int waitTimeoutSeconds = 90)
    {
        if (string.IsNullOrWhiteSpace(stagingDir)
            || string.IsNullOrWhiteSpace(installRoot)
            || string.IsNullOrWhiteSpace(backupDir))
        {
            return null;
        }

        string fullSrc;
        string fullDst;
        string fullBak;
        try
        {
            fullSrc = Path.GetFullPath(stagingDir).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            fullDst = Path.GetFullPath(installRoot).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            fullBak = Path.GetFullPath(backupDir).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }
        catch
        {
            return null;
        }

        if (IsFilesystemRoot(fullSrc) || IsFilesystemRoot(fullDst) || IsFilesystemRoot(fullBak))
        {
            return null;
        }

        var comparison = OperatingSystem.IsWindows()
            ? StringComparison.OrdinalIgnoreCase
            : StringComparison.Ordinal;
        if (string.Equals(fullSrc, fullDst, comparison)
            || string.Equals(fullBak, fullDst, comparison)
            || string.Equals(fullSrc, fullBak, comparison)
            || fullBak.StartsWith(fullDst + Path.DirectorySeparatorChar, comparison)
            || fullSrc.StartsWith(fullDst + Path.DirectorySeparatorChar, comparison)
            || fullDst.StartsWith(fullBak + Path.DirectorySeparatorChar, comparison)
            || fullDst.StartsWith(fullSrc + Path.DirectorySeparatorChar, comparison))
        {
            return null;
        }

        var stagedExe = Path.Combine(fullSrc, "bin", "CrossPaste.exe");
        var stagedCli = Path.Combine(fullSrc, "app", "bin", "crosspaste-cli.exe");
        if (!File.Exists(stagedExe) || !File.Exists(stagedCli))
        {
            return null;
        }

        var targetExe = Path.Combine(fullDst, "bin", "CrossPaste.exe");
        var targetCli = Path.Combine(fullDst, "app", "bin", "crosspaste-cli.exe");
        var effectiveRelaunch = relaunchExecutablePath is null
            ? targetExe
            : relaunchExecutablePath.Trim();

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
        psi.ArgumentList.Add(StaticPortableZipApplyScript);

        psi.Environment["CROSSPASTE_UPDATE_PARENT_PID"] = parentProcessId.ToString(CultureInfo.InvariantCulture);
        psi.Environment["CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS"] = Math.Max(1, waitTimeoutSeconds).ToString(CultureInfo.InvariantCulture);
        psi.Environment["CROSSPASTE_UPDATE_SRC"] = fullSrc;
        psi.Environment["CROSSPASTE_UPDATE_DST"] = fullDst;
        psi.Environment["CROSSPASTE_UPDATE_BAK"] = fullBak;
        psi.Environment["CROSSPASTE_UPDATE_EXE"] = targetExe;
        psi.Environment["CROSSPASTE_UPDATE_CLI"] = targetCli;
        psi.Environment["CROSSPASTE_UPDATE_SRC_EXE"] = stagedExe;
        psi.Environment["CROSSPASTE_UPDATE_SRC_CLI"] = stagedCli;
        psi.Environment["CROSSPASTE_UPDATE_RELAUNCH_PATH"] = effectiveRelaunch;

        if (!string.IsNullOrWhiteSpace(zipPathToClean))
        {
            psi.Environment["CROSSPASTE_UPDATE_ZIP"] = Path.GetFullPath(zipPathToClean);
        }
        if (!string.IsNullOrWhiteSpace(logPath))
        {
            psi.Environment["CROSSPASTE_UPDATE_LOG"] = Path.GetFullPath(logPath);
        }
        if (!string.IsNullOrWhiteSpace(failureMarkerPath))
        {
            psi.Environment["CROSSPASTE_UPDATE_MARKER"] = Path.GetFullPath(failureMarkerPath);
        }

        return psi;
    }

    /// <summary>
    /// Reads and deletes the previous portable apply failure marker if present so a rolled-back update
    /// is surfaced to the user on the next startup.
    /// </summary>
    public static string? ConsumePreviousApplyFailure(string? downloadDirectory)
    {
        if (string.IsNullOrWhiteSpace(downloadDirectory))
        {
            return null;
        }

        try
        {
            var markerPath = Path.Combine(downloadDirectory, ApplyFailureMarkerFileName);
            if (!File.Exists(markerPath))
            {
                return null;
            }

            var text = File.ReadAllText(markerPath).Trim();
            File.Delete(markerPath);
            return string.IsNullOrEmpty(text) ? "apply-update failed" : text;
        }
        catch
        {
            return null;
        }
    }

    internal static bool IsFilesystemRoot(string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return true;
        }

        var trimmed = path.Trim().TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        if (trimmed.Length == 0)
        {
            return true;
        }

        if (trimmed.Length == 2 && char.IsLetter(trimmed[0]) && trimmed[1] == ':')
        {
            return true;
        }

        try
        {
            var full = Path.GetFullPath(path);
            var root = Path.GetPathRoot(full);
            if (string.IsNullOrEmpty(root))
            {
                return true;
            }

            var comparison = OperatingSystem.IsWindows()
                ? StringComparison.OrdinalIgnoreCase
                : StringComparison.Ordinal;
            return string.Equals(
                full.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                root.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                comparison);
        }
        catch
        {
            return true;
        }
    }

    internal static void TryDeleteDirectory(string path)
    {
        try
        {
            if (Directory.Exists(path))
            {
                Directory.Delete(path, recursive: true);
            }
        }
        catch
        {
            // Best-effort cleanup.
        }
    }
}
