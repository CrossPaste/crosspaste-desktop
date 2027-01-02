[CmdletBinding()]
param(
    [ValidateSet("Debug", "Release")]
    [string]$Configuration = "Release",

    [ValidateSet("x64", "ARM64")]
    [string]$Platform = "x64",

    [ValidateSet("None", "SelfContained", "NativeAot")]
    [string]$PublishMode = "NativeAot",

    [ValidateSet("PublishOnly", "PortableZip", "Installer", "Msix", "All")]
    [string[]]$Formats = @("PublishOnly"),

    [string]$AppVersion = $env:CROSSPASTE_APP_VERSION,

    [string]$Revision = $env:CROSSPASTE_APP_REVISION,

    [string]$SparklePublicEdKey = $env:CROSSPASTE_SPARKLE_PUBLIC_ED_KEY,

    [string]$MsixSignCertPath = $env:CROSSPASTE_MSIX_SIGN_CERT_PATH,

    [string]$MsixSignCertPassword = $env:CROSSPASTE_MSIX_SIGN_CERT_PASSWORD,

    [string]$MsixSignCertSha1 = $env:CROSSPASTE_MSIX_SIGN_CERT_SHA1,

    [string]$BundledCrossMouseDir = $env:CROSSPASTE_BUNDLED_CROSSMOUSE_DIR,

    [string]$BundledCrossMouseTag = $env:CROSSPASTE_BUNDLED_CROSSMOUSE_TAG,

    [string]$BundledCrossMouseManifestUrl = $env:CROSSPASTE_BUNDLED_CROSSMOUSE_MANIFEST_URL,

    [string]$BundledCrossMouseRepo = $(if ([string]::IsNullOrWhiteSpace($env:CROSSPASTE_BUNDLED_CROSSMOUSE_REPO)) { "CrossPaste/crossmouse" } else { $env:CROSSPASTE_BUNDLED_CROSSMOUSE_REPO }),

    [string]$BundledCrossMouseMetadataOut = "",

    [switch]$AllowUnsignedCrossMouse,
    [switch]$Sign,
    [switch]$InstallBindgen,
    [switch]$SkipTests,
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$WindowsDir = Split-Path -Parent $ScriptDir
$RepoRoot = Split-Path -Parent (Split-Path -Parent $WindowsDir)

function Resolve-WorkspaceVersion {
    param([string]$CargoTomlPath)
    $content = Get-Content -LiteralPath $CargoTomlPath -Encoding UTF8
    foreach ($line in $content) {
        if ($line -match '^\s*version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Failed to determine workspace version from $CargoTomlPath"
}

function Test-ValidEd25519PublicKey {
    param([string]$Base64Key)
    if ([string]::IsNullOrWhiteSpace($Base64Key)) {
        return $false
    }
    try {
        $bytes = [Convert]::FromBase64String($Base64Key.Trim())
        return $bytes.Length -eq 32
    } catch {
        return $false
    }
}

function Resolve-PythonExe {
    foreach ($candidate in @("python3", "python")) {
        $cmd = Get-Command $candidate -ErrorAction SilentlyContinue
        if ($cmd) {
            return $cmd.Source
        }
    }
    throw "Python 3 (python3 or python) was not found on PATH; it is required for bundled CrossMouse verification."
}

function Test-ValidTimestampedAuthenticode {
    param([string]$FilePath)
    $sig = Get-AuthenticodeSignature -LiteralPath $FilePath
    return ($sig.Status -eq [System.Management.Automation.SignatureStatus]::Valid) -and ($null -ne $sig.TimeStamperCertificate)
}

function Resolve-InnoSetupCompiler {
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    foreach ($candidate in @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe"
    )) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }
    return $null
}

function Resolve-CsWinRTWindowsMetadata {
    param([string]$CsprojPath)
    if (-not [string]::IsNullOrWhiteSpace($env:WindowsSDKVersion) -or -not [string]::IsNullOrWhiteSpace($env:CsWinRTWindowsMetadata)) {
        return ""
    }

    $csprojText = [System.IO.File]::ReadAllText($CsprojPath, [System.Text.UTF8Encoding]::new($false))
    $desiredVersion = ""
    if ($csprojText -match '<TargetFramework>[^<]*windows(\d+\.\d+\.\d+\.\d+)[^<]*</TargetFramework>') {
        $desiredVersion = $Matches[1]
    }

    $kitRoots = @()
    foreach ($baseDir in @(${env:ProgramFiles(x86)}, $env:ProgramFiles)) {
        if (-not [string]::IsNullOrWhiteSpace($baseDir)) {
            $uapRoot = Join-Path $baseDir "Windows Kits\10\Platforms\UAP"
            if (Test-Path -LiteralPath $uapRoot -PathType Container) {
                $kitRoots += $uapRoot
            }
        }
    }

    if (-not [string]::IsNullOrEmpty($desiredVersion)) {
        foreach ($root in $kitRoots) {
            $desiredPlatformXml = Join-Path (Join-Path $root $desiredVersion) "Platform.xml"
            if (Test-Path -LiteralPath $desiredPlatformXml -PathType Leaf) {
                return ""
            }
        }
    }

    $candidates = @()
    foreach ($root in $kitRoots) {
        foreach ($verDir in @(Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue)) {
            $parsedVer = $null
            if (-not [System.Version]::TryParse($verDir.Name, [ref]$parsedVer)) {
                continue
            }
            $platformXml = Join-Path $verDir.FullName "Platform.xml"
            if (Test-Path -LiteralPath $platformXml -PathType Leaf) {
                $candidates += [PSCustomObject]@{
                    Version = $parsedVer
                    Name    = $verDir.Name
                }
            }
        }
    }

    if ($candidates.Count -gt 0) {
        return ($candidates | Sort-Object -Property Version -Descending | Select-Object -First 1).Name
    }
    return ""
}

$WorkspaceVersion = Resolve-WorkspaceVersion -CargoTomlPath (Join-Path $RepoRoot "Cargo.toml")
if ($WorkspaceVersion -notmatch '^\d+\.\d+\.\d+$') {
    throw "Workspace version in Cargo.toml must be three-part SemVer (x.y.z), got '$WorkspaceVersion'."
}
if ([string]::IsNullOrWhiteSpace($AppVersion)) {
    $AppVersion = $WorkspaceVersion
} else {
    $AppVersion = $AppVersion.Trim()
    if ($AppVersion -notmatch '^\d+\.\d+\.\d+$') {
        throw "AppVersion must be three-part SemVer (x.y.z), got '$AppVersion'."
    }
    if ($AppVersion -ne $WorkspaceVersion) {
        throw "AppVersion '$AppVersion' does not match Cargo.toml workspace version '$WorkspaceVersion'. Update the workspace version in Cargo.toml first so the Rust in-app updater (CARGO_PKG_VERSION) and Windows packages stay aligned."
    }
}

$RevisionInt = 0
if (-not [string]::IsNullOrWhiteSpace($Revision)) {
    $trimmedRevision = $Revision.Trim()
    if ($trimmedRevision -notmatch '^(0|[1-9][0-9]*)$' -or -not [int]::TryParse($trimmedRevision, [ref]$RevisionInt) -or $RevisionInt -lt 0 -or $RevisionInt -gt 65535) {
        throw "Revision must be a canonical decimal integer between 0 and 65535 (no leading zeros), got '$Revision'."
    }
}
$QuadVersion = "$AppVersion.$RevisionInt"

$NormalizedSparkleKey = $null
if (-not [string]::IsNullOrWhiteSpace($SparklePublicEdKey)) {
    $trimmedKey = $SparklePublicEdKey.Trim()
    if (Test-Path -LiteralPath $trimmedKey -PathType Leaf) {
        $trimmedKey = (Get-Content -LiteralPath $trimmedKey -Raw -Encoding UTF8).Trim()
    }
    if (-not (Test-ValidEd25519PublicKey -Base64Key $trimmedKey)) {
        throw "SparklePublicEdKey must be a valid Base64-encoded 32-byte Ed25519 public key (or path to one)."
    }
    $NormalizedSparkleKey = $trimmedKey
}

$RustProfile = if ($Configuration -eq "Release") { "release" } else { "debug" }
$Rid = if ($Platform -eq "ARM64") { "win-arm64" } else { "win-x64" }
$ArchTag = if ($Platform -eq "ARM64") { "arm64" } else { "x64" }
# Match legacy Kotlin WindowsZipUpdater.kt naming (`crosspaste-<ver>-<rev>-windows-amd64.zip`)
# so existing Kotlin 2.x portable ZIP installs upgrade directly onto native 3.0.0.
$ZipArchTag = if ($Platform -eq "ARM64") { "arm64" } else { "amd64" }

$WantZip = ($Formats -contains "All") -or ($Formats -contains "PortableZip")
$WantInstaller = ($Formats -contains "All") -or ($Formats -contains "Installer")
$WantMsix = ($Formats -contains "All") -or ($Formats -contains "Msix")

if ($PublishMode -eq "None" -and ($WantZip -or $WantInstaller -or $WantMsix)) {
    throw "Cannot package formats ($($Formats -join ', ')) when -PublishMode is None."
}

$WinProj = Join-Path $WindowsDir "src\CrossPaste.Windows\CrossPaste.Windows.csproj"
$DistDir = Join-Path $WindowsDir "dist"
$OutDir = Join-Path $DistDir "$($PublishMode.ToLowerInvariant())-$Rid"

$CrossMouseSourceCount = 0
if (-not [string]::IsNullOrWhiteSpace($BundledCrossMouseDir)) { $CrossMouseSourceCount++ }
if (-not [string]::IsNullOrWhiteSpace($BundledCrossMouseTag)) { $CrossMouseSourceCount++ }
if (-not [string]::IsNullOrWhiteSpace($BundledCrossMouseManifestUrl)) { $CrossMouseSourceCount++ }
if ($CrossMouseSourceCount -gt 1) {
    throw "Specify at most one of -BundledCrossMouseDir, -BundledCrossMouseTag, or -BundledCrossMouseManifestUrl."
}
$HasBundledCrossMouse = ($CrossMouseSourceCount -eq 1)
$CrossMouseStageDir = $null

# Fail-closed before running Cargo/dotnet if optional CrossMouse bundling is configured and invalid.
if ($HasBundledCrossMouse) {
    $PythonExe = Resolve-PythonExe
    $BundlerScript = Join-Path $RepoRoot "tools\release\bundle_crossmouse.py"
    if (-not (Test-Path -LiteralPath $BundlerScript -PathType Leaf)) {
        throw "CrossMouse bundler script not found: $BundlerScript"
    }
    $CrossMouseStageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-crossmouse-stage-" + [Guid]::NewGuid().ToString("N"))
    $CmArgs = @(
        $BundlerScript,
        "prepare",
        "--platform", "windows",
        "--arch", $ArchTag,
        "--app-version", $AppVersion,
        "--output-dir", $CrossMouseStageDir
    )
    if (-not [string]::IsNullOrWhiteSpace($BundledCrossMouseDir)) {
        $CmArgs += @("--source-dir", $BundledCrossMouseDir.Trim())
    } elseif (-not [string]::IsNullOrWhiteSpace($BundledCrossMouseTag)) {
        $CmArgs += @("--release-tag", $BundledCrossMouseTag.Trim(), "--repo", $BundledCrossMouseRepo.Trim())
    } else {
        $CmArgs += @("--manifest-url", $BundledCrossMouseManifestUrl.Trim())
    }
    if (-not $AllowUnsignedCrossMouse) {
        $CmArgs += "--require-signed"
    }
    if (-not [string]::IsNullOrWhiteSpace($BundledCrossMouseMetadataOut)) {
        $CmArgs += @("--metadata-out", $BundledCrossMouseMetadataOut.Trim())
    }
    Write-Host "==> Preparing verified bundled CrossMouse plugin ($ArchTag)..."
    & $PythonExe @CmArgs
    if ($LASTEXITCODE -ne 0) {
        if (Test-Path -LiteralPath $CrossMouseStageDir) {
            Remove-Item -LiteralPath $CrossMouseStageDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        throw "bundle_crossmouse.py failed with exit code $LASTEXITCODE."
    }
}

try {

if (-not $SkipBuild) {
    $GenScript = Join-Path $ScriptDir "gen-bindings.ps1"
    $GenParams = @{
        Profile = $RustProfile
        Platform = $Platform
    }
    if ($InstallBindgen) {
        $GenParams.InstallBindgen = $true
    }
    & $GenScript @GenParams

    $TestProj = Join-Path $WindowsDir "tests\CrossPaste.Core.Tests\CrossPaste.Core.Tests.csproj"
    if (-not $SkipTests) {
        $HostArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        $TargetTestArch = if ($Platform -eq "ARM64") { "arm64" } else { "x64" }
        $HostMatchesTarget = ($Platform -eq "ARM64" -and $HostArch -eq "Arm64") -or ($Platform -eq "x64" -and $HostArch -eq "X64")

        if ($HostMatchesTarget) {
            Write-Host "==> Running CrossPaste.Core.Tests ($Configuration | $TargetTestArch, including live FFI smoke test)..."
            & dotnet test $TestProj -c $Configuration -a $TargetTestArch
            if ($LASTEXITCODE -ne 0) {
                throw "dotnet test failed."
            }
        } else {
            Write-Host "==> Cross-building $Platform on $HostArch host; compiling CrossPaste.Core.Tests without execution (target native crosspaste_ffi.dll cannot run on $HostArch)..."
            & dotnet build $TestProj -c $Configuration
            if ($LASTEXITCODE -ne 0) {
                throw "dotnet build failed for CrossPaste.Core.Tests."
            }
        }
    }

    $CsWinRTMetadataOverride = Resolve-CsWinRTWindowsMetadata -CsprojPath $WinProj
    if (-not [string]::IsNullOrWhiteSpace($CsWinRTMetadataOverride)) {
        Write-Host "==> Using installed Windows SDK metadata $CsWinRTMetadataOverride for CsWinRT..."
    }

    if ($PublishMode -eq "None") {
        Write-Host "==> Building CrossPaste ($Configuration | $Platform | v$QuadVersion)..."
        $BuildArgs = @(
            "build", $WinProj,
            "-c", $Configuration,
            "-p:Platform=$Platform",
            "-p:RuntimeIdentifier=$Rid",
            "-p:Version=$AppVersion",
            "-p:AssemblyVersion=$QuadVersion",
            "-p:FileVersion=$QuadVersion"
        )
        if (-not [string]::IsNullOrWhiteSpace($CsWinRTMetadataOverride)) {
            $BuildArgs += "-p:CsWinRTWindowsMetadata=$CsWinRTMetadataOverride"
        }
        & dotnet @BuildArgs
        if ($LASTEXITCODE -ne 0) {
            throw "dotnet build failed."
        }
        exit 0
    }

    if (Test-Path -LiteralPath $OutDir) {
        Remove-Item -Recurse -Force -LiteralPath $OutDir
    }

    $PublishArgs = @(
        "publish", $WinProj,
        "-c", $Configuration,
        "-r", $Rid,
        "-p:Platform=$Platform",
        "-p:SelfContained=true",
        "-p:WindowsAppSDKSelfContained=true",
        "-p:Version=$AppVersion",
        "-p:AssemblyVersion=$QuadVersion",
        "-p:FileVersion=$QuadVersion",
        "-o", $OutDir
    )

    if ($PublishMode -eq "NativeAot") {
        $PublishArgs += "-p:PublishAot=true"
        $PublishArgs += "-p:PublishTrimmed=true"
        $PublishArgs += "-p:OptimizationPreference=Size"
    } else {
        $PublishArgs += "-p:PublishAot=false"
    }
    if (-not [string]::IsNullOrWhiteSpace($CsWinRTMetadataOverride)) {
        $PublishArgs += "-p:CsWinRTWindowsMetadata=$CsWinRTMetadataOverride"
    }

    Write-Host "==> Publishing CrossPaste ($PublishMode | $Configuration | $Rid | v$QuadVersion) -> $OutDir"
    & dotnet @PublishArgs
    if ($LASTEXITCODE -ne 0) {
        throw "dotnet publish ($PublishMode) failed."
    }
} else {
    if (-not (Test-Path -LiteralPath $OutDir -PathType Container)) {
        throw "-SkipBuild was specified, but published output directory does not exist: $OutDir"
    }
    Write-Host "==> Reusing published output directory: $OutDir"
}

$ExePath = Join-Path $OutDir "CrossPaste.exe"
$DllPath = Join-Path $OutDir "crosspaste_ffi.dll"
$CliPath = Join-Path $OutDir "bin\crosspaste-cli.exe"

foreach ($required in @($ExePath, $DllPath, $CliPath)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "Expected published binary missing: $required"
    }
}

# Inject NetSparkle_Ed25519.pub into the unpackaged output directory when configured.
# Note: package-msix.ps1 explicitly strips this file when building Microsoft Store MSIX packages.
$SparklePubPath = Join-Path $OutDir "NetSparkle_Ed25519.pub"
if ($null -ne $NormalizedSparkleKey) {
    [System.IO.File]::WriteAllText($SparklePubPath, $NormalizedSparkleKey + "`n", (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "==> Embedded NetSparkle Ed25519 public key -> $SparklePubPath"
} elseif (Test-Path -LiteralPath $SparklePubPath -PathType Leaf) {
    Remove-Item -LiteralPath $SparklePubPath -Force
}

# Remove any stale bundled CrossMouse artifacts (important when -SkipBuild reuses $OutDir)
# before optionally injecting the freshly verified CrossMouse payload.
$BundledPluginDest = Join-Path $OutDir "plugins\com.crosspaste.mouse"
$BundledLicenseDest = Join-Path $OutDir "LICENSE-CrossMouse.txt"
if (Test-Path -LiteralPath $BundledPluginDest) {
    Remove-Item -LiteralPath $BundledPluginDest -Recurse -Force
}
if (Test-Path -LiteralPath $BundledLicenseDest -PathType Leaf) {
    Remove-Item -LiteralPath $BundledLicenseDest -Force
}
$PluginsRootDir = Join-Path $OutDir "plugins"
if ((Test-Path -LiteralPath $PluginsRootDir -PathType Container) -and ((Get-ChildItem -LiteralPath $PluginsRootDir -Force | Measure-Object).Count -eq 0)) {
    Remove-Item -LiteralPath $PluginsRootDir -Force
}

$HasCertumEnv = (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_CERTUM_EMAIL)) -or (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_CERTUM_TOTP_SECRET)) -or (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_CERTUM_CARD)) -or (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_CERTUM_ALIAS))
$ShouldSign = $Sign.IsPresent -or (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_SIGN_CERT_PATH)) -or (-not [string]::IsNullOrWhiteSpace($env:CROSSPASTE_SIGN_CERT_SHA1)) -or $HasCertumEnv
$SignScript = Join-Path $ScriptDir "sign-binaries.ps1"

