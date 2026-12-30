[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string[]]$MsixPaths,

    [Parameter(Mandatory = $true)]
    [string]$Version,

    [string]$OutputPath = "",

    [string]$IdentityName = "ShenzhenCompileFutureTech.CrossPaste",

    [string]$Publisher = "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED",

    [int]$StoreRevision = 0,

    [string[]]$RequiredArchitectures = @("x64", "arm64")
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$WindowsDir = Split-Path -Parent $ScriptDir

if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "MSIX Bundle Version must be three-part SemVer (x.y.z), got '$Version'."
}
if ($StoreRevision -lt 0 -or $StoreRevision -gt 65535) {
    throw "StoreRevision must be between 0 and 65535, got '$StoreRevision'."
}
if ($null -eq $MsixPaths -or $MsixPaths.Count -eq 0) {
    throw "At least one input .msix package path must be provided via -MsixPaths."
}

$NormalizedRequiredArchs = @()
foreach ($arch in $RequiredArchitectures) {
    $a = $arch.Trim().ToLowerInvariant()
    if (-not [string]::IsNullOrWhiteSpace($a) -and ($NormalizedRequiredArchs -notcontains $a)) {
        $NormalizedRequiredArchs += $a
    }
}
if ($NormalizedRequiredArchs.Count -eq 0) {
    throw "RequiredArchitectures must contain at least one architecture."
}

$QuadVersion = "$Version.$StoreRevision"
if ([string]::IsNullOrWhiteSpace($OutputPath)) {
    $DistDir = Join-Path $WindowsDir "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $Suffix = if ($StoreRevision -eq 0) { "store" } else { "$StoreRevision" }
    $OutputPath = Join-Path $DistDir "crosspaste-$Version-$Suffix.msixbundle"
} else {
    $OutputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputPath)
    $ParentDir = Split-Path -Parent $OutputPath
    if (-not [string]::IsNullOrWhiteSpace($ParentDir)) {
        New-Item -ItemType Directory -Force -Path $ParentDir | Out-Null
    }
}

function Resolve-MakeAppx {
    $cmd = Get-Command "makeappx.exe" -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    $kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path -LiteralPath $kitsRoot -PathType Container) {
        $hostArch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq [System.Runtime.InteropServices.Architecture]::Arm64) { "arm64" } else { "x64" }
        $candidates = Get-ChildItem -LiteralPath $kitsRoot -Directory |
            Sort-Object Name -Descending |
            ForEach-Object {
                Join-Path $_.FullName "$hostArch\makeappx.exe"
                Join-Path $_.FullName "x64\makeappx.exe"
                Join-Path $_.FullName "x86\makeappx.exe"
            } |
            Where-Object { Test-Path -LiteralPath $_ -PathType Leaf }
        if ($candidates) {
            return $candidates[0]
        }
    }

    throw "makeappx.exe was not found on PATH or under Windows Kits 10. Install the Windows 10/11 SDK."
}

Add-Type -AssemblyName System.IO.Compression.FileSystem

$ResolvedInputs = @()
$SeenArchs = @{}
$SeenFileNames = @{}
$BundledCrossMouseState = $null
$BundledCrossMouseVersion = $null

