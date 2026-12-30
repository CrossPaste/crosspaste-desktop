[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$PublishDir,

    [Parameter(Mandatory = $true)]
    [string]$Version,

    [ValidateSet("x64", "ARM64")]
    [string]$Platform = "x64",

    [string]$OutputPath = "",

    [string]$IdentityName = "ShenzhenCompileFutureTech.CrossPaste",

    [string]$Publisher = "CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED",

    [string]$PublisherDisplayName = "Shenzhen Compile Future Technology Co., Ltd",

    [int]$StoreRevision = 0,

    [switch]$ExpectBundledCrossMouse,

    [switch]$ExpectPureAgpl
)

if ($ExpectBundledCrossMouse -and $ExpectPureAgpl) {
    throw "-ExpectBundledCrossMouse and -ExpectPureAgpl are mutually exclusive."
}

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$WindowsDir = Split-Path -Parent $ScriptDir
$RepoRoot = Split-Path -Parent (Split-Path -Parent $WindowsDir)

$ResolvedPublishDir = (Resolve-Path -LiteralPath $PublishDir).Path
if (-not (Test-Path -LiteralPath (Join-Path $ResolvedPublishDir "CrossPaste.exe") -PathType Leaf)) {
    throw "Expected CrossPaste.exe inside PublishDir: $ResolvedPublishDir"
}
if (-not (Test-Path -LiteralPath (Join-Path $ResolvedPublishDir "bin\crosspaste-cli.exe") -PathType Leaf)) {
    throw "Expected bin\crosspaste-cli.exe inside PublishDir: $ResolvedPublishDir"
}
if (-not (Test-Path -LiteralPath (Join-Path $ResolvedPublishDir "crosspaste_ffi.dll") -PathType Leaf)) {
    throw "Expected crosspaste_ffi.dll inside PublishDir: $ResolvedPublishDir"
}
if (-not (Test-Path -LiteralPath (Join-Path $ResolvedPublishDir "resources.pri") -PathType Leaf) -and
    -not (Test-Path -LiteralPath (Join-Path $ResolvedPublishDir "CrossPaste.pri") -PathType Leaf)) {
    throw "Expected resources.pri or CrossPaste.pri inside PublishDir: $ResolvedPublishDir"
}

if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    throw "MSIX Version must be three-part SemVer (x.y.z), got '$Version'."
}
if ($StoreRevision -lt 0 -or $StoreRevision -gt 65535) {
    throw "StoreRevision must be between 0 and 65535, got '$StoreRevision'."
}

