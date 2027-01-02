# CrossPaste macOS Shell (`apps/macos`)

Native SwiftUI + AppKit desktop client for CrossPaste on macOS (`macOS 14+`), wired to `crosspaste-ffi` via UniFFI Swift bindings, with 1:1 Kotlin Desktop parity across the bottom-docked Search Window, all 7 Paste Cards, Main Window, Bubble Editor, Floating Paste Panel, Vision OCR, Plugins, CLI integration, Developer ID Hardened Runtime signing + Apple notarization, DMG/ZIP distribution, and Sparkle 2 Ed25519 auto-updates.

## Prerequisites

- Rust toolchain (`cargo`, plus `aarch64-apple-darwin` and `x86_64-apple-darwin` targets for universal/cross-arch builds)
- Xcode / Swift 5.10+ on macOS 14+
- Python 3 + OpenSSL 3+ (`brew install openssl@3`, or Python `cryptography`; `generate_appcast.py` automatically skips macOS system LibreSSL and checks Homebrew `openssl@3` / `OPENSSL_BIN`)

## Local Development Build & Run

```bash
# Build crosspaste-ffi (debug -> uses <repo>/.dev-data), generate UniFFI Swift bindings,
# build SwiftPM package, and assemble CrossPaste.app
./apps/macos/scripts/build.sh debug

# Launch normal (opens floating panel on start)
open apps/macos/.build/debug/CrossPaste.app

# Launch minimized to the menu bar (no panel on start)
apps/macos/.build/debug/CrossPaste.app/Contents/MacOS/CrossPaste --minimize
```

### Local Code Signing & Keychain Trust

For local `debug` builds, `build.sh` automatically signs `CrossPaste.app` with your first valid `Apple Development` (or `Developer ID Application`) certificate from `security find-identity -v -p codesigning`, falling back to ad-hoc signing (`-`) only when none is installed. You can override this with `--sign-identity` / `CROSSPASTE_CODESIGN_IDENTITY` (e.g. `CROSSPASTE_CODESIGN_IDENTITY="-"`).

With a real certificate, macOS attaches a stable Designated Requirement (`CFBundleIdentifier = com.crosspaste.mac` + team/certificate) to the app bundle, so choosing **Always Allow** once on the login Keychain prompt persists across launches and rebuilds.

## Release Packaging, Signing, Notarization & Sparkle 2 AppCast

### 1. Build Universal (or Single-Arch) `.app`, Sparkle `.zip`, and `.dmg`

```bash
# Build Universal (arm64 + x86_64) Release bundle + Sparkle ZIP + DMG under apps/macos/dist/
./apps/macos/scripts/build.sh release \
  --arch universal \
  --formats all \
  --version 3.0.0 \
  --revision 1 \
  --sparkle-public-ed-key "$CROSSPASTE_SPARKLE_PUBLIC_ED_KEY" \
  --hardened-runtime \
  --notarize \
  --notary-key-path "$AUTH_KEY_FILE_PATH" \
  --notary-key-id "$KEY_ID" \
  --notary-issuer-id "$ISSUER_ID"
```

> **Version & Bundle ID continuity**:
> - `CFBundleIdentifier` is `com.crosspaste.mac` (matching Kotlin Desktop so macOS Keychain ACLs, TCC Accessibility/Local Network permissions, legacy `LaunchAgents/com.crosspaste.mac.plist` cleanup and `SMAppService.mainApp` login-item migration, `crosspaste://` URL handling, and Sparkle upgrades stay continuous when replacing Kotlin in `CrossPaste/crosspaste-desktop`).
> - `CFBundleVersion` is `<version>.<revision>` (e.g. `3.0.0.1`), which is strictly greater than legacy Kotlin `2.3.1.<rev>` under Sparkle's version comparator.
> - `build.sh` validates `--version` against the root `Cargo.toml` workspace version and refuses mismatches.
> - Release builds strip non-global symbols by default (`--strip`; pass `--no-strip` to keep symbols), bundle `LICENSE` + `LICENSE-material-symbols.txt`, and sign `Sparkle.framework` (`Downloader.xpc`, `Installer.xpc`, `Autoupdate`, `Updater.app`, framework), `crosspaste-cli`, `CrossPaste.app` (with `apps/macos/packaging/CrossPaste.entitlements`), and `.dmg` in strict inside-out Hardened Runtime order.
> - When `--notarize` is enabled, `CrossPaste.app` is notarized and stapled **before** creating the Sparkle `.zip` and `.dmg`, and the `.dmg` is signed, notarized, and stapled afterwards.

### 2. Sparkle 2 Ed25519 Keypair, `appcast-macos.xml` & Legacy Conveyor Migration Feeds

`generate_appcast.py` accepts standard 32-byte Sparkle 2 Ed25519 seeds, 64-byte `(seed || public)` keys, PKCS#8 PEM keys, **and 96-byte legacy Sparkle / Hydraulic Conveyor `sparkle.key` files**.

If you are migrating existing `CrossPaste/crosspaste-desktop` macOS users built with Hydraulic Conveyor (using your Conveyor root mnemonic), export Conveyor's derived Sparkle Ed25519 key once locally:

```bash
# Inside ~/crosspaste-desktop (never commit exported keys)
conveyor -Kapp.signing-key="$(cat /path/to/conveyor_root_mnemonic.txt)" keys export -o /tmp/conveyor-keys
# /tmp/conveyor-keys/sparkle.key (96-byte Base64) can be stored directly as
# LEGACY_CONVEYOR_SPARKLE_PRIVATE_ED_KEY (or reused as MACOS_SPARKLE_PRIVATE_ED_KEY).
python3 apps/macos/scripts/generate_appcast.py pubkey --private-key /tmp/conveyor-keys/sparkle.key
```