foreach ($rawPath in $MsixPaths) {
    if (-not (Test-Path -LiteralPath $rawPath -PathType Leaf)) {
        throw "Input MSIX package not found: $rawPath"
    }
    $resolvedPath = (Resolve-Path -LiteralPath $rawPath).Path
    if (-not $resolvedPath.EndsWith(".msix", [StringComparison]::OrdinalIgnoreCase)) {
        throw "Expected .msix input package, got: $resolvedPath"
    }
    $leafName = Split-Path -Leaf $resolvedPath
    $leafKey = $leafName.ToLowerInvariant()
    if ($SeenFileNames.ContainsKey($leafKey)) {
        throw "Duplicate input MSIX filename '$leafName'; each architecture package must have a distinct filename."
    }
    $SeenFileNames[$leafKey] = $true

    $zip = [System.IO.Compression.ZipFile]::OpenRead($resolvedPath)
    try {
        $entryNames = @($zip.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
        foreach ($required in @("AppxManifest.xml", "resources.pri", "packaging-channel.txt", "CrossPaste.exe", "crosspaste_ffi.dll", "bin/crosspaste-cli.exe", "Assets/Msix/StoreLogo.png", "Assets/Msix/Square44x44Logo.png", "Assets/Msix/Square150x150Logo.png")) {
            if ($entryNames -notcontains $required) {
                throw "Input MSIX '$leafName' is missing required entry '$required'."
            }
        }
        if ($entryNames -contains "NetSparkle_Ed25519.pub") {
            throw "Input MSIX '$leafName' must not contain NetSparkle_Ed25519.pub."
        }
        $chEntry = $zip.GetEntry("packaging-channel.txt")
        $chReader = New-Object System.IO.StreamReader($chEntry.Open(), [System.Text.Encoding]::UTF8)
        try {
            $chVal = $chReader.ReadToEnd().Trim().ToLowerInvariant()
        } finally {
            $chReader.Dispose()
        }
        if ($chVal -ne "msstore") {
            throw "Input MSIX '$leafName' packaging-channel.txt must equal 'msstore' (got '$chVal')."
        }

        $hasAnyCm = ($entryNames -contains "LICENSE-CrossMouse.txt") -or (@($entryNames | Where-Object { $_.StartsWith("plugins/com.crosspaste.mouse/", [StringComparison]::OrdinalIgnoreCase) }).Count -gt 0)
        $cmVer = $null
        if ($hasAnyCm) {
            foreach ($cmReq in @("plugins/com.crosspaste.mouse/manifest.json", "plugins/com.crosspaste.mouse/crossmouse.exe", "plugins/com.crosspaste.mouse/crossmouse_ffi.dll", "LICENSE-CrossMouse.txt")) {
                if ($entryNames -notcontains $cmReq) {
                    throw "Input MSIX '$leafName' has incomplete bundled CrossMouse payload (missing '$cmReq')."
                }
            }
            $cmManEntry = $zip.GetEntry("plugins/com.crosspaste.mouse/manifest.json")
            if ($null -eq $cmManEntry) {
                $cmManEntry = $zip.GetEntry("plugins\com.crosspaste.mouse\manifest.json")
            }
            $cmReader = New-Object System.IO.StreamReader($cmManEntry.Open(), [System.Text.Encoding]::UTF8)
            try {
                $cmJson = $cmReader.ReadToEnd() | ConvertFrom-Json
                $cmVer = [string]$cmJson.version
            } finally {
                $cmReader.Dispose()
            }
        }
        if ($null -eq $BundledCrossMouseState) {
            $BundledCrossMouseState = $hasAnyCm
            $BundledCrossMouseVersion = $cmVer
        } elseif ($BundledCrossMouseState -ne $hasAnyCm) {
            throw "Input MSIX '$leafName' disagrees with other architectures on bundled CrossMouse presence (expected bundled=$BundledCrossMouseState, got $hasAnyCm)."
        } elseif ($hasAnyCm -and ($BundledCrossMouseVersion -ne $cmVer)) {
            throw "Input MSIX '$leafName' bundled CrossMouse version '$cmVer' disagrees with other architectures ('$BundledCrossMouseVersion')."
        }

        $manifestEntry = $zip.GetEntry("AppxManifest.xml")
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
        $ns.AddNamespace("desktop", "http://schemas.microsoft.com/appx/manifest/desktop/windows10")
        $ns.AddNamespace("desktop2", "http://schemas.microsoft.com/appx/manifest/desktop/windows10/2")

        $identityNode = $doc.SelectSingleNode("/m:Package/m:Identity", $ns)
        if ($null -eq $identityNode) {
            throw "Input MSIX '$leafName' AppxManifest.xml is missing <Identity>."
        }
        $pkgName = $identityNode.Attributes["Name"].Value
        $pkgPublisher = $identityNode.Attributes["Publisher"].Value
        $pkgVersion = $identityNode.Attributes["Version"].Value
        $pkgArch = $identityNode.Attributes["ProcessorArchitecture"].Value.Trim().ToLowerInvariant()

        if ($pkgName -ne $IdentityName) {
            throw "Input MSIX '$leafName' Identity Name '$pkgName' does not match expected '$IdentityName'."
        }
        if ($pkgPublisher -ne $Publisher) {
            throw "Input MSIX '$leafName' Identity Publisher '$pkgPublisher' does not match expected '$Publisher'."
        }
        if ($pkgVersion -ne $QuadVersion) {
            throw "Input MSIX '$leafName' Identity Version '$pkgVersion' does not match expected '$QuadVersion'."
        }
        if ([string]::IsNullOrWhiteSpace($pkgArch)) {
            throw "Input MSIX '$leafName' Identity ProcessorArchitecture is empty."
        }
        if ($SeenArchs.ContainsKey($pkgArch)) {
            throw "Duplicate MSIX architecture '$pkgArch' found in '$leafName' and '$($SeenArchs[$pkgArch])'."
        }
        $SeenArchs[$pkgArch] = $leafName

        $resourceLangs = @($doc.SelectNodes("/m:Package/m:Resources/m:Resource", $ns) | ForEach-Object { $_.Attributes["Language"].Value })
        $expectedLangs = @("en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt")
        if (($resourceLangs -join ",") -ne ($expectedLangs -join ",")) {
            throw "Input MSIX '$leafName' <Resources> languages '$($resourceLangs -join ', ')' do not match expected '$($expectedLangs -join ', ')'."
        }
        $apps = $doc.SelectNodes("/m:Package/m:Applications/m:Application", $ns)
        if ($apps.Count -ne 1) {
            throw "Input MSIX '$leafName' expected exactly 1 <Application>, got $($apps.Count)."
        }
        $startupExt = $doc.SelectSingleNode("//desktop:Extension[@Category='windows.startupTask']", $ns)
        if ($null -eq $startupExt -or $startupExt.Attributes["Executable"].Value -ne "CrossPaste.exe" -or $startupExt.Attributes["EntryPoint"].Value -ne "Windows.FullTrustApplication") {
            throw "Input MSIX '$leafName' windows.startupTask must target CrossPaste.exe with EntryPoint Windows.FullTrustApplication."
        }
        $startupTask = $startupExt.SelectSingleNode("./desktop:StartupTask", $ns)
        if ($null -eq $startupTask -or $startupTask.Attributes["TaskId"].Value -ne "CrossPasteStartupTask" -or $startupTask.Attributes["Enabled"].Value -ne "false" -or $startupTask.Attributes["DisplayName"].Value -ne "CrossPaste") {
            throw "Input MSIX '$leafName' desktop:StartupTask attributes mismatch."
        }
        $aliasExt = $doc.SelectSingleNode("//uap3:Extension[@Category='windows.appExecutionAlias']", $ns)
        if ($null -eq $aliasExt -or $aliasExt.Attributes["Executable"].Value -ne "bin\crosspaste-cli.exe") {
            throw "Input MSIX '$leafName' windows.appExecutionAlias must target bin\crosspaste-cli.exe."
        }
        $aliases = @($aliasExt.SelectNodes(".//uap8:ExecutionAlias", $ns) | ForEach-Object { $_.Attributes["Alias"].Value })
        foreach ($expectedAlias in @("crosspaste.exe", "crosspaste-cli.exe")) {
            if ($aliases -notcontains $expectedAlias) {
                throw "Input MSIX '$leafName' missing execution alias '$expectedAlias'."
            }
        }
        $fwRules = $doc.SelectSingleNode("//desktop2:Extension[@Category='windows.firewallRules']/desktop2:FirewallRules", $ns)
        if ($null -eq $fwRules -or $fwRules.Attributes["Executable"].Value -ne "CrossPaste.exe") {
            throw "Input MSIX '$leafName' windows.firewallRules must target CrossPaste.exe."
        }
        $protocols = @($fwRules.SelectNodes("./desktop2:Rule", $ns) | ForEach-Object { $_.Attributes["IPProtocol"].Value })
        foreach ($proto in @("TCP", "UDP")) {
            if ($protocols -notcontains $proto) {
                throw "Input MSIX '$leafName' windows.firewallRules missing protocol '$proto'."
            }
        }
    } finally {
        $zip.Dispose()
    }

    $ResolvedInputs += [PSCustomObject]@{
        Path     = $resolvedPath
        FileName = $leafName
        Arch     = $pkgArch
    }
}

foreach ($reqArch in $NormalizedRequiredArchs) {
    if (-not $SeenArchs.ContainsKey($reqArch)) {
        throw "Missing required MSIX architecture '$reqArch' for multi-arch bundle (found: $(($SeenArchs.Keys | Sort-Object) -join ', '))."
    }
}

$MakeAppxExe = Resolve-MakeAppx
$StageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-msixbundle-stage-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

try {
    Write-Host "==> Staging $($ResolvedInputs.Count) MSIX package(s) into bundle directory..."
    foreach ($item in $ResolvedInputs) {
        Write-Host "    + $($item.FileName) ($($item.Arch))"
        Copy-Item -LiteralPath $item.Path -Destination (Join-Path $StageDir $item.FileName) -Force
    }

    if (Test-Path -LiteralPath $OutputPath -PathType Leaf) {
        Remove-Item -LiteralPath $OutputPath -Force
    }

    Write-Host "==> Bundling MSIX ($QuadVersion | $(($SeenArchs.Keys | Sort-Object) -join ' + ')) -> $OutputPath"
    & $MakeAppxExe bundle /d $StageDir /p $OutputPath /bv $QuadVersion /o
    if ($LASTEXITCODE -ne 0) {
        throw "makeappx.exe bundle failed with exit code $LASTEXITCODE."
    }

    # Verify generated .msixbundle manifest and embedded payload invariants.
    $bundleZip = [System.IO.Compression.ZipFile]::OpenRead($OutputPath)
    try {
        $entryMap = @{}
        foreach ($entry in $bundleZip.Entries) {
            $norm = $entry.FullName -replace '\\', '/'
            $entryMap[$norm.ToLowerInvariant()] = $entry
        }

        $bundleManifestEntry = $entryMap["appxmetadata/appxbundlemanifest.xml"]
        if ($null -eq $bundleManifestEntry) {
            throw "MSIX Bundle verification failed: missing AppxMetadata/AppxBundleManifest.xml."
        }

        $reader = New-Object System.IO.StreamReader($bundleManifestEntry.Open(), [System.Text.Encoding]::UTF8)
        try {
            [xml]$bundleDoc = $reader.ReadToEnd()
        } finally {
            $reader.Dispose()
        }

        $bundleNsUri = $bundleDoc.DocumentElement.NamespaceURI
        $bns = New-Object System.Xml.XmlNamespaceManager($bundleDoc.NameTable)
        $bns.AddNamespace("b", $bundleNsUri)

        $bundleIdentity = $bundleDoc.SelectSingleNode("/b:Bundle/b:Identity", $bns)
        if ($null -eq $bundleIdentity) {
            throw "MSIX Bundle verification failed: missing <Identity> in AppxBundleManifest.xml."
        }
        $bName = $bundleIdentity.Attributes["Name"].Value
        $bPublisher = $bundleIdentity.Attributes["Publisher"].Value
        $bVersion = $bundleIdentity.Attributes["Version"].Value
        if ($bName -ne $IdentityName) {
            throw "MSIX Bundle verification failed: Identity Name mismatch ('$bName' != '$IdentityName')."
        }
        if ($bPublisher -ne $Publisher) {
            throw "MSIX Bundle verification failed: Identity Publisher mismatch."
        }
        if ($bVersion -ne $QuadVersion) {
            throw "MSIX Bundle verification failed: Identity Version mismatch ('$bVersion' != '$QuadVersion')."
        }

        $pkgNodes = $bundleDoc.SelectNodes("/b:Bundle/b:Packages/b:Package[@Type='application']", $bns)
        if ($null -eq $pkgNodes -or $pkgNodes.Count -ne $ResolvedInputs.Count) {
            throw "MSIX Bundle verification failed: expected $($ResolvedInputs.Count) application <Package> entries, got $(if ($null -eq $pkgNodes) { 0 } else { $pkgNodes.Count })."
        }

        $bundleArchs = @{}
        foreach ($pkgNode in $pkgNodes) {
            $archAttr = $pkgNode.Attributes["Architecture"].Value.Trim().ToLowerInvariant()
            $verAttr = $pkgNode.Attributes["Version"].Value
            $fileAttr = ($pkgNode.Attributes["FileName"].Value -replace '\\', '/')
            if ($verAttr -ne $QuadVersion) {
                throw "MSIX Bundle verification failed: package '$fileAttr' Version '$verAttr' != '$QuadVersion'."
            }
            if ($bundleArchs.ContainsKey($archAttr)) {
                throw "MSIX Bundle verification failed: duplicate application architecture '$archAttr'."
            }
            if (-not $entryMap.ContainsKey($fileAttr.ToLowerInvariant())) {
                throw "MSIX Bundle verification failed: declared payload '$fileAttr' is missing from bundle archive."
            }
            $bundleArchs[$archAttr] = $fileAttr
        }

        foreach ($reqArch in $NormalizedRequiredArchs) {
            if (-not $bundleArchs.ContainsKey($reqArch)) {
                throw "MSIX Bundle verification failed: missing required architecture '$reqArch' in AppxBundleManifest.xml."
            }
        }
    } finally {
        $bundleZip.Dispose()
    }

    $SizeMb = [math]::Round((Get-Item -LiteralPath $OutputPath).Length / 1MB, 2)
    Write-Host "==> Verified MSIX Bundle: $OutputPath ($SizeMb MB | archs: $(($SeenArchs.Keys | Sort-Object) -join ', '))"
    Write-Host "==> Leaving Store MSIX Bundle unsigned for Microsoft Store signing (sign with a Publisher-matched cert only for local sideload testing)."
} finally {
    if (Test-Path -LiteralPath $StageDir) {
        Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
