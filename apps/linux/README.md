# CrossPaste Linux Desktop Shell (`apps/linux`)

Native GTK4 (`gtk4-rs`) desktop client for CrossPaste on Linux, wired directly to `crosspaste-ui-core` with 1:1 parity against Kotlin Desktop across Search Window, 7 Paste Cards, Main Window, Bubble Editor, Color Picker, Floating Paste Panel, System Tray, X11/Wayland portals, OCR, Plugins, and CLI integration.

## Workspace & Dependency Boundary

- `apps/linux` (`crosspaste-linux`) is a member of the root Cargo workspace, while `default-members` stays `["crates/*"]` so root builds, tests, and cross-target lints do not require GTK system packages.
- Its **only** direct CrossPaste crate dependency is `crosspaste-ui-core` (enforced in CI via `apps/linux/scripts/check-deps.py`).
- All history snapshots flow from `crosspaste-ui-core` through a latest-value coalescing mailbox (`LatestValueMailbox`) onto the GLib main context, discarding queued updates when the view closes.

## Prerequisites (Linux)

Install GTK4 development headers and `pkg-config`:

- **Ubuntu / Debian**: `sudo apt-get install -y libgtk-4-dev pkg-config`
- **Fedora**: `sudo dnf install -y gtk4-devel pkgconf-pkg-config`
- **Arch Linux**: `sudo pacman -S gtk4 pkgconf`

## Build, Test & Run

```bash
# Verify dependency boundary
python3 apps/linux/scripts/check-deps.py

# Lint and unit-test the Linux shell
cargo clippy -p crosspaste-linux --all-targets -- -D warnings
cargo test -p crosspaste-linux

# Probe detected session capabilities (runs without a display server)
cargo run -p crosspaste-linux -- --probe-session

# Launch the GTK4 history window (debug build uses <repo>/.dev-data)
cargo run -p crosspaste-linux

# Launch minimized (starts service host without opening the window)
cargo run -p crosspaste-linux -- --minimize

# Run Linux packaging, APT/DNF repo, and release metadata unit tests
python3 -m unittest discover -s apps/linux/scripts -p 'test_*.py' -v

# Build stripped portable .tar.gz, Debian .deb, RPM .rpm, and AppImage packages under apps/linux/dist/
# (set RPM_SIGNING_KEY / APT_SIGNING_KEY to embed signed DNF/APT repo subscriptions and sign RPMs)
apps/linux/scripts/build.sh release [--tarball] [--deb] [--rpm] [--appimage] [--skip-build] [--no-strip]

# Build signed DNF (RPM) and multi-arch APT (Debian/Ubuntu) repositories
RPM_SIGNING_KEY="..." apps/linux/scripts/build-rpm-repo.sh apps/linux/dist apps/linux/dist/site/rpm
APT_SIGNING_KEY="..." python3 apps/linux/scripts/build_apt_repo.py --deb-dir apps/linux/dist --output-dir apps/linux/dist/site/debian

# Generate and verify metadata.properties, desktop.json, and SHA-256 checksum.txt
python3 apps/linux/scripts/generate_release_metadata.py generate \
  --version 3.0.0 --revision 1 --cargo-toml Cargo.toml \
  --artifacts-dir apps/linux/dist \
  --metadata-out apps/linux/dist/metadata.properties \
  --desktop-json-out apps/linux/dist/desktop.json \
  --checksum-out apps/linux/dist/checksum.txt

# Verify any built package end-to-end (metadata, AppStream XML, desktop entry, CLI, --probe-session, Xvfb + D-Bus E2E)
apps/linux/scripts/verify-package.sh apps/linux/dist/crosspaste_3.0.0-1_arm64.deb
# Or verify installation through a local signed APT / DNF repository in a disposable container
apps/linux/scripts/verify-package.sh --install --expect-repo-config --repo-dir apps/linux/dist/site/rpm apps/linux/dist/crosspaste-3.0.0-1.aarch64.rpm
```

> **EL9 glibc 2.34 baseline & Release workflow**: `apps/linux/packaging/Dockerfile.el9` provides a multi-stage Rocky Linux 9 image (`rpm-tools` for signing/repo generation, `builder` for compiling `GLIBC <= 2.34` Rust binaries, signed RPMs, and AppImages). `.github/workflows/linux-release.yml` (`workflow_dispatch`) orchestrates multi-arch (`x86_64` + `arm64`) EL9 builds, signed DNF/APT repositories, clean-container install verification on Rocky 9 / Fedora 44 / Debian 12, and `metadata.properties` / `desktop.json` / `checksum.txt` generation. `build.sh` logs the highest required `GLIBC_*` symbol across bundled ELFs and enforces an upper bound via `CROSSPASTE_APPIMAGE_MAX_GLIBC=2.34`.

## Controls

