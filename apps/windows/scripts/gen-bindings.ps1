[CmdletBinding()]
param(
    [ValidateSet("debug", "release")]
    [string]$Profile = "debug",

    [ValidateSet("x64", "ARM64")]
    [string]$Platform = "x64",

    [switch]$InstallBindgen
)

$ErrorActionPreference = "Stop"

$PinnedTag = "v0.12.0+v0.32.0"
$ExpectedVersion = "0.12.0+v0.32.0"
$BindgenRepo = "https://github.com/NordSecurity/uniffi-bindgen-cs"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$WindowsDir = Split-Path -Parent $ScriptDir
$RepoRoot = Split-Path -Parent (Split-Path -Parent $WindowsDir)

function Ensure-Bindgen {
    $cmd = Get-Command "uniffi-bindgen-cs" -ErrorAction SilentlyContinue
    if (-not $cmd) {
        if ($InstallBindgen) {
            Write-Host "==> Installing uniffi-bindgen-cs ($PinnedTag)..."
            & cargo install uniffi-bindgen-cs --git $BindgenRepo --tag $PinnedTag --locked
            if ($LASTEXITCODE -ne 0) {
                throw "Failed to install uniffi-bindgen-cs ($PinnedTag)."
            }
            $cmd = Get-Command "uniffi-bindgen-cs" -ErrorAction Stop
        } else {
            throw @"
uniffi-bindgen-cs was not found on PATH.
Install the pinned version matching uniffi = 0.32:
  cargo install uniffi-bindgen-cs --git $BindgenRepo --tag $PinnedTag --locked
Or re-run this script with -InstallBindgen.
"@
        }
    }

    $versionOutput = (& $cmd.Source --version) -join "`n"
    if ($versionOutput -notmatch [regex]::Escape($ExpectedVersion)) {
        throw @"
uniffi-bindgen-cs version mismatch.
Expected: $ExpectedVersion
Found:    $versionOutput
Reinstall the pinned version:
  cargo install --force uniffi-bindgen-cs --git $BindgenRepo --tag $PinnedTag --locked
"@
    }
    return $cmd.Source
}

$BindgenExe = Ensure-Bindgen

$RustTarget = if ($Platform -eq "ARM64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }

$CargoArgs = @(
    "build",
    "--manifest-path", (Join-Path $RepoRoot "Cargo.toml"),
    "-p", "crosspaste-ffi",
    "--target", $RustTarget
)
if ($Profile -eq "release") {
    $CargoArgs += "--release"
}

Write-Host "==> Building crosspaste-ffi ($Profile | $RustTarget)..."
& cargo @CargoArgs
if ($LASTEXITCODE -ne 0) {
    throw "cargo build -p crosspaste-ffi --target $RustTarget failed."
}

$DllPath = Join-Path $RepoRoot "target\$RustTarget\$Profile\crosspaste_ffi.dll"
if (-not (Test-Path $DllPath)) {
    throw "Expected dynamic library at $DllPath"
}

$CliCargoArgs = @(
    "build",
    "--manifest-path", (Join-Path $RepoRoot "Cargo.toml"),
    "-p", "crosspaste-cli",
    "--no-default-features",
    "--bin", "crosspaste",
    "--target", $RustTarget
)
if ($Profile -eq "release") {
    $CliCargoArgs += "--release"
}

Write-Host "==> Building thin crosspaste CLI ($Profile | $RustTarget)..."
& cargo @CliCargoArgs
if ($LASTEXITCODE -ne 0) {
    throw "cargo build -p crosspaste-cli --bin crosspaste --target $RustTarget failed."
}

$CliExePath = Join-Path $RepoRoot "target\$RustTarget\$Profile\crosspaste.exe"
if (-not (Test-Path $CliExePath)) {
    throw "Expected CLI executable at $CliExePath"
}

$GenDir = Join-Path $WindowsDir "Generated"
$NativeDir = Join-Path $GenDir "native"
$NativeBinDir = Join-Path $NativeDir "bin"
if (Test-Path $GenDir) {
    Remove-Item -Recurse -Force $GenDir
}
New-Item -ItemType Directory -Force -Path $NativeBinDir | Out-Null

$ConfigPath = Join-Path $WindowsDir "uniffi.toml"
Write-Host "==> Generating UniFFI C# bindings ($PinnedTag)..."
& $BindgenExe --library $DllPath --config $ConfigPath --out-dir $GenDir --no-format
if ($LASTEXITCODE -ne 0) {
    throw "uniffi-bindgen-cs failed."
}

Copy-Item -Force $DllPath (Join-Path $NativeDir "crosspaste_ffi.dll")
Copy-Item -Force $CliExePath (Join-Path $NativeBinDir "crosspaste-cli.exe")

$BindingsFile = Join-Path $GenDir "crosspaste_ffi.cs"
if (-not (Test-Path $BindingsFile)) {
    throw "Expected generated bindings at $BindingsFile"
}

Write-Host "==> Generated $BindingsFile and staged $NativeDir\crosspaste_ffi.dll + $NativeBinDir\crosspaste-cli.exe"
