# CrossPaste Windows Shell (`apps/windows`)

Native C# + WinUI 3 shell for CrossPaste Desktop on Windows, wired to `crosspaste-ffi` via pinned UniFFI C# bindings (`uniffi-bindgen-cs`), with full desktop installer (Inno Setup 6), Portable ZIP, Microsoft Store (MSIX), Authenticode signing, and NetSparkleUpdater 3 Ed25519 appcast packaging.

## Pinned Toolchain

| Component | Version |
|---|---|
| `uniffi` (Rust, `crates/crosspaste-ffi`) | `0.32` |
| `uniffi-bindgen-cs` | `v0.12.0+v0.32.0` (`NordSecurity/uniffi-bindgen-cs`) |
| `Microsoft.WindowsAppSDK.WinUI` | `1.8.260803003` (modular WASDK 1.8, aligned with `1.8.260921001`; omits unused ML/AI/Widgets/DWrite) |
| `Microsoft.WindowsAppSDK.Foundation` | `1.8.260803002` (modular WASDK 1.8, aligned with `1.8.260921001`) |
| `Microsoft.Windows.SDK.BuildTools` | `10.0.28000.2957` |
| `Microsoft.Windows.CsWinRT` | `2.3.1` (with `CsWinRTAotOptimizerEnabled=true`) |
| `WindowsSdkPackageVersion` | `10.0.26100.87` |
| .NET SDK | `.NET 10` (`net10.0-windows10.0.26100.0`, minimum runtime OS `10.0.17763.0` / Windows 10 1809+) |

## Prerequisites (Build Host & Runtime)

- **Minimum runtime OS**: Windows 10 version 1809 (`10.0.17763.0`) or Windows 11 (`TargetPlatformMinVersion`)
- Rust toolchain (`cargo`, MSVC target `x86_64-pc-windows-msvc` and/or `aarch64-pc-windows-msvc`)
- .NET 10 SDK (`dotnet`)
- Visual Studio 2022/2026 Build Tools with **Desktop development with C++** (required for Rust MSVC linking and `.NET NativeAOT` builds; for ARM64 cross-builds also install **C++ ARM64 build tools**, component `Microsoft.VisualStudio.Component.VC.Tools.ARM64`)
- **Windows 11 SDK (`10.0.26100.0`)** installed locally (required by `Microsoft.Windows.CsWinRT` 2.3.1 to read `Platforms\UAP\10.0.26100.0\Platform.xml` during WinUI 3 `build`/`publish`, and also provides `makeappx.exe` and `signtool.exe` for MSIX packaging and Authenticode signing)
- Pinned `uniffi-bindgen-cs`:

```powershell
cargo install uniffi-bindgen-cs --git https://github.com/NordSecurity/uniffi-bindgen-cs --tag v0.12.0+v0.32.0 --locked
```

- Optional packaging tools:
  - **Inno Setup 6** (`ISCC.exe`) for building the desktop installer (`CrossPaste-<version>-windows-<arch>-setup.exe`)
  - **Python 3 + OpenSSL** for generating/verifying Ed25519-signed `appcast-windows.xml` and `checksum.txt`

## Build, Test & Package

```powershell
# 1. Generate C# bindings and stage crosspaste_ffi.dll + bin\crosspaste-cli.exe
.\apps\windows\scripts\gen-bindings.ps1 -Profile release -InstallBindgen

# 2. Run unit tests + live crosspaste_ffi.dll FFI smoke test
dotnet test .\apps\windows\tests\CrossPaste.Core.Tests\CrossPaste.Core.Tests.csproj -c Release

# 3. Publish NativeAOT Release WinUI 3 directory (default)
.\apps\windows\scripts\build.ps1 -Configuration Release -Platform x64 -PublishMode NativeAot

# 4. Publish self-contained Release WinUI 3 directory (fallback option)
.\apps\windows\scripts\build.ps1 -Configuration Release -Platform x64 -PublishMode SelfContained

# 5. Build all distributable formats (Portable ZIP + Inno Setup Installer + Store MSIX)
#    with embedded NetSparkle Ed25519 public key and version metadata:
.\apps\windows\scripts\build.ps1 `
  -Configuration Release `
  -Platform x64 `
  -PublishMode NativeAot `
  -Formats All `
  -AppVersion 3.0.0 `
  -Revision 1 `
  -SparklePublicEdKey $env:CROSSPASTE_SPARKLE_PUBLIC_ED_KEY
