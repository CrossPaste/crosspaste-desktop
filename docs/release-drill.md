# Pre-Cutover `native-preview` 3-Platform Release Drill Runbook

This runbook captures the end-to-end pre-cutover verification drill tracked in [#163](https://github.com/CrossPaste/crosspaste-native-desktop/issues/163). It exercises real signed 3-platform packaging, isolated OSS staging/publishing, rollback, in-place Kotlin `2.3.x -> Native 3.0.0` upgrades, native `3.0.0.1 -> 3.0.0.2` self-updates, and the remaining real-device acceptance matrix **without exposing anything to live Kotlin production users**.

For architecture and production cutover rules, see [release.md](release.md).

---

## 1. Production Safety & User-Zero-Impact Guarantees

Running this drill does **not** publish a release to users and does **not** touch live Kotlin production infrastructure:

| Surface | Live Kotlin Production | `native-preview` Drill | Touches Live Users? |
|---|---|---|---|
| Workflow triggers | Manual / production repo | `workflow_dispatch` only (never on `push` / `tag`) | No |
| GitHub Releases / Tags | Public release page | **Not created** — artifacts stay inside Actions run artifacts | No |
| Versioned download archive | `oss://crosspaste-desktop/<ver>/` | `oss://crosspaste-desktop/native-releases/<ver>/` | No |
| Staged update site | `oss://crosspaste-desktop/site-staging/<ver>/` | `oss://crosspaste-desktop/site-staging-native/<ver>/` | No |
| Live update feeds & repos | `https://oss.crosspaste.com/site/` | `https://oss.crosspaste.com/site-native/` | No |
| Alibaba Cloud DCDN refresh | `site/` | `site-native/` only | No |
| Apple Developer ID notarization | Gatekeeper ticket only | Gatekeeper ticket only (not App Store) | No |
| Installed desktop auto-updaters | Poll `site/` by default | Poll `site-native/` (or local loopback for legacy Kotlin Portable ZIP) **only** when test overrides / preview repos are configured explicitly | No |

### Hard Guardrails During the Drill

1. **Do NOT dispatch `.github/workflows/windows-msstore-publish.yml`.** That workflow submits directly to Microsoft Partner Center. To verify MSIX upgrades during the drill, download the unsigned Store `.msix` from `windows-release.yml`, sign it locally with a test-machine-trusted certificate matching `AppxManifest` `Publisher`, and sideload it locally (or use a private Partner Center Package Flight only when ready).
2. **Do NOT create a GitHub Release or release tag.**
3. **Keep `channel=native-preview`** on both `stage-release.yml` and `publish-release.yml`. Switching to `channel=production` is blocked unless you explicitly type `STAGE-PRODUCTION` or `PUBLISH-PRODUCTION-SITE` in `confirm_production`.
4. **Stage 1 writes zero bytes to OSS.** You can validate all three signed platform builds and full unified staging (`upload_to_oss=false`) before touching OSS at all.

---

## 2. Secrets Configuration Matrix

Configure secrets on `CrossPaste/crosspaste-native-desktop` in two tiers (verify current state with `gh secret list`):

### Tier A — Required for Stage 1 (Zero-OSS Signed Packaging & Dry-Run Staging)

| Platform | Secret Name | Purpose / Notes |
|---|---|---|
| macOS | `DEVELOPER_ID_APPLICATION` | Base64 Developer ID Application `.p12` certificate (reused from `crosspaste-desktop`) |
| macOS | `APPLE_ASP` | Password for `DEVELOPER_ID_APPLICATION` `.p12` (reused) |
| macOS | `AUTH_KEY` | App Store Connect API `.p8` key for `xcrun notarytool` (reused) |
| macOS | `KEY_ID` | App Store Connect API Key ID (reused) |
| macOS | `ISSUER_ID` | App Store Connect API Issuer ID (reused) |
| macOS | `MACOS_SPARKLE_PRIVATE_ED_KEY` | Sparkle 2 Ed25519 private key for signing `appcast-macos.xml` |
| macOS | `MACOS_SPARKLE_PUBLIC_ED_KEY` | Optional override matching `MACOS_SPARKLE_PRIVATE_ED_KEY` |
| macOS | `LEGACY_CONVEYOR_SPARKLE_PRIVATE_ED_KEY` | Exported 96-byte Conveyor `sparkle.key` (`conveyor keys export`) so existing macOS `2.3.x` Conveyor installs accept `appcast-{aarch64,amd64}.rss` |
| macOS | `LEGACY_CONVEYOR_SPARKLE_PUBLIC_ED_KEY` | Optional guard (Variable or Secret) pinned to production `2.3.x` `SUPublicEDKey` so CI fails fast if the legacy private key is misconfigured |
| Windows | `WINDOWS_SPARKLE_PRIVATE_ED_KEY` | Ed25519 private key for `appcast-windows.xml` & `appcast-windows-portable.xml` |
| Windows | `WINDOWS_SPARKLE_PUBLIC_ED_KEY` | Matching Ed25519 public key embedded into native binaries (`NetSparkle_Ed25519.pub`) |
| Windows | `WINDOWS_CERTUM_EMAIL` | Certum SimplySign account email for cloud Authenticode signing via pinned `CrossPaste/jsign` (`jsign.jar`) for desktop EXE / DLL / Inno Setup installer (Store MSIX stays unsigned for Microsoft Store signing) |
| Windows | `WINDOWS_CERTUM_TOTP_SECRET` | Base32 TOTP seed (or `otpauth://` URI) from the Certum SimplySign activation QR code (required together with `WINDOWS_CERTUM_EMAIL`) |
| Windows | `WINDOWS_CERTUM_CARD` | Optional 16-digit Certum virtual card number when the account holds multiple cards |
| Windows | `WINDOWS_CERTUM_ALIAS` | Optional certificate common name or SHA-1 fingerprint when the card holds multiple certificates |
| Windows | `WINDOWS_SIGN_PFX_BASE64` | Alternative Authenticode `.pfx` certificate (Base64) if not using Certum SimplySign Cloud (mutually exclusive with `WINDOWS_CERTUM_*`) |
| Windows | `WINDOWS_SIGN_CERT_PASSWORD` | Password for `WINDOWS_SIGN_PFX_BASE64` |
| Windows | `WINDOWS_TIMESTAMP_URL` | Optional RFC 3161 timestamp server URL override (defaults to `http://time.certum.pl` for Certum Cloud) |
| Linux | `APT_SIGNING_KEY` | ASCII-armored GPG private key for signing Debian/Ubuntu `dists/stable/InRelease` / `Release.gpg` |
| Linux | `LEGACY_CONVEYOR_APT_SIGNING_KEY` | Exported Conveyor `gpg.key` (ASCII-armored or Base64 binary from `conveyor keys export`) for signing the legacy flat APT migration bridge (`debian/InRelease`, `debian/Packages*`) so existing Debian/Ubuntu `2.3.x` installs upgrade seamlessly via `apt upgrade` |
| Linux | `LEGACY_CONVEYOR_APT_KEY_FINGERPRINT` | Optional 40-hex GPG fingerprint guard (Variable or Secret) pinned to production `2.3.x` `/etc/apt/trusted.gpg.d/crosspaste.asc` so CI fails fast if the legacy APT key is misconfigured |
| Linux | `RPM_SIGNING_KEY` | ASCII-armored GPG private key for signing `.rpm` packages and `repomd.xml.asc` (reused) |

### Tier B — Required for Stage 2 (Isolated `native-preview` OSS Upload & Publish)

| Scope | Secret Name | Purpose / Notes |
|---|---|---|
| OSS + DCDN | `ALIYUN_ACCESSKEY_ID` | Alibaba Cloud access key ID for `oss://crosspaste-desktop` & DCDN refresh (reused) |
| OSS + DCDN | `ALIYUN_ACCESSKEY_SECRET` | Alibaba Cloud access key secret (reused) |

### Deferred Until Formal Cutover (Do NOT Trigger During Drill)

Used only by `.github/workflows/windows-msstore-publish.yml` (requires GitHub Environment `msstore-publish` restricted to `main`):
- Reused as-is from `CrossPaste/crosspaste-desktop`: `WINDOWS_STORE_ID`, `WINDOWS_TENANT_ID`, `WINDOWS_CLIENT_ID`, `WINDOWS_CLIENT_SECRET`
- Preferred `MSSTORE_*` overrides (optional; workflow falls back to the legacy `WINDOWS_*` secrets above) and new Seller ID:
  - `MSSTORE_TENANT_ID` (falls back to `WINDOWS_TENANT_ID`)
  - `MSSTORE_CLIENT_ID` (falls back to `WINDOWS_CLIENT_ID`)
  - `MSSTORE_CLIENT_SECRET` (falls back to `WINDOWS_CLIENT_SECRET`)
  - **New**: `MSSTORE_SELLER_ID` (falls back to `WINDOWS_SELLER_ID`; Partner Center Seller ID, not present in the legacy Kotlin repo secrets)

---

## 3. Stage 1 — Zero-OSS Signed 3-Platform Build & Dry-Run Audit (`3.0.0.1`)

This stage validates real code signing, Apple notarization, Sparkle/NetSparkle Ed25519 feeds, signed APT/DNF repositories, and unified staging assembly **without uploading anything to OSS**.

### 3.1 Dispatch the 3 Platform Packaging Workflows (`3.0.0.1`)

```bash
VER="3.0.0"
REV="1"
FULL_VER="${VER}.${REV}"
PREVIEW_DL_URL="https://oss.crosspaste.com/native-releases/${FULL_VER}"

# 1. macOS Universal signed + notarized + Sparkle 2 + legacy Conveyor RSS
gh workflow run macos-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f arch_mode=universal \
  -f download_base_url="${PREVIEW_DL_URL}" \
  -f emit_legacy_rss=true \
  -f notarize=true

# 2. Windows x64 + ARM64 signed Portable ZIP + Inno Setup installers + unsigned Store MSIX / multi-arch .msixbundle + appcasts
gh workflow run windows-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f publish_mode=SelfContained \
  -f build_arm64=true \
  -f download_base_url="${PREVIEW_DL_URL}" \
  -f run_installer_e2e=true

# 3. Linux x64 + ARM64 signed DEB/RPM + signed APT/DNF repos pointing at site-native/
gh workflow run linux-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f build_arm64=true \
  -f apt_repo_url="https://oss.crosspaste.com/site-native/debian" \
  -f rpm_repo_url="https://oss.crosspaste.com/site-native/rpm/"
```

Wait for all three runs to succeed and record their GitHub Actions run IDs:

```bash
gh run list --workflow macos-release.yml --limit 3
gh run list --workflow windows-release.yml --limit 3
gh run list --workflow linux-release.yml --limit 3
```

### 3.2 Run Unified Staging Dry-Run (`upload_to_oss=false`)

```bash
MACOS_RUN="<macos-rev1-run-id>"
WINDOWS_RUN="<windows-rev1-run-id>"
LINUX_RUN="<linux-rev1-run-id>"

gh workflow run stage-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f channel=native-preview \
  -f macos_run_id="${MACOS_RUN}" \
  -f windows_run_id="${WINDOWS_RUN}" \
  -f linux_run_id="${LINUX_RUN}" \
  -f upload_to_oss=false
```

Confirm the newly created run ID from `gh run list --workflow stage-release.yml --limit 3` (or the GitHub Actions UI), then wait for that exact run to finish:

```bash
STAGE_DRY_RUN_ID="<stage-dry-run-id>"
gh run watch "${STAGE_DRY_RUN_ID}" --exit-status
```

### 3.3 Stage 1 Audit Checklist

Download the `release-staging-native-preview-3.0.0.1` artifact from `${STAGE_DRY_RUN_ID}` and verify:

- [ ] `macos-release.yml`: Developer ID signing, `xcrun notarytool` notarization, `stapler`, and `spctl` succeeded; `appcast-macos.xml`, `appcast-aarch64.rss`, and `appcast-amd64.rss` all reference `https://oss.crosspaste.com/native-releases/3.0.0.1/...` and carry valid Ed25519 signatures.
- [ ] `windows-release.yml`: Desktop Authenticode signatures applied to `CrossPaste.exe`, `crosspaste-cli.exe`, `crosspaste_ffi.dll`, and `CrossPaste-3.0.0-windows-{x64,arm64}-setup.exe`; silent Inno Setup install/uninstall E2E passed on x64; `appcast-windows.xml`, `appcast-windows-portable.xml`, `crosspaste-3.0.0-1-windows-{amd64,arm64}.zip`, and `CrossPaste-3.0.0-windows-{x64,arm64}-setup.exe` carry valid Ed25519 signatures; `crosspaste-3.0.0-store.msixbundle` (and per-arch `crosspaste-3.0.0-store.{x64,arm64}.msix`) are present in `checksum.txt` and **intentionally left unsigned** (for Microsoft Store signing; `apps/windows/scripts/build.ps1` only signs MSIX when a separate MSIX certificate matching `AppxManifest` `Publisher` is provided).
- [ ] `linux-release.yml`: `.deb`, `.rpm`, `.tar.gz`, `.AppImage` built for `amd64` + `arm64`; APT `dists/stable/InRelease` / `Release.gpg` and DNF `repodata/repomd.xml.asc` signed with `APT_SIGNING_KEY` / `RPM_SIGNING_KEY`, and embedded repo configs point at `site-native/`.
- [ ] `stage-release.yml` dry-run: `release/checksum.txt`, `site-staging/meta/metadata.properties`, and `site-staging/meta/manifest.json` (`channel == "native-preview"`, all 3 platforms listed) pass `assemble_release.py verify-staging`.

---

## 4. Stage 2 — Stage & Publish Baseline `3.0.0.1` to `site-native/`

Only proceed after Stage 1 passes cleanly and Tier B OSS secrets are configured.

### 4.1 Pre-Flight Check: Preserve Legacy Kotlin Production Rollback Snapshot

Before uploading anything, verify both:
1. Production `site/metadata.properties` is currently serving Kotlin `2.3.x`.
2. The latest Kotlin staged snapshot (`site-staging/2.3.x.<rev>/staging-complete` and `meta/metadata.properties`) is intact on OSS so future production cutover has instant `allow_legacy_rollback=true` safety.

```bash
# Record live production metadata before the drill
curl -fsSL https://oss.crosspaste.com/site/metadata.properties
```

### 4.2 Stage `3.0.0.1` to OSS and Wait for Completion

```bash
# Assumes VER, REV, FULL_VER, MACOS_RUN, WINDOWS_RUN, LINUX_RUN are set for this revision
gh workflow run stage-release.yml \
  -f version="${VER}" \
  -f revision="${REV}" \
  -f channel=native-preview \
  -f macos_run_id="${MACOS_RUN}" \
  -f windows_run_id="${WINDOWS_RUN}" \
  -f linux_run_id="${LINUX_RUN}" \
  -f upload_to_oss=true
```

Confirm the newly created run ID from `gh run list --workflow stage-release.yml --limit 3` (matching this dispatch timestamp), then wait for it to succeed before publishing:

```bash
STAGE_RUN_ID="<stage-upload-run-id>"
gh run watch "${STAGE_RUN_ID}" --exit-status
```

### 4.3 Publish `3.0.0.1` to `site-native/` and Wait for Completion

Only run this after `gh run watch "${STAGE_RUN_ID}" --exit-status` succeeds (`staging-complete` is written last by `stage-release.yml`):

```bash
gh workflow run publish-release.yml \
  -f full_version="${FULL_VER}" \
  -f channel=native-preview \
  -f refresh_cdn=true
```

Confirm the newly created run ID from `gh run list --workflow publish-release.yml --limit 3`, then wait for it to succeed before verifying the live site:

```bash
PUBLISH_RUN_ID="<publish-run-id>"
gh run watch "${PUBLISH_RUN_ID}" --exit-status
```

### 4.4 Verify Live `site-native/` (`3.0.0.1`) & Unchanged Production `site/`

Run only after `PUBLISH_RUN_ID` succeeds:

```bash
# Verify preview endpoints are live (note APT InRelease lives under debian/dists/stable/)
curl -fsSL https://oss.crosspaste.com/site-native/metadata.properties
curl -fsSI https://oss.crosspaste.com/site-native/appcast-macos.xml
curl -fsSI https://oss.crosspaste.com/site-native/appcast-aarch64.rss
curl -fsSI https://oss.crosspaste.com/site-native/appcast-amd64.rss
curl -fsSI https://oss.crosspaste.com/site-native/appcast-windows.xml
curl -fsSI https://oss.crosspaste.com/site-native/appcast-windows-portable.xml
curl -fsSI https://oss.crosspaste.com/site-native/debian/dists/stable/InRelease
curl -fsSI https://oss.crosspaste.com/site-native/rpm/repodata/repomd.xml.asc

# Confirm live Kotlin production metadata is byte-for-byte unchanged
curl -fsSL https://oss.crosspaste.com/site/metadata.properties
```

---

## 5. Stage 3A — Real-Machine Kotlin `2.3.x -> Native 3.0.0.1` In-Place Upgrades & Baseline Installs

Execute **all of Section 5 while `site-native/` is still serving `3.0.0.1`**, before building and publishing `3.0.0.2`. Back up each test machine's user data directory before running upgrade checks.

### 5.1 macOS (Apple Silicon & Intel) — Conveyor `2.3.x -> 3.0.0.1`

- [ ] Starting from installed Kotlin `2.3.x` (Conveyor build), point Sparkle at `https://oss.crosspaste.com/site-native/appcast-aarch64.rss` (Apple Silicon) / `https://oss.crosspaste.com/site-native/appcast-amd64.rss` (Intel) and run in-place upgrade to `3.0.0.1`.
- [ ] Verify `spctl -a -vv /Applications/CrossPaste.app` passes Gatekeeper notarization without quarantine warnings.
- [ ] Verify existing history, `appConfig.json`, Keychain identity (`appInstanceId` unchanged, paired devices remain `CONNECTED` without re-pairing), and launch-at-login setting are preserved.

### 5.2 Windows Portable ZIP — Kotlin `2.3.x -> 3.0.0.1` via Loopback Preview Source

Released Kotlin `2.3.2` (`PRODUCTION`) builds in `WindowsZipUpdater.kt` only accept a **loopback** base URL override (`http://127.0.0.1:<port>` or `http://localhost:<port>`) and expect `metadata.properties`, `checksum.txt`, and `crosspaste-<ver>-<rev>-windows-amd64.zip` under that **single** base URL (whereas `site-native/` and `native-releases/3.0.0.1/` live under two separate OSS prefixes).

1. On the Windows test machine, assemble one local folder containing all three files from the `3.0.0.1` preview snapshot and serve it on loopback:
   ```powershell
   $PreviewDir = "C:\temp\crosspaste-preview-3.0.0.1"
   New-Item -ItemType Directory -Force -Path $PreviewDir | Out-Null
   Invoke-WebRequest "https://oss.crosspaste.com/site-native/metadata.properties" `
     -OutFile "$PreviewDir\metadata.properties"
   Invoke-WebRequest "https://oss.crosspaste.com/native-releases/3.0.0.1/checksum.txt" `
     -OutFile "$PreviewDir\checksum.txt"
   Invoke-WebRequest "https://oss.crosspaste.com/native-releases/3.0.0.1/crosspaste-3.0.0-1-windows-amd64.zip" `
     -OutFile "$PreviewDir\crosspaste-3.0.0-1-windows-amd64.zip"

   python -m http.server 18080 --bind 127.0.0.1 --directory $PreviewDir
   ```
2. Launch the existing Kotlin `2.3.x` Portable ZIP installation directly from PowerShell via `<install_dir>\bin\CrossPaste.exe` pointed at that loopback server (`WindowsZipUpdater.kt` checks `System.getProperty("crosspaste.update.base.url")` first and falls back to `CROSSPASTE_UPDATE_BASE_URL`; setting `JAVA_TOOL_OPTIONS` as well ensures the JVM system property is picked up even if the native launcher does not forward custom environment variables):
   ```powershell
   $env:CROSSPASTE_UPDATE_BASE_URL = "http://127.0.0.1:18080"
   $env:JAVA_TOOL_OPTIONS = "-Dcrosspaste.update.base.url=http://127.0.0.1:18080"
   & "C:\path\to\KotlinCrossPaste\bin\CrossPaste.exe"
   ```
3. Verify:
   - [ ] `WindowsZipUpdater.kt` detects `3.0.0` (`3.0.0.1`), downloads and SHA-256 verifies `crosspaste-3.0.0-1-windows-amd64.zip`, replaces the install directory, and relaunches into native `bin\CrossPaste.exe`.
   - [ ] Desktop/taskbar shortcuts, autostart, `<install_dir>\app\bin` user `PATH` (`crosspaste-cli.exe`), DPAPI keys, history, and paired devices are preserved.

### 5.3 Windows Inno Setup (`3.0.0.1`) & Locally Signed Sideloaded Store MSIX

- [ ] Download and install `CrossPaste-3.0.0-windows-x64-setup.exe` (`3.0.0.1`, Authenticode publisher verified) to establish the `3.0.0.1` Inno baseline for Section 6.2.
- [ ] **MSIX / MSIX Bundle sideload upgrade check** (`crosspaste-3.0.0-store.msixbundle` and per-arch `.msix` packages from `windows-release.yml` are intentionally unsigned for Store signing and cannot be installed with `Add-AppxPackage` until signed; only the outer `.msixbundle` needs signing for local sideload testing):
  1. On the Windows test machine (x64 or ARM64), sign the downloaded `crosspaste-3.0.0-store.msixbundle` with a test-machine-trusted certificate (installed in `LocalMachine\TrustedPeople` / `LocalMachine\Root`) whose `Subject` matches the package `AppxManifest.xml` `Publisher` exactly:
     ```powershell
     & .\apps\windows\scripts\sign-binaries.ps1 `
       -Files @("C:\path\to\crosspaste-3.0.0-store.msixbundle") `
       -CertPath "C:\path\to\msix-sideload-test.pfx" `
       -CertPassword "<pfx-password>"
     ```
  2. Sideload with `Add-AppxPackage C:\path\to\crosspaste-3.0.0-store.msixbundle` (note: an in-place upgrade over a real Microsoft Store-signed Kotlin `2.3.x` install requires matching Store signature, so validate real Store-to-Store upgrade and side-by-side x64/ARM64 selection via a private Partner Center Package Flight when ready; local sideload verifies bundle architecture selection, MSIX manifest, identity, DPAPI data directory compatibility, and runtime launch).

### 5.4 Linux APT & DNF — Kotlin `2.3.x -> 3.0.0.1`

- [ ] **Debian / Ubuntu (`apt upgrade`)**: On a test machine with Kotlin `2.3.x` `.deb` installed (whose `/etc/apt/sources.list.d/crosspaste.sources` has `URIs: https://oss.crosspaste.com/site/`, `Suites: debian/`, `Signed-By: /etc/apt/trusted.gpg.d/crosspaste.asc`), temporarily switch ONLY `URIs:` to `https://oss.crosspaste.com/site-native/` (keeping `Suites: debian/` and `Signed-By: /etc/apt/trusted.gpg.d/crosspaste.asc` untouched when `LEGACY_CONVEYOR_APT_SIGNING_KEY` is configured). Run `sudo apt update && sudo apt upgrade` and verify:
  - Legacy flat APT GPG signature verification succeeds against `/etc/apt/trusted.gpg.d/crosspaste.asc`;
  - Upgrading replaces `/etc/apt/sources.list.d/crosspaste.sources` with the new `dists/stable` config (`Signed-By: /usr/share/keyrings/crosspaste-archive-keyring.gpg`) and removes obsolete `/etc/apt/trusted.gpg.d/crosspaste.asc`;
  - History, paired devices, `secure.data` (`0600`) when present, and autostart are preserved.
- [ ] **Fedora / EL9 (`dnf upgrade`)**: On a test machine with Kotlin `2.3.x` `.rpm` installed, point `/etc/yum.repos.d/crosspaste.repo` at `baseurl=https://oss.crosspaste.com/site-native/rpm/` with `gpgkey=https://oss.crosspaste.com/site-native/rpm/RPM-GPG-KEY-CrossPaste` (`gpgcheck=1`, `repo_gpgcheck=1`), run `sudo dnf upgrade crosspaste`, and verify RPM signature check, history, paired devices, and autostart.

---

## 6. Stage 3B — Publish `3.0.0.2`, Verify Native Self-Updates, Then Roll Back to `3.0.0.1`

Run this stage only after Section 5 has upgraded test machines onto `3.0.0.1`.

### 6.1 Build, Stage, and Publish `3.0.0.2`

1. Dispatch all three packaging workflows again with `REV="2"`:
   ```bash
   VER="3.0.0"
   REV="2"
   FULL_VER="${VER}.${REV}"
   PREVIEW_DL_URL="https://oss.crosspaste.com/native-releases/${FULL_VER}"

   gh workflow run macos-release.yml \
     -f version="${VER}" -f revision="${REV}" -f arch_mode=universal \
     -f download_base_url="${PREVIEW_DL_URL}" -f emit_legacy_rss=true -f notarize=true

   gh workflow run windows-release.yml \
     -f version="${VER}" -f revision="${REV}" -f publish_mode=SelfContained \
     -f build_arm64=true -f download_base_url="${PREVIEW_DL_URL}" -f run_installer_e2e=true

   gh workflow run linux-release.yml \
     -f version="${VER}" -f revision="${REV}" -f build_arm64=true \
     -f apt_repo_url="https://oss.crosspaste.com/site-native/debian" \
     -f rpm_repo_url="https://oss.crosspaste.com/site-native/rpm/"
   ```
2. Wait for all three `revision=2` builds to succeed and record the **new** run IDs into `MACOS_RUN`, `WINDOWS_RUN`, and `LINUX_RUN` (do **not** reuse `revision=1` run IDs).
3. Run Sections 4.2, 4.3, and 4.4 with `VER="3.0.0"`, `REV="2"`, `FULL_VER="3.0.0.2"`, and the three new `revision=2` run IDs. Confirm `https://oss.crosspaste.com/site-native/metadata.properties` now serves `3.0.0.2`.

### 6.2 Verify Native `3.0.0.1 -> 3.0.0.2` Self-Updates

- [ ] **macOS Sparkle 2**:
  ```bash
  CROSSPASTE_SPARKLE_APPCAST_URL="https://oss.crosspaste.com/site-native/appcast-macos.xml" \
    /Applications/CrossPaste.app/Contents/MacOS/CrossPaste
  ```
- [ ] **Windows Portable ZIP (Ed25519-signed in-place self-update)**:
  ```powershell
  $env:CROSSPASTE_SPARKLE_APPCAST_URL = "https://oss.crosspaste.com/site-native/appcast-windows-portable.xml"
  & "C:\path\to\CrossPaste\bin\CrossPaste.exe"
  ```
- [ ] **Windows Inno Setup (NetSparkle 3 update + clean uninstall)**:
  ```powershell
  $env:CROSSPASTE_SPARKLE_APPCAST_URL = "https://oss.crosspaste.com/site-native/appcast-windows.xml"
  & "$env:LOCALAPPDATA\Programs\CrossPaste\CrossPaste.exe"
  ```
  After confirming update to `3.0.0.2`, run uninstaller and verify clean uninstall.
- [ ] **Linux APT & DNF revision upgrade (`3.0.0-1 -> 3.0.0-2`)**:
  > Note: The in-app `metadata.properties` updater compares SemVer `app.version` only (`3.0.0` vs `3.0.0` returns `has_update=false`), so a revision-only bump (`3.0.0.1 -> 3.0.0.2`) will **not** show an in-app update banner. Verify `3.0.0-2` availability and upgrade through the system package manager instead:
  - **Debian / Ubuntu**:
    ```bash
    sudo apt update && apt-cache policy crosspaste   # confirm Candidate: 3.0.0-2
    sudo apt upgrade
    ```
  - **Fedora / EL9**:
    ```bash
    sudo dnf --refresh list --showduplicates crosspaste   # confirm 3.0.0-2 is listed
    sudo dnf upgrade crosspaste
    ```

### 6.3 Verify Atomic Rollback of `site-native/` Back to `3.0.0.1`

```bash
gh workflow run publish-release.yml \
  -f full_version="3.0.0.1" \
  -f channel=native-preview \
  -f refresh_cdn=true
```

Confirm the newly created rollback run ID from `gh run list --workflow publish-release.yml --limit 3`, then wait for it to succeed before checking the live endpoints:

```bash
ROLLBACK_RUN_ID="<rollback-run-id>"
gh run watch "${ROLLBACK_RUN_ID}" --exit-status

# Confirm site-native/ reverted cleanly to 3.0.0.1 and production site/ is still untouched
curl -fsSL https://oss.crosspaste.com/site-native/metadata.properties
curl -fsSL https://oss.crosspaste.com/site/metadata.properties
```

---

## 7. Stage 4 — Remaining Real-Device Acceptance (No Release Pipeline Needed)

These items from `#163` are independent of OSS/signing and can be executed at any time on local builds:

### 7.1 Physical iOS `2.3.1+` ↔ Native `3.0.0` Interop

- [ ] Mutual LAN mDNS discovery (`_crosspasteService._tcp`).
- [ ] Pairing v3 (SPAKE2) in both roles (Desktop initiator → iOS acceptor, and iOS initiator → Desktop acceptor), verifying immediate `CONNECTED` state and initial history pull.
- [ ] Encrypted bidirectional sync (`enableEncryptSync=true`) across UTF-8/CJK/emoji text, URLs, images, and multi-file payloads (>1 MiB chunked transfer, SHA-256 verified).
- [ ] Offline backfill after disconnect/reconnect and bidirectional device removal (`notify_remove`).

### 7.2 Linux GNOME Wayland & Pure X11 Sessions

KDE Plasma Wayland + XWayland (2026-12-08) and GNOME Wayland + Pure X11 (2026-12-11) have all been verified on physical Ubuntu 24.04 (`docs/rewrite/verification.md`):

- [x] **GNOME Wayland**: Clipboard capture/write (`zwlr-data-control-v1` → XWayland X11 `XFixes` fallback, including native Wayland GTK4 copies via Mutter bridge), Search & Main window focus/dismiss, AppIndicator tray menu, global shortcuts (`xdg-desktop-portal` GlobalShortcuts graceful degradation on GNOME 46), paste simulation / clipboard fallback, HiDPI scaling (`1.0 → 2.0 → 1.0`), CJK IME (`ibus-libpinyin`).
- [x] **Pure X11**: Clipboard capture/write (`x11rb` XFixes), `XTEST` auto-paste with `_NET_ACTIVE_WINDOW` focus restoration (and `conn.sync()` fix preventing stuck `Ctrl+V` keys), global hotkey grabs & `BadAccess` conflict detection, AppIndicator tray menu, HiDPI scaling (`1.0 → 2.0 → 1.0`), CJK IME (`ibus-libpinyin`).

### 7.3 Explicit Scope Exclusion: Chrome / Browser Extension

Per [REWRITE.md](REWRITE.md#first-release-scope), [rewrite/plan.md](rewrite/plan.md#decisions), and [rewrite/after-migration.md](rewrite/after-migration.md), **Chrome / browser extension interoperability is NOT required for the 3.0.0 first release** (its production build caps pairing at v2 and browser-extension LAN sync / native-messaging cooperation is deferred to post-first-release). Browser extension real-device verification is therefore intentionally excluded from this 3.0.0 drill gate.

---

## 8. Drill Sign-Off

When Stages 1–4 above are verified:

1. Append dated evidence (versions, artifact sizes, upgrade paths, rollback check, and interop results) to [docs/rewrite/verification.md](rewrite/verification.md).
2. Check off the corresponding items in [docs/release.md](release.md#kotlin-2x--native-300-direct-upgrade-pre-cutover-checklist) and close [#163](https://github.com/CrossPaste/crosspaste-native-desktop/issues/163) with a closing note recording that Chrome / browser extension verification is waived for 3.0.0 per [REWRITE.md](REWRITE.md#first-release-scope).
3. Keep `channel=native-preview` until you explicitly decide to run the production cutover procedure in [docs/release.md](release.md).