- `Tab` / `Shift+Tab`: cycle the 5 Search Window focus zones (`Search Input` → `Type Filter` → `Tag Bar` → `Settings` → `Paste List`)
- `←` / `→` (or `Ctrl+P` / `Ctrl+N`): move selection across the horizontal card strip
- `↑` / `↓`: move focus between the search input and card strip (or move type filter highlight when open)
- `↵` (`Enter`) / double-click / `QuickPasteView` keycaps: paste selected item (`Shift`+click toggles ordered multi-selection; on X11 sessions CrossPaste restores focus to the previous app via `_NET_ACTIVE_WINDOW` and synthesizes the configured `paste` shortcut via `XTEST` with `1000 ms` intervals for multi-paste; on native Wayland windows CrossPaste uses `org.freedesktop.portal.RemoteDesktop` with persisted `linuxRemoteDesktopRestoreToken` after hiding and waiting `150 ms` for compositor focus return, degrading cleanly to copying the first item with a localized manual-paste notification if the portal is unavailable or declined)
- Hold `Ctrl` / `Ctrl+1..9`: display `#1..#9` badges and quick-paste top-9 cards (waits for held `Ctrl` to release before injecting)
- Global hotkeys (`Shortcuts` settings): live X11 `GrabKey` registration on X11 sessions and `org.freedesktop.portal.GlobalShortcuts` (`CreateSession` / `ListShortcuts` / `BindShortcuts` / `Activated`) on supporting Wayland compositors for all 10 actions (`show_search`, `show_main`, `show_paste_panel`, `hide_window`, `paste_plain_text`, `paste_primary_type`, `paste_local_last`, `paste_remote_last`, `toggle_pasteboard_monitoring`, `toggle_encrypt`)
- `Ctrl+Y`: open the full detail preview dialog for the selected item
- `Esc`: dismiss open popups/inline editors/detail dialog, or hide the Search Window and return focus to the previous X11 app
- `Ctrl+Q`: quit CrossPaste cleanly (cancels subscriptions, releases X11 hotkey grabs, closes Wayland portal sessions, stops network/wake monitor, shuts down `AppHost`, releases `app.lock`)

## Optional Runtime Dependencies

- **OCR (`Extract text`)**: install `tesseract-ocr` and language packs (e.g. `tesseract-ocr-eng`, `tesseract-ocr-chi-sim`) via your distribution's package manager, then enable languages under `Extensions → OCR`.
- **Notification Sound Effects**: uses `pw-play`, `paplay`, `aplay`, or `canberra-gtk-play` when `Sound Effect` is enabled in Settings.

## System Tray & Desktop Launcher Entry

CrossPaste registers a Freedesktop StatusNotifierItem (SNI) tray icon with `MENU_ON_ACTIVATE = false`:

- **Left-click (`Activate`)**: toggles the search window (supported directly on KDE Plasma and SNI hosts that dispatch single-click `Activate`).
- **Right-click**: opens the full localized tray context menu (`Open Search Window`, `Devices`, `Settings`, `Extension`, `Shortcuts`, `About`, `Check for Updates`, `FAQ`, `Quit`).
- **GNOME AppIndicator note**: GNOME Shell's Ubuntu AppIndicator extension maps single left-click to opening the menu by design; on that host, double-click the tray icon (or select `Open Search Window` from the menu) to open the search window.

For portable `.tar.gz` bundles, source builds, or sessions without a built-in system tray, installing `com.crosspaste.desktop.desktop` into `${XDG_DATA_HOME:-$HOME/.local/share}/applications/` is also required on Wayland (`xdg-desktop-portal` >= 1.21) so `org.freedesktop.host.portal.Registry` can resolve `com.crosspaste.desktop` for `GlobalShortcuts` (the `.deb` package installs this file into `/usr/share/applications/` automatically).

- **From a portable `.tar.gz` bundle**: run `./install-user.sh` inside the extracted folder to install the desktop entry (pointing `Exec=` at the extracted binary), icons, and `~/.local/bin/{crosspaste-linux,crosspaste}` symlinks.
- **From a source build**: place `crosspaste-linux` on your `PATH` (or update `Exec=` to its absolute path) and install both the desktop entry and application icon:

```bash
install -Dm644 apps/linux/data/com.crosspaste.desktop.desktop \
  ~/.local/share/applications/com.crosspaste.desktop.desktop
install -Dm644 apps/linux/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png \
  ~/.local/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png
```

## Linux Session Validation Checklist

Per `docs/rewrite/ui-architecture.md`, validate this prototype separately on **X11**, **GNOME on Wayland**, and **KDE Plasma on Wayland**:

1. **Session probe**: run `crosspaste-linux --probe-session` and confirm display server, desktop environment, and fallback modes are detected accurately.
2. **Lifecycle, minimized relaunch & single-instance lock**:
   - Start with `crosspaste-linux --minimize`, then launch via the desktop entry (or run `crosspaste-linux` again) and confirm the existing GTK process opens its window and attaches live history. Close (`Esc`) and reopen it via the launcher, then quit with `Ctrl+Q` and confirm `app.lock` is released.
   - Start the headless host (`cargo run -p crosspaste-cli -- --headless`) first, then launch `crosspaste-linux` and confirm the `AlreadyRunning` diagnostic prints and exits cleanly.
3. **Window placement & launcher fallback**: confirm the normal GTK4 window opens, focuses the search box, and stays usable without layer-shell on X11 and GNOME Wayland.
4. **Search, coalescing & IME**: type in the search box (including CJK/IME composition) and verify `↑`/`↓`/`↵`/`Esc` work without breaking preedit, and that rapid updates keep selection stable by ID.
5. **Clipboard capture & manual-paste fallback**: confirm background capture works via Wayland `ext-data-control-v1`/`zwlr-data-control-v1` (KDE Plasma / wlroots) or X11 `XFixes` (X11 / GNOME XWayland), GNOME Wayland surfaces its XWayland limitation cleanly, and pressing `Enter` copies to the system clipboard for manual `Ctrl+V` paste.