```

### Distribution Channels & Update Policy

Outputs are written under `apps/windows/dist/`:

| Artifact | Filename | Update Channel |
|---|---|---|
| Published folder | `dist/<mode>-win-<arch>/` | Contains `CrossPaste.exe`, `crosspaste_ffi.dll`, `bin\crosspaste-cli.exe`, `LICENSE` |
| Desktop Installer (Inno Setup 6) | `dist/CrossPaste-<ver>-windows-<arch>-setup.exe` | Embeds `NetSparkle_Ed25519.pub` → **NetSparkleUpdater 3** signed in-app update |
| Portable ZIP | `dist/crosspaste-<ver>-<rev>-windows-<amd64\|arm64>.zip` | Stages WinUI 3 payload under `bin/` (`bin\CrossPaste.exe`, `bin\NetSparkle_Ed25519.pub`) and standalone CLI under `app\bin\crosspaste-cli.exe` to match Kotlin `WindowsZipUpdater.kt` and `CliSymlinkService` `PATH` entries; writable directories use **PortableZip** Ed25519-verified in-place ZIP self-update via `appcast-windows-portable.xml` (read-only/keyless directories stay on **ManualFallback**) |
| Microsoft Store MSIX (per-arch) | `dist/crosspaste-<ver>-store.<x64\|arm64>.msix` | Strips `NetSparkle_Ed25519.pub`, manifest Version `x.y.z.0`, includes `resources.pri`, CLI execution aliases (`crosspaste.exe`, `crosspaste-cli.exe`) & inbound TCP/UDP firewall rules |
| Microsoft Store MSIX Bundle (x64 + ARM64) | `dist/crosspaste-<ver>-store.msixbundle` | Combines `x64` and `ARM64` `.msix` packages via `package-msix-bundle.ps1` (`makeappx.exe bundle /bv x.y.z.0`) for single-submission multi-arch **Microsoft Store** publishing |

> **Version alignment**: `build.ps1` reads the workspace version from the root `Cargo.toml` and refuses mismatched `-AppVersion` values, because the Rust host (`CARGO_PKG_VERSION`) and `NetSparkleUpdater` report the compiled workspace version. Bump `Cargo.toml` before cutting a new release.

## NetSparkle Ed25519 Key & AppCast Generation

```bash
# Generate an Ed25519 keypair (once; keep the private seed in CI secrets)
python3 apps/windows/scripts/generate_appcast.py keygen \
  --private-out sparkle-private.key \
  --public-out NetSparkle_Ed25519.pub

# Sign x64 / ARM64 installers and emit appcast-windows.xml + checksum.txt
python3 apps/windows/scripts/generate_appcast.py generate \
  --version 3.0.0 \
  --full-version 3.0.0.1 \
  --base-url https://oss.crosspaste.com/3.0.0.1 \
  --installer apps/windows/dist/CrossPaste-3.0.0-windows-x64-setup.exe \
  --checksum-extra apps/windows/dist/crosspaste-3.0.0-1-windows-amd64.zip \
  --checksum-extra apps/windows/dist/crosspaste-3.0.0-store.x64.msix \
  --checksum-extra apps/windows/dist/crosspaste-3.0.0-store.arm64.msix \
  --checksum-extra apps/windows/dist/crosspaste-3.0.0-store.msixbundle \
  --private-key sparkle-private.key \
  --output apps/windows/dist/appcast-windows.xml \
  --checksum-out apps/windows/dist/checksum.txt

# Sign x64 / ARM64 portable ZIPs and emit appcast-windows-portable.xml
python3 apps/windows/scripts/generate_appcast.py generate \
  --kind portable \
  --version 3.0.0 \
  --full-version 3.0.0.1 \
  --base-url https://oss.crosspaste.com/3.0.0.1 \
  --installer apps/windows/dist/crosspaste-3.0.0-1-windows-amd64.zip \
  --private-key sparkle-private.key \
  --output apps/windows/dist/appcast-windows-portable.xml

# Verify XML structure, file sizes, and Ed25519 signatures
python3 apps/windows/scripts/generate_appcast.py verify \
  --appcast apps/windows/dist/appcast-windows.xml \
  --public-key NetSparkle_Ed25519.pub \
  --artifacts-dir apps/windows/dist
python3 apps/windows/scripts/generate_appcast.py verify \
  --kind portable \
  --appcast apps/windows/dist/appcast-windows-portable.xml \
  --public-key NetSparkle_Ed25519.pub \
  --artifacts-dir apps/windows/dist
