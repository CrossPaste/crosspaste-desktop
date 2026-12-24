[CmdletBinding()]
param(
    [string]$PublishDir = "",

    [ValidateSet("x64", "ARM64")]
    [string]$Platform = "x64",

    [string]$Version = "",

    [string]$Revision = "",

    [string]$PortableZipPath = "",

    [string]$InstallerPath = "",

    [string]$MsixPath = "",

    [string]$MsixBundlePath = "",

    [string[]]$ExpectedBundleArchitectures = @("x64", "arm64"),

    [string]$AppcastPath = "",

    [string]$PortableAppcastPath = "",

    [string]$SparklePublicKey = $env:CROSSPASTE_SPARKLE_PUBLIC_ED_KEY,

    [switch]$ExpectSparklePublicKey,

    [switch]$RunSmoke,

    [switch]$TestInstallerLifecycle,

    [switch]$TestMsixSideload,

    [int]$SmokeTimeoutSeconds = 30
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ArchTag = if ($Platform -eq "ARM64") { "arm64" } else { "x64" }
$ZipArchTag = if ($Platform -eq "ARM64") { "arm64" } else { "amd64" }

function Assert-Condition {
    param(
        [bool]$Condition,
        [string]$Message
    )
    if (-not $Condition) {
        throw "Verification failed: $Message"
    }
}

function Resolve-WindowsSdkTool {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ToolName,

        [switch]$Optional
    )

    $cmd = Get-Command $ToolName -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path -LiteralPath $kitsRoot -PathType Container) {
        $hostArch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq [System.Runtime.InteropServices.Architecture]::Arm64) { "arm64" } else { "x64" }
        $candidates = Get-ChildItem -LiteralPath $kitsRoot -Directory |
            Sort-Object Name -Descending |
            ForEach-Object {
                Join-Path $_.FullName "$hostArch\$ToolName"
                Join-Path $_.FullName "x64\$ToolName"
                Join-Path $_.FullName "x86\$ToolName"
            } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf }
        if ($candidates) {
            return $candidates[0]
        }
    }

    if ($Optional) {
        return $null
    }
    throw "$ToolName was not found on PATH or under Windows Kits 10. Install the Windows 10/11 SDK."
}