$CrossMouseFilesToSign = @()
if ($HasBundledCrossMouse) {
    Write-Host "==> Injecting bundled CrossMouse plugin ($ArchTag) -> $BundledPluginDest"
    New-Item -ItemType Directory -Force -Path $BundledPluginDest | Out-Null
    Copy-Item -Path (Join-Path $CrossMouseStageDir "plugins\com.crosspaste.mouse\*") -Destination $BundledPluginDest -Recurse -Force
    Copy-Item -LiteralPath (Join-Path $CrossMouseStageDir "LICENSE-CrossMouse.txt") -Destination $BundledLicenseDest -Force

    foreach ($cmRel in @("crossmouse.exe", "crossmouse_ffi.dll")) {
        $cmBin = Join-Path $BundledPluginDest $cmRel
        if (-not (Test-Path -LiteralPath $cmBin -PathType Leaf)) {
            throw "Bundled CrossMouse binary missing after staging: $cmBin"
        }
        $cmSig = Get-AuthenticodeSignature -LiteralPath $cmBin
        if (Test-ValidTimestampedAuthenticode -FilePath $cmBin) {
            Write-Host "    Verified Authenticode + RFC3161 timestamp on $cmRel (Signer: $($cmSig.SignerCertificate.Subject))"
        } elseif ($ShouldSign) {
            Write-Host "    $cmRel lacks a valid timestamped Authenticode signature (status=$($cmSig.Status)); queuing for RFC3161 re-signing..."
            $CrossMouseFilesToSign += $cmBin
        } elseif (-not $AllowUnsignedCrossMouse) {
            throw "Bundled CrossMouse binary '$cmRel' does not have a valid timestamped Authenticode signature (status=$($cmSig.Status)) and no Windows signing credentials are configured (pass -AllowUnsignedCrossMouse only for unsigned local dev builds)."
        } else {
            Write-Warning "Bundled CrossMouse binary '$cmRel' is unsigned (status=$($cmSig.Status)); continuing because -AllowUnsignedCrossMouse was specified."
        }
    }
}

