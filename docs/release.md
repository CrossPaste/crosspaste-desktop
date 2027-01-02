# CrossPaste Desktop Release & OSS Publishing Runbook

This document describes the unified cross-platform release, OSS staging, atomic two-pass site publish, rollback, and legacy Kotlin 2.x upgrade compatibility workflow.

## Isolation Guarantee (Safe Alongside Legacy Kotlin Production)

While the native v3 release pipeline runs alongside the active Kotlin 2.x production update site, all release workflows are **manual (`workflow_dispatch`-only)** and default to the isolated `native-preview` channel:

| Channel | Versioned Downloads (`max-age=2592000`) | Staged Site | Live Update Site (`meta/` `max-age=300`) | Affects Kotlin Production? |
|---|---|---|---|---|
| `native-preview` *(default)* | `oss://crosspaste-desktop/native-releases/<ver>/` | `oss://crosspaste-desktop/site-staging-native/<ver>/` | `oss://crosspaste-desktop/site-native/` | **No (zero prefix overlap)** |
| `production` *(cutover only)* | `oss://crosspaste-desktop/<ver>/` | `oss://crosspaste-desktop/site-staging/<ver>/` | `oss://crosspaste-desktop/site/` | Only on explicit typed confirmation |

Guardrails built into the workflows and [tools/release/assemble_release.py](../tools/release/assemble_release.py):
- `stage-release.yml`, `publish-release.yml`, and `github-release.yml` never trigger automatically on `push`, `pull_request`, `tags`, or `release`.
- Staging to `production` requires all 3 platform run IDs (`macos_run_id`, `windows_run_id`, `linux_run_id`), signed `appcast-macos.xml` + `appcast-windows.xml` + `appcast-windows-portable.xml`, signed Linux APT/DNF repositories, matching enclosure URL prefixes (`https://oss.crosspaste.com/<full_version>/`), and typing `STAGE-PRODUCTION` into `confirm_production`.
- Publishing `production` requires typing `PUBLISH-PRODUCTION-SITE` into `confirm_production` and verifying `staging-complete`, `meta/metadata.properties`, and `meta/manifest.json` (`channel == "production"`, all 3 platforms present).
- Publishing a GitHub Release (`github-release.yml`) downloads the already-staged OSS artifacts, verifies every file's SHA-256 and byte size against both `meta/manifest.json` and `checksum.txt`, creates a Draft by default (`draft: true`), forces `--prerelease` + a non-bare tag on `native-preview`, and requires `confirm_production: PUBLISH-GITHUB-RELEASE`, exact tag `<version>.<revision>`, and all 3 platforms on `production`.

## End-to-End Release Flow

### 1. Build Platform Release Bundles

Run the three manual platform packaging workflows for the same `version` (matching root `Cargo.toml`) and canonical decimal `revision` (no leading zeros):

1. **macOS** (`.github/workflows/macos-release.yml`):
   - `arch_mode: universal` (or `split`)
   - `download_base_url`:
     - Preview: `https://oss.crosspaste.com/native-releases/<ver>.<rev>`
     - Production: leave empty (defaults to `https://oss.crosspaste.com/<ver>.<rev>`)
   - `emit_legacy_rss: true` (emits `appcast-aarch64.rss` and `appcast-amd64.rss` for upgrading existing Conveyor macOS installs)
2. **Windows** (`.github/workflows/windows-release.yml`):
   - `publish_mode: NativeAot` (default, with `SelfContained` fallback)
   - `build_arm64: true` (default) builds both x64 and ARM64 packages and packs the multi-arch `crosspaste-<ver>-store.msixbundle`
   - `download_base_url`: match the target channel prefix above
   - Optional Microsoft Store submission (multi-arch `x64 + ARM64` `.msixbundle`) via `.github/workflows/windows-msstore-publish.yml`
3. **Linux** (`.github/workflows/linux-release.yml`):
   - Preview: set `rpm_repo_url: https://oss.crosspaste.com/site-native/rpm/` and `apt_repo_url: https://oss.crosspaste.com/site-native/debian`
   - Production: leave defaults (`https://oss.crosspaste.com/site/rpm/` and `https://oss.crosspaste.com/site/debian`)