$MsixArch = if ($Platform -eq "ARM64") { "arm64" } else { "x64" }
$QuadVersion = "$Version.$StoreRevision"
if ([string]::IsNullOrWhiteSpace($OutputPath)) {
    $DistDir = Join-Path $WindowsDir "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $Suffix = if ($StoreRevision -eq 0) { "store" } else { "$StoreRevision" }
    $OutputPath = Join-Path $DistDir "crosspaste-$Version-$Suffix.$MsixArch.msix"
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

function Resize-PngIcon {
    param(
        [string]$SourcePng,
        [string]$DestinationPng,
        [int]$Size
    )

    Add-Type -AssemblyName System.Drawing
    $src = [System.Drawing.Image]::FromFile($SourcePng)
    try {
        $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        try {
            $g = [System.Drawing.Graphics]::FromImage($bmp)
            try {
                $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
                $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
                $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
                $g.Clear([System.Drawing.Color]::Transparent)
                $g.DrawImage($src, 0, 0, $Size, $Size)
            } finally {
                $g.Dispose()
            }
            $bmp.Save($DestinationPng, [System.Drawing.Imaging.ImageFormat]::Png)
        } finally {
            $bmp.Dispose()
        }
    } finally {
        $src.Dispose()
    }
}

$MakeAppxExe = Resolve-MakeAppx
$TemplatePath = Join-Path $WindowsDir "packaging\msix\AppxManifest.xml.template"
$SourceIconPng = Join-Path $RepoRoot "assets\icons\app\crosspaste.png"

if (-not (Test-Path -LiteralPath $TemplatePath -PathType Leaf)) {
    throw "Missing MSIX manifest template: $TemplatePath"
}
if (-not (Test-Path -LiteralPath $SourceIconPng -PathType Leaf)) {
    throw "Missing source app icon PNG: $SourceIconPng"
}

$StageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("crosspaste-msix-stage-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

try {
    Write-Host "==> Staging MSIX payload from $ResolvedPublishDir..."
    Copy-Item -Path (Join-Path $ResolvedPublishDir "*") -Destination $StageDir -Recurse -Force

    # Microsoft Store packages must never embed NetSparkle keys or debug PDB symbols.
    Get-ChildItem -LiteralPath $StageDir -Recurse -Filter "*.pdb" -File -ErrorAction SilentlyContinue | Remove-Item -Force
    $SparklePub = Join-Path $StageDir "NetSparkle_Ed25519.pub"
    if (Test-Path -LiteralPath $SparklePub -PathType Leaf) {
        Remove-Item -LiteralPath $SparklePub -Force
    }

    # Inject read-only Store channel marker so runtime (both Rust PackagingChannel and C#
    # WindowsPackageIdentityDetector) reliably identifies Microsoft Store MSIX builds and
    # disables remote overwrite updates alongside Win32 GetCurrentPackageFullName.
    $ChannelMarkerPath = Join-Path $StageDir "packaging-channel.txt"
    [System.IO.File]::WriteAllText($ChannelMarkerPath, "msstore`n", (New-Object System.Text.UTF8Encoding($false)))

    # Unpackaged WinUI 3 publish emits CrossPaste.pri, whereas packaged MSIX activation loads
    # resources.pri at the package root (otherwise Microsoft.UI.Xaml.dll crashes on startup with 0xc000027b).
    $ResourcesPri = Join-Path $StageDir "resources.pri"
    $AppPri = Join-Path $StageDir "CrossPaste.pri"
    if (-not (Test-Path -LiteralPath $ResourcesPri -PathType Leaf)) {
        Copy-Item -LiteralPath $AppPri -Destination $ResourcesPri -Force
    }

    $MsixAssetsDir = Join-Path $StageDir "Assets\Msix"
    New-Item -ItemType Directory -Force -Path $MsixAssetsDir | Out-Null
    Resize-PngIcon -SourcePng $SourceIconPng -DestinationPng (Join-Path $MsixAssetsDir "StoreLogo.png") -Size 50
    Resize-PngIcon -SourcePng $SourceIconPng -DestinationPng (Join-Path $MsixAssetsDir "Square44x44Logo.png") -Size 44
    Resize-PngIcon -SourcePng $SourceIconPng -DestinationPng (Join-Path $MsixAssetsDir "Square150x150Logo.png") -Size 150

    $ManifestContent = Get-Content -LiteralPath $TemplatePath -Raw -Encoding UTF8
    $ManifestContent = $ManifestContent.Replace("__IDENTITY_NAME__", $IdentityName)
    $ManifestContent = $ManifestContent.Replace("__VERSION__", $QuadVersion)
    $ManifestContent = $ManifestContent.Replace("__PUBLISHER__", $Publisher)
    $ManifestContent = $ManifestContent.Replace("__PUBLISHER_DISPLAY_NAME__", $PublisherDisplayName)
    $ManifestContent = $ManifestContent.Replace("__ARCH__", $MsixArch)

    $ManifestPath = Join-Path $StageDir "AppxManifest.xml"
    [System.IO.File]::WriteAllText($ManifestPath, $ManifestContent, (New-Object System.Text.UTF8Encoding($false)))

    if (Test-Path -LiteralPath $OutputPath -PathType Leaf) {
        Remove-Item -LiteralPath $OutputPath -Force
    }

    Write-Host "==> Packing MSIX ($QuadVersion | $MsixArch) -> $OutputPath"
    & $MakeAppxExe pack /d $StageDir /p $OutputPath /o
    if ($LASTEXITCODE -ne 0) {
        throw "makeappx.exe pack failed with exit code $LASTEXITCODE."
    }

    # Verify the generated MSIX archive invariants (mirrors Kotlin build-release.yml checks).
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($OutputPath)
    try {
        $entryNames = @($zip.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
        foreach ($required in @("AppxManifest.xml", "resources.pri", "packaging-channel.txt", "CrossPaste.exe", "crosspaste_ffi.dll", "bin/crosspaste-cli.exe", "Assets/Msix/StoreLogo.png", "Assets/Msix/Square44x44Logo.png", "Assets/Msix/Square150x150Logo.png")) {
            if ($entryNames -notcontains $required) {
                throw "MSIX verification failed: missing required entry '$required'."
            }
        }
        if ($entryNames -contains "NetSparkle_Ed25519.pub") {
            throw "MSIX verification failed: Store MSIX must not contain NetSparkle_Ed25519.pub."
        }
        $channelEntry = $zip.GetEntry("packaging-channel.txt")
        $chReader = New-Object System.IO.StreamReader($channelEntry.Open(), [System.Text.Encoding]::UTF8)
        try {
            $channelVal = $chReader.ReadToEnd().Trim().ToLowerInvariant()
        } finally {
            $chReader.Dispose()
        }
        if ($channelVal -ne "msstore") {
            throw "MSIX verification failed: packaging-channel.txt must equal 'msstore' (got '$channelVal')."
        }

        $cmRequired = @(
            "plugins/com.crosspaste.mouse/manifest.json",
            "plugins/com.crosspaste.mouse/crossmouse.exe",
            "plugins/com.crosspaste.mouse/crossmouse_ffi.dll",
            "LICENSE-CrossMouse.txt"
        )
        $hasAnyCm = ($entryNames -contains "LICENSE-CrossMouse.txt") -or (@($entryNames | Where-Object { $_.StartsWith("plugins/com.crosspaste.mouse/", [StringComparison]::OrdinalIgnoreCase) }).Count -gt 0)
        if ($ExpectPureAgpl -and $hasAnyCm) {
            throw "MSIX verification failed: -ExpectPureAgpl set, but bundled CrossMouse files were found."
        }
        if ($ExpectBundledCrossMouse -or $hasAnyCm) {
            foreach ($cmReq in $cmRequired) {
                if ($entryNames -notcontains $cmReq) {
                    throw "MSIX verification failed: bundled CrossMouse missing required entry '$cmReq'."
                }
            }
        }

        $manifestEntry = $zip.GetEntry("AppxManifest.xml")
        $reader = New-Object System.IO.StreamReader($manifestEntry.Open(), [System.Text.Encoding]::UTF8)
        try {
            $xmlText = $reader.ReadToEnd()
        } finally {
            $reader.Dispose()
        }

        [xml]$doc = $xmlText
        $ns = New-Object System.Xml.XmlNamespaceManager($doc.NameTable)
        $ns.AddNamespace("m", "http://schemas.microsoft.com/appx/manifest/foundation/windows10")
        $ns.AddNamespace("uap", "http://schemas.microsoft.com/appx/manifest/uap/windows10")
        $ns.AddNamespace("uap3", "http://schemas.microsoft.com/appx/manifest/uap/windows10/3")
        $ns.AddNamespace("uap8", "http://schemas.microsoft.com/appx/manifest/uap/windows10/8")
        $ns.AddNamespace("desktop", "http://schemas.microsoft.com/appx/manifest/desktop/windows10")
        $ns.AddNamespace("desktop2", "http://schemas.microsoft.com/appx/manifest/desktop/windows10/2")

        $identityNode = $doc.SelectSingleNode("/m:Package/m:Identity", $ns)
        if ($identityNode.Attributes["Version"].Value -ne $QuadVersion) {
            throw "MSIX verification failed: Identity Version mismatch."
        }
        if ($identityNode.Attributes["ProcessorArchitecture"].Value -ne $MsixArch) {
            throw "MSIX verification failed: ProcessorArchitecture mismatch."
        }
        $resourceLangs = @($doc.SelectNodes("/m:Package/m:Resources/m:Resource", $ns) | ForEach-Object { $_.Attributes["Language"].Value })
        $expectedLangs = @("en", "zh-Hans", "zh-Hant", "de", "es", "fa", "fr", "ja", "ko", "pt-BR", "pt")
        if (($resourceLangs -join ",") -ne ($expectedLangs -join ",")) {
            throw "MSIX verification failed: <Resources> languages '$($resourceLangs -join ', ')' do not match expected '$($expectedLangs -join ', ')'."
        }
        $apps = $doc.SelectNodes("/m:Package/m:Applications/m:Application", $ns)
        if ($apps.Count -ne 1) {
            throw "MSIX verification failed: expected exactly 1 <Application>, got $($apps.Count)."
        }
        $startupExt = $doc.SelectSingleNode("//desktop:Extension[@Category='windows.startupTask']", $ns)
        if ($null -eq $startupExt -or $startupExt.Attributes["Executable"].Value -ne "CrossPaste.exe" -or $startupExt.Attributes["EntryPoint"].Value -ne "Windows.FullTrustApplication") {
            throw "MSIX verification failed: windows.startupTask must target CrossPaste.exe with EntryPoint Windows.FullTrustApplication."
        }
        $startupTask = $startupExt.SelectSingleNode("./desktop:StartupTask", $ns)
        if ($null -eq $startupTask -or $startupTask.Attributes["TaskId"].Value -ne "CrossPasteStartupTask" -or $startupTask.Attributes["Enabled"].Value -ne "false" -or $startupTask.Attributes["DisplayName"].Value -ne "CrossPaste") {
            throw "MSIX verification failed: desktop:StartupTask must declare TaskId='CrossPasteStartupTask', Enabled='false', DisplayName='CrossPaste'."
        }
        $aliasExt = $doc.SelectSingleNode("//uap3:Extension[@Category='windows.appExecutionAlias']", $ns)
        if ($null -eq $aliasExt -or $aliasExt.Attributes["Executable"].Value -ne "bin\crosspaste-cli.exe") {
            throw "MSIX verification failed: windows.appExecutionAlias must target bin\crosspaste-cli.exe."
        }
        $aliases = @($aliasExt.SelectNodes(".//uap8:ExecutionAlias", $ns) | ForEach-Object { $_.Attributes["Alias"].Value })
        foreach ($expectedAlias in @("crosspaste.exe", "crosspaste-cli.exe")) {
            if ($aliases -notcontains $expectedAlias) {
                throw "MSIX verification failed: missing execution alias '$expectedAlias'."
            }
        }
        $fwRules = $doc.SelectSingleNode("//desktop2:Extension[@Category='windows.firewallRules']/desktop2:FirewallRules", $ns)
        if ($null -eq $fwRules -or $fwRules.Attributes["Executable"].Value -ne "CrossPaste.exe") {
            throw "MSIX verification failed: windows.firewallRules must target CrossPaste.exe."
        }
        $protocols = @($fwRules.SelectNodes("./desktop2:Rule", $ns) | ForEach-Object { $_.Attributes["IPProtocol"].Value })
        foreach ($proto in @("TCP", "UDP")) {
            if ($protocols -notcontains $proto) {
                throw "MSIX verification failed: windows.firewallRules missing protocol '$proto'."
            }
        }
    } finally {
        $zip.Dispose()
    }

    $SizeMb = [math]::Round((Get-Item -LiteralPath $OutputPath).Length / 1MB, 2)
    Write-Host "==> Verified MSIX package: $OutputPath ($SizeMb MB)"
} finally {
    if (Test-Path -LiteralPath $StageDir) {
        Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