```

## Authenticode Signing & Verification

Set either Certum SimplySign Cloud credentials (`CROSSPASTE_CERTUM_EMAIL`, `CROSSPASTE_CERTUM_TOTP_SECRET` — Base32 seed or `otpauth://` URI — and `CROSSPASTE_JSIGN_JAR_PATH`, plus optional `CROSSPASTE_CERTUM_CARD` / `CROSSPASTE_CERTUM_ALIAS`) or traditional `signtool` credentials (`CROSSPASTE_SIGN_CERT_PATH` + `CROSSPASTE_SIGN_CERT_PASSWORD`, or `CROSSPASTE_SIGN_CERT_SHA1`), with optional `CROSSPASTE_TIMESTAMP_URL` (defaults to `http://time.certum.pl` for Certum Cloud and `http://timestamp.digicert.com` for `signtool`), and pass `-Sign` to `build.ps1` (or invoke `apps/windows/scripts/sign-binaries.ps1` directly). When signing is enabled, Inno Setup compiles with `SignedUninstaller=yes` and invokes `sign-binaries.ps1` for both the uninstaller (`unins000.exe`) and the setup executable. Store MSIX packages are intentionally left unsigned so Microsoft Store signs them on submission; for local sideloading, pass a dedicated MSIX certificate matching the manifest `Publisher` via `-MsixSignCertPath` / `CROSSPASTE_MSIX_SIGN_CERT_PATH` (or use `verify-package.ps1 -TestMsixSideload` with an ephemeral certificate on an isolated test machine).

Run automated static + runtime smoke + silent installer lifecycle verification on a **clean/isolated Windows test environment** (note: `-TestInstallerLifecycle` refuses to run if an existing per-user CrossPaste installation or `crosspaste://` / `Run` registration is present, so it never clobbers a developer's installed copy):

```powershell
# Combine x64 + ARM64 Store MSIX packages into a single multi-arch .msixbundle
.\apps\windows\scripts\package-msix-bundle.ps1 `
  -MsixPaths @(
    ".\apps\windows\dist\crosspaste-3.0.0-store.x64.msix",
    ".\apps\windows\dist\crosspaste-3.0.0-store.arm64.msix"
  ) `
  -Version 3.0.0 `
  -OutputPath .\apps\windows\dist\crosspaste-3.0.0-store.msixbundle `
  -StoreRevision 0

.\apps\windows\scripts\verify-package.ps1 `
  -PublishDir .\apps\windows\dist\nativeaot-win-x64 `
  -Platform x64 `
  -Version 3.0.0 `
  -Revision 1 `
  -PortableZipPath .\apps\windows\dist\crosspaste-3.0.0-1-windows-amd64.zip `
  -InstallerPath .\apps\windows\dist\CrossPaste-3.0.0-windows-x64-setup.exe `
  -MsixPath .\apps\windows\dist\crosspaste-3.0.0-store.x64.msix `
  -MsixBundlePath .\apps\windows\dist\crosspaste-3.0.0-store.msixbundle `
  -AppcastPath .\apps\windows\dist\appcast-windows.xml `
  -ExpectSparklePublicKey `
  -RunSmoke `
  -TestInstallerLifecycle `
  -TestMsixSideload
```

## GitHub Actions Workflows (Manual Dispatch Only)

Per `CLAUDE.md`, Windows runners are never triggered automatically on `push` or `pull_request`:

- `.github/workflows/windows-prototype.yml`: quick FFI + `SelfContained` / `NativeAot` prototype build check
- `.github/workflows/windows-release.yml`: full x64 + ARM64 release packaging (`PortableZip`, Inno Setup `.exe`, per-arch Store `.msix`, and combined `x64 + ARM64` `.msixbundle`), optional Authenticode signing, silent installer E2E check, and signed `appcast-windows.xml` + `checksum.txt` bundle
- `.github/workflows/windows-msstore-publish.yml`: multi-arch (`x64 + ARM64`) `.msixbundle` Microsoft Store submission via `apps/windows/scripts/publish-msstore.sh`

## Clean Target Machine Verification Checklist

Per `docs/rewrite/ui-architecture.md`, verify both `selfcontained-win-x64` and `nativeaot-win-x64` builds on a clean Windows machine:

1. **Rust DLL loading**: launch `CrossPaste.exe` directly from the published folder (no Visual Studio or .NET runtime pre-installed) and confirm `crosspaste_ffi.dll` loads without missing-DLL errors.
2. **Lifecycle & single-instance lock**: launch a second instance and confirm the `AlreadyRunning` diagnostic appears; quit from the tray menu and confirm relaunch succeeds (`app.lock` released).
3. **Async commands & callback delivery/cancellation**: type in the search box to exercise monotonic generation tracking, close/reopen the panel with `Alt+Shift+V` and `Esc` to verify `HistoryListener` subscription cancellation and re-attachment without stale callbacks or crashes.
4. **Panel focus restoration**: focus Notepad or another app, press `Alt+Shift+V`, press `Esc`, and confirm focus returns to the previous window.
5. **Installer & NetSparkle update loop**: install via `CrossPaste-<ver>-windows-x64-setup.exe`, confirm Start Menu shortcut, `crosspaste://` protocol, autostart `--minimize` entry, CLI `PATH` registration, and clean uninstall without deleting user clipboard data.
6. **Footprint comparison**: record published folder size, cold startup time, and idle/panel-open working set for both `SelfContained` and `NativeAot` builds before committing to NativeAOT.