**Optional official CrossMouse bundling (AGPL-3.0 Section 5 Mere Aggregation)**:
- All build scripts (`apps/macos/scripts/build.sh`, `apps/windows/scripts/build.ps1`, `apps/linux/scripts/build.sh`) and platform release workflows default to **pure AGPL-3.0 builds** with zero proprietary plugins.
- To aggregate an official signed CrossMouse release into prebuilt distribution packages, explicitly pass `crossmouse_release_tag` (e.g. `v0.1.0`, authenticated via `CROSSMOUSE_RELEASE_TOKEN` / `RELEASE_TOKEN` for private `CrossPaste/crossmouse`) or `crossmouse_manifest_url` (HTTPS `release-manifest.json`) to all three platform workflows (or `--bundled-crossmouse-dir` / `-BundledCrossMouseDir` locally).
- `tools/release/bundle_crossmouse.py` fails closed on `SHA256SUMS.txt` / archive SHA-256 / `minAppVersion` / binary architecture mismatches, stages platform-native layouts (Apple TN2206 `Contents/Helpers/CrossMouse.app` on macOS, `plugins\com.crosspaste.mouse\` on Windows, `/usr/lib/crosspaste/plugins/com.crosspaste.mouse/` on Linux), injects `LICENSE-CrossMouse.txt` (plus RPM `License:` and DEB `copyright` disclosures), and writes `bundled-plugins.json`.
- `stage-release.yml` enforces cross-platform bundling consistency across macOS, Windows, and Linux and records `bundled_plugins` inside `site-staging/meta/manifest.json`; `github-release.yml` mirrors the exact same verified OSS binaries onto GitHub Releases and automatically renders the AGPL-3.0 Section 5 Mere Aggregation disclosure in the Release Notes.
- **Microsoft Store Policy 10.8 (10.8.1 / 10.8.2) third-party commerce & Store listing disclosure**: When shipping official Microsoft Store builds that aggregate CrossMouse, ensure Partner Center has the external third-party commerce declaration enabled (**Properties → Product declarations → "This app allows users to make purchases, but does not use the Microsoft Store commerce system"**, mapped to `hasExternalInAppProducts: true` in Dev Center Ingestion API v1.0) and sync the 10-locale disclosure copy and certification notes stored under `apps/windows/packaging/msstore/` (`listings.json` + `submission.json`) via `.github/workflows/windows-msstore-listings.yml` (leave `pack_release_tag` and `pack_url` empty to update text and compliance metadata while preserving existing screenshots; run with `commit: false` first to audit the `PendingCommit` draft in Partner Center). Before committing a Store certification submission, verify that `https://crosspaste.com/buy/crossmouse` is live (published from `crosspaste-web`'s `feat/crossmouse` release) so certification testers can open the checkout link.

Record the three GitHub Actions Run IDs.

### 2. Stage Unified Release (Dry-Run or Upload to OSS)

Dispatch `.github/workflows/stage-release.yml`:
- Pass `version`, `revision`, `channel` (`native-preview` or `production`), and the platform run IDs.
- Leave `upload_to_oss: false` first to audit the assembled `release-staging-<channel>-<full_version>` GitHub artifact (`release/checksum.txt`, `site-staging/packages/`, `site-staging/meta/manifest.json`).
- Re-run with `upload_to_oss: true` to upload:
  1. Verifies neither `<staging_prefix>/staging-complete` nor `<release_prefix>/checksum.txt` already exists (refuses to overwrite already-staged immutable artifacts; increment `revision` for rebuilt or re-signed packages).
  2. `release/` → `oss://crosspaste-desktop/<release_prefix>/` (`Cache-Control: public, max-age=2592000`)
  3. `site-staging/packages/` → `oss://crosspaste-desktop/<staging_prefix>/packages/` (`Cache-Control: public, max-age=2592000`)
  4. `site-staging/meta/` → `oss://crosspaste-desktop/<staging_prefix>/meta/` (`Cache-Control: public, max-age=300`)
  5. `staging-complete` written last.

### 3. Publish Staged Update Site (or Roll Back)

Dispatch `.github/workflows/publish-release.yml`:
- Pass `full_version` (e.g. `3.0.0.1`) and `channel`.
- The workflow verifies `staging-complete`, `meta/metadata.properties`, and `meta/manifest.json`, then performs an ordered server-side OSS copy:
  - **Pass 1**: `packages/` → `<live_prefix>/` (`max-age=2592000`)
  - **Pass 2a**: non-pointer `meta/` files (`Packages*`, `repodata` payloads, appcasts, keyrings) → `<live_prefix>/` (`max-age=300`)
  - **Pass 2b**: root index/signature pointers (`InRelease`, `Release`, `Release.gpg`, `repomd.xml`, `repomd.xml.asc`, `metadata.properties`) copied last (`max-age=300`)
  - **Prune stale feeds**: removes any managed top-level appcast feed (`appcast-macos.xml`, `appcast-aarch64.rss`, `appcast-amd64.rss`, `appcast-windows.xml`, `appcast-windows-portable.xml`) absent from the target snapshot so partial preview rollbacks never leave newer feeds behind.
- Verifies live `<live_prefix>/metadata.properties` and expected/pruned feeds, then runs a best-effort Alibaba Cloud DCDN directory refresh.
- **Instant rollback**:
  - Rolling back to an earlier native staged version: re-dispatch `publish-release.yml` with the earlier `full_version`.
  - Rolling back `production` to a **pre-cutover Kotlin staged snapshot** (under `site-staging/<kotlin_ver>/`, which predates `meta/manifest.json`): set `channel: production`, `confirm_production: PUBLISH-PRODUCTION-SITE`, and `allow_legacy_rollback: true`.

### 4. Publish GitHub Release (Beta Pre-release or Production)

After `stage-release.yml` finishes with `upload_to_oss: true`, dispatch `.github/workflows/github-release.yml` to mirror the verified user-installable OSS `release/` binaries and a matching `checksum.txt` onto GitHub Releases without rebuilding (unsigned Microsoft Store `*-store*.msix` / `*-store.msixbundle` submission packages remain on OSS for `windows-msstore-publish.yml` and are excluded from public GitHub Releases):

- **Beta / Pre-release (`channel: native-preview`, default)**:
  - Pass `full_version` (e.g. `3.0.0.1`), `channel: native-preview`, optional `tag` (e.g. `v3.0.0-beta.1`; defaults to `<full_version>-preview`, and refuses bare `<full_version>` so preview builds never squat a production tag), and keep `draft: true` to review before publishing (or set `draft: false` to publish immediately as a Pre-release with `--latest=false`).
- **Production release (`channel: production`)**:
  - Pass `full_version` (e.g. `3.0.0.1`), `channel: production`, leave `tag` empty (enforced to equal `<full_version>` so GitHub download URLs match `crosspaste-web`), and type `PUBLISH-GITHUB-RELEASE` into `confirm_production`.
  - The workflow refuses to reuse an existing tag or existing release (published or draft), verifies `staging-complete`, `meta/manifest.json` (all 3 platforms present), and every downloaded binary against `checksum.txt`, and renders release notes from the `# [<version>]` section of `CHANGELOG.md`.

### 5. Testing `native-preview` Updates on Desktop Clients

Because `download_base_url` only configures the enclosure URLs inside the generated appcast, desktop clients still default to checking the production `site/` feed unless overridden for preview testing:

- **macOS (Sparkle 2)**:
  ```bash
  CROSSPASTE_SPARKLE_APPCAST_URL="https://oss.crosspaste.com/site-native/appcast-macos.xml" \
    /Applications/CrossPaste.app/Contents/MacOS/CrossPaste
  ```
- **Windows (NetSparkle 3, PowerShell — default per-user Inno Setup install path; adjust if installed to a custom directory)**:
  ```powershell
  $env:CROSSPASTE_SPARKLE_APPCAST_URL = "https://oss.crosspaste.com/site-native/appcast-windows.xml"
  & "$env:LOCALAPPDATA\Programs\CrossPaste\CrossPaste.exe"
  ```
- **Windows Portable ZIP (Ed25519-signed in-place self-update, PowerShell)**:
  ```powershell
  $env:CROSSPASTE_SPARKLE_APPCAST_URL = "https://oss.crosspaste.com/site-native/appcast-windows-portable.xml"
  & "C:\path\to\CrossPaste\bin\CrossPaste.exe"
  ```
- **Linux (metadata check + APT/DNF preview repos)**:
  ```bash
  CROSSPASTE_UPDATE_BASE_URL="https://oss.crosspaste.com/site-native" crosspaste-linux
  ```
  (Linux packages built with `rpm_repo_url=https://oss.crosspaste.com/site-native/rpm/` and `apt_repo_url=https://oss.crosspaste.com/site-native/debian` already subscribe their system package manager to `site-native/`.)

## Legacy Kotlin 2.x Upgrade Compatibility

When publishing to `channel: production`, the release pipeline preserves direct in-place upgrades from Kotlin 2.3.x installations and instant rollback to legacy staged snapshots:

- **macOS (Conveyor → Native Sparkle 2)**: Configure `LEGACY_CONVEYOR_SPARKLE_PRIVATE_ED_KEY` (exported 96-byte Conveyor `sparkle.key` via `conveyor keys export`) so `appcast-aarch64.rss` and `appcast-amd64.rss` upgrade existing 2.3.x installs seamlessly onto the native Universal Sparkle 2 bundle.
- **Windows Portable ZIP (`WindowsZipUpdater.kt` + native Ed25519 self-update)**: Native packaging emits `crosspaste-<version>-<revision>-windows-amd64.zip` (and `...-windows-arm64.zip`) with the WinUI 3 payload under `bin/` (`bin/CrossPaste.exe`, `bin/crosspaste_ffi.dll`, `bin/NetSparkle_Ed25519.pub`), the standalone CLI under `app/bin/crosspaste-cli.exe` (preserving existing `<install_dir>\app\bin` user `PATH` entries), and a signed `appcast-windows-portable.xml` feed for native in-place ZIP self-updates with backup & rollback.
- **Windows Installed / Microsoft Store**: Desktop installers (`CrossPaste-<ver>-windows-{x64,arm64}-setup.exe`) use Inno Setup with NetSparkle 3 (`appcast-windows.xml`), while Microsoft Store submissions use `windows-msstore-publish.yml` with the unsigned multi-arch `.msixbundle`. Legacy Conveyor self-signed `.appinstaller` Windows installs are intentionally not bridged; users migrate via Microsoft Store, Inno Setup, or Portable ZIP.
- **Linux APT & DNF**: `apt upgrade` (Debian/Ubuntu) and `dnf upgrade` (EL9/Fedora) upgrade directly from Kotlin 2.3.x to native 3.x using `APT_SIGNING_KEY`, `RPM_SIGNING_KEY`, and the `LEGACY_CONVEYOR_APT_SIGNING_KEY` flat APT migration bridge.
- **Legacy Rollback**: Retaining legacy `site-staging/<kotlin_ver>/` snapshots on OSS allows `publish-release.yml` with `allow_legacy_rollback: true` to restore `site/` immediately if needed.

## Local Dry-Run & Verification

```bash
# Run unified staging/publish unit tests (also runs in CI)
python3 -m unittest discover -s tools/release -p "test_*.py" -v

# Assemble and verify locally from downloaded platform bundles
python3 tools/release/assemble_release.py stage \
  --version 3.0.0 --revision 1 \
  --cargo-toml Cargo.toml \
  --channel native-preview \
  --macos-dir /path/to/macos-bundle \
  --windows-dir /path/to/windows-bundle \
  --linux-dir /path/to/linux-bundle \
  --require-all-platforms \
  --output-dir /tmp/crosspaste-staged --clean

python3 tools/release/assemble_release.py verify-staging \
  --staging-dir /tmp/crosspaste-staged/site-staging \
  --release-dir /tmp/crosspaste-staged/release \
  --version 3.0.0 --revision 1 \
  --channel native-preview \
  --require-all-platforms

# Dry-run GitHub Release artifact verification and release-notes rendering locally
python3 tools/release/assemble_release.py verify-release-downloads \
  --release-dir /tmp/crosspaste-staged/release \
  --manifest /tmp/crosspaste-staged/site-staging/meta/manifest.json \
  --full-version 3.0.0.1 \
  --channel native-preview \
  --exclude-store-packages \
  --github-assets-dir /tmp/crosspaste-github-assets

python3 tools/release/assemble_release.py render-release-notes \
  --changelog CHANGELOG.md \
  --version 3.0.0 --full-version 3.0.0.1 \
  --channel native-preview --prerelease \
  --manifest /tmp/crosspaste-staged/site-staging/meta/manifest.json \
  --exclude-store-packages
```

## Release Secrets & Production Cutover Checklist

Secrets, repository settings, and downstream updates required for native releases in `CrossPaste/crosspaste-desktop` (replacing the legacy Kotlin 2.x build archived on `archive/kotlin-v2`):
- **Reused as-is**: `ALIYUN_ACCESSKEY_ID`, `ALIYUN_ACCESSKEY_SECRET`, `DEVELOPER_ID_APPLICATION`, `APPLE_ASP`, `AUTH_KEY`, `KEY_ID`, `ISSUER_ID`, `RPM_SIGNING_KEY`, `WINDOWS_STORE_ID`, `WINDOWS_TENANT_ID`, `WINDOWS_CLIENT_ID`, `WINDOWS_CLIENT_SECRET`, `SPONSORS_TOKEN`.
- **Microsoft Store secrets** (`.github/workflows/windows-msstore-publish.yml` prefers `MSSTORE_*` names — e.g. scoped to the `msstore-publish` environment — and falls back to legacy `WINDOWS_*` repository secrets):
  - `MSSTORE_TENANT_ID` (falls back to existing `WINDOWS_TENANT_ID`)
  - `MSSTORE_CLIENT_ID` (falls back to existing `WINDOWS_CLIENT_ID`)
  - `MSSTORE_CLIENT_SECRET` (falls back to existing `WINDOWS_CLIENT_SECRET`)
  - **New**: `MSSTORE_SELLER_ID` (falls back to `WINDOWS_SELLER_ID`; Partner Center Seller ID, not present in the legacy Kotlin repo secrets)
- **Additional native release secrets to configure**:
  - `MACOS_SPARKLE_PRIVATE_ED_KEY` (+ optional `MACOS_SPARKLE_PUBLIC_ED_KEY`, and `LEGACY_CONVEYOR_SPARKLE_PRIVATE_ED_KEY` exported from Conveyor's root mnemonic via `conveyor keys export` so existing macOS 2.x installs upgrade cleanly)
  - `WINDOWS_SPARKLE_PRIVATE_ED_KEY` (+ `WINDOWS_SPARKLE_PUBLIC_ED_KEY`, Authenticode signing via either Certum SimplySign Cloud `WINDOWS_CERTUM_EMAIL` + `WINDOWS_CERTUM_TOTP_SECRET` (+ optional `WINDOWS_CERTUM_CARD` / `WINDOWS_CERTUM_ALIAS`) or PFX `WINDOWS_SIGN_PFX_BASE64` + `WINDOWS_SIGN_CERT_PASSWORD`, optional `WINDOWS_TIMESTAMP_URL`)
  - `APT_SIGNING_KEY` (GPG signing key for Debian/Ubuntu APT repository) and `LEGACY_CONVEYOR_APT_SIGNING_KEY` (exported Conveyor `gpg.key` for the flat APT upgrade bridge from Kotlin 2.x)
- **Repository variables & GitHub settings to configure**:
  - Repository Variables: `LEGACY_CONVEYOR_SPARKLE_PUBLIC_ED_KEY` and `LEGACY_CONVEYOR_APT_KEY_FINGERPRINT` (fail-fast guards pinning legacy upgrade keys)
  - GitHub Environment: create `msstore-publish` (restrict deployment branches to `main` and `release/*`) for `.github/workflows/windows-msstore-publish.yml`
  - Branch protection: update required status checks to match `.github/workflows/ci.yml` (`check`)
- **Coordinated website update (`CrossPaste/crosspaste-web`)**:
  - Sync `public/api/desktop.json` and download URL mappings on production cutover (native macOS ships `CrossPaste-<ver>-macos-universal.dmg` / `.zip` instead of legacy per-arch `crosspaste-<ver>-<rev>-mac-{aarch64,amd64}.zip`, and Windows adds Inno Setup `x64`/`arm64` installers + `arm64` Portable ZIP).