function Invoke-RuntimeSmoke {
    param(
        [string]$InstallRoot,
        [string]$Label,
        [int]$TimeoutSeconds,
        [string]$ExeRelativePath = "CrossPaste.exe",
        [string]$CliRelativePath = "bin\crosspaste-cli.exe"
    )

    $exePath = Join-Path $InstallRoot $ExeRelativePath
    $cliPath = Join-Path $InstallRoot $CliRelativePath
    Assert-Condition (Test-Path -LiteralPath $exePath -PathType Leaf) "[$Label] missing $ExeRelativePath"
    Assert-Condition (Test-Path -LiteralPath $cliPath -PathType Leaf) "[$Label] missing $CliRelativePath"

    $tempDataDir = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-win-e2e-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $tempDataDir | Out-Null

    # Snapshot HKCU\...\Run\CrossPaste before starting the Release GUI, which syncs launch-at-login
    # using AppConfig defaults (`enableAutoStartUp = true`). Always restore it after the process exits
    # so temporary smoke directories never leave a dangling Run entry or trip -TestInstallerLifecycle.
    $runSubKeyPath = "Software\Microsoft\Windows\CurrentVersion\Run"
    $hadRunValue = $false
    $prevRunValue = $null
    $prevRunKind = $null
    $runKeyRead = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($runSubKeyPath, $false)
    if ($null -ne $runKeyRead) {
        try {
            $prevRunValue = $runKeyRead.GetValue("CrossPaste", $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if ($null -ne $prevRunValue) {
                $hadRunValue = $true
                $prevRunKind = $runKeyRead.GetValueKind("CrossPaste")
            }
        } finally {
            $runKeyRead.Dispose()
        }
    }

    $proc = $null
    $prevDataDir = $env:CROSSPASTE_USER_DATA_DIR
    try {
        $env:CROSSPASTE_USER_DATA_DIR = $tempDataDir
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $exePath
        $psi.Arguments = "--minimize"
        $psi.WorkingDirectory = $InstallRoot
        $psi.UseShellExecute = $false
        $psi.Environment["CROSSPASTE_USER_DATA_DIR"] = $tempDataDir

        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $proc = [System.Diagnostics.Process]::Start($psi)
        Assert-Condition ($null -ne $proc) "[$Label] failed to launch CrossPaste.exe"

        $statusJson = $null
        $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
        while ([DateTime]::UtcNow -lt $deadline) {
            if ($proc.HasExited) {
                throw "[$Label] CrossPaste.exe exited prematurely with exit code $($proc.ExitCode)."
            }
            $cliOut = & $cliPath --json status 2>$null
            if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace(($cliOut -join ""))) {
                $statusJson = ($cliOut -join "`n") | ConvertFrom-Json
                break
            }
            Start-Sleep -Milliseconds 150
        }
        $sw.Stop()

        Assert-Condition ($null -ne $statusJson) "[$Label] timed out waiting for crosspaste-cli status after ${TimeoutSeconds}s"

        $proc.Refresh()
        $workingSetMb = [math]::Round($proc.WorkingSet64 / 1MB, 1)
        $privateMemMb = [math]::Round($proc.PrivateMemorySize64 / 1MB, 1)

        $pidFile = Join-Path $tempDataDir "crosspaste.pid"
        Assert-Condition (Test-Path -LiteralPath $pidFile -PathType Leaf) "[$Label] crosspaste.pid was not created"

        $historyOut = & $cliPath --json history --limit 10 2>$null
        Assert-Condition ($LASTEXITCODE -eq 0) "[$Label] crosspaste-cli history failed with exit code $LASTEXITCODE"

        Write-Host "==> [$Label] Runtime smoke PASSED"
        Write-Host "    Cold startup to CLI IPC: $($sw.ElapsedMilliseconds) ms"
        Write-Host "    Idle memory (WorkingSet): $workingSetMb MiB (Private: $privateMemMb MiB)"
    } finally {
        if ($null -ne $proc -and -not $proc.HasExited) {
            try {
                $null = $proc.CloseMainWindow()
                if (-not $proc.WaitForExit(5000)) {
                    $proc.Kill()
                    $null = $proc.WaitForExit(5000)
                }
            } catch {
                # Best effort shutdown.
            }
        }
        if ($null -ne $proc) {
            $proc.Dispose()
        }
        $runKeyWrite = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($runSubKeyPath, $true)
        if ($null -ne $runKeyWrite) {
            try {
                if ($hadRunValue) {
                    $runKeyWrite.SetValue("CrossPaste", $prevRunValue, $prevRunKind)
                } else {
                    $runKeyWrite.DeleteValue("CrossPaste", $false)
                }
            } finally {
                $runKeyWrite.Dispose()
            }
        }
        if ($null -eq $prevDataDir) {
            Remove-Item Env:\CROSSPASTE_USER_DATA_DIR -ErrorAction SilentlyContinue
        } else {
            $env:CROSSPASTE_USER_DATA_DIR = $prevDataDir
        }
        if (Test-Path -LiteralPath $tempDataDir) {
            Remove-Item -LiteralPath $tempDataDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

function Assert-MsixArchive {
    param(
        [Parameter(Mandatory = $true)]
        [string]$ArchivePath,

        [Parameter(Mandatory = $true)]
        [string]$ExpectedArch,

        [string]$ExpectedVersion = "",

        [string]$ExpectedIdentityName = "ShenzhenCompileFutureTech.CrossPaste",

        [string]$ExpectedPublisher = "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED",

        [string]$Label = "MSIX"
    )

    $msix = [System.IO.Compression.ZipFile]::OpenRead($ArchivePath)
    try {
        $entries = @($msix.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
        foreach ($req in @("AppxManifest.xml", "resources.pri", "CrossPaste.exe", "crosspaste_ffi.dll", "bin/crosspaste-cli.exe", "Assets/Msix/StoreLogo.png", "Assets/Msix/Square44x44Logo.png", "Assets/Msix/Square150x150Logo.png")) {
            Assert-Condition ($entries -contains $req) "$Label missing '$req'"
        }
        Assert-Condition (-not ($entries -contains "NetSparkle_Ed25519.pub")) "Store $Label must not contain NetSparkle_Ed25519.pub"

        $manifestEntry = $msix.GetEntry("AppxManifest.xml")
        $reader = New-Object System.IO.StreamReader($manifestEntry.Open(), [System.Text.Encoding]::UTF8)
        try {
            [xml]$doc = $reader.ReadToEnd()
        } finally {
            $reader.Dispose()
        }
        $ns = New-Object System.Xml.XmlNamespaceManager($doc.NameTable)
        $ns.AddNamespace("m", "http://schemas.microsoft.com/appx/manifest/foundation/windows10")
        $ns.AddNamespace("uap3", "http://schemas.microsoft.com/appx/manifest/uap/windows10/3")
        $ns.AddNamespace("uap8", "http://schemas.microsoft.com/appx/manifest/uap/windows10/8")
        $ns.AddNamespace("desktop2", "http://schemas.microsoft.com/appx/manifest/desktop/windows10/2")

        $identity = $doc.SelectSingleNode("/m:Package/m:Identity", $ns)
        Assert-Condition ($null -ne $identity) "$Label missing <Identity>"
        Assert-Condition ($identity.Attributes["Name"].Value -eq $ExpectedIdentityName) "$Label Identity Name mismatch"
        Assert-Condition ($identity.Attributes["Publisher"].Value -eq $ExpectedPublisher) "$Label Identity Publisher mismatch"
        Assert-Condition ($identity.Attributes["ProcessorArchitecture"].Value.ToLowerInvariant() -eq $ExpectedArch.ToLowerInvariant()) "$Label architecture mismatch"
        if (-not [string]::IsNullOrWhiteSpace($ExpectedVersion)) {
            Assert-Condition ($identity.Attributes["Version"].Value -eq $ExpectedVersion) "Store $Label version must be '$ExpectedVersion'"
        }
        $resourceLangs = @($doc.SelectNodes("/m:Package/m:Resources/m:Resource", $ns) | ForEach-Object { $_.Attributes["Language"].Value })
        $expectedLangs = @("en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt")
        Assert-Condition (($resourceLangs -join ",") -eq ($expectedLangs -join ",")) "$Label <Resources> languages '$($resourceLangs -join ', ')' do not match expected '$($expectedLangs -join ', ')'"
        $apps = $doc.SelectNodes("/m:Package/m:Applications/m:Application", $ns)
        Assert-Condition ($apps.Count -eq 1) "$Label must declare exactly one <Application>"
        $aliasExt = $doc.SelectSingleNode("//uap3:Extension[@Category='windows.appExecutionAlias']", $ns)
        Assert-Condition ($null -ne $aliasExt -and $aliasExt.Attributes["Executable"].Value -eq "bin\crosspaste-cli.exe") "$Label execution alias must target bin\crosspaste-cli.exe"
        $aliases = @($aliasExt.SelectNodes(".//uap8:ExecutionAlias", $ns) | ForEach-Object { $_.Attributes["Alias"].Value })
        foreach ($expectedAlias in @("crosspaste.exe", "crosspaste-cli.exe")) {
            Assert-Condition ($aliases -contains $expectedAlias) "$Label missing execution alias '$expectedAlias'"
        }
        $fw = $doc.SelectSingleNode("//desktop2:Extension[@Category='windows.firewallRules']/desktop2:FirewallRules", $ns)
        Assert-Condition ($null -ne $fw -and $fw.Attributes["Executable"].Value -eq "CrossPaste.exe") "$Label firewall rules must target CrossPaste.exe"
        $protocols = @($fw.SelectNodes("./desktop2:Rule", $ns) | ForEach-Object { $_.Attributes["IPProtocol"].Value })
        foreach ($proto in @("TCP", "UDP")) {
            Assert-Condition ($protocols -contains $proto) "$Label firewall rules missing protocol '$proto'"
        }

        $makePriExe = Resolve-WindowsSdkTool -ToolName "makepri.exe" -Optional
        if (-not [string]::IsNullOrWhiteSpace($makePriExe)) {
            $priTempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-pri-verify-" + [Guid]::NewGuid().ToString("N"))
            New-Item -ItemType Directory -Force -Path $priTempDir | Out-Null
            try {
                $priEntry = $msix.GetEntry("resources.pri")
                if ($null -eq $priEntry) {
                    $priEntry = $msix.Entries | Where-Object { ($_.FullName -replace '\\', '/').ToLowerInvariant() -eq "resources.pri" } | Select-Object -First 1
                }
                Assert-Condition ($null -ne $priEntry) "$Label failed to locate resources.pri entry"
                $tempPri = Join-Path $priTempDir "resources.pri"
                $tempPriXml = Join-Path $priTempDir "resources.pri.xml"
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($priEntry, $tempPri, $true)
                & $makePriExe dump /if $tempPri /of $tempPriXml /dt Basic /o | Out-Null
                Assert-Condition ($LASTEXITCODE -eq 0) "$Label makepri.exe dump failed with exit code $LASTEXITCODE"
                [xml]$priDoc = Get-Content -LiteralPath $tempPriXml -Raw -Encoding UTF8
                Assert-Condition ($null -ne $priDoc.PriInfo) "$Label resources.pri XML dump is missing <PriInfo>"
                $priLangs = [System.Collections.Generic.SortedSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
                foreach ($candNode in $priDoc.SelectNodes("//*[@Qualifiers]")) {
                    $qualifiers = $candNode.Attributes["Qualifiers"].Value
                    foreach ($match in [regex]::Matches($qualifiers, '(?:^|;)\s*Language=([^;,\s]+)')) {
                        $null = $priLangs.Add($match.Groups[1].Value)
                    }
                }
                $priLangSummary = if ($priLangs.Count -gt 0) { ($priLangs -join ", ") } else { "none" }
                Write-Host "    [$Label] resources.pri verified via makepri.exe dump (PRI qualifiers languages: $priLangSummary)"
            } finally {
                if (Test-Path -LiteralPath $priTempDir) {
                    Remove-Item -LiteralPath $priTempDir -Recurse -Force -ErrorAction SilentlyContinue
                }
            }
        }
    } finally {
        $msix.Dispose()
    }
}

$HasPublishDir = -not [string]::IsNullOrWhiteSpace($PublishDir)
$HasAnyTarget = $HasPublishDir -or
    (-not [string]::IsNullOrWhiteSpace($PortableZipPath)) -or
    (-not [string]::IsNullOrWhiteSpace($InstallerPath)) -or
    (-not [string]::IsNullOrWhiteSpace($MsixPath)) -or
    (-not [string]::IsNullOrWhiteSpace($MsixBundlePath)) -or
    (-not [string]::IsNullOrWhiteSpace($AppcastPath)) -or
    (-not [string]::IsNullOrWhiteSpace($PortableAppcastPath))
Assert-Condition $HasAnyTarget "Provide -PublishDir or at least one package/appcast path to verify."

$ResolvedPublishDir = ""
if ($HasPublishDir) {
    $ResolvedPublishDir = (Resolve-Path -LiteralPath $PublishDir).Path
    Write-Host "==> Verifying published directory: $ResolvedPublishDir ($Platform)"

    $ExePath = Join-Path $ResolvedPublishDir "CrossPaste.exe"
    $DllPath = Join-Path $ResolvedPublishDir "crosspaste_ffi.dll"
    $CliPath = Join-Path $ResolvedPublishDir "bin\crosspaste-cli.exe"
    $LicensePath = Join-Path $ResolvedPublishDir "LICENSE"
    $IconPath = Join-Path $ResolvedPublishDir "Assets\Icons\crosspaste.ico"

    foreach ($required in @($ExePath, $DllPath, $CliPath, $LicensePath, $IconPath)) {
        Assert-Condition (Test-Path -LiteralPath $required -PathType Leaf) "missing required file '$required'"
    }

    $verInfo = [System.Diagnostics.FileVersionInfo]::GetVersionInfo($ExePath)
    Write-Host "    ProductName:         $($verInfo.ProductName)"
    Write-Host "    FileVersion:         $($verInfo.FileVersion)"
    Write-Host "    ProductVersion:      $($verInfo.ProductVersion)"
    Assert-Condition ($verInfo.ProductName -eq "CrossPaste") "unexpected PE ProductName '$($verInfo.ProductName)'"
    if (-not [string]::IsNullOrWhiteSpace($Version)) {
        Assert-Condition ($verInfo.FileVersion.StartsWith("$Version.", [StringComparison]::Ordinal)) "PE FileVersion '$($verInfo.FileVersion)' does not start with '$Version.'"
    }

    $SparklePubPath = Join-Path $ResolvedPublishDir "NetSparkle_Ed25519.pub"
    if ($ExpectSparklePublicKey) {
        Assert-Condition (Test-Path -LiteralPath $SparklePubPath -PathType Leaf) "expected NetSparkle_Ed25519.pub in publish directory"
        $keyText = (Get-Content -LiteralPath $SparklePubPath -Raw -Encoding UTF8).Trim()
        $keyBytes = [Convert]::FromBase64String($keyText)
        Assert-Condition ($keyBytes.Length -eq 32) "NetSparkle_Ed25519.pub must decode to 32 bytes, got $($keyBytes.Length)"
        Write-Host "    NetSparkle key:      valid 32-byte Ed25519 public key"
    }
}

Add-Type -AssemblyName System.IO.Compression.FileSystem

if (-not [string]::IsNullOrWhiteSpace($PortableZipPath)) {
    Assert-Condition (Test-Path -LiteralPath $PortableZipPath -PathType Leaf) "portable ZIP not found: $PortableZipPath"
    $ResolvedPortableZipPath = (Resolve-Path -LiteralPath $PortableZipPath).Path
    if (-not [string]::IsNullOrWhiteSpace($Version) -and -not [string]::IsNullOrWhiteSpace($Revision)) {
        $trimmedRev = $Revision.Trim()
        Assert-Condition ($trimmedRev -match '^(0|[1-9][0-9]*)$') "Revision must be canonical decimal integer, got '$Revision'"
        $expectedZipName = "crosspaste-$Version-$trimmedRev-windows-$ZipArchTag.zip"
        $actualZipName = Split-Path -Leaf $ResolvedPortableZipPath
        Assert-Condition ($actualZipName -eq $expectedZipName) "portable ZIP filename '$actualZipName' must match Kotlin WindowsZipUpdater contract '$expectedZipName'"
    }
    $zip = [System.IO.Compression.ZipFile]::OpenRead($ResolvedPortableZipPath)
    try {
        $entries = @($zip.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
        foreach ($entry in $entries) {
            Assert-Condition (-not $entry.StartsWith("/") -and $entry -notmatch '^[A-Za-z]:' -and (($entry -split '/') -notcontains '..')) "portable ZIP contains unsafe path entry '$entry'"
        }
        foreach ($req in @(
            "bin/CrossPaste.exe",
            "bin/crosspaste_ffi.dll",
            "app/bin/crosspaste-cli.exe",
            "bin/LICENSE",
            "bin/Assets/Icons/crosspaste.ico",
            "LICENSE"
        )) {
            Assert-Condition ($entries -contains $req) "portable ZIP missing '$req'"
        }
        Assert-Condition (-not ($entries -contains "CrossPaste.exe")) "portable ZIP must place CrossPaste.exe under bin/ (not archive root) to match Kotlin WindowsZipUpdater layout"
        Assert-Condition (-not ($entries -contains "bin/bin/crosspaste-cli.exe")) "portable ZIP must stage crosspaste-cli.exe under app/bin/ (not duplicated under bin/bin/) to preserve Kotlin PATH entries"
        Assert-Condition (-not ($entries -contains "NetSparkle_Ed25519.pub")) "portable ZIP must not place NetSparkle_Ed25519.pub at archive root"
        if ($ExpectSparklePublicKey) {
            Assert-Condition ($entries -contains "bin/NetSparkle_Ed25519.pub") "portable ZIP missing bin/NetSparkle_Ed25519.pub required for signed in-place self-update"
            $pubEntry = $zip.GetEntry("bin/NetSparkle_Ed25519.pub")
            if ($null -eq $pubEntry) {
                $pubEntry = $zip.GetEntry("bin\NetSparkle_Ed25519.pub")
            }
            Assert-Condition ($null -ne $pubEntry) "portable ZIP failed to open bin/NetSparkle_Ed25519.pub"
            $pubReader = New-Object System.IO.StreamReader($pubEntry.Open(), [System.Text.Encoding]::UTF8)
            try {
                $pubBytes = [Convert]::FromBase64String($pubReader.ReadToEnd().Trim())
                Assert-Condition ($pubBytes.Length -eq 32) "portable ZIP bin/NetSparkle_Ed25519.pub must decode to 32 bytes, got $($pubBytes.Length)"
            } finally {
                $pubReader.Dispose()
            }
        }
        Assert-Condition (-not ($entries | Where-Object { $_.EndsWith(".pdb", [StringComparison]::OrdinalIgnoreCase) })) "portable ZIP must not contain .pdb symbols"
    } finally {
        $zip.Dispose()
    }
    $zipMb = [math]::Round((Get-Item -LiteralPath $ResolvedPortableZipPath).Length / 1MB, 2)
    Write-Host "==> Portable ZIP static verification PASSED ($zipMb MB)"
}

if (-not [string]::IsNullOrWhiteSpace($MsixPath)) {
    Assert-Condition (Test-Path -LiteralPath $MsixPath -PathType Leaf) "MSIX package not found: $MsixPath"
    $ResolvedMsixPath = (Resolve-Path -LiteralPath $MsixPath).Path
    $expectedMsixVer = if (-not [string]::IsNullOrWhiteSpace($Version)) { "$Version.0" } else { "" }
    Assert-MsixArchive -ArchivePath $ResolvedMsixPath -ExpectedArch $ArchTag -ExpectedVersion $expectedMsixVer -Label "MSIX"
    $msixMb = [math]::Round((Get-Item -LiteralPath $ResolvedMsixPath).Length / 1MB, 2)
    Write-Host "==> Store MSIX static verification PASSED ($msixMb MB)"
}

if (-not [string]::IsNullOrWhiteSpace($MsixBundlePath)) {
    Assert-Condition (Test-Path -LiteralPath $MsixBundlePath -PathType Leaf) "MSIX Bundle package not found: $MsixBundlePath"
    $ResolvedMsixBundlePath = (Resolve-Path -LiteralPath $MsixBundlePath).Path
    $expectedArchs = @()
    foreach ($arch in $ExpectedBundleArchitectures) {
        $normArch = $arch.Trim().ToLowerInvariant()
        if (-not [string]::IsNullOrWhiteSpace($normArch) -and ($expectedArchs -notcontains $normArch)) {
            $expectedArchs += $normArch
        }
    }
    Assert-Condition ($expectedArchs.Count -gt 0) "ExpectedBundleArchitectures must contain at least one architecture"

    $tempBundleExtract = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-bundle-verify-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $tempBundleExtract | Out-Null
    try {
        $bundleZip = [System.IO.Compression.ZipFile]::OpenRead($ResolvedMsixBundlePath)
        try {
            $entryMap = @{}
            foreach ($entry in $bundleZip.Entries) {
                $norm = $entry.FullName -replace '\\', '/'
                $entryMap[$norm.ToLowerInvariant()] = $entry
            }
            $manifestEntry = $entryMap["appxmetadata/appxbundlemanifest.xml"]
            Assert-Condition ($null -ne $manifestEntry) "MSIX Bundle missing AppxMetadata/AppxBundleManifest.xml"

            $reader = New-Object System.IO.StreamReader($manifestEntry.Open(), [System.Text.Encoding]::UTF8)
            try {
                [xml]$bundleDoc = $reader.ReadToEnd()
            } finally {
                $reader.Dispose()
            }

            $bns = New-Object System.Xml.XmlNamespaceManager($bundleDoc.NameTable)
            $bns.AddNamespace("b", $bundleDoc.DocumentElement.NamespaceURI)

            $bundleIdentity = $bundleDoc.SelectSingleNode("/b:Bundle/b:Identity", $bns)
            Assert-Condition ($null -ne $bundleIdentity) "MSIX Bundle AppxBundleManifest.xml missing <Identity>"
            $bundleName = $bundleIdentity.Attributes["Name"].Value
            $bundlePublisher = $bundleIdentity.Attributes["Publisher"].Value
            $bundleVersion = $bundleIdentity.Attributes["Version"].Value

            Assert-Condition ($bundleName -eq "ShenzhenCompileFutureTech.CrossPaste") "MSIX Bundle Identity Name mismatch ('$bundleName')"
            Assert-Condition ($bundlePublisher -eq "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED") "MSIX Bundle Identity Publisher mismatch"
            if (-not [string]::IsNullOrWhiteSpace($Version)) {
                Assert-Condition ($bundleVersion -eq "$Version.0") "Store MSIX Bundle version must be '$Version.0', got '$bundleVersion'"
            } else {
                Assert-Condition ($bundleVersion -match '^\d+\.\d+\.\d+\.0$') "Store MSIX Bundle version must end with .0, got '$bundleVersion'"
            }

            $pkgNodes = $bundleDoc.SelectNodes("/b:Bundle/b:Packages/b:Package[@Type='application']", $bns)
            Assert-Condition ($null -ne $pkgNodes -and $pkgNodes.Count -eq $expectedArchs.Count) "MSIX Bundle must declare exactly $($expectedArchs.Count) application package(s) ($($expectedArchs -join ', '))"

            $foundArchs = @{}
            foreach ($pkgNode in $pkgNodes) {
                $pkgArch = $pkgNode.Attributes["Architecture"].Value.Trim().ToLowerInvariant()
                $pkgVersion = $pkgNode.Attributes["Version"].Value
                $pkgFile = ($pkgNode.Attributes["FileName"].Value -replace '\\', '/')
                Assert-Condition ($pkgVersion -eq $bundleVersion) "MSIX Bundle package '$pkgFile' version '$pkgVersion' does not match bundle version '$bundleVersion'"
                Assert-Condition (-not $foundArchs.ContainsKey($pkgArch)) "MSIX Bundle contains duplicate application architecture '$pkgArch'"
                $pkgEntry = $entryMap[$pkgFile.ToLowerInvariant()]
                Assert-Condition ($null -ne $pkgEntry) "MSIX Bundle is missing declared payload '$pkgFile'"
                $foundArchs[$pkgArch] = $pkgFile

                $innerTempPath = Join-Path $tempBundleExtract ("inner-" + $pkgArch + ".msix")
                [System.IO.Compression.ZipFileExtensions]::ExtractToFile($pkgEntry, $innerTempPath, $true)
                Assert-MsixArchive `
                    -ArchivePath $innerTempPath `
                    -ExpectedArch $pkgArch `
                    -ExpectedVersion $bundleVersion `
                    -ExpectedIdentityName $bundleName `
                    -ExpectedPublisher $bundlePublisher `
                    -Label "MSIX Bundle inner ($pkgArch)"
            }

            foreach ($reqArch in $expectedArchs) {
                Assert-Condition ($foundArchs.ContainsKey($reqArch)) "MSIX Bundle missing required architecture '$reqArch'"
            }
        } finally {
            $bundleZip.Dispose()
        }
    } finally {
        if (Test-Path -LiteralPath $tempBundleExtract) {
            Remove-Item -LiteralPath $tempBundleExtract -Recurse -Force -ErrorAction SilentlyContinue
        }
    }

    $bundleMb = [math]::Round((Get-Item -LiteralPath $ResolvedMsixBundlePath).Length / 1MB, 2)
    Write-Host "==> Store MSIX Bundle static verification PASSED ($bundleMb MB | archs: $(($expectedArchs | Sort-Object) -join ', '))"
}

if (-not [string]::IsNullOrWhiteSpace($AppcastPath)) {
    Assert-Condition (Test-Path -LiteralPath $AppcastPath -PathType Leaf) "appcast file not found: $AppcastPath"
    Assert-Condition (-not [string]::IsNullOrWhiteSpace($SparklePublicKey)) "AppcastPath verification requires -SparklePublicKey or CROSSPASTE_SPARKLE_PUBLIC_ED_KEY"
    $ResolvedAppcastPath = (Resolve-Path -LiteralPath $AppcastPath).Path
    $EffectiveSparkleKey = $SparklePublicKey
    if (Test-Path -LiteralPath $EffectiveSparkleKey -PathType Leaf) {
        $EffectiveSparkleKey = (Resolve-Path -LiteralPath $EffectiveSparkleKey).Path
    }
    $pythonCmd = Get-Command "python3" -ErrorAction SilentlyContinue
    if (-not $pythonCmd) {
        $pythonCmd = Get-Command "python" -ErrorAction Stop
    }
    $appcastScript = Join-Path $ScriptDir "generate_appcast.py"
    $artifactsDir = Split-Path -Parent $ResolvedAppcastPath
    & $pythonCmd.Source $appcastScript verify --appcast $ResolvedAppcastPath --public-key $EffectiveSparkleKey --artifacts-dir $artifactsDir
    Assert-Condition ($LASTEXITCODE -eq 0) "appcast Ed25519 signature verification failed"
    Write-Host "==> AppCast Ed25519 signature verification PASSED"
}

if (-not [string]::IsNullOrWhiteSpace($PortableAppcastPath)) {
    Assert-Condition (Test-Path -LiteralPath $PortableAppcastPath -PathType Leaf) "portable appcast file not found: $PortableAppcastPath"
    Assert-Condition (-not [string]::IsNullOrWhiteSpace($SparklePublicKey)) "PortableAppcastPath verification requires -SparklePublicKey or CROSSPASTE_SPARKLE_PUBLIC_ED_KEY"
    $ResolvedPortableAppcastPath = (Resolve-Path -LiteralPath $PortableAppcastPath).Path
    $EffectiveSparkleKey = $SparklePublicKey
    if (Test-Path -LiteralPath $EffectiveSparkleKey -PathType Leaf) {
        $EffectiveSparkleKey = (Resolve-Path -LiteralPath $EffectiveSparkleKey).Path
    }
    $pythonCmd = Get-Command "python3" -ErrorAction SilentlyContinue
    if (-not $pythonCmd) {
        $pythonCmd = Get-Command "python" -ErrorAction Stop
    }
    $appcastScript = Join-Path $ScriptDir "generate_appcast.py"
    $artifactsDir = Split-Path -Parent $ResolvedPortableAppcastPath
    & $pythonCmd.Source $appcastScript verify --kind portable --appcast $ResolvedPortableAppcastPath --public-key $EffectiveSparkleKey --artifacts-dir $artifactsDir
    Assert-Condition ($LASTEXITCODE -eq 0) "portable appcast Ed25519 signature verification failed"
    Write-Host "==> Portable AppCast Ed25519 signature verification PASSED"
}

if ($RunSmoke) {
    Assert-Condition ($HasPublishDir -or (-not [string]::IsNullOrWhiteSpace($PortableZipPath)) -or $TestInstallerLifecycle) "-RunSmoke requires -PublishDir, -PortableZipPath, or -TestInstallerLifecycle"
    if ($HasPublishDir) {
        Invoke-RuntimeSmoke -InstallRoot $ResolvedPublishDir -Label "PublishDir" -TimeoutSeconds $SmokeTimeoutSeconds
    }
    if (-not [string]::IsNullOrWhiteSpace($PortableZipPath)) {
        $tempZipExtract = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-zip-e2e-" + [Guid]::NewGuid().ToString("N"))
        try {
            [System.IO.Compression.ZipFile]::ExtractToDirectory($ResolvedPortableZipPath, $tempZipExtract)
            Invoke-RuntimeSmoke `
                -InstallRoot $tempZipExtract `
                -Label "PortableZip" `
                -TimeoutSeconds $SmokeTimeoutSeconds `
                -ExeRelativePath "bin\CrossPaste.exe" `
                -CliRelativePath "app\bin\crosspaste-cli.exe"
        } finally {
            if (Test-Path -LiteralPath $tempZipExtract) {
                Remove-Item -LiteralPath $tempZipExtract -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

if ($TestInstallerLifecycle) {
    Assert-Condition (-not [string]::IsNullOrWhiteSpace($InstallerPath) -and (Test-Path -LiteralPath $InstallerPath -PathType Leaf)) "-TestInstallerLifecycle requires a valid -InstallerPath"
    $ResolvedInstallerPath = (Resolve-Path -LiteralPath $InstallerPath).Path

    # Guard against clobbering an existing per-user installation's uninstall entry, URL protocol, or autostart key.
    $appUninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{7E4B6A18-2D9C-4A8F-B1E7-5F9D2C8A3E14}_is1"
    $protocolKey = "HKCU:\Software\Classes\crosspaste"
    $runKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
    $conflicts = @()
    if (Test-Path -LiteralPath $appUninstallKey) {
        $conflicts += $appUninstallKey
    }
    if (Test-Path -LiteralPath $protocolKey) {
        $conflicts += $protocolKey
    }
    if ((Test-Path -LiteralPath $runKey) -and ($null -ne (Get-ItemProperty -LiteralPath $runKey -Name "CrossPaste" -ErrorAction SilentlyContinue))) {
        $conflicts += "$runKey\CrossPaste"
    }
    if ($conflicts.Count -gt 0) {
        throw "Refusing to run -TestInstallerLifecycle because existing per-user CrossPaste registration(s) were detected: $($conflicts -join ', '). Run installer lifecycle tests only on a clean/isolated Windows test environment."
    }

    $tempInstallDir = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-install-e2e-" + [Guid]::NewGuid().ToString("N"))
    try {
        $installerSig = Get-AuthenticodeSignature -LiteralPath $ResolvedInstallerPath
        $expectSignedInstall = $installerSig.Status -eq [System.Management.Automation.SignatureStatus]::Valid

        Write-Host "==> Running silent Inno Setup install test -> $tempInstallDir"
        $installProc = Start-Process -FilePath $ResolvedInstallerPath -ArgumentList @(
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/CURRENTUSER",
            "/DIR=`"$tempInstallDir`"",
            "/TASKS="
        ) -PassThru -Wait
        Assert-Condition ($installProc.ExitCode -eq 0) "silent installer exited with code $($installProc.ExitCode)"

        $uninstaller = Join-Path $tempInstallDir "unins000.exe"
        Assert-Condition (Test-Path -LiteralPath $uninstaller -PathType Leaf) "expected unins000.exe after silent install"

        if ($expectSignedInstall) {
            foreach ($relBin in @("unins000.exe", "CrossPaste.exe", "crosspaste_ffi.dll", "bin\crosspaste-cli.exe")) {
                $binPath = Join-Path $tempInstallDir $relBin
                Assert-Condition (Test-Path -LiteralPath $binPath -PathType Leaf) "expected installed binary '$relBin'"
                $binSig = Get-AuthenticodeSignature -LiteralPath $binPath
                Assert-Condition ($binSig.Status -eq [System.Management.Automation.SignatureStatus]::Valid) "installed binary '$relBin' Authenticode status is '$($binSig.Status)', expected Valid"
            }
            $uninstSig = Get-AuthenticodeSignature -LiteralPath $uninstaller
            Assert-Condition ($uninstSig.SignerCertificate.Thumbprint -eq $installerSig.SignerCertificate.Thumbprint) "unins000.exe signer thumbprint does not match setup installer"
            Write-Host "==> Signed uninstaller (unins000.exe) Authenticode verification PASSED"
        }

        if ($RunSmoke) {
            Invoke-RuntimeSmoke -InstallRoot $tempInstallDir -Label "Installed" -TimeoutSeconds $SmokeTimeoutSeconds
        }

        Write-Host "==> Running silent Inno Setup uninstall test..."
        $uninstallProc = Start-Process -FilePath $uninstaller -ArgumentList @(
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART"
        ) -PassThru -Wait
        Assert-Condition ($uninstallProc.ExitCode -eq 0) "silent uninstaller exited with code $($uninstallProc.ExitCode)"

        # Give Inno Setup's temporary uninstall helper a brief moment to remove the folder.
        $cleanDeadline = [DateTime]::UtcNow.AddSeconds(10)
        while ((Test-Path -LiteralPath (Join-Path $tempInstallDir "CrossPaste.exe")) -and [DateTime]::UtcNow -lt $cleanDeadline) {
            Start-Sleep -Milliseconds 200
        }
        Assert-Condition (-not (Test-Path -LiteralPath (Join-Path $tempInstallDir "CrossPaste.exe"))) "CrossPaste.exe remained after uninstall"
        Write-Host "==> Installer silent install/uninstall lifecycle PASSED"
    } finally {
        if (Test-Path -LiteralPath $tempInstallDir) {
            Remove-Item -LiteralPath $tempInstallDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

if ($TestMsixSideload) {
    $sideloadIsBundle = -not [string]::IsNullOrWhiteSpace($MsixBundlePath)
    if ($sideloadIsBundle) {
        Assert-Condition (Test-Path -LiteralPath $MsixBundlePath -PathType Leaf) "-TestMsixSideload requires a valid -MsixBundlePath or -MsixPath"
        $sideloadSourcePath = (Resolve-Path -LiteralPath $MsixBundlePath).Path
    } else {
        Assert-Condition (-not [string]::IsNullOrWhiteSpace($MsixPath) -and (Test-Path -LiteralPath $MsixPath -PathType Leaf)) "-TestMsixSideload requires a valid -MsixBundlePath or -MsixPath"
        $sideloadSourcePath = (Resolve-Path -LiteralPath $MsixPath).Path
    }

    $sideloadIdentityName = "ShenzhenCompileFutureTech.CrossPaste"
    $sideloadPublisher = "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED"
    $existingPkg = Get-AppxPackage -Name $sideloadIdentityName -ErrorAction SilentlyContinue
    if ($null -ne $existingPkg) {
        throw "Refusing to run -TestMsixSideload because $sideloadIdentityName is already installed ($($existingPkg.PackageFullName)). Run MSIX sideload verification only on a clean/isolated Windows test environment."
    }

    $signToolExe = Resolve-WindowsSdkTool -ToolName "signtool.exe"
    $makeAppxExe = if ($sideloadIsBundle) { Resolve-WindowsSdkTool -ToolName "makeappx.exe" } else { $null }
    $sideloadTempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-msix-sideload-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $sideloadTempDir | Out-Null

    $ephemeralCert = $null
    $thumbprint = $null
    $installedByTest = $false
    try {
        Write-Host "==> Running MSIX sideload verification ($(if ($sideloadIsBundle) { 'msixbundle' } else { 'msix' }))..."
        $ephemeralCert = New-SelfSignedCertificate `
            -Type Custom `
            -Subject $sideloadPublisher `
            -KeyUsage DigitalSignature `
            -FriendlyName "CrossPaste Ephemeral Sideload Test" `
            -CertStoreLocation "Cert:\CurrentUser\My" `
            -KeyAlgorithm RSA `
            -KeyLength 2048 `
            -HashAlgorithm SHA256 `
            -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}") `
            -NotAfter (Get-Date).AddHours(2)
        $thumbprint = $ephemeralCert.Thumbprint

        $cerPath = Join-Path $sideloadTempDir "sideload-test.cer"
        Export-Certificate -Cert $ephemeralCert -FilePath $cerPath | Out-Null
        Import-Certificate -FilePath $cerPath -CertStoreLocation "Cert:\LocalMachine\TrustedPeople" | Out-Null
        Import-Certificate -FilePath $cerPath -CertStoreLocation "Cert:\LocalMachine\Root" | Out-Null

        if ($sideloadIsBundle) {
            $innerDir = Join-Path $sideloadTempDir "inner"
            New-Item -ItemType Directory -Force -Path $innerDir | Out-Null
            $bundleZip = [System.IO.Compression.ZipFile]::OpenRead($sideloadSourcePath)
            try {
                $bmEntry = $bundleZip.Entries | Where-Object { ($_.FullName -replace '\\', '/').ToLowerInvariant() -eq "appxmetadata/appxbundlemanifest.xml" } | Select-Object -First 1
                Assert-Condition ($null -ne $bmEntry) "MSIX Bundle missing AppxMetadata/AppxBundleManifest.xml for sideloading"
                $bmReader = New-Object System.IO.StreamReader($bmEntry.Open(), [System.Text.Encoding]::UTF8)
                try { [xml]$bmDoc = $bmReader.ReadToEnd() } finally { $bmReader.Dispose() }
                $bns = New-Object System.Xml.XmlNamespaceManager($bmDoc.NameTable)
                $bns.AddNamespace("b", $bmDoc.DocumentElement.NamespaceURI)
                $bundleVersion = $bmDoc.SelectSingleNode("/b:Bundle/b:Identity", $bns).Attributes["Version"].Value

                foreach ($pkgNode in $bmDoc.SelectNodes("/b:Bundle/b:Packages/b:Package[@Type='application']", $bns)) {
                    $fileAttr = ($pkgNode.Attributes["FileName"].Value -replace '\\', '/')
                    $entry = $bundleZip.Entries | Where-Object { ($_.FullName -replace '\\', '/').ToLowerInvariant() -eq $fileAttr.ToLowerInvariant() } | Select-Object -First 1
                    Assert-Condition ($null -ne $entry) "MSIX Bundle missing inner package '$fileAttr' for sideloading"
                    $innerPath = Join-Path $innerDir (Split-Path -Leaf $fileAttr)
                    [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $innerPath, $true)
                    & $signToolExe sign /fd SHA256 /s My /sha1 $thumbprint $innerPath | Out-Null
                    Assert-Condition ($LASTEXITCODE -eq 0) "signtool failed to sign inner MSIX '$fileAttr' for sideloading (exit code $LASTEXITCODE)"
                }
            } finally {
                $bundleZip.Dispose()
            }

            $tempPkgPath = Join-Path $sideloadTempDir "sideload.msixbundle"
            & $makeAppxExe bundle /d $innerDir /p $tempPkgPath /bv $bundleVersion /o | Out-Null
            Assert-Condition ($LASTEXITCODE -eq 0) "makeappx bundle failed during sideload preparation (exit code $LASTEXITCODE)"
            & $signToolExe sign /fd SHA256 /s My /sha1 $thumbprint $tempPkgPath | Out-Null
            Assert-Condition ($LASTEXITCODE -eq 0) "signtool failed to sign temporary MSIX bundle for sideloading (exit code $LASTEXITCODE)"
        } else {
            $tempPkgPath = Join-Path $sideloadTempDir "sideload.msix"
            Copy-Item -LiteralPath $sideloadSourcePath -Destination $tempPkgPath -Force
            & $signToolExe sign /fd SHA256 /s My /sha1 $thumbprint $tempPkgPath | Out-Null
            Assert-Condition ($LASTEXITCODE -eq 0) "signtool failed to sign temporary MSIX for sideloading (exit code $LASTEXITCODE)"
        }

        Add-AppxPackage -Path $tempPkgPath
        $installedByTest = $true

        $pkg = Get-AppxPackage -Name $sideloadIdentityName -ErrorAction Stop
        Assert-Condition ($null -ne $pkg) "Get-AppxPackage returned null after Add-AppxPackage"
        if (-not [string]::IsNullOrWhiteSpace($Version)) {
            Assert-Condition ($pkg.Version -eq "$Version.0") "Sideloaded MSIX version '$($pkg.Version)' does not match expected '$Version.0'"
        }
        $expectedHostArch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq [System.Runtime.InteropServices.Architecture]::Arm64) { "arm64" } else { "x64" }
        Assert-Condition ($pkg.Architecture.ToString().ToLowerInvariant() -eq $expectedHostArch) "Sideloaded MSIX architecture '$($pkg.Architecture)' does not match host '$expectedHostArch'"

        $manifest = Get-AppxPackageManifest -Package $pkg.PackageFullName
        $mns = New-Object System.Xml.XmlNamespaceManager($manifest.NameTable)
        $mns.AddNamespace("m", "http://schemas.microsoft.com/appx/manifest/foundation/windows10")
        $installedLangs = @($manifest.SelectNodes("/m:Package/m:Resources/m:Resource", $mns) | ForEach-Object { $_.Attributes["Language"].Value })
        $expectedLangs = @("en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt")
        Assert-Condition (($installedLangs -join ",") -eq ($expectedLangs -join ",")) "Sideloaded MSIX manifest <Resources> '$($installedLangs -join ', ')' do not match expected '$($expectedLangs -join ', ')'"

        foreach ($relFile in @("CrossPaste.exe", "crosspaste_ffi.dll", "bin\crosspaste-cli.exe", "resources.pri")) {
            $fullFile = Join-Path $pkg.InstallLocation $relFile
            Assert-Condition (Test-Path -LiteralPath $fullFile -PathType Leaf) "Sideloaded MSIX missing '$relFile' under '$($pkg.InstallLocation)'"
        }

        $cliVer = & (Join-Path $pkg.InstallLocation "bin\crosspaste-cli.exe") --version
        Assert-Condition ($LASTEXITCODE -eq 0) "Sideloaded crosspaste-cli.exe --version failed with exit code $LASTEXITCODE"
        Write-Host "==> MSIX sideload verification PASSED ($($pkg.PackageFullName) | arch=$($pkg.Architecture) | langs=$($installedLangs -join ',') | cli=$cliVer)"

        if ($RunSmoke) {
            Invoke-RuntimeSmoke -InstallRoot $pkg.InstallLocation -Label "MsixSideload" -TimeoutSeconds $SmokeTimeoutSeconds
        }
    } finally {
        if ($installedByTest) {
            Get-AppxPackage -Name $sideloadIdentityName -ErrorAction SilentlyContinue | Remove-AppxPackage -ErrorAction SilentlyContinue
        }
        if (-not [string]::IsNullOrWhiteSpace($thumbprint)) {
            foreach ($storePath in @(
                "Cert:\LocalMachine\TrustedPeople\$thumbprint",
                "Cert:\LocalMachine\Root\$thumbprint",
                "Cert:\CurrentUser\My\$thumbprint"
            )) {
                if (Test-Path -LiteralPath $storePath) {
                    Remove-Item -LiteralPath $storePath -Force -ErrorAction SilentlyContinue
                }
            }
        }
        if (Test-Path -LiteralPath $sideloadTempDir) {
            Remove-Item -LiteralPath $sideloadTempDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

Write-Host "==> All requested Windows package verifications PASSED."