To generate a fresh Sparkle 2 Ed25519 keypair or sign release feeds:

```bash
# Generate a Sparkle 2 Ed25519 keypair (once; keep the private seed in GitHub Secrets)
python3 apps/macos/scripts/generate_appcast.py keygen \
  --private-out sparkle-macos-private.key \
  --public-out sparkle-macos-public.key

# Derive SUPublicEDKey from a private key
python3 apps/macos/scripts/generate_appcast.py pubkey \
  --private-key sparkle-macos-private.key

# Sign Universal (or split arm64 + x86_64) Sparkle ZIP(s), emit appcast-macos.xml,
# optional legacy Conveyor migration feeds (appcast-aarch64.rss / appcast-amd64.rss),
# metadata.properties, desktop.json, and SHA-256 checksum.txt
python3 apps/macos/scripts/generate_appcast.py generate \
  --version 3.0.0 \
  --revision 1 \
  --cargo-toml Cargo.toml \
  --base-url https://oss.crosspaste.com/3.0.0.1 \
  --archive apps/macos/dist/CrossPaste-3.0.0-macos-universal.zip \
  --checksum-extra apps/macos/dist/CrossPaste-3.0.0-macos-universal.dmg \
  --private-key sparkle-macos-private.key \
  --output apps/macos/dist/appcast-macos.xml \
  --legacy-rss-dir apps/macos/dist \
  --metadata-out apps/macos/dist/metadata.properties \
  --desktop-json-out apps/macos/dist/desktop.json \
  --checksum-out apps/macos/dist/checksum.txt
```

### 3. Verify Packaged Artifacts End-to-End

```bash
./apps/macos/scripts/verify-package.sh \
  --app apps/macos/.build/release-universal/CrossPaste.app \
  --zip apps/macos/dist/CrossPaste-3.0.0-macos-universal.zip \
  --dmg apps/macos/dist/CrossPaste-3.0.0-macos-universal.dmg \
  --appcast apps/macos/dist/appcast-macos.xml \
  --legacy-rss-dir apps/macos/dist \
  --public-key sparkle-macos-public.key \
  --artifacts-dir apps/macos/dist \
  --metadata apps/macos/dist/metadata.properties \
  --desktop-json apps/macos/dist/desktop.json \
  --checksum apps/macos/dist/checksum.txt \
  --version 3.0.0 \
  --full-version 3.0.0.1 \
  --arch universal \
  --expect-sparkle-public-key \
  --run-smoke
```

Add `--expect-hardened-runtime` and `--expect-notarized` when verifying Developer ID signed and Apple-notarized release artifacts.

### 4. GitHub Actions Workflow (`workflow_dispatch` Only)

Per `CLAUDE.md`, macOS runners are never triggered automatically on `push` or `pull_request`:

- `.github/workflows/macos-release.yml`: manual `workflow_dispatch` release pipeline supporting `universal` (default), `split` (`arm64` + `x86_64`), `arm64`, or `x86_64`.
- Reuses the exact Apple secret names already configured in `CrossPaste/crosspaste-desktop`:
  - `DEVELOPER_ID_APPLICATION` (Base64 `.p12`) + `APPLE_ASP` (`.p12` password)
  - `AUTH_KEY` (Base64 App Store Connect API `.p8`), `KEY_ID`, `ISSUER_ID`
  - `MACOS_SPARKLE_PRIVATE_ED_KEY` (32-byte Base64 Sparkle 2 Ed25519 seed; `SUPublicEDKey` is derived automatically) and optional `LEGACY_CONVEYOR_SPARKLE_PRIVATE_ED_KEY` for seamless upgrades from existing Conveyor installs.

## Unit Tests

```bash
# Swift unit tests
./apps/macos/scripts/gen-bindings.sh debug
(cd apps/macos && swift test)

# Cross-platform macOS packaging & Sparkle 2 Ed25519 appcast unit tests (also runs in CI)
python3 -m unittest discover -s apps/macos/scripts -p "test_*.py" -v
```

## Controls

- **Global hotkey**: `⌥⇧V` (Option + Shift + V) — toggle the bottom-docked full-width search window (default `332 pt` height, `252×252 pt` square cards matching Kotlin Desktop 1:1)
- **Menu bar icon**: Open History / Devices / Settings / Extensions / Shortcuts / About / Check for Updates / Quit CrossPaste
- **Top bar**: `"Paste to <App>"` indicator + clickable `QuickPasteView` keycaps, centered search field with type filter dropdown (`All`, `Text`, `HTML`, `RTF`, `URL`, `Image`, `Files`, `Color`), horizontal tag bar with drag reorder, and Settings shortcut
- **Keyboard inside panel**:
  - `←` / `→` (or `↑` / `↓`, `Ctrl+P` / `Ctrl+N`): move horizontal card selection; `Tab` cycles 5 focus zones
  - `↵` (Return) or double-click card: paste selected item(s) (`Shift`+click multi-select; `⇧↵` for primary category only)
  - `Ctrl` (hold): show `#1`–`#9` badges; `Ctrl+1`…`Ctrl+9` quick-pastes directly
  - `⌘Y` (or right-click → Quick Preview): open on-demand detail sheet
  - `⌘⌫` (or right-click → Delete): delete selected item
  - `Esc`: close detail sheet / editor or close panel and restore previous app focus
  - CJK / Japanese IME composition is preserved (`hasMarkedText()` prevents accidental navigation/close)