if ($ShouldSign) {
    $FilesToSign = @($ExePath, $DllPath, $CliPath) + $CrossMouseFilesToSign
    & $SignScript -Files $FilesToSign
}

$TotalBytes = (Get-ChildItem -LiteralPath $OutDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
$TotalMb = [math]::Round($TotalBytes / 1MB, 2)
$ExeMb = [math]::Round((Get-Item -LiteralPath $ExePath).Length / 1MB, 2)
$DllMb = [math]::Round((Get-Item -LiteralPath $DllPath).Length / 1MB, 2)
$CliMb = [math]::Round((Get-Item -LiteralPath $CliPath).Length / 1MB, 2)

Write-Host "==> Published to: $OutDir"
Write-Host "    Version:             $QuadVersion"
Write-Host "    Total size:          $TotalMb MB"
Write-Host "    CrossPaste.exe:      $ExeMb MB"
Write-Host "    crosspaste_ffi.dll:  $DllMb MB"
Write-Host "    bin\crosspaste-cli:  $CliMb MB"
Write-Host "    NetSparkle key:      $(if ($null -ne $NormalizedSparkleKey) { 'embedded' } else { 'not set (ManualFallback)' })"

if ($WantZip) {
    $ZipPath = Join-Path $DistDir "crosspaste-$AppVersion-$RevisionInt-windows-$ZipArchTag.zip"
    if (Test-Path -LiteralPath $ZipPath -PathType Leaf) {
        Remove-Item -LiteralPath $ZipPath -Force
    }
    $ZipStage = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-zip-stage-" + [Guid]::NewGuid().ToString("N"))
    # Stage the WinUI 3 runtime under `bin/` (`bin\CrossPaste.exe`) and move the standalone CLI
    # binary to `app\bin\crosspaste-cli.exe` so Kotlin 2.x WindowsZipUpdater's `robocopy /MIR`
    # apply script finds `bin\CrossPaste.exe`, preserves existing shortcuts/autostart, AND keeps
    # existing Kotlin `<install_dir>\app\bin` user PATH entries working without duplication.
    $ZipBinStage = Join-Path $ZipStage "bin"
    $ZipAppBinStage = Join-Path $ZipStage "app\bin"
    New-Item -ItemType Directory -Force -Path $ZipBinStage, $ZipAppBinStage | Out-Null
    try {
        Copy-Item -Path (Join-Path $OutDir "*") -Destination $ZipBinStage -Recurse -Force
        $NestedCliPath = Join-Path $ZipBinStage "bin\crosspaste-cli.exe"
        if (-not (Test-Path -LiteralPath $NestedCliPath -PathType Leaf)) {
            throw "Expected staged CLI binary missing: $NestedCliPath"
        }
        Move-Item -LiteralPath $NestedCliPath -Destination (Join-Path $ZipAppBinStage "crosspaste-cli.exe") -Force
        $NestedBinDir = Join-Path $ZipBinStage "bin"
        if ((Test-Path -LiteralPath $NestedBinDir -PathType Container) -and ((Get-ChildItem -LiteralPath $NestedBinDir -Force | Measure-Object).Count -eq 0)) {
            Remove-Item -LiteralPath $NestedBinDir -Force
        }
        $RootLicense = Join-Path $OutDir "LICENSE"
        if (-not (Test-Path -LiteralPath $RootLicense -PathType Leaf)) {
            throw "Expected LICENSE file missing from publish directory: $RootLicense"
        }
        Copy-Item -LiteralPath $RootLicense -Destination (Join-Path $ZipStage "LICENSE") -Force
        Get-ChildItem -LiteralPath $ZipStage -Recurse -Filter "*.pdb" -File -ErrorAction SilentlyContinue | Remove-Item -Force
        # Keep bin\NetSparkle_Ed25519.pub (when configured) so portable ZIP installs activate
        # Ed25519-verified in-place ZIP self-update via appcast-windows-portable.xml, while ensuring
        # no duplicate key exists at the archive root.
        $RootSparklePub = Join-Path $ZipStage "NetSparkle_Ed25519.pub"
        if (Test-Path -LiteralPath $RootSparklePub -PathType Leaf) {
            Remove-Item -LiteralPath $RootSparklePub -Force
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::CreateFromDirectory($ZipStage, $ZipPath, [System.IO.Compression.CompressionLevel]::Optimal, $false)
    } finally {
        Remove-Item -LiteralPath $ZipStage -Recurse -Force -ErrorAction SilentlyContinue
    }
    $ZipMb = [math]::Round((Get-Item -LiteralPath $ZipPath).Length / 1MB, 2)
    Write-Host "==> Packaged Portable ZIP: $ZipPath ($ZipMb MB)"
}

if ($WantInstaller) {
    $IsccExe = Resolve-InnoSetupCompiler
    if ([string]::IsNullOrWhiteSpace($IsccExe)) {
        throw "Installer format requested, but Inno Setup 6 (ISCC.exe) was not found. Install Inno Setup 6 or add ISCC.exe to PATH."
    }
    $IssPath = Join-Path $WindowsDir "packaging\CrossPaste.iss"
    $BaseName = "CrossPaste-$AppVersion-windows-$ArchTag-setup"
    $InstallerPath = Join-Path $DistDir "$BaseName.exe"
    if (Test-Path -LiteralPath $InstallerPath -PathType Leaf) {
        Remove-Item -LiteralPath $InstallerPath -Force
    }
    Write-Host "==> Building Inno Setup installer ($ArchTag | v$QuadVersion)..."
    $IsccArgs = @(
        "/DMyAppVersion=$AppVersion",
        "/DMyAppFullVersion=$QuadVersion",
        "/DMyArch=$ArchTag",
        "/DMySourceDir=$OutDir",
        "/DMyOutputDir=$DistDir",
        "/DMyOutputBaseFilename=$BaseName",
        "/DMyRepoRoot=$RepoRoot"
    )
    if ($HasBundledCrossMouse) {
        $IsccArgs += "/DMyBundledCrossMouse=1"
    }
    if ($ShouldSign) {
        $PowerShellExe = (Get-Process -Id $PID).Path
        $EscapedPwsh = $PowerShellExe.Replace('$', '$$')
        $EscapedSignScript = $SignScript.Replace('$', '$$')
        $SignToolCmd = "`$q$EscapedPwsh`$q -NoProfile -NonInteractive -ExecutionPolicy Bypass -File `$q$EscapedSignScript`$q -Files `$f"
        $IsccArgs += "/DMySignTool=1"
        $IsccArgs += "/Scrosspaste=$SignToolCmd"
    }
    $IsccArgs += $IssPath
    & $IsccExe @IsccArgs
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE."
    }
    if (-not (Test-Path -LiteralPath $InstallerPath -PathType Leaf)) {
        throw "Expected installer executable missing: $InstallerPath"
    }
    if ($ShouldSign) {
        $instSig = Get-AuthenticodeSignature -LiteralPath $InstallerPath
        if ($instSig.Status -ne [System.Management.Automation.SignatureStatus]::Valid) {
            throw "Signed installer verification failed for $InstallerPath (Authenticode status: $($instSig.Status))."
        }
        Write-Host "==> Verified Inno Setup installer Authenticode signature (with SignedUninstaller)."
    }
    $InstMb = [math]::Round((Get-Item -LiteralPath $InstallerPath).Length / 1MB, 2)
    Write-Host "==> Packaged Desktop Installer: $InstallerPath ($InstMb MB)"
}

if ($WantMsix) {
    $MsixScript = Join-Path $ScriptDir "package-msix.ps1"
    $MsixPath = Join-Path $DistDir "crosspaste-$AppVersion-store.$ArchTag.msix"
    $MsixParams = @{
        PublishDir    = $OutDir
        Version       = $AppVersion
        Platform      = $Platform
        OutputPath    = $MsixPath
        StoreRevision = 0
    }
    if ($HasBundledCrossMouse) {
        $MsixParams.ExpectBundledCrossMouse = $true
    } else {
        $MsixParams.ExpectPureAgpl = $true
    }
    & $MsixScript @MsixParams
    # Store MSIX packages are signed by Microsoft Store; never reuse the desktop Authenticode cert
    # because MSIX requires the certificate Subject to match AppxManifest Publisher exactly.
    # Only sign when a dedicated sideload/MSIX certificate is explicitly provided.
    $HasMsixCertPath = -not [string]::IsNullOrWhiteSpace($MsixSignCertPath)
    $HasMsixCertSha1 = -not [string]::IsNullOrWhiteSpace($MsixSignCertSha1)
    if ($HasMsixCertPath -or $HasMsixCertSha1) {
        # Explicitly clear all desktop Authenticode defaults so sign-binaries.ps1 never
        # inherits CROSSPASTE_SIGN_* or CROSSPASTE_CERTUM_* from the environment.
        $msixSignArgs = @{
            Files            = @($MsixPath)
            CertPath         = ""
            CertPassword     = ""
            CertSha1         = ""
            CertumEmail      = ""
            CertumTotpSecret = ""
            CertumCard       = ""
            CertumAlias      = ""
            JsignJarPath     = ""
            JsignCacheDir    = ""
        }
        if ($HasMsixCertPath) {
            $msixSignArgs.CertPath = $MsixSignCertPath
            if (-not [string]::IsNullOrWhiteSpace($MsixSignCertPassword)) {
                $msixSignArgs.CertPassword = $MsixSignCertPassword
            }
        } else {
            $msixSignArgs.CertSha1 = $MsixSignCertSha1
        }
        & $SignScript @msixSignArgs
    } else {
        Write-Host "==> Leaving Store MSIX unsigned for Microsoft Store signing (set CROSSPASTE_MSIX_SIGN_CERT_PATH or -MsixSignCertPath only for sideload testing)."
    }
}
} finally {
    if (-not [string]::IsNullOrWhiteSpace($CrossMouseStageDir) -and (Test-Path -LiteralPath $CrossMouseStageDir)) {
        Remove-Item -LiteralPath $CrossMouseStageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
