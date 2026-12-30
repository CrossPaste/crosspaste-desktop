# Changelog

All notable changes to this project will be documented in this file.

# [3.0.1] - 2026-12-29
# Highlights 🌟

- 📋 **Editable Office, WPS & iWork clipboard formats**
  Preserves allowlisted native clipboard formats from Microsoft Office, WPS Office,
  and Apple iWork across history and cross-device sync so copied shapes, text boxes,
  slides, documents, and spreadsheets paste back as editable objects instead of
  static PNG bitmaps or plain fallbacks (#5379 #5474).

- 🎛️ **Per-type local recording toggles, shortcut editor Clear & shell UX fixes**
  Adds independent local clipboard recording switches for Text, URL, HTML, RTF,
  Image, File, and Color (skipping image reads pre-snapshot when disabled) with
  hover info tooltips; adds an explicit destructive Clear button to the shortcut
  editor dialog; keeps the Search Window hidden on cold start across all three
  platforms; migrates Windows Microsoft Store launch-at-login to native MSIX
  `StartupTask`; fixes macOS Auto-Paste permission prompts and adapts checks and
  System Settings paths for macOS 27 / 27.3; and shows the requesting device name
  on pairing cards (#5466 #5467 #5473 #5493 #5494 #5496).

- 🔒 **Protocol v4 recovery, LAN security hardening & resource safety**
  Automatically recovers paired Protocol v4 peers from TLS SPKI pin mismatches
  when certificates rotate while pairing keys remain intact, and safely marks
  reinstalled peers that lost pairing keys as `UNVERIFIED` for re-pairing
  without downgrading transport security; enforces real pairing credentials and
  `enableEncryptSync` across all protected LAN data-plane routes (pull, paste,
  push, icon, and WebSocket, while preserving documented legacy v3 control
  compatibility); adds a unified 64 MiB clipboard read cap and pre-decode
  pixel-bomb guards in macOS ImageIO and Windows WIC; and hardens backup
  export/import against symlinks, ZIP bombs, and unbounded lines
  (#5475 #5478 #5479 #5481 #5483).

- ⚡ **Atomic v2 config, concurrent SQLite reads & platform clipboard reliability**
  Migrates `appConfig.json` to crash-safe, cross-process locked `config.json` v2
  and separated runtime `state.json` v1 (leaving `appConfig.json` read-only for
  2.x rollback safety); splits SQLite into a dedicated writer plus a bounded
  read-only connection pool for concurrent WAL reads; fixes Windows delayed-render
  clipboard locks and redundant image synthesis; and replaces Linux Wayland echo
  tracking with a FIFO queue and guarded inline read-back (#5435 #5461 #5462 #5480).

- 🤖 **Expanded MCP tools, manual sync override, Pairing v3 QR URI & CLI host pairing**
  Expands the built-in MCP server from 5 to 11 tools with hardened HTTP origin/host
  validation; lets explicit manual sync override auto-sync content-type and size
  filters; adds Pairing v3 QR URI (`crosspaste://pair`) Phase 1 support; and adds
  CLI/daemon `crosspaste devices add <host[:port]>` and `crosspaste pair <host[:port]>`
  (#5468 #5469 #5471 #5472).

# Bug Fixes 🐛

- :bug: Keep Search Window hidden on cold start across macOS, Windows, and Linux and migrate Microsoft Store launch-at-login to native MSIX `StartupTask` (#5494)
- :bug: Fix macOS Auto-Paste permission prompt, remove startup/Shortcuts modals, and adapt permission checks and System Settings paths to macOS 27 / 27.3 (#5496)
- :bug: Harden backup export/import against symlinks, ZIP bombs, and unbounded `paste.data` lines (#5483)
- :bug: Bound macOS, Windows, and Linux clipboard reads (64 MiB cap) and guard macOS ImageIO and Windows WIC against pixel bombs (#5481)
- :bug: Track Linux Wayland clipboard echoes in a bounded FIFO queue and guard inline read-back against selection races (#5480)
- :bug: Enforce real pairing credentials on protected LAN data-plane routes (pull, paste, push, icon, WebSocket) and align `#5355` encrypted client retry (#5479)
- :bug: Enforce `enableEncryptSync` across protected LAN data-plane sync/pull routes (preserving legacy v3 control compatibility) with bounded rejection draining and HTTP/WebSocket retry alignment (#5478)
- :bug: Recover Protocol v4 peers from TLS SPKI pin mismatch via authenticated 2-Step TLS Bootstrap when pairing keys are intact, or mark key-wiped reinstalls `UNVERIFIED` for re-pairing without anti-downgrade regressions (#5475)
- :bug: Optically center Settings section info icon next to CJK and Latin titles on macOS (#5467)
- :bug: Short-circuit Windows clipboard image reads (`PNG` → native `DIB`/`DIBV5` → `TIFF`) and open clipboard with a dedicated reader `HWND` (#5461)
- :bug: Match Microsoft Store listing locales dynamically in `publish-msstore.sh` (#5450)
- :hammer: Split SQLite into a single writer and bounded read-only connection pool for concurrent WAL reads (#5435)
- :hammer: Stabilize host delayed-delete tests and split `crosspaste-ui-core`, Linux `HistoryStore`, and macOS `CrossPasteTests` into domain submodules (#5463 #5464 #5465)

# New Features ✨

- :sparkles: Add an explicit Clear button to the shortcut editor dialog across macOS, Windows, and Linux (#5493)
- :sparkles: Preserve editable Microsoft Office, WPS Office, and Apple iWork native clipboard formats across history and sync (#5379 #5474)
- :lipstick: Show the requesting device name label on pairing code cards across all 10 locales and advertise device name in Pairing v3 intents (#5473)
- :sparkles: Allow explicit manual sync (GUI, CLI, MCP) to override auto-sync content-type and file-size filters with short-lived per-peer pull grants (#5472)
- :sparkles: Expand built-in MCP server to 11 tools (`edit_paste_item`, `delete_paste_item`, `add_tag_to_paste`, `remove_tag_from_paste`, `list_devices`, `sync_paste_to_device`) and harden HTTP transport security (#5471)
- :sparkles: Add Pairing v3 QR URI (`crosspaste://pair`) Phase 1 support with dual-slot rotating tokens and `POST /sync/pairing/v3/qr/intent` (#5469)
- :sparkles: Support manual `<host>[:port]` device add and pairing in CLI and daemon (`crosspaste devices add`, `crosspaste pair <host[:port]>`) (#5468)
- :sparkles: Add independent per-type local clipboard recording toggles (`text`, `url`, `html`, `rtf`, `image`, `file`, `color`) with hover info tooltips across all 10 locales (#5466)
- :sparkles: Migrate configuration storage to atomic, cross-process locked `config.json` v2 and separated `state.json` v1 (#5462)
- :sparkles: Support all 10 desktop locales in Microsoft Store MSIX manifest, `publish-msstore.sh`, and in-app `whats-new` release notes (#5454)

# Build & Packaging 👷

- :construction_worker: Default Windows releases to `NativeAot` with signed Inno Setup uninstallers (`SignedUninstaller=yes`), dual-arch MSVC toolchain preflight, and 10-locale MSIX/sideload verification (#5458)
- :sparkles: Add manual workflow (`windows-msstore-listings.yml`) and Python updater for Microsoft Store listings and screenshots (#5455)
- :hammer: Guard `apps/linux` compilation, linting, tests, and packaging scripts in PR CI (#5463)
- :wrench: Group `gtk4`, `gdk4`, and `gtk-rs` crates in Dependabot (#5444)
- :memo: Update multilingual READMEs and rewrite/divergence/engineering docs for v3.0.0 (#5436 #5451 #5456 #5482 #5485)

# Dependencies ⬆️

- :arrow_up: Bump `gtk4` and `gdk4` to `0.10.3` (and `gtk-rs` core crates to `0.21.5`), adapting `gio` 0.21 APIs (#5449)
- :arrow_up: Update `tokio` from `1.54.1` to `1.55.0` and `mio` from `1.2.4` to `1.2.6` (#5448)
- :arrow_up: Bump `cc` from `1.11.1` to `1.15.0` (#5443)
- :arrow_up: Bump `aes` from `0.9.2` to `0.9.4` (#5440)
- :arrow_up: Bump `libc` from `0.2.191` to `0.2.192` (#5439)
- :arrow_up: Bump `serde` from `1.0.229` to `1.0.230`
- :arrow_up: Bump `zeroize` from `1.9.1` to `1.9.2`

# [3.0.0] - 2026-12-22
# Highlights 🌟

- ⚡ **Native Rust desktop architecture (macOS, Windows & Linux)**
  Rebuilt CrossPaste Desktop on a shared native Rust core (`crosspaste-core`,
  `crosspaste-crypto`, `crosspaste-storage`, `crosspaste-platform`, `crosspaste-app`,
  `crosspaste-ui-core`, `crosspaste-mcp`, `crosspaste-plugin`, `crosspaste-cli`)
  with platform-native shells: SwiftUI + AppKit on macOS, C# + WinUI 3 on Windows
  (x64 & ARM64), and GTK4 (`gtk4-rs`, Wayland & X11) on Linux. Virtualized card
  strips, bounded LRU media caches, long-screenshot top-slicing, and idle memory
  reclamation deliver dramatically faster startup, lower memory footprint, and
  crisp native keyboard, IME, drag-and-drop, and focus handling — while staying
  100% compatible with existing Kotlin 2.x databases, `appConfig.json`, and
  paired device keys.

- 🔒 **Sync Protocol v4 over TLS 1.3 / mTLS (dual-stack transition)**
  Added single-port TLS 1.3 mutual authentication (`https://` / `wss://`) with
  per-device P-256 certificates, SPKI SHA-256 pinning, Pairing v3 / QR TLS
  binding, automatic certificate bootstrap for already-paired devices, and a
  per-peer anti-downgrade ratchet — while remaining seamlessly backward-compatible
  with Protocol v3 peers during the cross-platform transition.

- 🌐 **Resilient peer connectivity, pairing & shell UX**
  Reuses the initiator's WebSocket as a reverse sync channel for peers behind
  asymmetric firewalls/NATs, adds manual device pairing by hostname, fixes paired
  peer reconnection when LAN discovery is disabled, auto-confirms 6-digit
  Pairing v3 PINs on first completion, falls back to plaintext HTTP when a
  TLS-First handshake stalls against legacy v3 peers, and degrades gracefully on
  local TLS startup failure so clipboard history stays available. Also unifies
  the Pairing v3 PIN dialog (fixing Windows digit input), refreshes fallback card
  headers and detail titlebars across all three shells (with bleed-cropped
  macOS squircle app icons), and centralizes external URL and card open/reveal
  decisions in the shared core.

- ⌨️ **Native `crosspaste` CLI, MCP server, OCR & plugins**
  Rebuilt the `crosspaste` CLI and `--headless` sync daemon as native Rust
  binaries bundled on every platform with shell completions (`bash`, `zsh`,
  `fish`, `powershell`, `elvish`) and Linux `crosspaste-linux --trigger <action>`.
  Includes the persistent Notification Center, storage statistics/auto-cleanup,
  safe storage migration, Kotlin-compatible import/export, manual HTTP/SOCKS
  proxy settings, native OCR language priority, Streamable HTTP MCP server,
  process plugins, and a toggleable clipboard search window animation setting.

- 🛡️ **Reliability, parser hardening & release optimization**
  Hardens deeply nested HTML/RTF/UTF-8 parsing (preventing stack overflow and
  quadratic slowdowns), URL/file-URI/local path boundaries, legacy 2.x JSON
  `null` decoding, raw-snapshot CAS and MCP validation, concurrency and shutdown
  lifecycles, and ThinLTO release builds across all three platforms.

- 📦 **Native distribution & seamless upgrades**
  Ships notarized macOS Universal `.dmg` / Sparkle 2 updates (with seamless
  Conveyor 2.x upgrade feeds), Certum-signed Windows Inno Setup installers
  (`x64` & `ARM64`), Ed25519-signed Windows Portable ZIPs, multi-architecture
  Microsoft Store `.msixbundle` (`x64` + `ARM64`), and Linux `.deb` / `.rpm` /
  `.AppImage` / `.tar.gz` with signed APT and DNF repositories.

## Upgrade Notes

- Existing Kotlin 2.x installations on **macOS (Conveyor)**, **Windows Portable ZIP**,
  **Microsoft Store**, and **Linux APT / DNF** upgrade in place while preserving
  clipboard history, configuration, and paired devices without re-pairing.
- Legacy Windows Conveyor self-signed `.appinstaller` installations are not
  automatically bridged; please migrate to **Microsoft Store**, **Inno Setup**,
  or **Windows Portable ZIP** (your existing user data and paired devices are
  preserved automatically).

# [2.3.2] - 2026-12-04
# Highlights 🌟

- 🔒 **Pairing & pull-route hardening**
  Retired legacy server-side v2 pairing and unauthenticated remote token triggering,
  rejected pairing tokens whenever no pairing session is open, rate-limited QR
  bearer-token trust requests, enforced encrypted pull requests when encrypted sync
  is enabled, and ensured degraded peers fall back cleanly instead of calling
  removed v2 routes (#5322 #5355 #5371).

- 🌐 **Cross-VPN / cross-subnet peer discovery & WebSocket stability**
  Authenticated pairing and heartbeat requests now record the observed TCP source
  IP so peers across VPNs (such as Tailscale) or different subnets can learn
  reachable return addresses automatically, and re-entering an existing peer's IP
  updates it and reconnects immediately. Outbound heartbeats no longer block when
  the local server port is not ready, `fastReconnect` preserves earlier poll
  deadlines and retries promptly on failure, and WebSocket reconnect upgrade, pause
  gating, queue budgets, and heartbeat probes were tightened (#5345 #5346 #5349
  #5350 #5353 #5369).

- 🖥️ **macOS native clipboard, Windows multi-monitor, and Linux tray fixes**
  macOS clipboard image reads now pull raw bytes directly from `NSPasteboard` to
  preserve full HiDPI screenshot resolution with Display P3 sRGB normalization and
  EXIF orientation, and file pastes write directly via native `NSPasteboard`.
  Windows multi-monitor/portrait/HiDPI detection, focus contention, and Windows 11
  search window blur compatibility were fixed. System tray migrated from
  `ComposeNativeTray` to `nucleus.tray 3.0.0`, resolving abnormal KDE Plasma tray
  left-click behavior (#5208 #5358 #5360 #5361 #5364 #5366 #5367).

- 📋 **Unified clipboard conflict policy (RustDesk, Universal Clipboard & Xcode)**
  Unified desktop clipboard conflict rules across macOS, Windows, and Linux;
  recognized RustDesk clipboard markers and macOS Xcode device pasteboard sync to
  prevent rewrite loops and allow Source Exclusions to match RustDesk in the
  background; added a one-time hint when Apple Universal Clipboard and CrossPaste
  both sync Apple devices (#5310 #5311 #5315 #5351 #5352).

- 🔔 **Persistent desktop Notifications & background system alerts**
  Added a persistent in-app Notifications panel to review saved notices, and
  delivered error/warning notifications through macOS Notification Center and
  Windows tray balloons while the main window is hidden (#5316 #5317 #5325
  #5336).

- 🤖 **MCP latest-item & image content support**
  `get_paste_item` now returns the latest clipboard item when `id` is omitted,
  includes absolute file paths and image content, and MCP prefers Streamable HTTP
  (#5326 #5338).

- 🧩 **Chrome extension converted to local-only clipboard manager**
  Retired LAN sync and pairing from the Chrome extension while Cloud Clipboard is
  in development, tightening manifest permissions and keeping standalone local
  clipboard history management (#5356).

# Bug Fixes 🐛

- :bug: Avoid removed v2 SAS negotiation and keep peer unverified on showToken 404 (#5371)
- :bug: Preserve earlier poll deadline and retry promptly on fastReconnect failure (#5369)
- :bug: Preserve full HiDPI screenshot resolution when reading macOS clipboard (#5367)
- :bug: Write macOS file pastes directly via native NSPasteboard (#5361)
- :bug: Fix Windows multi-monitor display detection, focus contention, and search window blur (#5358)
- :lock: Harden pairing and pull routes (#5355)
- :bug: Avoid blocking outbound heartbeats when local server port is not ready (#5353)
- :bug: Recognize RustDesk clipboard marker and unify desktop clipboard conflict policy (#5352)
- :bug: Record observed peer source IP on authenticated sync requests (#5350)
- :bug: Add WS pause gating, inbound business queue budget, and extension heartbeat_ack support (#5346)
- :bug: Fix WebSocket reconnect upgrade, pending request fast-fail, cancellation handling, and heartbeat probe (#5345)
- :bug: Reject pairing tokens while no pairing session is open (#5322)
- :bug: Show notifications as tray balloons on Windows while the main window is hidden (#5317)
- :bug: Post notifications to Notification Center on macOS while the main window is hidden (#5316)
- :bug: Use the local paste id when writing a received non-file paste to the pasteboard (#5314)
- :bug: Treat Xcode device pasteboard sync content like Universal Clipboard on macOS (#5310)
- :bug: Route basePath storage through expect encodeStoredPath/decodeStoredPath (#5308)
- :bug: Keep bringing the window to the front when AttachThreadInput fails on Windows (#5304)
- :bug: Hide the paste panel button while a full-screen app is on its display (#5302)

# New Features ✨

- :lipstick: Distinguish iPhone, iPad, and iPhone Duo in device lists (#5342)
- :sparkles: Let MCP agents read the latest clipboard item and see image content (#5338)
- :sparkles: Add a persistent desktop notification center (#5325)
- :sparkles: Show a one-time hint when Universal Clipboard and CrossPaste both sync Apple devices (#5315)

# Multiplatform · Refactor · Code Style 🔨

- :recycle: Convert Chrome extension to local-only clipboard manager (#5356)
- :hammer: Defer the launch state in GuidePasteDataService (#5343)
- :globe_with_meridians: Rename the notification center title to avoid the system Notification Center name (#5336)
- :zap: Log network interface diagnostics only when they change (#5327)
- :hammer: Replace deprecated Ktor reads and prefer Streamable HTTP for MCP (#5326)
- :white_check_mark: Remove never-failing and duplicate unit tests (#5306)
- :art: Fix Kotlin compiler warnings in CI build output (#5303)

# Documentation 📝

- :memo: Add multilingual READMEs for all supported app languages (#5362)
- :memo: Add Turkish README translation (#5354)

# Build & CI 👷

- :zap: Avoid duplicate cross-border OSS upload and tune ossutil concurrency (#5376)
- :construction_worker: Make contributors workflow manual-only (workflow_dispatch) (#5368)
- :construction_worker: Target default branch in contributors workflow (#5359)
- :construction_worker: Use GITHUB_TOKEN for issue translation and Claude review instead of a bot account PAT (#5333)

# Dependencies ⬆️

- :arrow_up: Bump com.github.ajalt.clikt:clikt from 5.1.0 to 5.2.1 (#5374)
- :arrow_up: Bump io.mockk:mockk from 1.14.12 to 1.14.13 (#5375)
- :arrow_up: Bump nucleus.tray to 3.0.2 and filekit to 0.17.1 (#5377)
- :arrow_up: Bump ktor from 3.6.1 to 3.6.2 (#5373)
- :arrow_up: Migrate from ComposeNativeTray 2.1.7 to nucleus.tray 3.0.0 (#5364)
- :arrow_up: Bump gradle-wrapper from 9.9.1 to 9.9.3 (#5365)
- :arrow_up: Upgrade Compose Multiplatform to 1.13.0 and align sub-dependencies (#5363)
- :arrow_up: Bump ch.qos.logback:logback-classic from 1.6.6 to 1.6.8 (#5348)
- :arrow_up: Bump com.helger:ph-css from 8.4.0 to 8.4.1 (#5347)
- :arrow_up: Bump gradle-wrapper from 9.9.0 to 9.9.1 (#5344)
- :arrow_up: Bump com.helger:ph-css from 8.2.3 to 8.4.0 (#5340)
- :arrow_up: Bump io.mockk:mockk from 1.14.11 to 1.14.12 (#5339)
- :arrow_up: Bump bundled JBR from 25.0.4.1 b610.67 to b635.79 (#5334)
- :arrow_up: Bump jmdns from 3.6.3 to 3.6.5 (#5332)
- :arrow_up: Bump io.github.oshai:kotlin-logging from 8.0.4 to 8.0.6 (#5330)
- :arrow_up: Bump metadata-extractor from 2.21.0 to 2.22.0 (#5329)
- :arrow_up: Bump gradle wrapper from 9.8.1 to 9.9.0 (#5328)
- :arrow_up: Bump io.modelcontextprotocol:kotlin-sdk-server (#5320)
- :arrow_up: Bump io.github.vinceglb:filekit-dialogs from 0.16.0 to 0.17.0 (#5319)
- :arrow_up: Bump ktor from 3.5.2 to 3.6.1 (#5318)
- :arrow_up: Bump com.ibm.icu:icu4j from 78.3 to 79.1 (#5299)
- :arrow_up: Bump ch.qos.logback:logback-classic from 1.6.5 to 1.6.6 (#5298)
- :arrow_up: Bump org.jetbrains.kotlinx:kotlinx-serialization-json (#5297)
- :arrow_up: Bump web vite to 6.4.5 and vitest to 4.1.12 for security fixes (#5295)

# [2.3.1] - 2026-10-28
# Highlights 🌟

- 📋 **Floating paste button fixes**
  Fixed interaction issues with the floating paste button and its panel;
  on Wayland its pastes now reach native Wayland apps, because clipboard
  writes go straight into the Wayland clipboard instead of an XWayland
  selection that KWin mirrors only while CrossPaste has the focus
  (#5283 #5284 #5285 #5286 #5292 #5293).

- 🪟 **MSIX packages declare their firewall rules**
  Inbound TCP/UDP for `bin\CrossPaste.exe` on domain and private networks
  is declared in the package, so Windows stops re-prompting after every
  versioned-path update and no longer accumulates dead prompt rules. The
  CLI execution aliases moved into the main Application, because the
  Store rejects a hidden second Application as headless; release CI now
  asserts both (#5287 #5288 #5289 #5290).

- 🔍 **Search window double-click paste and keyboard-driven top bar**
  Double-click paste honors the system double-click interval and reads
  Shift from the click itself; every search window shortcut goes through
  one resolver keyed by the focused zone, which adds keyboard navigation
  across the type filter, tags and settings (#5277 #5278 #5279 #5280
  #5281 #5282).

# Bug Fixes 🐛

- :bug: Write the Wayland clipboard natively so background writes reach Wayland apps (#5293)
- :bug: Fold the MSIX CLI aliases into the main Application so the Store accepts it (#5290)
- :bug: Declare MSIX firewall rules so Store updates stop re-prompting (#5288)
- :bug: Highlight the clicked row in the paste panel (#5286)
- :bug: Make the macOS paste panel stay on screen and paste into the focused app (#5284)
- :bug: Read Shift from the click itself in the search window list (#5280)
- :bug: Honor the system double-click interval in the search window (#5278)
- :bug: Keep development.properties and stray .claude folders out of release jars (#5273)

# New Features ✨

- :sparkles: Drive the search window top bar from the keyboard (#5282)
- :sparkles: Tint tag chips with their color and give emphasized chips a heavier edge (#5274)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Route search window shortcuts through one key resolver keyed by focused zone (#5281)

# Build & CI 👷

- :construction_worker: Assert the Store MSIX keeps its firewall rules (#5289)

# [2.3.0] - 2026-10-23
# Highlights 🌟

- 🪟 **Windows MSIX installs again**
  The 2.2.0 and 2.2.1 installer packages failed with 0x80080204 on
  current Windows builds because two appExecutionAlias extensions were
  declared under one Application. The manifest now declares the CLI
  alias in its own Application, so the package installs and updates
  cleanly (#5188 #5189).

- 🧩 **Local process plugins in the paste context menu**
  A plugin is a folder with a `manifest.json` and a script or program;
  CrossPaste runs it with the paste on stdin and applies stdout to the
  clipboard, history, a notification or the browser. Plugins start
  disabled and are managed under Extensions → Plugins. A bundled
  Translate plugin offers a target-language submenu (#5210 #5212 #5228).

- 🔄 **Catch up on missed pastes when a peer reconnects**
  Desktop pulls a trusted peer's pastes through an incremental cursor
  whenever the peer becomes connected, filling in what was missed while
  it was offline; remote pastes with invalid content are discarded
  instead of being written to the clipboard (#4897).

- ⌨️ **`crosspaste` is the CLI on Windows installs**
  Installer and Microsoft Store packages register both `crosspaste` and
  `crosspaste-cli` as CLI aliases, the Store package ships the CLI, and
  the control socket moved out of the MSIX-virtualized temp directory so
  CLI commands no longer report the app as not running (#5190 #5191
  #5192 #5193 #5195).

- 🐧 **Linux link/file opening, RPM packages and a dnf repository**
  Links, HTML, RTF and files open through xdg-open, "show in file
  manager" selects the file via FileManager1, EL9 RPM packages for
  x86_64 and aarch64 are published alongside the deb, and RPM installs
  subscribe to a signed dnf repository (#5184 #5185 #5186 #5187).

- 📋 **Paste injection waits for the target app**
  On macOS and Windows the paste keystroke is injected only after the
  previous app is back in the foreground (otherwise the user is asked to
  paste manually), shortcut-triggered pastes wait for the shortcut keys to
  be released, X11 waits for the target window, and the keystroke itself
  is sent in one SendInput call on Windows and as flagged events on macOS
  (#5247).

# Bug Fixes 🐛

- :bug: Keep keyboard focus off search window controls so Enter still pastes after a click (#5267)
- :bug: Exclude all CrossPaste windows from the Windows previous-app record (#5264)
- :bug: Switch the macOS activation policy when the main window hides so the first search window show is not dismissed (#5262)
- :bug: Post the macOS paste shortcut as flagged key events without separate modifier key events (#5252)
- :bug: Send the Windows paste keystroke in one SendInput call with reverse release order, scan codes and extended-key flags (#5250)
- :bug: Inject the paste only after the previous app is back in the foreground on macOS and Windows (#5248)
- :bug: Wait for the target window to become active before injecting the X11 paste keystroke (#5246)
- :bug: Wait for the shortcut keys to be released before injecting a shortcut-triggered paste (#5244)
- :bug: Stop macOS search focus rechecks from blocking the EDT on AppKit (#5242)
- :bug: Require a drag threshold before starting drag-and-drop in the search window (#5239)
- :bug: Keep the newest paste fully in view when prepended at the list start (#5237)
- :bug: Discard remote pastes with invalid content instead of writing them to the clipboard (#5234)
- :bug: Fix macOS search window dismissal and tray toggle races (#5215)
- :bug: Report Windows plugin script failures as a single line (#5229)
- :bug: Normalize launcher resources dir on all platforms and drop skiko fallback (#5226)
- :bug: Stabilize Windows search window activation and dismissal (#5227)
- :bug: Unmount the token popup when no pairing card is visible (#5223)
- :bug: Skip non-web URLs in clipboard previews (#5224)
- :bug: Close the search window when focus is lost during the startup grace period (#5200)
- :bug: Toggle the search window from the tray icon on Linux (#5206)
- :bug: Hide the pairing-code card after the user rejects it (#5202)
- :bug: Respect Plasma fractional scaling and confirm pairing with Enter (#5201)
- :bug: Normalize Super key events on XWayland (#5199)
- :bug: Declare the MSIX CLI execution alias in its own Application (#5188)
- :bug: Start the CLI socket from the user data directory on Windows (#5195)
- :bug: Show files in the file manager on Linux (#5186)
- :bug: Open browser links, HTML, RTF and files with xdg-open on Linux (#5184)

# New Features ✨

- :sparkles: Make the bubble editor modal over the search window and keep it stacked on top (#5266)
- :sparkles: Attribute OCR and plugin pastes to CrossPaste and show its logo as their source icon (#5240)
- :sparkles: Catch up on missed pastes when a peer reconnects (#5233)
- :sparkles: Plugin submenu actions and a target-language picker for Translate (#5221)
- :sparkles: Run local process plugins from the paste context menu (#5214)
- :sparkles: Scan local plugins and check their compatibility (#5213)
- :sparkles: Draw the logo on the brand gradient with a one-stroke trace animation (#5207)
- :sparkles: Make `crosspaste` launch the CLI on Windows MSIX packages (#5192)
- :lipstick: Outline the main window on Linux so it stands out from other windows (#5204)
- :fire: Remove the sort toggle from the search window (#5235)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Rename PasteAutoPullService to PastePullTrigger (#5263)
- :hammer: Expose the pairing v3 dialog state as a StateFlow (#5231)
- :hammer: Assemble the paste context menu through PasteMenuContributor (#5211)
- :hammer: Provide static and animated CrossPasteLogo composables (#5209)
- :hammer: Make AbstractGlobalCopywriter Compose-free and publish the language as a StateFlow (#5179)
- :hammer: Move MessageType's Compose colour and icon helpers into ui.base (#5180)

# Build & CI 👷

- :construction_worker: Refresh README contributors when an outside contributor's PR is merged (#5232)
- :construction_worker: Publish a signed dnf repository for the RPM channel (#5198)
- :construction_worker: Build the Microsoft Store MSIX in release CI and publish from it (#5194)
- :construction_worker: Build EL9 RPM packages for Linux x86_64 and aarch64 (#5187)

# Dependencies ⬆️

- :arrow_up: Upgrade Compose Multiplatform to 1.12.2 and Navigation to 2.10.0-rc01 (#5218)
- :arrow_up: Upgrade Kotlin to 2.4.21 (#5216)
- :arrow_up: Upgrade the Gradle wrapper to 9.8.1 (#5217)
- :arrow_up: Upgrade SQLDelight to 2.4.1 (#5220)
- :arrow_up: Bump source-map-js to 1.2.2 in the web lockfile (#5197)
- :arrow_up: Bump imageio from 3.15.2 to 3.15.3 (#5256)
- :arrow_up: Bump com.github.ben-manes.caffeine:caffeine (#5258)
- :heavy_minus_sign: Replace ph-css with a built-in inline style parser (#5259 #5261)

# [2.2.1] - 2026-10-09
# Highlights 🌟

- 📋 **Floating paste panel**
  A non-activating floating button lists the clipboard history and
  pastes a row into the focused app on click, with a native
  right-click menu. It works on macOS, Windows and Linux (X11 and
  Wayland, the latter through the RemoteDesktop portal) (#4995 #5039
  #5062 #5063 #5064 #5066 #5068 #5076 #5078 #5079).

- ⬇️ **Background update downloads (Windows portable zip)**
  A newer release is downloaded, verified and extracted in the
  background as soon as the periodic check finds it, throttled to
  1 MB/s, with HTTP range resume across restarts and dropped
  connections; the prompt then offers a one-click restart. A General
  settings switch turns automatic downloads off (#5090 #5091 #5092).

- 🔒 **Password-manager hints and source exclusion**
  Copies that password managers mark as "do not record" (Bitwarden,
  1Password, KeePassXC and others) are now honored on Windows, macOS
  and Linux: they are neither stored nor synced. The Clipboard sources
  page was redesigned so excluded apps can be picked from the running
  apps or browsed for, and match rules skip any source whose name
  contains a given text (#5013 #5015 #5017 #5020).

- 📁 **Large-file destination**
  The large-file Downloads switch is replaced by a destination path:
  files above the backup size limit go to the folder you choose, or
  to the system Downloads folder when it is empty. Receive-side
  same-name conflicts now persist the renamed record correctly and a
  retry can no longer truncate an existing file (#5007 #5038 #5045
  #5047 #5051).

- ⚙️ **Settings information architecture**
  The Advanced group became Clipboard with Recording, Sync and
  Storage pages, size limits moved into one Storage section, Clipboard
  sources moved to Recording, and every row and page title was
  reworded to read without its subtitle. The settings content area
  now uses a grey ground with white section cards, and the theme
  switch is the mobile sun/auto/moon slider (#5046 #5048 #5049 #5052
  #5021 #5022 #5023 #5024 #5028 #5034 #4991).

- 🖥️ **Devices page and multi-homed hosts**
  The Devices page acts on what it shows: the local device heads the
  list, refresh keeps the list, removal asks for confirmation, nearby
  devices can be blocked in place. Peers now learn the address they
  dialed on multi-homed hosts (Windows ICS, hotspots), the interface
  list follows network changes, and a manual add with no usable
  address fails with a message (#4935 #4951 #4953 #4955 #4957 #4959
  #4993 #5026 #4996 #4998 #5000 #5009).

- 🔄 **Sync reliability**
  Received pastes are acknowledged only after they are durable, the
  pairing initiator advertises its own address on the v3 commit so
  one-way-mDNS networks sync both ways after pairing, stale sync rows
  no longer cause duplicate pushes, WebSocket pushes are acknowledged
  so receiver failures fail the task, and push session finalize and
  expiry are serialized (#4894 #4895 #4915 #4936 #4937 #4945 #5086).

- 🛡️ **Data integrity and storage reclaim**
  Storage migration saves the new path before deleting the old store,
  an unreadable config is never overwritten with defaults, deleted
  pastes take their directories with them, import/export no longer
  leave broken records and reject paths escaping managed storage,
  remote LOADING rows always reach a terminal state, concurrent
  releases of the same content no longer delete each other, and a
  startup failure before logging leaves a log and exits non-zero
  (#5094 #5095 #5096 #5097 #5098 #5099 #5124 #5125 #5126 #5127 #5130
  #5131 #5132 #5133 #5140 #5141).

- 🔁 **Relay and sync hardening**
  Clipboard relay now forwards non-file pastes and carries a seen set
  so relays never loop, a removed device can no longer be re-inserted
  by a racing SyncInfo write, failed polls back off quickly, discarded
  pushes free their pre-allocated large-file slots, and headless mode
  stops logging the pairing token (#5108 #5109 #5118 #5119 #5122 #5123
  #5151 #5152 #5155 #5156).

- 🔍 **Search window**
  FTS terms are quoted so punctuation no longer breaks search, the
  selection, query reset and tag filter follow live data, closing
  without pasting returns focus to the previous app, the window closes
  together with the edit bubble, and the panel button recovers after
  its display is unplugged (#5093 #5116 #5117 #5145 #5146 #5147 #5148).

- 🧠 **Memory and runtime**
  Coil's memory cache limit is no longer inflated to 435 MiB, the
  desktop server engine moved from Netty to CIO, Skiko's periodic
  System.gc() runs as a concurrent cycle, and the bundled runtime is
  JBR 25 (#4908 #4911 #4912 #4913 #4831 #5042 #5044).

- 🌐 **UI copy revision**
  English and Chinese copy was revised across the app and the eight
  other languages were revised against the new source, with i18n
  consistency checks and a style guide added (#4961 #4963 #4965 #4967
  #4970 #4972 #4974 #4976 #4979 #4980 #4985 #4986 #4987 #4988).

# Bug Fixes 🐛

- :bug: Capture copies from native Wayland apps via the data-control protocol (#5173)
- :bug: Report the displayed size of EXIF-rotated images in the side preview (#5162)
- :bug: Keep a removed device from being re-inserted by a racing SyncInfo write (#5156)
- :bug: Back off quickly after a failed poll of a regular device (#5152)
- :bug: Close the search window with the bubble and re-place the panel button when its display is gone (#5148)
- :bug: Keep the search window's selection, query reset and tag filter in step with live data (#5146)
- :bug: Stop concurrent releases of the same content from deleting each other (#5141)
- :bug: Discard a macOS pasteboard snapshot when another write lands during the read (#5139)
- :bug: Keep CF_HTML offsets in step with the bytes AWT writes on Windows (#5137)
- :bug: Leave a startup-failure log and exit non-zero when startup fails before logging (#5133)
- :bug: Save the new storage path before deleting the old store during migration (#5131)
- :bug: Refuse to apply a zip update whose staging lost its exe (#5129)
- :bug: Reclaim paste directories and stop import/export from leaving broken records (#5127)
- :bug: Give remote LOADING rows a terminal state and stop orphaning their files (#5125)
- :bug: Relay non-file pastes and make clipboard relay loop-free (#5123)
- :bug: Delete pre-allocated large-file slots when a push is discarded (#5119)
- :bug: Return focus to the previous app when the search window is closed without pasting (#5117)
- :bug: Stop logging the pairing token in headless mode (#5109)
- :bug: Reference MCP-added files at their original path (#5106)
- :bug: Refresh companion flavors when editing a paste from the UI (#5104)
- :bug: Remove tag links when a tag or paste is deleted (#5102)
- :bug: Never overwrite an unreadable app config with defaults (#5099)
- :bug: Keep the owning record when a file is copied out of CrossPaste storage (#5097)
- :bug: Reject import records whose paths escape managed storage (#5095)
- :bug: Quote FTS search terms so punctuation no longer breaks search (#5093)

- :bug: Fix portable update offline trigger, mirror affinity, cross-mirror resume and rate limiter burst (#5092)
- :bug: Self-register the initiator's address on the pairing v3 commit so an acceptor that never sees its mDNS can reach it (#5086)
- :bug: Fix multi-monitor placement, clipping and focus handling for Linux paste panel menu (#5079)
- :bug: Close the floating button's menu on Linux when the user clicks elsewhere (#5078)
- :bug: Let the floating button fade back on Linux when no pointer exit arrives (#5076)
- :bug: Offer a URL paste item as plain text so non-Java apps can paste it (#5072)
- :bug: Keep GuidePasteDataService.initData from throwing into host startup code (#5070)
- :bug: Tell the user to paste manually when no X11 window can be targeted (#5066)
- :bug: Create the paste panel windows as override-redirect on Linux so a click keeps the target app focused (#5064)
- :bug: Give the paste panel button menu an opaque theme background on Linux (#5063)
- :bug: Fix the paste panel corners and button menu glyphs on Windows (#5062)
- :bug: Run the ws-session sync handlers on the test dispatcher to fix a CI flake (#5058)
- :bug: Route the macOS application menu About item to the About page and localize its title (#5054)
- :bug: Let the About page scroll so the app name and version are not squeezed out (#5053)
- :bug: Only offer the large-file destination picker where a storage path manager exists (#5051)
- :bug: Pass --add-opens as a single token so packaged builds start on JBR 25 (#5044)
- :bug: Open the Accessibility privacy pane via open(1) since Desktop.browse drops the deep link on macOS 26 (#5036)
- :bug: Cap the device name marker with a layout modifier so the row can be measured intrinsically (#5026)
- :bug: Stop caching the update site's fixed-name files for 30 days (#5006)
- :bug: Cap the device name marker at half the title line so it cannot starve the name (#4993)
- :bug: Key side preview remember blocks on the data they actually read (#5012)
- :bug: Extract HTML text from the body only, trim it and unescape entities (#5010)
- :bug: Refresh the network settings interface list on network changes (#5009)
- :bug: Fail the manual add when the peer names no address (#5000)
- :bug: Answer /sync/syncInfo with the address the peer dialed (#4998)
- :bug: Update the browser extension to the renamed i18n keys and check its references (#4974)
- :bug: Settle push session finalize and expiry discard under one terminal lock (#4945)
- :bug: Acknowledge received pastes only after they are durable (#4937)
- :bug: Harden MCP server lifecycle and surface start failures in settings (#4931)
- :bug: Isolate JmDNS lifecycle per interface and bind nearby presence to the discovery source (#4929)
- :bug: Keep the Windows network warning dismissal across restarts (#4926)
- :bug: Honor the discovery toggle when resolving interfaces and stop dropping hosts by last octet (#4924)
- :bug: Bound encrypted HTTP payloads and stop caching processors for unknown peers (#4922)
- :bug: Restart pairing v3 session after a lost proof response instead of refreshing the offer (#4919)
- :bug: Acknowledge WebSocket paste_push so receiver failures fail the sync task (#4915)
- :bug: Fix Coil memory cache limit being overridden to 435 MiB (#4912)

# New Features ✨

- :sparkles: Let PasteContentEditor save an HTML paste's background with its content (#5176)
- :zap: Stream exported files straight into the package instead of staging copies (#5166)
- :zap: Record the drag preview layer only for the hovered search card (#5160)
- :zap: Move drop collection, drag-out image decoding and editor serialization off the UI thread (#5150)
- :zap: Index the history list by createTime and re-index FTS only on content changes (#5135)
- :zap: Parse HTML/RTF previews off the UI thread (#5121)
- :zap: Stop the tutorial button pulse after a few cycles and compose device refresh spinners only while they spin (#5111 #5113)

- :sparkles: Download portable-zip updates in the background with bandwidth throttling and resumable downloads (#5091)
- :sparkles: Add devices remove, block and unblock CLI commands (#5087)
- :sparkles: Show sort direction with arrow icons and state-specific tooltips in the search bar (#5081)
- :sparkles: Paste into native Wayland windows through the RemoteDesktop portal (#5068)
- :sparkles: Replace the theme segmented buttons with the mobile sun/auto/moon slider (#5052)
- :sparkles: Replace the large-file Downloads switch with a destination choice and persist conflict renames on receive (#5047)
- :sparkles: Add a floating non-activating paste panel that pastes a history row into the focused app on click (#5039)
- :sparkles: Add a setting to keep received files above the backup size limit in managed storage instead of Downloads (#5038)
- :sparkles: Redesign the Import page: file-aware selection, drop-to-import, gated button and inline result (#5030)
- :sparkles: Layer the content area with grey ground, white section cards and neutral headers (#5022)
- :sparkles: Exclude clipboard sources by match rule (#5020)
- :sparkles: List only excluded apps on the clipboard sources page and add any app by picking it (#5017)
- :sparkles: Honor password-manager clipboard hints on Windows, macOS and Linux (#5015)
- :sparkles: Polish settings screen interactions (#4991)
- :sparkles: Mark the local device row with plain text after its name instead of a status tag (#4959)
- :sparkles: Show the local device as the first row of my devices on desktop (#4957)
- :sparkles: Add a nameTrailing slot to DeviceRowContent for inline markers after the device name (#4955)
- :sparkles: Add a leading item slot to myDevicesSection so the local device can head the list (#4953)
- :sparkles: Make the Devices page act on what it shows (#4935)
- :sparkles: Document MCP tools for agents and reject unknown search filters (#4940)
- :sparkles: Route SOCKS proxies through OkHttp and cap ResourcesClient response sizes (#4933)
- :zap: Make Skiko's periodic System.gc() a concurrent cycle (#4913)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Remove the unreachable image thumbnail pipeline (#5143)
- :fire: Remove the unused hand-written SyncApi.SCHEMA route list (#5158)
- :memo: Fix broken DeepWiki badge and bump download badge to v2.2.1 (#5107)

- :hammer: Name what a clipboard write includes with PasteWriteScope (#5074)
- :hammer: Mark the device row ripple read-only and skip hover tracking on disabled rows (#5057)
- :hammer: Clear the Compose 1.12 deprecation warnings in the device row and NonActivatingWindow (#5056)
- :hammer: Restructure the settings tree so common settings are not buried under Advanced (#5048)
- :hammer: Parameterize SettingSectionCard container color, border and modifier (#5021)
- :hammer: Prepare shared device UI for mobile: platform display name, two-line names, neutral section headers, extracted nearby actions (#4951)
- :hammer: Rename shared i18n keys that no longer match their copy (#4970)
- :hammer: Rename, merge, and delete desktop-only i18n keys (#4967)
- :hammer: Replace Netty server engine with CIO on desktop (#4911)
- :hammer: Extract the Glama MCP entrypoint script from the Dockerfile (#4939)
- :art: Compact the Export page type picker into filter chips and add the tagged-only icon (#5032)
- :art: Put the Share page on the content ground with section cards (#5034)
- :art: Group the OCR language packs into section cards on the grey ground (#5028)
- :art: Tint the pressed state of cards on the grey ground with primary (#5024)
- :art: Keep the hairline border only on cards that group several rows (#5023)
- :art: Spell HTML and RTF consistently in i18n strings (#4949)
- :art: Capitalize the HTML paste type name in every language (#4947)
- :memo: Rewrite settings copy so each row and page reads without its subtitle (#5049)
- :memo: Revise English and Chinese copy for settings, storage, update, CLI, and MCP screens (#4963)
- :memo: Revise English and Chinese copy for devices, pairing, search, notifications, and About (#4965)
- :memo: Revise Traditional Chinese, Korean, German, Persian, Spanish, Portuguese, French and Japanese copy against the new English source (#4972 #4976 #4979 #4980 #4985 #4986 #4987 #4988)
- :memo: Declare Glama MCP directory maintainers (#4938)
- :memo: Mark command-line mode as shipped in roadmap (#4907)
- :memo: Tighten Chrome Extension and CLI feature blurbs to one line (#4906)
- :memo: Add Trendshift and mcpservers.org badges to README (#4904 #4920)

# Build & CI 👷

- :white_check_mark: Keep real shells and wall-clock waits out of the fast test tier (#5164)
- :white_check_mark: Make eight silently skipped tests run and guard against non-void test methods (#5115)
- :white_check_mark: Share a withIsolatedHome helper that restores HOME in CLI tests (#5144)
- :white_check_mark: Initialize JsonUtils before FilePushServiceTest builds paste items (#5154)
- :arrow_up: Bump gradle-wrapper from 9.7.1 to 9.8.0 (#5169)

- :white_check_mark: Add a logback config to the e2e harness so JmDNS debug output stops drowning the results (#5085)
- :white_check_mark: Add i18n consistency checks and the i18n style guide (#4961)
- :whale: Add Glama stdio Dockerfile for the MCP server (#4916)
- :heavy_minus_sign: Remove unused kotter entry from the version catalog (#4917)

# Dependencies ⬆️

- :arrow_up: Migrate the bundled runtime to JBR 25.0.4.1 b610.67 (#4831 #5042)
- :arrow_up: Upgrade Compose Multiplatform to 1.12.1 and Navigation to 2.10.0-beta01 (#5055)
- :arrow_up: Bump kotlin from 2.4.10 to 2.4.20 (#5001)
- :arrow_up: Bump sqldelight from 2.3.2 to 2.4.0 (#5061)
- :arrow_up: Bump coil from 3.6.0 to 3.6.3 (#4941 #5060)
- :arrow_up: Bump imageio from 3.14.0 to 3.15.2 (#4989 #5083)
- :arrow_up: Bump ch.qos.logback:logback-classic from 1.6.3 to 1.6.5 (#5084 #5171)
- :arrow_up: Bump com.github.ben-manes.caffeine:caffeine (#5082)
- :arrow_up: Bump io.github.vinceglb:filekit-dialogs from 0.15.0 to 0.16.0 (#5004)
- :arrow_up: Bump dev.nucleusframework:composenativetray-jvm (#4942 #5172)
- :arrow_up: Bump com.squareup.okio:okio from 3.18.1 to 3.18.2 (#4943)
- :arrow_up: Bump com.mohamedrejeb.richeditor:richeditor-compose (#4909 #5168)
- :arrow_up: Bump org.yaml:snakeyaml from 2.6 to 2.7 (#4910)
- :arrow_up: Bump com.helger:ph-css from 8.2.1 to 8.2.2 (#5170)
- :arrow_up: Bump vitest to 4.1.11 and browserslist/baseline-browser-mapping to fix Dependabot alerts (#4994)

# [2.2.0] - 2026-08-31
# Highlights 🌟

- ⌨️ **CrossPaste CLI**
  Every desktop package now ships a native command-line tool,
  `crosspaste` (macOS offers a one-click terminal command install on
  first launch, and Windows offers one-click add-to-PATH). Copy with a
  pipe (`echo hello | crosspaste`), paste, search history with the
  same filters as the search window, pick entries in a full-screen
  fuzzy picker, edit an entry in `$EDITOR`, and stream new pastes live
  with `watch` — plus pair devices and run the app headless on
  servers, all from the terminal and your scripts. In sixel-capable
  terminals, clipboard images even preview inline as real pixels. See
  the
  [CLI guide](https://github.com/CrossPaste/crosspaste-desktop/blob/main/doc/en/CLI.md)
  for every command and example (#243 #3828 #4769 #4771 #4776 #4778
  #4780 #4782 #4786 #4788 #4790 #4809 #4812 #4815 #4817 #4822 #4824
  #4826 #4828 #4836 #4841 #4849 #4850 #4851 #4852 #4859 #4893).

- 🔐 **Next-generation device pairing**
  Device pairing now verifies a one-time 6-digit PIN — rotating every
  30 seconds on the accepting device — through a SPAKE2 (RFC 9382)
  password-authenticated key exchange, so nothing on the network can
  intercept the pairing or learn anything from a wrong guess, and
  cumulative online PIN guesses are capped. The elliptic-curve
  arithmetic runs on a constant-time OpenSSL libcrypto pinned and
  bundled with the app, with a fail-closed startup probe. Devices on
  older versions keep pairing through the previous flow (#4859 #4861
  #4863 #4865 #4867 #4869 #4875 #4877 #4881).

- 🪟 **More reliable Windows clipboard capture**
  Rapid clipboard bursts are coalesced into one snapshot through a
  single-consumer pipeline, fixing interference with Snipping Tool's
  PrtScr auto-save on Windows 11; duplicate image records from a
  single copy are deduplicated; and SQLite's busy timeout now takes
  effect, fixing sporadic write failures under contention (#4737
  #4791 #4793 #4796 #4798 #4799).

- 🎨 **UI improvements**
  The UI framework is upgraded to Compose Multiplatform 1.12, and
  following the system light/dark mode is now correct from the very
  first frame — no more flash at launch. The system tray now shares a
  single implementation across macOS, Windows, and Linux; the main
  window height is clamped to the usable screen area so the bottom of
  the UI can no longer end up below the screen edge; long paste titles
  clipped in the side panel show a tooltip on hover and title edits
  are committed when focus moves away; and the settings font dropdown
  now closes in a single click (#4759 #4761 #4885 #4886 #4887 #4901
  #4902 #4903).

# Bug Fixes 🐛

- :bug: Show tooltip for clipped paste title and commit title edit on focus loss (#4903)
- :bug: Trim surrounding whitespace when creating UrlPasteItem (#4899)
- :bug: Stop pushing pastes to stale disconnected sync rows (#4895)
- :bug: Drain sessions in WsSessionManager.closeAll to fix concurrent iteration flake (#4890)
- :bug: Use origin.remoteAddress instead of remoteHost in pairing v3 routes to avoid a blocking reverse DNS lookup (#4875)
- :bug: Read trust request bodies before taking the per-peer pairing lock (#4871 #4873)
- :bug: Unwrap wrapped crypto failures so key mismatch surfaces as DECRYPT_FAIL (#4870 #4872)
- :bug: Cap cumulative pairing v3 online PIN guesses and harden OpenSSL secret hygiene (#4867)
- :bug: Map missing native graphics library to actionable 503 in CLI image route (#4857)
- :bug: Guard cli build script host lookups on unsupported K/N hosts (#4856)
- :bug: Survive mordant's native-Windows raw-mode timeout and restore console modes on exit (#4826)
- :bug: Harden TaskExecutor: tolerate corrupt extraInfo, rethrow cancellation, no-throw submit after shutdown (#4806)
- :bug: Apply sqlite pragmas via connection properties so busy_timeout takes effect (#4799)
- :bug: Discard duplicate local image records via short-window keep-first dedup (#4798)
- :bug: Coalesce Windows clipboard bursts into one snapshot via a single-consumer pipeline (#4796)
- :bug: Harden the headless mode startup and shutdown paths for daemon use (#4782)
- :bug: Give blocked CLI config keys accurate per-key hints (#4774)
- :bug: Reject CLI config keys requiring runtime workflows (#4773)
- :bug: Reject lossy CLI config conversions (#4772)
- :bug: Clamp the main window height to the usable screen area (#4761)

# New Features ✨

- :sparkles: Surface v3 PINs via crosspaste token with acceptance-window arming (#4893)
- :sparkles: Let clicks outside the font dropdown pass through instead of being swallowed (#4887)
- :sparkles: Add a redacted telemetry observer seam to PairingProtocolV3Service (#4881)
- :sparkles: Roll out pairing v3 by advertising PAIRING_VERSION 3 gated on the bundled backend (#4877)
- :sparkles: Add crosspaste token command for acceptor-side pairing code display (#4859)
- :sparkles: Wire sixel rendering into paste inline previews and the pick panel (#4852)
- :sparkles: Add sixel terminal capability probe with DA1 confirmation (#4851)
- :sparkles: Add raw RGBA transcode endpoint for CLI image previews (#4850)
- :sparkles: Add pure-Kotlin sixel encoder with median-cut quantization (#4845 #4849)
- :sparkles: Let a PATH-installed CLI auto-discover a dev app instance (#4843)
- :sparkles: One-click add-to-PATH for the Windows CLI on non-MSIX installs (#4841)
- :sparkles: Show the command line extension entry on every platform and in dev runs (#4836)
- :sparkles: Make edit update the paste in place instead of copying a new entry (#4828)
- :sparkles: Add a watch command streaming new pastes over an NDJSON feed (#4824)
- :sparkles: Add an interactive pick command with a full-screen fuzzy picker (#4822)
- :sparkles: Merge the search command into history with search-window-parity filters (#4817)
- :sparkles: Add an edit command that round-trips a paste through $EDITOR (#4815)
- :sparkles: Treat piped stdin to bare crosspaste as implicit copy and add c/p/h command aliases (#4812)
- :sparkles: Support targeting a dev app instance via CROSSPASTE_USER_DATA_DIR and a :cli:run task (#4810)
- :sparkles: Fit CLI list previews to the terminal width with cell-accurate truncation (#4809)
- :sparkles: Dump image bytes and render inline terminal previews from the CLI (#4790)
- :sparkles: Launch the headless daemon from the CLI and document daemon deployment (#4788)
- :sparkles: Pair devices from the terminal via the /cli pairing API (#4786)
- :sparkles: Improve the CLI terminal experience with pipes, formats, colors, and exit codes (#4780)
- :sparkles: Offer to install the crosspaste terminal command on macOS (#4778)
- :sparkles: Probe app liveness and auto-start the desktop app from the CLI (#4771)
- :sparkles: Serve a local /cli API over a unix domain socket and make the CLI a pure HTTP client (#4769)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Unify the system tray across all three platforms on ComposeNativeTray (#4902)
- :hammer: Make TokenInputRow expect/actual so mobile can provide a flicker-free input (#4900)
- :hammer: Resolve system dark theme directly in composition via dynamic isSystemInDarkTheme (#4886)
- :hammer: Restrict production libcrypto loading to the bundled library with fail-closed startup probe (#4865)
- :hammer: Replace BouncyCastle SPAKE2 EC backend with constant-time OpenSSL via JNA (#4861)
- :art: Downgrade expected heartbeat decrypt-failure logs to warn without stack trace (#4838)
- :art: Clean up Gradle 9 deprecation warnings and Kotlin compiler warnings (#4833)
- :hammer: Derive CLI version at build time and add a cli compile gate to CI (#4767)
- :art: Focus the first token input box when the pairing dialog opens (#4758)
- :art: Auto-close the v3 pairing card when the session is cancelled (#4756)
- :art: Drain the v2 token countdown bar to match v3 pairing cards (#4754)

# Build & CI 👷

- :construction_worker: Auto-download the pinned libcrypto for development runs so pairing v3 loads without a system OpenSSL (#4869)
- :construction_worker: Bundle pinned OpenSSL libcrypto into desktop packages via Conveyor (#4863)
- :construction_worker: Bump Conveyor CLI in CI packaging workflows from v21.0 to v22.1 (#4839)
- :construction_worker: Split the CLI native build into a parallel path-gated CI job (#4803)
- :construction_worker: Tier the test suite so PRs run fast tests and releases run integration suites (#4801)
- :construction_worker: Suppress expected Kotlin/Native disabled-target and cinterop commonization warnings (#4784)
- :construction_worker: Ship the CLI binary in all desktop packages (#4776)
- :white_check_mark: Add an --advertise-address option to the e2e harness (#4752)

# Dependencies ⬆️

- :arrow_up: Bump ComposeNativeTray from 1.3.3 to 2.1.3 for Compose 1.12 support (#4901)
- :arrow_up: Bump io.coil-kt.coil3 from 3.5.0 to 3.6.0 for Compose 1.12 support and GIF/AsyncImage rendering fixes
- :arrow_up: Bump com.mohamedrejeb.richeditor:richeditor-compose from 1.0.0 to 1.1.0 for Compose 1.12 support and a clipboard fix (#4891)
- :arrow_up: Bump gradle-wrapper from 9.7.0 to 9.7.1 (#4889)
- :arrow_up: Upgrade Compose Multiplatform to 1.12.0 (#4885)
- :arrow_up: Bump io.github.vinceglb:filekit-dialogs from 0.14.2 to 0.15.0 (#4819)
- :arrow_up: Bump ch.qos.logback:logback-classic from 1.6.1 to 1.6.3 (#4818)
- :arrow_up: Bump org.bouncycastle:bcprov-jdk18on from 1.85 to 1.85.2 (#4765)
- :arrow_up: Bump org.jetbrains.compose.hot-reload from 1.1.1 to 1.2.0 (#4764)
- :arrow_up: Bump gradle-wrapper from 9.6.1 to 9.7.0 (#4763)
- :arrow_up: Bump postcss to 8.5.26 to fix source map disclosure advisories (#4762)

# [2.1.7] - 2026-08-09
# Highlights 🌟

- 🛡️ **Hardened device sync**
  A full round of security and robustness hardening on the sync path:
  sync connections and control requests strictly verify peer identity,
  file transfers validate path legitimacy and cap resource usage, and
  malformed data can no longer disrupt normal syncing (#4705–#4716).

- 🔗 **More reliable connections**
  A corrupted device record no longer prevents the device list from
  loading; metadata read failures no longer reset the device identity;
  device state changes propagate reliably across the UI; devices now
  show as connected the moment an incoming connection is established,
  instead of waiting for the next liveness poll; and HarmonyOS
  devices are recognized with their own icon (#4695 #4720 #4722 #4724
  #4728 #4747).

- 🚀 **The main window now opens on first launch**
  Fixed an issue on some platforms where the first launch only showed a
  tray icon and no window at all, making it look like the app "wouldn't
  open". The main window now opens automatically on first launch on
  every desktop platform (#4696 #4697).

- 🗄️ **Customizable size limit for large clipboard entries**
  A new setting customizes the maximum size for text, HTML, rich text,
  and link content written into the history (8MB by default). Entries
  over the limit are not recorded, so meaninglessly huge text can't
  bloat the database or slow down the UI; sync skips them too, without
  breaking pull continuity. Files and images are not affected
  (#4699 #4701 #4703 #4704).

- 🎨 **New Appearance settings page**
  Settings now has an Appearance page with a customizable side search
  window height and live preview. Card title bars in the side window
  scale proportionally with card size (#4664 #4674 #4676).

- 🍎 **macOS: hide the Dock icon**
  A new macOS-only setting hides CrossPaste from the Dock, keeping only
  the menu bar icon (#4659 #4677 #4678).

- 🔒 **URL preview fetching can now be turned off**
  A new setting disables fetching a copied link's title and icon, so
  CrossPaste makes no network request for copied URLs — for privacy,
  or to avoid accidentally triggering one-time links. On by default,
  matching the previous behavior (#4742 #4744).

- 🧩 **Chrome extension improvements**
  The extension now decrypts encrypted paste pushes from the desktop
  app, supports the newer SAS/PIN-based pairing flows, and performs
  the authenticated WebSocket handshake so it can keep syncing with
  peers that require authenticated connections (#4683 #4729 #4730
  #4749).

# Bug Fixes 🐛

- :bug: Implement authenticated WebSocket handshake in the Chrome extension (#4749)
- :bug: Resolve device state immediately when an inbound WebSocket session opens (#4747)
- :bug: Dedupe search results by id in the shared search ViewModel (#4733)
- :bug: Decrypt encrypted WS paste push in Chrome extension (#4730)
- :bug: Tolerate corrupted hostInfo JSON per row in device-list mapping (#4728)
- :bug: Never rotate device identity on metadata read failure (#4724)
- :bug: Give SyncRuntimeInfo flow broadcast semantics (#4722)
- :bug: Include network prefix in host info equality (#4720)
- :bug: Make ErrorCode hashCode consistent with equals (#4718)
- :bug: Validate file transfer path metadata correspondence (#4716)
- :bug: Roll back push prepare on session capacity rejection (#4714)
- :bug: Authenticate sync control requests (#4712)
- :bug: Disambiguate WebSocket whole-file pulls (#4711)
- :bug: Authenticate WebSocket sessions (#4710)
- :bug: Bind WebSocket paste identity (#4709)
- :bug: Bound remote file transfer resources (#4708)
- :bug: Fail truncated file chunks (#4707)
- :bug: Bind remote paste to authenticated identity (#4706)
- :bug: Reject unsafe remote file paths (#4705)
- :bug: Prevent paste pull cursor gaps (#4704)
- :bug: Persist paste pull cursor for discarded oversized remote pastes (#4703)
- :bug: Auto-show main window on first launch for all desktop platforms (#4697)
- :bug: Allocate v2 exchange generations before async dispatch and make verifier acquisition atomic (#4693)
- :bug: Release the responder's pending v2 exchange when the initiator abandons pairing (#4690)
- :bug: Fix SPAKE2 session lifecycle races and fail closed pending constant-time EC review (#4663)

# New Features ✨

- :sparkles: Add option to disable URL preview fetching (#4744)
- :sparkles: Add chunked WebSocket payload transfer negotiated via the pairing v3 handshake (dormant until v3 rollout) (#4732)
- :sparkles: Discard oversized non-file paste items to prevent huge database rows (#4699)
- :sparkles: Add HarmonyOS platform support with system icon (#4695)
- :sparkles: Add pairing v2 (SAS) and v3 (SPAKE2 PIN) support to the browser extension (#4683)
- :sparkles: Render pairing v3 acceptor sessions as per-device token cards with auto-close on trust (#4681)
- :sparkles: Add macOS setting to hide the Dock icon (#4677)
- :sparkles: Add appearance settings page with customizable search window height (#4674)
- :sparkles: Add development-only pairing v3 interop flag (#4667)
- :sparkles: Add pairing v3 scenarios (pair-v3, all-v3) to e2e harness (#4665)
- :sparkles: Pairing v3: real SPAKE2/P-256 PakeProvider with RFC 9382 vectors (#4658)
- :sparkles: Pairing v3 Phase 4: desktop UI (#4656)
- :sparkles: Pairing v3 Phase 3: network protocol service, routing, and client API (#4654)
- :sparkles: Pairing v3 foundation: per-device sessions, PIN + SPAKE2 building blocks (#4652)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Scale side paste title bar proportionally with card size (#4676)
- :hammer: Harden pairing v3 interop handshake and trust dialog UX (#4669)
- :hammer: Extract PairingV3Transport seam for in-process pairing v3 tests (#4661)
- :hammer: Split stored paste JSON codec from sync format and fix hashing and size accounting (#4648)
- :hammer: Separate QR bearer token from SAS code at the type level (#4644)
- :hammer: Harden paste process plugin pipeline and cap max non-file paste size input (#4701)

# Build & CI 👷

- :construction_worker: Add Microsoft Store publish automation (#4738)
- :construction_worker: Speed up CI with per-job Gradle caches, konan cache, and superseded-run cancellation (#4689)
- :white_check_mark: Move platform-agnostic tests to core commonTest and cover core/shared in CI (#4646)

# Documentation 📝

- :memo: Replace contact email with support@crosspaste.com (#4671)
- :memo: Add Video link to README navigation
- :memo: Bump README download badge to v2.1.6

# Dependencies ⬆️

- :arrow_up: Bump org.bouncycastle:bcprov-jdk18on from 1.84 to 1.85 (#4741)
- :arrow_up: Bump com.squareup.okio:okio from 3.18.0 to 3.18.1 (#4740)
- :arrow_up: Bump ktor from 3.5.1 to 3.5.2 (#4739)
- :heavy_minus_sign: Drop unused Compose plugin and runtime from shared (#4726)
- :arrow_up: Bump logback-classic from 1.5.38 to 1.6.1 (#4687)
- :arrow_up: Bump io.modelcontextprotocol:kotlin-sdk-server (#4686)
- :arrow_up: Bump kotter from 1.3.0 to 1.4.0 (#4685)
- :arrow_up: Bump metadata-extractor from 2.20.0 to 2.21.0 (#4650)
- :arrow_up: Bump okio from 3.17.0 to 3.18.0 (#4649)
- :arrow_up: Bump compose-shimmer (#4642)
- :arrow_up: Bump richeditor-compose
- :arrow_up: Bump kotlin from 2.4.0 to 2.4.10
- :arrow_up: Bump imageio from 3.13.1 to 3.14.0

# [2.1.6] - 2026-07-07
# Highlights 🌟

- 🔁 **Fixed a clipboard loop between the Chrome extension and desktop**
  Running the Chrome extension and the desktop app on the same machine
  could bounce the same clipboard entry back and forth endlessly,
  flooding the history with duplicates. Both sides now recognize
  content written by the other and no longer re-trigger each other
  (#4619 #4620).

- 🪟 **Upgraded clipboard monitoring on Windows**
  Clipboard monitoring on Windows now uses the AddClipboardFormatListener
  event mechanism, so copied content is picked up faster and more
  reliably. The "copied from" app is now resolved via GetClipboardOwner
  — the program that actually wrote to the clipboard — instead of
  whichever window happened to be in the foreground (#4597 #4606).

- 🪟 **Works on newer Windows builds without wmic**
  Newer Windows 11 builds have removed the wmic tool, which prevented
  CrossPaste from generating a device identifier. It now reads the
  registry MachineGuid instead (#4580).

- 🔍 **Search window resets properly on reopen**
  Reopening the search window or changing the query now scrolls the
  list back to the top and selects the newest entry, instead of keeping
  a stale position or selection (#4595 #4600).

- 📶 **Device discovery prefers your LAN**
  When a computer has multiple network connections (such as a cellular
  modem or a phone hotspot), CrossPaste now ranks local network
  interfaces first when discovering nearby devices (#4568).

- 🐧 **New Linux ARM64 build**
  CrossPaste now ships a Linux ARM64 (aarch64) package, so ARM-based
  Linux devices are supported too (#4581 #4582).

# Bug Fixes 🐛

- :bug: Fix endless clipboard duplication loop between Chrome extension and desktop (#4620)
- :bug: Force PNG output for README avatars to keep circle-mask corners transparent (#4615)
- :bug: Migrate Windows clipboard monitoring to AddClipboardFormatListener (#4606)
- :bug: Reset side search selection and scroll to newest on reopen and query change (#4600)
- :bug: Resolve Windows clipboard source via GetClipboardOwner instead of foreground window (#4597)
- :bug: Pass signing_key to Conveyor in the Linux beta workflow (#4584)
- :bug: Replace deprecated wmic with registry MachineGuid for Windows device UUID (#4580)
- :bug: Lower WindowsProcessUtils version-resource log from error to debug (#4578)
- :bug: Capture network errors in ResourcesClient.request() instead of throwing (#4577)
- :bug: Rank LAN interfaces above cellular for device discovery (#4568)

# New Features ✨

- :sparkles: Add Linux aarch64 (ARM64) build target (#4582)
- :sparkles: Add telnet scenario to e2e harness (#4562)

# Performance ⚡

- :zap: Use plain remember for RichTextState in side preview views (#4618)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Remove runBlocking from DesktopAppLaunchState DI assembly (#4575)
- :hammer: Group Koin module declarations by sub-domain with regions (#4573)
- :hammer: Make ImageHandler and ImageWriter I/O methods suspend (#4570)

# Build & CI 👷

- :construction_worker: Replace contrib.rocks with manually triggered contributors README workflow (#4613)
- :construction_worker: Add manual Linux beta build workflow (#4583)
- :construction_worker: Serve updates from the OSS-backed CDN site (#4560)
- :construction_worker: Mirror the Conveyor update site to a stable OSS prefix (#4559)

# Documentation 📝

- :memo: Fix checkered flag emoji code in commit guide (#4598)

# Dependencies ⬆️

- ⬆️ **Gradle Wrapper** 9.5.1 → 9.6.1 (#4589 #4608)
- ⬆️ **logback-classic** 1.5.34 → 1.5.37 (#4592 #4611)
- ⬆️ **Ktor** 3.5.0 → 3.5.1 (#4607)
- ⬆️ **web build deps** vite / @babel/core security bump (#4593)
- ⬆️ **composenativetray-jvm** bump (#4591)
- ⬆️ **webp-imageio** 0.10.2 → 0.11.0 (#4588)
- ⬆️ **Koin** 4.2.1 → 4.2.2 (#4585)
- ⬆️ **Coil** 3.4.0 → 3.5.0 (#4566)
- ⬆️ **filekit-dialogs** 0.14.1 → 0.14.2 (#4565)
- ⬆️ **HikariCP** 7.0.2 → 7.1.0 (#4564)
- ⬆️ **JNA** 5.19.0 → 5.19.1 (#4563)

# [2.1.5] - 2026-06-11
# Highlights 🌟

- 🛠️ **Fixed "Check for Updates" throwing an error**
  Clicking Check for Updates when a newer version was available threw
  "Cannot call invokeAndWait from the event dispatcher thread" on
  Conveyor-packaged builds (Windows installer and macOS). The trigger
  now runs directly when already on the event dispatch thread, so
  manual update checks work reliably again (#4554 #4555).

# [2.1.4] - 2026-06-10
# Highlights 🌟

- 🔄 **Faster, more reliable reconnection**
  This release focuses on the connection between your devices. When you
  switch Wi-Fi networks, your network address changes, or your computer
  wakes from sleep, CrossPaste now rediscovers your other devices and
  reconnects much faster — no more being stuck "offline" for a long
  time. Even when a device's IP address changes, it reconnects reliably
  (#4506 #4510 #4515 #4519 #4521 #4527 #4529).

- 🆕 **In-app changelog and upgrade reminder**
  You can now see what each update brings right inside the app. When a
  new version is available, a small dot appears in the left menu to
  remind you to upgrade (#4525).

- ⬆️ **Windows (portable zip): update from within the app**
  The Windows portable (zip) build can now update itself. When a new
  version is available, CrossPaste downloads and verifies it, then swaps
  in the new build and restarts — no more manually downloading and
  extracting a fresh zip (#4537).

- 🖱️ **Fixed an endless paste loop**
  Fixed an issue where pressing Cmd/Ctrl+V could trigger an endless
  paste loop in some situations. Pasting is now more reliable (#4501
  #4502).

- ✨ **Smoother device list**
  The device list no longer flickers while re-checking offline devices,
  so it stays steady (#4508).

- 🔤 **No more garbled rich text**
  Copying formatted text from apps such as JetBrains IDEs no longer
  produces garbled characters — clipboard HTML charset detection is now
  much more robust (#4542 #4550).

- 🐧 **Better clipboard on Linux**
  On Wayland, copied content is picked up with much lower latency, and
  CrossPaste now correctly identifies which app a copy came from on
  Hyprland and Sway (#4544 #4546).

# Bug Fixes 🐛

- :bug: Distrust implausible wide-charset labels when decoding clipboard HTML (#4550)
- :bug: Resolve clipboard source app on Wayland via compositor IPC (#4546)
- :bug: Probe X11 clipboard readiness before reading to cut XWayland latency (#4544)
- :bug: Fix garbled clipboard HTML copied from JetBrains IDEs (#4542)
- :bug: Gate `/sync/telnet` address-push to already-paired peers (#4529)
- :bug: Harden network discovery: non-blocking mDNS teardown, debounced rebuild, offline gate (#4515)
- :bug: Stop device list flicker when re-probing offline devices (#4508)
- :bug: Decouple device identity from IP for reliable reconnection (#4506)
- :bug: Suppress shortcut recognition during simulated paste (#4502)
- :bug: Stop swallowing CancellationException in sync resolve loop (#4504)
- :bug: Prevent infinite paste loop from Cmd+V shortcut binding (#4501)
- :bug: Round drag preview corners on web paste cards (#4485)
- :bug: Fix CLI native build after `appInstanceId` moved out of `AppConfig` (#4482)

# New Features ✨

- :sparkles: In-app self-update for the Windows portable-zip distribution (#4537)
- :sparkles: Discovery-driven fast reconnect for paired peers (#4527)
- :sparkles: In-app What's New changelog screen with upgrade badge (#4525)
- :sparkles: Push subnet-matched address on steady-state heartbeat (#4521)
- :sparkles: Push subnet-matched address on `/sync/telnet` to cut mDNS reconnection latency (#4519)
- :sparkles: Self-heal mDNS discovery on OS network changes (#4510)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Measure backoff budget with a monotonic clock (#4548)
- :hammer: Remove Jewel dependency in favor of native Compose Window (#4489)
- :art: Reduce SyncResolver connection-polling log noise (#4523)

# Build & CI 👷

- :construction_worker: Regenerate web version and translation artifacts (#4487)
- :construction_worker: Upgrade GitHub Actions to Node.js 24 runtime (#4480)

# Documentation 📝

- :memo: Default to Chinese for developer interaction in CLAUDE.md (#4512)

# Dependencies ⬆️

- ⬆️ **composenativetray-jvm** bump (#4535)
- ⬆️ **logback-classic** 1.5.32 → 1.5.34 (#4497 #4534)
- ⬆️ **web build deps** rollup / postcss security bump (#4533)
- ⬆️ **Kotlin** 2.3.21 → 2.4.0 (#4513)
- ⬆️ **Compose Multiplatform** 1.11.0 → 1.11.1 (#4511)
- ⬆️ **MCP Kotlin SDK Server** bump (#4517)
- ⬆️ **JNA** 5.18.1 → 5.19.0 (#4516)
- ⬆️ **ph-css** 8.1.1 → 8.2.1 (#4498)
- ⬆️ **Gradle Wrapper** 9.5.0 → 9.5.1 (#4491)
- ⬆️ **kotlin-logging** 8.0.03 → 8.0.4 (#4492)
- ⬆️ **MockK** 1.14.9 → 1.14.11 (#4493)
- ⬆️ **Caffeine** bump (#4494)
- ⬆️ **atomicfu** 0.32.1 → 0.33.0 (#4495)

# [2.1.3] - 2026-05-25
# Highlights 🌟

- 📤 **Faster file sharing across devices**
  Sharing files between your devices is now snappier and more reliable.
  The device you copied from delivers files directly to your other
  devices, instead of making them ask for the data first. This also
  paves the way for the upcoming iOS Share Extension, letting you share
  files straight from any app on your iPhone or iPad to your desktop
  (#4456 #4457 #4467 #4468).

- 🅾️ **Redesigned OCR language settings**
  The OCR (text-from-image) language settings got a cleaner look, with
  each loaded language on its own card. You can now drag languages up
  and down to set their priority — useful when CrossPaste needs to pick
  which language to try first on multilingual images (#4473).

- 🛡️ **Windows: heads-up when your network blocks CrossPaste**
  On Windows, if your network is set to "Public", the Windows Firewall
  silently blocks CrossPaste from finding nearby devices. CrossPaste
  now detects this and offers a one-click shortcut to the Windows
  setting where you can switch the network to Private (#4402 #4404).

- 🖱️ **Smoother drag-and-drop from CrossPaste**
  Dragging items from the CrossPaste side panel into other apps is
  now much better. On macOS, the drag preview no longer hides behind
  the paste window — you can finally see what you're dragging. The
  side panel also handles edge cases more gracefully, so drags don't
  get blocked while previews are still loading, and dragging stays
  smooth even with lots of items on screen. Bonus: you can now drag
  to reorder your search tags too (#4361 #4357 #4377 #4388).

- 🖼️ **Animated GIFs and real video thumbnails in the side preview**
  GIFs in your clipboard history now actually animate (smoothly, even
  for large ones), and video files show a real thumbnail of the first
  frame in the side panel instead of a generic icon. We also fixed a
  rare crash that could happen while previews were loading (#4353 #4410
  #4422 #4438).

# Bug Fixes 🐛

- :bug: Pre-allocate file slots on push receive so the first chunk has somewhere to land (#4468)
- :bug: Namespace nearby device LazyColumn keys to avoid a Compose 1.11 duplicate-key crash (#4470)
- :bug: Bypass JVM system proxy for LAN sync traffic so peer sync no longer hangs behind a configured HTTP proxy (#4449)
- :bug: Make smoke-test orphan-JVM kill order-independent so cleanup keeps working if the launcher reorders `-D` flags (#4452)
- :bug: Replace `dzirbel/compose-material-context-menu` (incompatible with Compose 1.11 `TextContextMenu` API) with an in-tree Material context menu to fix text-field crash (#4448)
- :bug: Stop smoke-test from killing user's PROD CrossPaste and aborting on macOS bash 3.2 (#4445)
- :bug: Serialize Skia codec/bitmap close with in-flight readPixels (#4438)
- :bug: Bring main window to front on every showMainWindow call (#4408)
- :bug: Fix COM ref leak and false-positive warning in Windows network detection (#4404)
- :bug: Composite translucent HTML/RTF preview bg over theme to avoid double-blending (#4400)
- :bug: Sort nvm node versions by parsed semver in web build (#4390)
- :bug: Reset selected index when the search window opens (#4382)
- :bug: Stop surfacing CancellationException as a refresh failure (#4373)
- :bug: Stop ClientEncryptPlugin throwing on bodyless GET and harden pull error handling (#4371)
- :bug: Harden thumbnail extraction and fix .ts TypeScript misclassification (#4367)
- :bug: Resolve npm absolute path in :web build to fix daemon Exec error 2 (#4365)
- :bug: Lower mac paste window level so drag preview is visible (#4361)
- :bug: Skip empty Apple sync tasks and harden side drag preview (#4357)
- :bug: Skip iPhone/iPad peers for Apple Universal Clipboard pastes (#4355)
- :bug: Accept `java.net.URL` transfer data in `DesktopUrlTypePlugin` (#4349)
- :bug: Fix side search crashes on fast horizontal scroll (#4347)
- :bug: Route Apple Universal Clipboard pastes to non-Mac peers (#4344)
- :bug: Correct `.gitignore` entry to `scheduled_tasks.lock`

# New Features ✨

- :sparkles: Add desktop file push protocol — `/sync/paste` push mode + `/sync/file/push` + `/sync/paste/push/complete` (M1+M2) (#4456)
- :sparkles: Add desktop-side client for the file push protocol (M4) (#4457)
- :sparkles: Redesign OCR language rows and add drag-to-reorder for loaded languages (#4473)
- :sparkles: Add `PasteDao.filterExistingIds` for stale-id filtering (#4428)
- :sparkles: Add bulk tag operations to `PasteTagDao` (#4426)
- :sparkles: Animate GIFs in image side preview via Skia codec (#4410)
- :sparkles: Add `UserAttentionService` to gate background pollers on window visibility (#4406)
- :sparkles: Detect Windows Public network profile and offer one-click jump to settings (#4402)
- :sparkles: Add drag-and-drop reordering for search tags (#4377)
- :sparkles: Add Chrome extension release tooling and marketing preview (#4363)
- :sparkles: Preview video files in side panel with native thumbnails (#4353)
- :sparkles: Make device info values selectable for copy (#4320)

# UI Improvements 💄

- :art: Simplify settings description copy across all locales (#4315)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Extract push out of `SyncPasteTaskExecutor` into `SharePushOrchestrator` (#4467)
- :hammer: Extract `DesktopBootstrap` to consolidate process-wide hooks (#4450)
- :hammer: Opt in to `ExperimentalRichTextApi` in HTML/RTF side previews (#4424)
- :hammer: Catch block exceptions inside `launchWhileAttentive` so a single failed tick doesn't kill the poller (#4415)
- :hammer: Regenerate `web/package-lock.json` and `i18n/translations.generated.ts` (#4386)
- :hammer: Lazy-resolve npm in `:web` Gradle config, drop interactive-shell probe (#4384)
- :hammer: Consolidate `MacAcrylicEffect` and tidy small readability issues (#4369)
- :hammer: Extract `hbitmapToBufferedImage` and add `Platform.isApple` (#4359)
- :hammer: Introduce `PasteSourceContext` to bundle paste origin metadata (#4342)
- :hammer: Use `Duration` form for `kotlinx.coroutines.delay` calls (#4340)
- :hammer: Extract `AbstractGlobalCopywriter` to `commonMain` (#4338)
- :hammer: Hoist shared i18n primitives to `commonMain` (#4336)
- :hammer: Clarify `DiscoveryDriver.browse` contract and make `TargetCache` atomic (#4334)
- :hammer: Harden `DiscoveryDriver.close()` and use `DateUtils` in e2e (#4332)
- :hammer: `:e2e` harness review follow-ups (#4329)
- :hammer: Harden `appInstanceId` `loadOrCreate` and surface `OneFilePersist` write failures (#4322)
- :hammer: Harden `appInstanceId` migration against corrupt metadata (#4317)
- :hammer: Extract `appInstanceId` out of `AppConfig` (#4313)
- :hammer: Lazy-init `deviceId` / `deviceName` in `EndpointInfoFactory` (#4311)

# Performance ⚡

- :zap: Decode GIF frames off the UI thread with double buffering (#4422)
- :zap: Defer `dragOffsetX` read to layer phase in `SearchTagsView` (#4388)
- :zap: Stop firing side search load-more on every scroll frame (#4351)

# Testing ✅

- :white_check_mark: Regression tests for `MaterialContextMenu` hover-index and submenu position (#4454)
- :white_check_mark: Regression test for `SkiaAnimatedImageView` close ordering (#4444)
- :white_check_mark: Add `:e2e` real-device test harness (#4318)

# Build & CI 👷

- :construction_worker: Auto-update GitHub Sponsors avatars in README, with historical sponsors and rounded avatar rendering (#4458 #4462 #4464)
- :construction_worker: Add desktop startup smoke test to CI (#4442)
- :construction_worker: Drop `/hyperframes-demo/` from `.gitignore` (#4412)
- :construction_worker: Ignore `/.claude/worktrees/`
- :construction_worker: Ignore `scheduled_task.lock` and `skills-lock.json`
- :construction_worker: Ignore `/hyperframes-demo/` directory
- :construction_worker: Ignore `/.dev-context/` directory (#4309)

# Documentation 📝

- :memo: Require English for GitHub issue and PR content
- :memo: Refresh README, CHANGELOG and Roadmap for v2.0.0 release (#4327)

# Dependencies ⬆️

- ⬆️ **kotlinx-coroutines** 1.10.2 → 1.11.0 (#4474)
- ⬆️ **kotlinx-serialization-json** bump (#4475)
- ⬆️ **kotlin-logging** 8.0.02 → 8.0.03 (#4477)
- ⬆️ **kotter** 1.2.1 → 1.3.0 (#4478)
- ⬆️ **Compose Multiplatform** → 1.11.0 (#4417)
- ⬆️ **Ktor** 3.4.2 → 3.5.0 (#4305 #4429)
- ⬆️ **Kotlin** 2.3.20 → 2.3.21 (#4324)
- ⬆️ **Jewel** 0.34.0-253 → 0.36.0-261 (#4307 #4432 #4434)
- ⬆️ **Compose Shimmer** → 1.5.0-beta02 (#4325 #4436)
- ⬆️ **richeditor-compose** → 1.0.0-rc14 (#4419)
- ⬆️ **filekit-dialogs** 0.13.0 → 0.14.1 (#4430)
- ⬆️ **Gradle Wrapper** 9.4.0 → 9.5.0 (#4394)
- ⬆️ **atomicfu** 0.31.0 → 0.32.1 (#4391)
- ⬆️ **kotlin-logging** 8.0.01 → 8.0.02 (#4392)
- ⬆️ **kotlinx-datetime** bump (#4393)
- ⬆️ **MCP Kotlin SDK Server** bump (#4431)
- ⬆️ **semver** 3.0.0 → 3.1.0 (#4379)
- ⬆️ **compose.hot-reload** bump (#4378)
- ⬆️ **ksoup** 0.2.5 → 0.2.6 (#4380)
- ⬆️ **icu4j** 78.2 → 78.3 (#4308)
- ⬆️ **metadata-extractor** 2.19.0 → 2.20.0 (#4323)

---
**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/2.0.0.2192...2.1.3.2297

# [2.0.0] - 2026-04-26
# Highlights 🌟

- 🌍 **Chrome Extension — first-class platform**
  CrossPaste now ships a Chrome extension that participates in the sync mesh as a real platform. It speaks the same WebSocket sync protocol as the desktop, supports image preview, large file download via WS pulling, right-click copy, install CTAs on oversize notices, and pauses itself via Native Messaging when the desktop app is running on the same machine (#4152 #4157 #4163 #4167 #4175 #4223 #4227 #4230 #4286 #4288).

- 🔌 **WebSocket sync protocol**
  A bidirectional WebSocket sync protocol replaces the previous polling/HTTP flow, with batch paste pull endpoints for incremental sync and an active liveness probe. Reconnection uses a fast-then-slow telnet probe strategy for snappier recovery (#4111 #4119 #4107 #4223).

- 🔐 **SAS-based v2 pairing**
  A new Short-Authentication-String pairing protocol prevents MITM attacks during device pairing, with a `showPairingCode` endpoint and remote-access toggle for lower-friction trust establishment (#4088 #4095).

- 🏗️ **Core module + architectural cleanup**
  Extracted a `core` module to deduplicate shared logic between `app` and `shared`, unified coroutine scopes via a `namedScope` helper, refactored `SyncResolver` to a unified single-pass connection flow, namespaced source icons by `appInstanceId`, and converted `withTimeout` overloads to `Duration` (#4060 #4103 #4191 #4215 #4093).

- 🇵🇹 **Portuguese support**
  Added full Portuguese (`pt`) translations across the app (#4076 #4090 #4284 #4299).

# Bug Fixes 🐛

- :bug: Keep `javaFileListFlavor` alongside `imageFlavor` for single images (#4302)
- :bug: Align `PasteCard.canDrag` with `handleDragStart` guards (#4293)
- :bug: Fail fast when `crosspaste-version.properties` is missing the version key (#4277)
- :bug: Serialize oversize-notice drains to prevent duplicate display (#4275)
- :bug: Use `probe()` instead of `isConnected()` for extension reconnect (#4258)
- :bug: Rethrow `CancellationException` in `WsSession.ping` (#4257)
- :bug: Keep re-pair / edit-note dialogs mounted from `DevicesView` detail view (#4259)
- :bug: Handle `DECRYPT_FAIL` inline in `syncAllDevices` (#4251)
- :bug: Always enqueue oversize-paste notices before notifying side panel (#4247)
- :bug: Preserve Chrome extension scroll position on paste delete (#4237)
- :bug: Fix Chrome extension right-click Copy duplicating HTML/image pastes (#4235)
- :bug: Fix Chrome extension download for MV3 SW + enable image download (#4232)
- :bug: Reactively read port in `CurrentDeviceDialog` (#4213)
- :bug: Restore ESC key binding for `hide_window` and surface it in shortcuts UI (#4183)
- :bug: Fix robustness issues in Chrome extension and Native Messaging integration (#4177)
- :bug: Fix Chrome extension sync ordering and write synced clipboard (#4171)
- :bug: Fix Chrome extension image preview for synced clipboard images (#4170)
- :bug: Fix `PasteData` serializer registration on Kotlin/JS and clean up remote flag handling (#4165)
- :bug: Use KMP-compatible `concatToString` in `ConnectCodeUtils` (#4154)
- :bug: Skip sync for remote clipboard data to prevent duplication (#4147)
- :bug: Fix incorrect MCP SSE endpoint URL in configuration command (#4145)
- :bug: Deprioritize virtual network interfaces in auto-selection (#4137)
- :bug: Fix `SegmentedControlSettingsRow` layout in `twoLine` mode (#4135)
- :bug: Verify connection immediately after server-side trust completes (#4109)
- :bug: Fix pairing-code countdown freeze by reordering trust completion steps (#4101)
- :bug: Fix Sparkle crash by disabling redundant scheduled check and ensuring main-thread dispatching (#4085)
- :bug: Fix missing `add_device_manually_desc` key in `zh_hant` (#4078)
- :bug: Fix HTML/RTF search content returning raw markup (#4061)
- :bug: Fix `ToStartView` showing on open and not appearing when scrolled (#4051)
- :bug: Fix missing `libtesseract.so` in Linux builds since 1.2.6 (#4048)
- :bug: Fix flaky crypto tests that assume wrong-key decryption always throws (#4045)
- :bug: Fix color hex format in `MarketingPasteData` from ARGB to RGBA (#4043)
- :bug: Fix image side preview crop fill and blurry decode size (#4041)
- :bug: Fix notification close button intercepted by native title bar buttons on Windows (#4039)

# New Features ✨

- :sparkles: Add Chrome Extension as a first-class platform type (#4157)
- :sparkles: Make sync protocol fully compatible with Chrome Extension (#4163)
- :sparkles: Add WebSocket-based file pulling for Chrome Extension (#4167)
- :sparkles: Add Native Messaging support to pause Chrome extension when desktop app is running (#4175)
- :sparkles: Active WebSocket probe for Chrome Extension liveness (#4223)
- :sparkles: Notify Chrome extension when paste is skipped for size limit (#4228)
- :sparkles: Chrome extension SyncState parity with desktop (#4227)
- :sparkles: Chrome extension UISupport helpers + install CTA on oversize notice (#4230)
- :sparkles: Add native app download banner to extension settings (#4288)
- :sparkles: Allow Native Messaging from Chrome Web Store release extension ID (#4286)
- :sparkles: Add support for image drag from side panel; warn for file drag (#4282)
- :sparkles: Add user-configurable JVM system-property override file (#4267)
- :sparkles: Add WebSocket sync protocol for bidirectional real-time communication (#4111)
- :sparkles: Add batch paste pull endpoint for incremental sync (#4119)
- :sparkles: Add `showPairingCode` endpoint with remote access toggle (#4095)
- :sparkles: Add SAS-based v2 pairing protocol to prevent MITM attacks (#4088)
- :sparkles: Add loading indicator for pasteboard lazy loading and fix throttle stall (#4053)
- :sparkles: Add Portuguese (`pt`) language support (#4076)
- :sparkles: Add `fa`/`pt` translations for extension-only i18n keys (#4299)

# UI Improvements 💄

- :lipstick: Redesign devices screen with offline grouping and current-device dialog (#4206)
- :lipstick: Add mobile app promotion guide in desktop devices view (#4083)
- :lipstick: Improve Portuguese i18n conciseness for sync-related keys (#4090)
- :art: Align add-device button style with current-device button (#4273)
- :art: Shrink `OfflineToggle` switch scale to 0.7× (#4211)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Stop leaking raw exception messages to notifications (#4291)
- :hammer: Pass `desktopConnected` as prop to `SettingsView` (#4297)
- :hammer: Extract `IMAGE_MIME_MAP` into shared mime utility (#4295)
- :hammer: Switch Chrome extension to `optional_host_permissions` (#4281)
- :hammer: Split `AppSourceIcon` and `SideAppSourceIcon` transformer pipelines (#4271)
- :hammer: Dedupe concurrent `refresh()` calls and support `zh_hant` fallback (#4256)
- :hammer: Extract `useCopyWithNotification` hook (#4249)
- :hammer: Unify Chrome extension version with `crosspaste-version.properties` (#4245)
- :hammer: Polish `WsSessionManager` TOCTOU, ping mutex, `namedScope` (#4224)
- :hammer: Remove P2P Test debug panel from Chrome extension (#4219)
- :hammer: Unify coroutine scopes via `namedScope` helper (#4215)
- :hammer: Extract `core` module and deduplicate `shared`/`app` code (#4060)
- :hammer: Refactor `SyncResolver` to unified single-pass connection flow (#4103)
- :hammer: Namespace source icons by `appInstanceId` (#4191)
- :hammer: Enforce namespaced icon paths in sync endpoints (#4192)
- :hammer: Refactor `WsPullFileRequest` to sealed class, extract plugins, and improve robustness (#4179)
- :hammer: Refactor `addSyncTask` to accept `targetAppInstanceIds` as `Set<String>` (#4181)
- :hammer: Convert `withTimeout`/`withTimeoutOrNull` `Long` overloads to `Duration` (#4093)
- :hammer: Abstract `TrustDeviceView` in `DeviceScope` for platform-specific pairing (#4097)
- :hammer: Replace custom `CountBadgeAuto` with Material 3 `Badge` and add image count badge (#4142)
- :hammer: Refactor `getCrossPasteWebUrl` to use remote locale config from `meta.json` (#4123)
- :hammer: Refactor `searchPasteData.pasteType` to `pasteTypeList` for multi-type filtering (#4121)
- :hammer: Reduce default shortcut key bindings to `show_main` and `show_search` only (#4126)
- :hammer: Migrate `promote.json` to web API and update data model (#4149)
- :hammer: Simplify `DesktopPromoteGuide` to single download button (#4155)
- :hammer: Extract shared `AppSourceIcon` composable (#4196)
- :hammer: Normalize app source icon padding across platforms (#4203)
- :hammer: Remove `getSearchContent`/`getSummary` from `PasteItem`, introduce `PasteItemReader` and `PasteDataHelper` (#4066)
- :heavy_minus_sign: Remove duplicate exception classes from app module (#4099)
- :heavy_minus_sign: Remove unused `material-kolor` dependency (#4081)

# Performance ⚡

- :zap: Improve device reconnection with fast-then-slow telnet probe strategy (#4107)
- :zap: Skip icon pull when local icon file already exists (#4194)

# Build & CI 👷

- :construction_worker: Tighten CI path filters and unify Node version in build-release (#4279)
- :construction_worker: Build Chrome extension zip and upload to OSS on release (#4241)
- :construction_worker: Split CI into app-build and web-build with path filters (#4239)

# Dependencies ⬆️

- ⬆️ **Kotlin** 2.3.10 → 2.3.20 (#4069)
- ⬆️ **Compose Plugin** 1.10.1 → 1.10.3 (#4055 #4068)
- ⬆️ **Ktor** 3.4.0 → 3.4.2 (#4073 #4128)
- ⬆️ **Koin** 4.1.1 → 4.2.1 (#4115 #4159)
- ⬆️ **SQLDelight** 2.2.1 → 2.3.2 (#4114)
- ⬆️ **Conveyor** 1.13 → 2.0 (#4071)
- ⬆️ **Cryptography** 0.5.0 → 0.6.0 (#4132)
- ⬆️ **Coil** 3.3.0 → 3.4.0 (#4210)
- ⬆️ **Lifecycle** 2.9.6 → 2.10.0 (#4070)
- ⬆️ **Logback** 1.5.31 → 1.5.32 (#4134)
- ⬆️ **Okio** 3.16.4 → 3.17.0 (#4133)
- ⬆️ **MCP Kotlin SDK Server** 0.8.4 → 0.9.0+ (#4024 #4113 #4162)
- ⬆️ **Jewel** 0.33.0 → 0.34.0 (#4056 #4129)

---
**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.9.2059...2.0.0.2192

# [1.2.9] - 2026-03-11
# Highlights 🌟

- 🖥️ **Native lazy clipboard writes**
  Files copied to the clipboard are now provided lazily on macOS via `NSPasteboardItemDataProvider` and on Windows via JNA delayed rendering, avoiding upfront materialization of large file payloads (#3929 #3931).

- 🏷️ **Tag-based favorites**
  The legacy boolean "favorite" flag is gone — favorites are now just another tag, opening the door to user-defined organizational tags. New `AppControl` hooks support tag creation and pinning (#3989 #3991).

- 🧱 **Modularization groundwork**
  Initialized `shared-ui` and `web` Gradle modules, moved SQLDelight into the shared module and extracted DAO interfaces, rewrote CLI commands from HTTP to direct DAO and native access, and split `DesktopModule` DI into focused sub-modules (#3954 #3950 #3952 #3937).

- 🎯 **"Sync To" context menu**
  Right-click any paste to send it to a specific device on demand, instead of relying on background sync (#4019).

# Bug Fixes 🐛

- :bug: Fix duplicate JAR version conflicts in MSIX packages (#4026)
- :bug: Fix CLI cross-platform build failures for Windows and cross-compilation (#4030)
- :bug: Fix `SQLITE_BUSY` errors by serializing `SyncRuntimeInfoDao` writes (#3994)
- :bug: Fix `SearchWindow` position flash on macOS after long background (#3984)
- :bug: Fix devices list overlapping FAB and transparent sticky headers (#3982)
- :bug: Refresh storage statistics immediately after cleanup and show progress dialog (#3980)
- :bug: Fix `IllegalStateException` in `compressExportFile` and add export/import tests (#3976)
- :bug: Improve JmDNS service discovery reliability in `refreshAll` and `serviceRemoved` (#3974)
- :bug: Recreate `LazyListState` on window open to reliably reset scroll position (#3962)
- :bug: Fix theme flash from light to dark on startup (#3960)

# New Features ✨

- :sparkles: Add right-click "Sync To" context menu for syncing paste to specific device (#4019)
- :sparkles: Add rounded corners for main window on Windows and Linux (#4006)
- :sparkles: Add adaptive QR code sizing for multi-device compatibility (#4010)
- :sparkles: Add `AppControl` hooks for tag creation and pinning (#3991)
- :sparkles: Auto-close token view when all pending verifiers complete verification (#3972)
- :sparkles: Add headless mode for CLI-only environments (#3863)
- :sparkles: Add Windows native lazy file clipboard write via JNA delayed rendering (#3931)
- :sparkles: Add macOS native lazy file pasteboard write via `NSPasteboardItemDataProvider` (#3929)
- :sparkles: Add `GET /pull/paste` endpoint for iOS pull (#3922)
- :sparkles: Add source exclusion service to filter clipboard by application (#3920)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Merge `addSyncTask` and `addTargetedSyncTask` into single method (#4021)
- :hammer: Extract `PlatformTokenTextField` expect/actual for iOS backspace support (#4017)
- :hammer: Extract platform-specific number keyboard options for iOS compatibility (#4002)
- :hammer: Redesign `FilledDropdown` component to match prototype design (#4000)
- :hammer: Redesign `Counter` component to match prototype stepper design (#3998)
- :hammer: Redesign desktop About page to match mobile layout (#3996)
- :hammer: Convert favorite boolean to tag-based system (#3989)
- :hammer: Extract `ScreenLayout` into `ScreenProvider` interface with configurable padding (#3967)
- :hammer: Extract `SearchPasteData` and `QueryPasteTag` interfaces from DAO layer (#3956)
- :hammer: Extract `ImageLoaders` into individual DI-registered `ImageLoader` instances (#3958)
- :hammer: Initialize `shared-ui` and `web` Gradle modules (#3954)
- :hammer: Rewrite CLI commands from HTTP to direct DAO and native access (#3952)
- :hammer: Move SQLDelight to shared module, extract DAO interfaces, remove CLI bridge (#3950)
- :hammer: Extract `SyncResolverApi` interface and `SyncDeviceManager` class (#3942)
- :hammer: Split `ColorUtils` into `ColorParser`, `ColorConversion`, and `ColorAccessibility` (#3941)
- :hammer: Extract `DesktopModule` DI sub-modules into `DesktopAppModule`, `DesktopNetworkModule`, `DesktopPasteComponentModule`, `DesktopUiModule` (#3937)
- :hammer: Extract User32 utility functions into focused `WindowsProcessUtils`, `WindowsFocusUtils`, `WindowsIconUtils` (#3935)
- :hammer: Extract `FilePullService` from `PullFileTaskExecutor` (#3933)
- :hammer: Extract `PasteReleaseService` and `PasteTagDao` from `PasteDao` (#3926)
- :hammer: Move `sourceExclusions` to desktop-only config and use `DesktopConfigManager` (#3921)

# Performance ⚡

- :zap: Improve QR code layout for narrow screens (#4012)
- :zap: Async font loading and virtualized font dropdown to eliminate UI stutter (#4004)
- :zap: Use content hash as `LaunchedEffect` key to avoid `equals` on large HTML strings (#3948)
- :zap: Truncate HTML DOM for side preview rendering to prevent UI lag (#3939)

# Build & CI 👷

- :construction_worker: Remove CLI native build from GitHub Actions workflows (#4032)
- :construction_worker: Fix Kotlin Default Hierarchy Template warnings for `cli` and `web` modules (#3987)

# Dependencies ⬆️

- ⬆️ **Gradle Wrapper** 9.3.1 → 9.4.0 (#4023)
- ⬆️ **Tesseract Platform** downgraded to 5.5.1-1.5.12 to fix macOS 15.0 minimum-version conflict (#4034)
- ⬆️ **filekit-dialogs** 0.12.0 → 0.13.0 (#4009)
- ⬆️ **SnakeYAML** 2.5 → 2.6 (#4008)
- ⬆️ **imageio** 3.13.0 → 3.13.1 (#3968)
- ⬆️ **MCP Kotlin SDK Server** updated (#3969)
- ⬆️ **composenativetray-jvm** updated (#3924)

---
**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.8.1999...1.2.9.2059

# [1.2.8] - 2026-02-16
# Highlights 🌟

- 🤖 **MCP server**
  CrossPaste now exposes its clipboard history to AI agents through the Model Context Protocol, with a dedicated settings page that lets you toggle the server and configure its port (#3839 #3841).

- ✏️ **BubbleWindow inline editing**
  A new `BubbleWindow` enables inline text and HTML editing directly from the Search window, with a redesigned `PasteTextEditContentView` featuring a floating toolbar and undo/redo (#3837 #3860 #3862).

- ✂️ **Cut with undo**
  Added cut operation with undo support for file and image paste items (#3871).

- 📂 **Smarter large-file sync**
  Large files are now synced directly into the system download directory, and drag-and-drop file pulls follow the same path. The "In Downloads" indicator hides paste items whose backing files have gone missing (#3833 #3842 #3852).

- 🧪 **Testing & code-review push**
  ~700 new unit tests landed across data, sync, network/security, business logic, control layer, utils, ViewModel, and UI state. Multi-instance device-lifecycle integration tests round it out, alongside dozens of code-review-driven fixes for resource leaks, race conditions, and security issues (#3816 #3818 #3820 #3822 #3824 #3825 #3826 #3827).

# Bug Fixes 🐛

- :bug: Fix encrypted file pull failure, retry duplicate files, and missing cleanup (#3916)
- :bug: Fix sync retry loop on `NOT_MATCH_APP_INSTANCE_ID` and delayed `CONNECTED` status on passive device (#3912)
- :bug: Fix `BubbleWindow` white corners and missing tail on Linux (#3910)
- :bug: Fix export count off-by-one, import failure handling and orphaned DB entries (#3908)
- :bug: Fail fast in `ClientEncryptPlugin` when body type is unsupported for encryption (#3902)
- :bug: Harden paste sync pipeline: channel leak, semaphore timeout, and `getProcess` consistency (#3904)
- :bug: Fix `SecureStore` double-check locking and session lifecycle bugs (#3906)
- :bug: Fix import file path collision and export partial failure handling (#3900)
- :bug: Fix cleanup config mismatch: expiration cleanup guarded by wrong flag (#3895)
- :bug: Fix task executor semaphore starvation and unbuffered queue backpressure (#3893)
- :bug: Fix notification race window and unconditional notify in `SyncRuntimeInfoDao` (#3888)
- :bug: Make `started` flag thread-safe with `atomicfu` in `GeneralSyncManager` (#3886)
- :bug: Ensure `notifyExit` completes before scope cancellation via `CompletableDeferred` (#3884)
- :bug: Add missing `return` after `connectState` change to prevent duplicate events (#3882)
- :bug: Enable per-device concurrent sync event processing (#3880)
- :bug: Fix stale `SyncRuntimeInfo` snapshot in sync event processing (#3879)
- :bug: Move sync info diff check from `combine` to `addDevice` to prevent feedback loop (#3876)
- :bug: Fix sync handler coroutine leak and add immediate reconnection on disconnect (#3875)
- :bug: Fix save button and toolbar selection bugs in `PasteHtmlEditContentView` (#3872)
- :bug: Fix `NotFoundNearByDevices` wifi icon tint color (#3850)
- :bug: Fix always-on-top push-pin icon state (#3848)
- :bug: Fix `InfoItem` value text alignment when wrapping (#3831)
- :bug: Fix unchecked cast, short timeout, hardcoded `User-Agent`, and missing design comments (#3814)
- :bug: Fix `StripedMutex` overflow, hardcoded IV size, regex recompilation, and public logger (#3812)
- :bug: Fix Zip Slip vulnerability, regex recompilation, and redundant `hashCode` (#3810)
- :bug: Fix thread-unsafe `RTFEditorKit`, non-local return in `runCatching`, and `Memoize` cache (#3808)
- :bug: Fix share URL encoding, inconsistent delay, missing clipboard copy, and UI issues (#3806)
- :bug: Fix `runBlocking` UI freeze and redundant `koinInject` in device sync UI (#3804)
- :bug: Fix stale discovery toggle, IO thread state write, and dead code in settings (#3800)
- :bug: Fix export filter UI, redundant variable shadow, and Material 2 import (#3798)
- :bug: Fix notification loop, redundant rendering, resource leak, and Material 2 imports (#3796)
- :bug: Fix thread safety, race conditions, and resource leaks in UI infrastructure (#3794)
- :bug: Fix queries returning deleted paste data and `isValid()` treating deleted state as valid (#3792)
- :bug: Fix path resolution silent errors, migration cleanup, and download race condition (#3790)
- :bug: Fix file dialog timing, `runBlocking` in coroutine, dead state, and thread safety (#3788)
- :bug: Fix app lifecycle resource leaks, naming inconsistency, and thread safety (#3786)
- :bug: Fix shortcut key system: wrong macOS rawCode, dead code, fragile reflection (#3784)
- :bug: Fix Linux native integration resource leaks and pointer bugs (#3782)
- :bug: Fix Windows native resource leaks: DC, COM, HICON, GlobalAlloc, and Process (#3780)
- :bug: Fix use-after-free in Swift async dispatches for window management (#3778)
- :bug: Fix `FileExtFetcher` wrong image path and OCR native resource leak (#3776)
- :bug: Fix resource leaks and bitmap copy bug in image processing (#3774)
- :bug: Fix Bonjour service registering with port 0 due to race with server startup (#3772)
- :bug: Fix macOS platform: `getString` memory leak and Keychain duplicate entry handling (#3770)
- :bug: Fix security layer: race condition, null safety, bounds checking, and cleanup (#3768)
- :bug: Fix duplicate retry condition and `check()` crash in sync task executors (#3766)
- :bug: Fix `TxtRecord` sort bug, non-atomic `StateFlow` mutation, and unscoped async (#3764)
- :bug: Fix sync layer: silent error swallowing, duplicate fail counting, and missing callbacks (#3762)
- :bug: Fix network plugins: encryption error handling, scope leak, and stream safety (#3760)
- :bug: Fix client API layer: error handling and logging improvements (#3758)
- :bug: Fix server routing: scope leak, path traversal, exit timeout, and logging gaps (#3756)
- :bug: Fix network layer: server error handling, `HttpClient` leak, and Bonjour robustness (#3754)
- :bug: Fix import/export stream leaks and minor code quality issues (#3752)
- :bug: Fix `FileToUrlPlugin` resource leak and simplify `MultiImagesPlugin` (#3750)
- :bug: Fix image resource leak, redundant hash computation, and silent plugin failures (#3748)
- :bug: Fix consumer/producer pipeline: `StateFlow` update, error logic, and cleanup (#3745)
- :bug: Harden pasteboard service: fix race conditions, NPE risks, and channel redesign (#3742)
- :bug: Fix `launch_at_startup` switch reading wrong config field (#3722)
- :bug: Correct `formatBytes` logic to display decimals for KB/MB/GB (#3699)

# New Features ✨

- :sparkles: Add MCP server for AI agent clipboard data access (#3839)
- :sparkles: Add MCP server settings UI with toggle and port configuration (#3841)
- :sparkles: Add `BubbleWindow` for inline text editing from Search window (#3837)
- :sparkles: Redesign `PasteTextEditContentView` with floating toolbar and undo/redo (#3860)
- :sparkles: Add inline HTML editing in `BubbleWindow` (#3862)
- :sparkles: Add cut operation with undo support for file and image paste items (#3871)
- :sparkles: Force drag-and-drop files to sync to remote download directory (#3842)
- :sparkles: Add "In Downloads" indicator and hide missing-file paste items (#3852)
- :sparkles: Sync large files directly to system download directory (#3833)
- :sparkles: Add granular sync control for specific content types (#3737)
- :sparkles: Add `mutedText` color to `ThemeExt` (#3728)
- :sparkles: Add `getPasteTypeExt()` composable helper for `PasteType` (#3726)
- :sparkles: Add `PasteTypeExt` constants for all paste types (#3724)

# UI Improvements 💄

- :lipstick: Menu item redesign by Pencil (#3720)
- :lipstick: Replace multiple theme colors with unified `CrossPasteColor` M3 theme (#3718)
- :lipstick: Use `FlowRow` for adaptive layout of image info components (#3700)
- :lipstick: Add image file size and format info components (#3697)
- :art: Improve drag-and-drop overlay visual design (#3844)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Simplify `PasteTextEditContentView` layout (#3867)
- :hammer: Add `isLoading` parameter to `DialogActionButton` for reusable loading state (#3835)
- :hammer: Refactor icon system to Material Symbols with unified `IconData` (#3739)
- :hammer: Refactor `GeneralIconButton` to use `IconButtonColors` instead of `iconColor` (#3736)
- :hammer: Refactor `SemanticColorGroup` to use Tailwind CSS color palette (#3734)
- :hammer: Improve `ImageResolution` component flexibility (#3695)
- :hammer: Clean up core data models from code-review session 1 (#3743)

# Testing 🧪

- :white_check_mark: Add 209 unit tests for core data layer (Phase 1) (#3820)
- :white_check_mark: Add 103 unit tests for business logic layer (Phase 2) (#3822)
- :white_check_mark: Add 77 unit tests for network and security layer (Phase 3) (#3824)
- :white_check_mark: Add 116 unit tests for application control layer (Phase 4) (#3825)
- :white_check_mark: Add 63 unit tests for utils and platform layer (Phase 5) (#3826)
- :white_check_mark: Add 62 unit tests for ViewModel and UI state layer (Phase 6) (#3827)
- :white_check_mark: Add 12 sync integration tests for multi-instance device lifecycle (#3818)
- :white_check_mark: Add 111 unit tests for sync layer and fix `HostInfoFilter` DNS resolution (#3816)
- :white_check_mark: Fix flaky tests by replacing `Thread.sleep` with `runTest` (#3858)

# Dependencies ⬆️

- ⬆️ **Kotlin** 2.3.0 → 2.3.10 (#3801)
- ⬆️ **Compose Plugin** 1.10.0 → 1.10.1 (#3856)
- ⬆️ **Gradle Wrapper** 8.14 → 9.3.1 (#3710)
- ⬆️ **Conveyor** 1.12 → 1.13 (#3709)
- ⬆️ **Ktor** 3.3.3 → 3.4.0 (#3701)
- ⬆️ **Logback** 1.5.25 → 1.5.31 (#3708 #3715 #3892)
- ⬆️ **atomicfu** 0.29.0 → 0.31.0 (#3702)
- ⬆️ **MockK** 1.14.7 → 1.14.9 (#3714)
- ⬆️ **download** 5.6.0 → 5.7.0 (#3802)
- ⬆️ **kotlinx-serialization-json** updated (#3703)
- ⬆️ **navigation-compose** updated (#3855)
- ⬆️ **Compose Hot-Reload** updated (#3890)

---
**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.7.1883...1.2.8.1999

# [1.2.7] - 2026-01-25
## 🚀 v1.2.7 - Emergency Hotfix

This release addresses a critical issue where devices were unable to connect or sync due to an incorrectly configured HTTP header.

### ⚠️ Critical Fixes
* **Connection Failure**: Removed manually set `Host` reserved header which caused communication timeouts in certain network environments. ([#3691](https://github.com/CrossPaste/crosspaste-desktop/pull/3691))

### 📝 Other Improvements
* **Compatibility**: Fixed `cursorColor` method for better Android compatibility. ([#3681](https://github.com/CrossPaste/crosspaste-desktop/pull/3681))
* **UI**: Fixed `FileBottomSolid` size calculation logic. ([#3686](https://github.com/CrossPaste/crosspaste-desktop/pull/3686))
* **Internal**: New `getNoDeletePasteDataFlow` for better multiplatform data handling. ([#3688](https://github.com/CrossPaste/crosspaste-desktop/pull/3688))

---
**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.6.1876...1.2.7.1883

# [1.2.6] - 2026-01-21
# Highlights 🌟

- 🎨 **Material 3 Design Overhaul**
  A massive visual upgrade transitioning the entire application to Material 3 principles. This includes a complete refactor of Settings, Device Management, Dialogs, OCR, and Import/Export interfaces for a modern, unified experience (#3516 #3529 #3546 #3560).

- ✏️ **Editable Paste Titles**
  You can now customize and edit the titles of items in your clipboard history directly via the `SidePasteTitleView`, allowing for better organization and quicker identification of important snippets (#3664).

- 🪟 **Enhanced Desktop Aesthetics**
  Significant improvements to platform-specific visuals, including a new frosted glass (translucent) background for the search window on Windows. For macOS, we've introduced support for the "Liquid Glass" effect and ensured full compatibility with macOS 26+ (#3628 #3630 #3643).

- 🔄 **Clipboard Relay & Sync**
  Introduced a new Clipboard Relay system and refactored the task submission architecture. Improved device discovery reliability with network interface fallbacks and enhanced sync status UI (#3662 #3679 #3651).

- 🛠️ **Infrastructure & Performance**
  Upgraded to Kotlin 2.3.0 and Compose 1.10.0. Optimized Bonjour service discovery and resolved critical stability issues, including a SIGSEGV crash in XToolkit for Linux users (#3510 #3637 #3521 #3645).

# Bug Fixes 🐛

- Fix SIGSEGV in XToolkit by deferring JNativeHook initialization (#3645)
- Resolve search window position flickering when opened (#3507)
- Fix layout of platform text in `DeviceRowContent` (#3552)
- Fix flaky `testDecryptionWithWrongKeyPair` unit test (#3568)
- Resolve configuration cache issues for `copyDevProperties` task (#3577)
- Fix AlwaysOnTop button theme color and size inconsistencies (#3606)
- Avoid special fonts in `DeviceDisplayName` to ensure cross-platform compatibility (#3608)
- Resolve x86 compilation error by restricting Liquid Glass to ARM64 (#3643)
- Fix nested padding issues by introducing `InnerScaffold` (#3525)
- Add network interface fallback to ensure service discovery starts reliably (#3679)

# New Features ✨

- :sparkles: Support adding tags to clipboard items (#3389)
- :sparkles: Support keyboard shortcuts for top 9 clipboard items (#3385)
- :sparkles: Add support for F13-F20 function keys (#3515)
- :sparkles: Support toggling search window via global shortcut (#3570)
- :sparkles: Implement Clipboard Relay system for advanced syncing (#3662)
- :sparkles: Enhance i18n tool with unused key detection and auto-cleanup (#3556)
- :sparkles: Implement dynamic debug mode and move About view to desktop source set (#3649)
- :sparkles: Add callback for `TrustByToken` and loading states in device dialogs (#3668)

# UI Improvements 💄

- :lipstick: Refactor major UI components (Settings, Devices, Dialog, Token, Notification, OCR) to Material 3 (#3516 #3529 #3531 #3536 #3546 #3560)
- :lipstick: Implement `AnimatedSegmentedControl` component (#3610)
- :lipstick: Add frosted glass background to search window on Windows (#3628)
- :lipstick: Refactor macOS acrylic background for macOS 26+ support (#3630)
- :lipstick: Implement dynamic semantic color support (#3604)
- :lipstick: Support editing paste item titles in `SidePasteTitleView` (#3664)
- :lipstick: Add `IncompatibleSection` to device detail view (#3519)
- :lipstick: Improve token input readability with adjusted line height (#3538)
- :lipstick: Refine device row UI and state tag appearance (#3602)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Refactor navigation to pass IDs instead of complex objects (#3579)
- :hammer: Rename QR Code to "Pairing Code" across UI and i18n (#3598)
- :hammer: Introduce multi-platform support for Export/Import Param Factories (#3585)
- :hammer: Consolidate MainWindow menu bar into `DesktopMenuBar` component (#3636)
- :hammer: Remove deprecated color contrast support from theme system (#3625 #3632)
- :hammer: Clean up unused code and i18n entries after refactoring (#3575 #3596)

# Performance ⚡

- :zap: Optimize `DesktopPasteBonjourService` discovery and throttling logic (#3521)
- :zap: Track connected host addresses and refactor `PasteClient` headers (#3676)
- :zap: Improve device refresh UX and sync reliability UI (#3651)

# Dependencies ⬆️

- ⬆️ **Kotlin** 2.2.21 → 2.3.0 (#3510)
- ⬆️ **Compose Plugin** 1.9.3 → 1.10.0 (#3637)
- ⬆️ **JBR (JetBrains Runtime)** → 21.0.9b1163.94 (#3634)
- ⬆️ **Jewel** 0.32.1 → 0.33.0 (#3528)
- ⬆️ **Logback** 1.5.20 → 1.5.25 (#3509 #3655)
- ⬆️ **MaterialKolor** 4.0.5 → 4.1.0 (#3639)
- ⬆️ **JmDNS** 3.6.2 → 3.6.3 (#3620)
- ⬆️ **ICU4J** 78.1 → 78.2 (#3656)

# Build & Tooling 👷

- :construction_worker: Update macOS runner to `macos-26` in build-release workflow (#3670)
- :construction_worker: Sync JBR version in `conveyor.conf` with actual runtime version (#3672)
- :bookmark: Update version to 1.2.6 (#3641)

---

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.5.1787...1.2.6.1876

# [1.2.5] - 2025-12-19
# 🚀 Highlights
This is an **urgent release** addressing critical performance issues and streamlining the UI.

- ⚡️ Performance & Stability Hotfix: Addressed UI freezing and lag. We migrated database operations to an async/await pattern with an IO dispatcher and introduced HikariCP to handle concurrency. Also fixed the freeze issue during token refreshes.

- ✂️ UI Streamlining: Removed deprecated and redundant UI elements, including the Main Window clipboard display and the Central Search Window, to provide a cleaner and lighter user experience.

## What's Changed
* :zap: Convert database operations to async/await pattern with IO dispatcher by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3489
* :bug: Fix database concurrency issues by introducing HikariCP by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3491
* :lipstick: Remove clipboard display from Main Window (keep in Sidebar only) by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3492
* :lipstick: Remove Central Search Window implementation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3493
* :hammer: Merge i18n update and sort logic into single script by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3495
* :bug: Resolve token refresh freeze and progress bar issues by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3497
* :sparkles: Make Server interface async and improve shutdown handling by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3499
* :bookmark: Update version to 1.2.5 by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/3502


**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.4.1778...1.2.5.1787

# [1.2.4] - 2025-12-16
# Highlights 🌟

- 🏷️ **Clipboard Item Tagging**
  Organize your clipboard history more effectively with the new tagging system. You can now add custom tags to items, complete with a refined UI for easier management (#3389 #3392 #3415 #3442).

- 📥 **Native System Tray**
  Improved desktop integration with native system tray support, now fully implemented for both Windows and Linux environments (#3413 #3471).

- 🎨 **Visual & UX Polish**
  Introduced macOS acrylic window background effects, overhauled file/folder icons, and added image resolution overlays. Navigation has been smoothed out with consistent back-button behavior (#3404 #3426 #3444 #3448).

- ⌨️ **Smart Shortcuts & Focus**
  Added support for keyboard shortcuts to quickly access the top 9 clipboard items. Window focus logic has been significantly improved for better stability and automatic monitoring (#3378 #3384 #3385).

- ⚡ **Performance & Stability**
  Significant under-the-hood optimizations to reduce application size and memory footprint, resulting in a snappier and more responsive experience (#3383 #3399 #3408).

- 🐧 **Linux AppImage Support**
  Greatly enhanced Linux compatibility with official AppImage packaging support, simplifying installation across different distributions (#3456).

# Bug Fixes 🐛

- Resolve SIGSEGV crash due to unsafe window pointer usage (#3473)
- Fix crash caused by process-based hostname retrieval (#3393)
- Fix migration crash for `PasteTagEntity` (#3392)
- Ensure Settings window automatically appears on first launch (macOS) (#3395)
- Fix drag-and-drop performance issue in `SidePasteItemView` (#3402)
- Prevent tagged items from being removed during deduplication (#3415)
- Fix compilation errors in securedao (#3421)
- Resolve aliasing in side app source icons due to crop transformation (#3432)
- Fix sync control parameter inconsistency in device detail view (#3452)
- Fix incorrect directory size check allowing large folders to bypass limit (#3465)
- Patch incorrect icon paths in decorated window icon keys via reflection (#3469)
- Fix tray menu showing search window instead of main window (#3471)
- Improve main window focus behavior when already visible (#3477)
- Add cache invalidation for native window handles to prevent stale state (#3479)
- Reset active image memory reclamation logic (#3483)


# New Features ✨

- :sparkles: Support adding tags to clipboard items (#3389)
- :sparkles: Support keyboard shortcuts for top 9 clipboard items (#3385)
- :sparkles: Add support for automatic window focus change monitoring (#3384)
- :sparkles: Implement native tray support for Windows and Linux (#3413)
- :sparkles: Add AppImage packaging support for Linux builds (#3456)
- :sparkles: improve window focus logic and display interface (#3378)

# UI Improvements 💄

- :lipstick: Implement acrylic window background (macOS) (#3404)
- :lipstick: Overhaul file and folder icons with modern aesthetics (#3426)
- :lipstick: Display image resolution overlay in side panel (#3444)
- :lipstick: Refine tag chip styling and sizing consistency (#3442)
- :lipstick: Improve text styling with consistent line height configuration (#3430)
- :lipstick: Implemented `FileBottomSolid` to display file info in preview (#3436)
- :lipstick: Refactored `UrlBottomSolid` for layout harmony and readability (#3434)
- :lipstick: Implement navigation improvements with graph routing (#3448)
- :lipstick: Enhance UI consistency with unified background styling (#3450)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Replace Guava with Caffeine to reduce dependency size (#3383)
- :hammer: Consolidate theme logic into unified reactive `ThemeState` (#3397)
- :hammer: Migrate to centralized reactive `AppSizeValue` architecture (#3410)
- :hammer: Refactor UI context management and optimize window state access (#3419)
- :hammer: Refactor bottom solid components to support multiplatform usage (#3440)
- :hammer: Replace `jSystemThemeDetector` with native Compose API (#3446)
- :hammer: Refactor `NavigationEvent` from sealed class to interface pattern (#3454)

# Performance ⚡

- :zap: Optimize UI performance by eliminating unnecessary state (#3399)
- :zap: Add `@Stable` annotation to `PasteDetailInfoItem` (#3406)
- :zap: Optimize image loading and UI performance across multiple components (#3408)
- :zap: Optimize `AppSourceIcon` layout stability and scaling logic (#3417)
- :zap: Optimize scroll performance in `SidePasteboardContentView` (#3438)

# Dependencies ⬆️

- ⬆️ **Jewel** 0.31.0 → 0.32.1 (#3373 #3458)
- ⬆️ **Ktor** 3.3.2 → 3.3.3 (#3386)
- ⬆️ **SQLDelight** 2.0.2 → 2.2.1 (#3343 #3346)
- ⬆️ **Okio** 3.16.2 → 3.16.4 (#3411)
- ⬆️ **Ktlint** 13.1.0 → 14.0.1 (#3457)
- ⬆️ **Ph-css** 8.0.1 → 8.1.1 (#3459)
- ⬆️ **ZXing Core** 3.5.3 → 3.5.4 (#3463)
- ⬆️ **Mockk** 1.14.6 → 1.14.7 (#3462)

# Build & Tooling 👷

- :arrow_up: Upgrade Gradle to 8.14 (#3428)
- :arrow_up: Update Conveyor build action to v21.0 (#3481)
- :construction_worker: Cache Kotlin Native dependencies to speed up build (#3423)
- :package: Set JNA library path for production builds (#3467)
- :loud_sound: Add AWT exception handler for better crash logging (#3475)

---

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.3.1718...1.2.4.1778

# [1.2.3] - 2025-11-25
# Highlights 🌟

- 🖼️ **Optical Character Recognition (OCR)**
  Extract text directly from images in your clipboard. This new module supports asynchronous processing and includes guidance for first-time usage (#3302 #3306 #3321).

- 🧩 **Extensions Framework**
  Added the foundation for the upcoming extension system, including a new management UI, download module, and configurable proxy support (#3291 #3295 #3296).

- 🔎 **Enhanced Search Experience**
  You can now edit text content directly in the search window and use multi-select to paste multiple items in sequence based on your selection order (#3277 #3279).

- 📂 **File & Folder Visualization**
  The clipboard history now visually renders file and folder items, making it easier to distinguish and manage file-based content (#3262).

- 🧹 **Smarter Memory Management**
  The app now proactively clears loaded image memory when the window is hidden, reducing the memory footprint during background operation (#3368).

# Bug Fixes 🐛

- Fix search window pasteboard type selection not resetting (#3226)
- Disable gzip encoding to restore expected decryption behavior (#3242)
- Resolve `zh_hant.properties` not being updated in i18n batch script (#3245)
- Correct middle ellipsis logic for URL text display (#3249)
- Fix NPE in `writePasteboard` when no PasteText item exists (#3256)
- Fix client interface version recognition (#3283)
- Fix settings UI width and scrollbar position (#3293)
- Fix typo in Linux log path (`~/.local/share`) (#3309)
- Bring main window to front when displaying token (#3311)
- Establish bidirectional connection automatically when connecting devices (#3313)
- Resolve secret key loss or mismatch issues (#3316)
- Improve display text when network info is unavailable (#3315)
- Fix incorrect sha512 hash for JBR SDK (#3328)
- Fix macOS app signing, notarization, and runtime compatibility issues (#3332 #3338 #3342)
- Ensure search window displays on top (#3348)
- Restrict URL preview to `text/html` and `application/xml` only (#3350)
- Fix connection address overwrite after failed host connection attempt (#3354)
- Prevent duplicate cropping in `CropTransformation` (#3364)
- Prioritize longer key combinations to prevent prefix misfires (#3371)

# New Features ✨

- :sparkles: Support editing text pasteboard in search window (#3277)
- :sparkles: Support multi-select paste based on selection order (#3279)
- :sparkles: Support rendering files and folders for file pasteboard (#3262)
- :sparkles: Add OCR Module for text extraction (#3302)
- :sparkles: Add extension UI and download module (#3291 #3296)
- :sparkles: Support configurable extension proxy (#3295)
- :sparkles: Support automatic redirect in HttpClient (#3360)

# UI Improvements 💄

- :lipstick: Add extension management UI (#3291)
- :lipstick: Add guidance for first-time OCR usage (#3321)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Remove Debug UI, enable debugging via hot reload (#3228)
- :hammer: Migrate navigation to event-driven architecture (#3230 #3238)
- :hammer: Clean up `libs.versions.toml` (#3234)
- :hammer: Update `UrlBottomSolid` implementation for multi-platform reuse (#3251)
- :hammer: Rename native target to `nativeApp` to avoid template conflicts (#3264)
- :hammer: Extract `SidePasteTitleView` to separate file (#3281)
- :hammer: Modify sync address update strategy to use merge instead of overwrite (#3322)
- :hammer: Remove `JvmStatic` annotation from `commonMain` (#3352)
- :hammer: Abstract `ResourcesClient` implementation for multiplatform reuse (#3356 #3358)
- :hammer: Improve Coil3 fetch implementation (#3366)

# Performance ⚡

- :zap: Make text extraction and related operations asynchronous (#3306)
- :zap: Clear loaded image memory proactively when window is hidden (#3368)
- :zap: Improve image generation service with proper cancellation handling (#3247)

# Dependencies ⬆️

- ⬆️ **Kotlin** 2.2.10 → 2.2.21 (#3257 #3287)
- ⬆️ **Compose Plugin** 1.9.0-rc01 → 1.9.3 (#3232 #3203 #3297)
- ⬆️ **Compose Hot Reload** 1.0.0-beta06 → 1.0.0-rc02 (#3254 #3285)
- ⬆️ **Navigation Compose** 2.9.0-rc02 → 2.9.1 (#3253 #3275)
- ⬆️ **Ktor** 3.2.3 → 3.3.2 (#3236 #3268 #3303)
- ⬆️ **Jewel** 0.30.0 → 0.31.0 (#3273 #3304)
- ⬆️ **Lifecycle** 2.9.3 → 2.9.6 (#3265 #3284)
- ⬆️ **JNA** 5.17.0 → 5.18.1 (#3259 #3267)
- ⬆️ **Logback** 1.5.18 → 1.5.20 (#3266 #3274)
- ⬆️ **Guava** 33.4.8-jre → 33.5.0-jre (#3269)
- ⬆️ **Okio** 3.16.0 → 3.16.2 (#3286)
- ⬆️ **ICU4J** 77.1 → 78.1 (#3299)
- ⬆️ **Ph-css** 8.0.0 → 8.0.1 (#3298)
- ⬆️ **FileKit Dialogs** 0.11.0 → 0.12.0 (#3369)
- ⬆️ **Mockk** 1.14.5 → 1.14.6 (#3344)

# Build & Tooling 👷

- :wrench: Upgrade minimum macOS version to 14.0.0 (#3336)
- :arrow_up: Upgrade JBR version to 21.0.8b1163.69 (#3320 #3330)
- :arrow_up: Upgrade conveyor action version to 20.0 and compatibility level to 19 (#3334 #3340)
- :bug: Fix sign native libraries in tesseract JAR for macOS x86_64 notarization (#3342)

---

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.2.1640...1.2.3.1718

# [1.2.2] - 2025-9-11
# Highlights 🌟

- 🚀 **Database Performance Boost**  
  SQLite is now tuned for better concurrency and responsiveness, improving overall app performance (#3102).

- 🌐 **Network Interface Selection**  
  Choose which network interface CrossPaste uses for discovery and sync, giving you more control in multi-network environments (#3142).

- 📱 **Smarter Device Management**  
  Preview device details before adding, and enjoy a fully reactive sync service with dynamic polling intervals for faster, more reliable connections (#3148 #3166 #3171).

- 📝 **Rich Text Everywhere**  
  HTML clipboard rendering now uses rich text (no Chrome dependency) and RTF is also rendered via RichText (#3193 #3198).

- 🍏 **Native macOS Status Bar**  
  CrossPaste now integrates with the macOS system status bar, offering a more seamless and intuitive interaction experience(#3222).

# Bug Fixes 🐛

- Handle invalid filename characters when syncing files from other systems to Windows (#3074)
- Fix FileNameNormalizer extension preservation and dot-only files (#3076)
- Fix PasteDataScopeImpl implementation (#3132)
- Fix PasteShimmer UI in side window (#3139)
- Fix UI recomposition for `AsyncImagePainter` state changes (#3189)
- Fix infinite sync update loop by checking for actual changes (#3175)
- Integrate Swift dylib compilation with resources pipeline to work with atomicfu (#3181)
- Fix murmurhash3 compilation warnings (#3183)
- Fix issue where scrolling clipboard doesn’t load more items (#3200)
- Normalize HSL inputs for `hslToColor` in `getAdaptiveColor` (#3207)
- Improve error handling in paste data deserialization (#3213)
- Ensure `PasteItem.fromJson` catches exceptions (#3217)
- Remove locale-dependent format directives for cross-platform compatibility (#3221)


# New Features ✨

- :sparkles: Native app menu support (#3053)
- :sparkles: Reintroduce “Clear All Paste” button (#3114)
- :sparkles: Dynamic polling interval adjustment in sync manager (#3171)
- :sparkles: Use rich text rendering for HTML clipboard content (#3193)
- :sparkles: Use RichText to render RTF clipboard content (#3198)
- :sparkles: Smart contrast colour utility for colour palette (#3219)
- :sparkles: Network interface selection (#3142)
- :sparkles: View device details before adding nearby devices (#3148)
- :sparkles: Multi-language support for date/time formatting (#3096)


# UI Improvements 💄

- :lipstick: Newly added clipboard items are displayed at the top (#3073)


# Multiplatform · Refactor · Code Style 🔨

- :hammer: Make `toRGBString` compatible with iOS (#3069)
- :hammer: Move `JsonUtils` to `commonMain` for cross-platform reuse (#3085)
- :hammer: Refactor `build.gradle.kts` and reorder dependencies (#3087)
- :hammer: Migrate shared code to `shared` module in preparation for CLI module creation (#3089)
- :hammer: Rewrite all `toByteArray` calls to `encodeToByteArray` (#3112)
- :hammer: Remove `PasteboardViewProvider` interface to simplify implementation (#3124)
- :hammer: Add `PasteDataScope` and refactor preview views structure (#3130)
- :hammer: Refactor pasteboard-related UI using `PasteDataScope` to avoid repeatedly passing `PasteData` between UI functions (#3136)
- :hammer: Optimize `PasteDataScope` related code (#3138)
- :hammer: Abstract `ResourcesClient` to support multi-platform resource reading (#3150)
- :hammer: Rename `ImageWriter` to `imageHandler` and add read methods (#3152)
- :hammer: Standardize image resource file naming convention (#3154)
- :hammer: Make the device sync service fully reactive (#3166)
- :hammer: Extract independent connection maintenance logic for connected and pending devices (#3168)
- :hammer: Resolve multiplatform support issues for network components (#3177)
- :hammer: Rewrite `SyncPollingManager` to use atomic instead of `@Volatile` for multiplatform support (#3179)
- :hammer: Implement screen navigation and switching in base class for multi-platform reuse (#3185)
- :hammer: Rewrite `ColorUtils` based on ph-css source code (#3191)
- :hammer: Make `border` parameter optional in `HighlightedCard` component (#3187)
- :hammer: Update theme definitions to use non-deprecated `JewelTheme` API (#3215)


# Performance ⚡

- :zap: Configure SQLite for better concurrency and performance (#3102)
- :zap: Optimize search state management and add throttling for pagination (#3211)


# Dependencies ⬆️

- ⬆️ **Compose** 1.8.3 → 1.9.0 (#3118)
- ⬆️ **Compose-plugin** 1.8.2 → 1.9.0-rc01 (#3161)
- ⬆️ **Compose-hot-reload** 1.0.0-beta04 → 1.0.0-beta06 (#3119 #3162)
- ⬆️ **Kotlin** 2.2.0 → 2.2.10 (#3122)
- ⬆️ **Ktor** 3.2.2 → 3.2.3 (#3079)
- ⬆️ **Okio** 3.15.0 → 3.16.0 (#3083)
- ⬆️ **Ksoup** 0.2.4 → 0.2.5 (#3077)
- ⬆️ **Coil** 3.2.0 → 3.3.0 (#3057)
- ⬆️ **Jewel** 0.28.0-252.15920 → 0.30.0-252.26252 (#3056 #3195)
- ⬆️ **Lifecycle** 2.9.1 → 2.9.3 (#3121 #3159)
- ⬆️ **Koin** 4.1.0 → 4.1.1 (#3194)
- ⬆️ **kotlin-logging** 7.0.7 → 7.0.13 (#3080 #3099 #3145)
- ⬆️ **filekit-dialogs** 0.10.0-beta04 → 0.11.0 (#3078 #3205)
- ⬆️ **ktlint-gradle** 13.0.0 → 13.1.0 (#3144)
- ⬆️ **snakeyaml** 2.4 → 2.5 (#3158)
- ⬆️ **jmdns** 3.6.1 → 3.6.2 (#3160)


# Documentation 📝

- :memo: Update product images in README (#3055)
- :memo: Update main image in README (#3065)
- :memo: Add missing `alt` text to Chinese ad images (#3060)
- :memo: Update project documentation (#3116)


# Build & Tooling 👷

- :construction_worker: Switch Claude review to comment-triggered workflow (#3062)
- :construction_worker: Reject dependencies with “dev” versions in Gradle resolution strategy (#3202)


# Tests ✅

- :white_check_mark: Enhance `SecureMessageProcessor` unit tests (#3106)
- :white_check_mark: Add comprehensive unit tests for `DefaultPasteSync` `ProcessManager` and `PasteSingleProcessImpl` (#3108)
- :white_check_mark: Enhance `GeneralSyncManager` unit tests with scope updates (#3110)


---

**Full Changelog**: <https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.1.1551...1.2.2.1640>

# [1.2.1] - 2025-7-26
# Highlights 🌟

- 🌐 **New Language Support**
  German(`de`), French(`fr`), Korean(`ko`), andTraditionalChinese(`zh‑Hant`) are now fully localised, with automatic English fallback for missing keys.

- 🔍 **Sidebar Search Window 2.0**
  brand‑new edge window with its own search box, clipboard list, settings button, context menu, and favourite toggle for lightning‑fast access.

- 🚀 **One‑Click Online Upgrade**
  trigger the updater directly from the app UI to stay current without manual downloads.

- 🖼️ **Smarter Content Intelligence**
  Open Graph title/image extraction, rendered‑image background‑colour analysis, and ANSI text fallback for legacy apps.

- ✨ **Drag & Drop Everywhere**
  drag clips into/out of the *main* window, plus double‑click‑to‑paste in the side window.

- 💄 **Customise Your Workspace**
  choose a custom font, keep the main window *always on top*, pin windows, and enjoy refined icons & dialogs.

# Bug Fixes 🐛

- Fixed uncaught exceptions during update checks (#2863)
- Prevented clipboard‑rendering info from syncing across devices (#2896)
- Resolved Linux tray menu and mixed‑window display issues (#2916 #2920)
- Corrected search footer text contrast and hover states (#2922 #3015)
- Fixed JSON serialisation, index mismatches, RTF icon assignment, and tutorial‑button visibility (#2936 #2973 #2968 #2984)
- Patched HTML background‑colour extraction & alpha‑loss bugs, plus added extra tests (#2988 #2990)
- Fixed window not showing after minimisation on some platforms (#3008)
- Resolve mutex lock conflicts in concurrent operations (#3035)

# New Features ✨

- :sparkles: Native system file dialogs for open/save operations (#2954)
- :sparkles: Right‑click context menu, creation‑time stamp, character count, and hints for pasteboards (#2938 #2946 #2986 #2960)
- :sparkles: Hot‑reload support via *compose‑hot‑reload* (#2994)
- :sparkles: Check‑for‑updates menu item added to the main window (#3023)
- :sparkles: Support for dragging clipboard data across apps in side window (#2956)
- :sparkles: Add configurable paste behavior with primary/mixed type (#3047)

# UI Improvements 💄

- :lipstick: Movable decorative bar and improved notification/dialog layout (#2911 #2942 #2943)
- :lipstick: Settings button in edge window and polished basic‑type icons (#2940 #2944)
- :lipstick: Added quit option, favourite star, pin button, and better default widths (#2951 #2996 #2998 #3000)
- :lipstick: Adjusted dialog width, font‑settings icon, and check‑for‑updates visibility (#2943 #2963 #3023)
- :lipstick: Enhance side panel UI with smart image display and improved sync handling (#3037)
- :lipstick: Improve Windows icon extraction implementation (#3039)

# Multiplatform · Refactor · Code Style 🔨

- :hammer: Replaced **Jsoup → Ksoup** for full multiplatform parsing (#2887)
- :hammer: Unified search window instance & refactored window‑position logic (#2918 #2929)
- :hammer: Moved JVM‑only code and PNG analyser to `DesktopMain`, removed unused SVGs and search methods (#2965 #3021 #2971 #2910)
- :hammer: Created `DesktopClient`, revamped `AppConfig`, `RenderingService`, and general code structure (#2890 #2866 #2894 #2892)

# Performance ⚡

- :zap: Faster page‑title / image extraction and smoother decoration‑bar drag (#2958 #3009)

# Dependencies ⬆️

- ⬆️ **Compose** 1.8.2 → 1.8.3 (#2876)
- ⬆️ **Compose‑plugin** 1.8.1 → 1.8.2 (#2933)
- ⬆️ **Kotlin** 2.1.21 → 2.2.0 (#2899)
- ⬆️ **Ktor** 3.1.3 → 3.2.2 (#2857 #2932 #3026)
- ⬆️ **Okio** 3.12.0 → 3.15.0 (#2858 #2897 #2931)
- ⬆️ **Lifecycle** 2.9.0 → 2.9.1 (#2878)
- ⬆️ **Koin** 4.0.4 → 4.1.0 (#2852)
- ⬆️ **ktlint‑gradle** 12.3.0 → 13.0.0 (#2980)
- ⬆️ **mockk** 1.14.2 → 1.14.5 (#2879 #2982 #3027)
- ⬆️ **webp‑imageio** 0.10.0 → 0.10.2 (#2901 #2982)
- ⬆️ **kotlinx‑serialization‑json** 1.8.1 → 1.9.0 (#2900)
- ⬆️ **kotlinx‑datetime** 0.6.2 → 0.7.1‑0.6.x‑compat (#2979)
- ⬆️ Plus routine bumps to **cryptography**, **turbine**, **coroutines‑core**, **jSystemThemeDetector**, and *compose‑hot‑reload* (#2930 #2855 #2981 #2934 #3028).

# Documentation 📝

- :memo: Added **CLAUDE.md** and refreshed README (#2908 #2854)

# Build & Tooling 👷

- :construction_worker: Introduced **Claude Code Review** workflow, approval bindings, and auto‑close logic (#2909 #2924 #2927 #2953)
- :construction_worker: Split OSS upload steps to prevent CI time‑outs and updated OSS plugin (#3031 #3033)
- :construction_worker: Added hot‑reload build support (#2994)

# Contributors ✨

- **@amir1376** implemented the new *font‑settings* feature (#2961) — welcome aboard!

---

**Full Changelog**: <https://github.com/CrossPaste/crosspaste-desktop/compare/1.2.0.1444...1.2.1.1551>

# [1.2.0] - 2025-6-10
# Highlights 🌟

- 🌐 **Persian Language Support Added**  
  We’ve added support for Persian language (`fa`) to enhance international accessibility.

- 🔍 **Enhanced Search Matching with ICU4J Tokenizer**  
  Search experience has been significantly improved, especially for multi-language content and punctuation-based queries.

- 🧠 **Auto-generate Text from HTML/RTF Clipboard**  
  When copying rich content, plain text versions are now auto-generated to improve compatibility and fallback rendering.

- 🔄 **HTML Charset Enforcement**  
  Introduced `ensureHtmlCharsetUtf8` to fix issues with incorrect HTML encoding on some systems, ensuring consistent display.

- 💡 **New Guide Auto Switch**  
  The usage guide now updates automatically when switching languages.

- 🤝 **Recommendation Sharing Feature**  
  Easily share CrossPaste with your friends through a new built-in recommendation system — complete with preview and social support.

- 🧪 **New Unit Tests**  
  Added tests to ensure correct behavior of reactive `SyncRuntimeInfoDao` flows.

- 🐧 **Ubuntu `.deb` Package Support**  
  Official `.deb` installation support for Ubuntu 22.04 LTS (Jammy) and later has been added.

# Bug Fixes 🐛

- :bug: Prevent crash by specifying parentCoroutineContext during port conflict (#2711)
- :bug: Fix IP address not syncing to other devices after DHCP reassignment (#2715)
- :bug: Fix `AbstractMethodError` in ExpandView (#2727)
- :bug: Correct background and icon color contrast (#2742)
- :bug: Fix ExpandView compilation issue on Android Compose (#2738)
- :bug: Revert `TextOverflow` to `Ellipsis` from `Clip` for better layout (#2812)
- :bug: Fix UI regression issues after refactor (#2824)
- :bug: Fix `rememberCoroutineScope` exits due to partial UI switching (#2839)
- :bug: Fix device sync control settings being unintentionally overridden (#2835)
- :bug: Fix `SQLITE_BUSY` caused by bulk deletion (#2840)
- :bug: Fix incorrect icon color in search window (#2793)

# New Features ✨

- :sparkles: Add auto-scroll support in `ExpandView` component (#2795)
- :sparkles: Automatically update guide when switching languages (#2760)
- :sparkles: Add recommendation sharing feature (#2770)
- :sparkles: Auto-generate missing text from HTML/RTF clipboard (#2828)
- :sparkles: Add `ensureHtmlCharsetUtf8` method (#2831)

# UI Improvements 💄

- :lipstick: Create HighlightedCard display effect (#2703)
- :lipstick: Add vertical alignment to `DialogButtonsView` button row (#2713)
- :lipstick: Add leading/trailing icons to search input (#2723)
- :lipstick: Change toast text alignment to `Justify` (#2744)
- :lipstick: Use Divider (1.dp) in search window (#2777)
- :lipstick: Switch default theme to blue Sea (#2779)
- :lipstick: Enable scrolling for long text (#2791)
- :lipstick: Improve `DialogButtonsView` spacing (#2801)
- :lipstick: Implement spacing and sizing system (#2803)
- :lipstick: Remove `CursorWait` usage for better UX (#2842)
- :lipstick: Improve `ToastView` message readability (#2844)
- :lipstick: Polish UI visuals and enhance consistency (#2787)

# Multiplatform & Refactor & Code Style 🔨

- :hammer: Improve ExpandView to support platform-specific rendering (#2725)
- :hammer: Use DI to provide Platform instance for better testability (#2740)
- :hammer: Migrate deprecated APIs for JDK 21 compatibility (#2752)
- :hammer: Move core initialization to `InitPasteDataService` (#2754)
- :hammer: Obtain `DesktopAppSize` through DI framework (#2756)
- :hammer: Rename `GlobalCopywriter` with platform prefix (#2762)
- :hammer: Remove `MobileExpandView` since desktop is fully handled (#2797)
- :hammer: Limit `windowDecorationHeight` to desktop (#2799)
- :hammer: Extract all `textStyles` to `AppUIFont` (#2805)
- :hammer: Replace `toByteArray` with `encodeToByteArray` for UTF-8 (#2808)
- :hammer: Remove redundant `encodeToString` import (#2810)
- :hammer: Extract UI constants to `AppUISize`, `AppUIFont`, `AppUIColors` (#2822)

# Dependencies ⬆️

- ⬆️ Bump `org.jsoup:jsoup` from 1.19.1 → 1.20.1 (#2709)
- ⬆️ Bump `io.mockk:mockk` from 1.14.0 → 1.14.2 (#2708)
- ⬆️ Bump `ktor` from 3.1.2 → 3.1.3 (#2716)
- ⬆️ Bump `compose` from 1.8.0 → 1.8.1 → 1.8.2 (#2718, #2772)
- ⬆️ Bump `compose-plugin` from 1.7.3 → 1.8.0 → 1.8.1 (#2719, #2771)
- ⬆️ Bump `lifecycle` from 2.8.4 → 2.9.0-beta01 → 2.9.0 (#2717, #2721)
- ⬆️ Bump `coil` from 3.1.0 → 3.2.0 (#2732)
- ⬆️ Bump `kotlin` from 2.1.20 → 2.1.21 (#2733)
- ⬆️ Bump `sqldelight` from 2.0.2 → 2.1.0, then reverted (#2750, #2764)
- ⬆️ Bump `org.jlleitschuh.gradle.ktlint` from 12.2.0 → 12.3.0 (#2773)
- ⬆️ Bump `com.valentinilk.shimmer:compose-shimmer` from 1.3.2 → 1.3.3 (#2781)
- ⬆️ Bump `okio` from 3.11.0 → 3.12.0 (#2817)
- ⬆️ Bump `webp-imageio` from 0.9.0 → 0.10.0 (#2819)

# Documentation 📝

- :memo: Update changelog (#2699)
- :memo: Add DeepWiki official badge (#2785)
- :memo: Add sponsors and GitHub star buttons to README (#2768)

# Build & Tooling 👷

- :construction_worker: Upgrade JBR to 21.0.7b968.13 (#2745)
- :construction_worker: Upgrade Conveyor to 18.1 and JDK to 21 (#2816)

# New Contributors ✨

- @amir1376 made their first contribution in https://github.com/CrossPaste/crosspaste-desktop/pull/2728

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.1.2.1375...1.2.0.1444

# [1.1.2] - 2025-5-1
## Highlights 🌟

- 🔄 **Migrated from Realm to SQLite (SQLDelight) — Breaking Change:**  
  We've officially transitioned from Realm to SQLDelight for data persistence. Since Realm is no longer actively maintained, this change was essential for long-term project sustainability, better multiplatform support, and open tooling integration.  
  ⚠️ **Important:** Due to differences in storage structure, this is a **non-backward-compatible** migration. Pasteboard data from previous versions will **not be visible** in the new version. However, your old data has **not been deleted** — it's still safely stored in the previous Realm database files.

- 📱 **Android Version Under Review:**
  The Android version of CrossPaste is currently under review on Google Play. A corresponding changelog will be released when it's officially available.

- 📤📥 **Import & Export Support for Pasteboard:**  
  You can now import and export your pasteboard data, making backups, transfers, and marketing scenarios much more flexible and powerful.

- 🔁 **Fully Shared `commonMain` Logic with Mobile Platforms:**  
  Core logic is now truly multiplatform. We've refactored platform-specific code to maximize reuse across desktop and mobile environments, simplifying future feature rollouts and bug fixes.

- 🎨 **Refreshed Logo and Branding:**  
  The app now features a modernized logo and consistent branding across platforms, including SVG-based rendering to ensure crisp display at any resolution.

- 🧩 **Multiple Fixes to Data Migration Logic:**  
  We've resolved several issues related to migration paths, including path resolution, cleanup logic, and data consistency across updates.


## Bug Fixes 🐛
- :bug: Fix iOS build failure due to missing encodeToString import (#2413)
- :bug: Remove remaining realm information from the project (#2432)
- :bug: Fix mobile build failure due to missing encodeToString import (#2439)
- :bug: Fix the issue of failing to clean up pasteboard files (#2443)
- :bug: Single device sync failure triggers unnecessary re-sync of all connected devices (#2448)
- :bug: Fix ErrorCode code style warnings (#2450)
- :bug: Fix missing verification code on first device connection (#2462)
- :bug: Enhance pasteboard search functionality (#2464)
- :bug: Fix internationalization text translation (#2466)
- :bug: Fix toast animation issue on Android platform (#2497)
- :bug: Fix the issue where the pasteboard favorites interface doesn't respond in a timely manner (#2483)
- :bug: Storage settings interface cannot view saved pasteboard storage details (#2490)
- :bug: Fix the issue where selecting paste type in the export interface doesn't respond (#2540)
- :bug: Fix the bug caused by concurrent access to state variables (#2535)
- :bug: Fix the issue of incorrect colors in multiple view contents (#2536)
- :bug: Fix the issue where MutableMap doesn't support computeIfAbsent on iOS (#2538)
- :bug: Fix X11 connection leaks (#2594)
- :bug: Fix inconsistent icon sizes in ToastView (#2634)
- :bug: Fix image file clipboard transfer to web applications (#2638)
- :bug: Fix inconsistent font in color palette compared to other views (#2589)
- :bug: Fix HTML and RTF pasteboard view rendering issues (#2592)
- :bug: Fix all compilation warnings (#2658)
- :bug: Fix missing dylib files in build output (#2679)
- :bug: Fix incorrect dylib verification path (#2681)
- :bug: Fix the storage path cannot be modified (#2682)
- :bug: Fix Windows application restart service (#2683)
- :bug: Fix logical errors in data migration checks (#2685)
- :bug: Fix process termination waiting issue in Windows startup script (#2688)
- :bug: Close database driver before data migration (#2690)
- :bug: Fix the issue of incomplete Windows right-click menu display (#2691)
- :bug: Fix file deletion issue in storage directory copying caused by identical hash values (#2693)
- :bug: Fix the issue where the selected underline in TabsView does not match the text length (#2695)
- :bug: Fix issue where Window right-click menu height doesn't account for padding (#2697)

## New Features ✨
- :sparkles: Support pasteboard import and export (#2453)
- :sparkles: Add specific callbacks for key actions to support flow control (#2475)
- :sparkles: Notification bar supports displaying multiple messages (#2479)
- :sparkles: Toast view now supports displaying body content (#2491)
- :sparkles: Add method to PasteText for reading first 256 characters for preview (#2504)
- :sparkles: Support searching based on source and filename (#2527)
- :sparkles: Periodically clean up executed task information in the database (#2532)
- :sparkles: Automatically close token and hide interface after successful connection (#2631)
- :sparkles: First launch, automatically add tutorial pasteboard examples (#2641)
- :sparkles: Add marketing definition support to search interface (#2655)
- :sparkles: Create RatingPromptManager for callbacks on important operations (#2669)
- :sparkles: Add suspendRetry function for handling suspending retry operations (#2673)

## UI Improvements 💄
- :lipstick: Create DialogView and TokenView to make the overall interface composition clearer (#2481)
- :lipstick: Optimized Dialog UI effects (#2555)
- :lipstick: Improve font styles for empty screen prompts and paste type selection area (#2630)
- :lipstick: Enhanced date picker UI (#2563)
- :lipstick: Add text alignment and line height to ToastView title (#2602)
- :lipstick: use new version of logo (#2608)
- :lipstick: Remove icons, render all project logos using SVG (#2610)
- :lipstick: Improve pasteboard display effects (#2587)
- :lipstick: Center align button text in dialog buttons (#2649)
- :lipstick: Text and icons in the device bar should adapt to background color changes (#2557)

## Multiplatform & Refactor & Code Style 🔨
- :hammer: Change AppLockState to interface to allow extension by other platforms (#2411)
- :hammer: Migrate from Realm to SQLDelight for data persistence (#2425)
- :hammer: Move writeFile function to interface for multiplatform support (#2460)
- :hammer: Support null duration in sendNotification API (#2469)
- :hammer: Replace ScreenType enum with sealed interface pattern (#2499)
- :hammer: Move DesktopToastManager implementation to commonMain (#2488)
- :hammer: Refactor import/export implementation to facilitate mobile reuse (#2547)
- :hammer: Refactor pasteboard type icons (#2552)
- :hammer: Convert verbose if-else returns to expression form (#2668)
- :hammer: Change SyncManager to explicit lifecycle control (#2660)
- :hammer: Remove unused resource files (#2662)
- :hammer: Move MainSettingsContentView to desktop implementation (#2622)
- :hammer: Abstract PasteDialog to allow different implementations for desktop and mobile (#2566)
- :hammer: Enhance device sync control with improved conditional checks (#2514)
- :hammer: Extract nowInstant() method to improve testability (#2452)
- :hammer: Replace try catch blocks with runCatching style (#2525)
- :hammer: Enhance device detail page and tab styling (#2636)
- :hammer: Align Koin and Koin-compose versions for consistent dependency management (#2582)
- :hammer: Optimize Kotlin code using scope functions and null-safety operators (#2628)
- :hammer: Add name property to ScreenType (#2559)

## Dependencies ⬆️
- ⬆️ Bump compose from 1.7.6 → 1.7.7 → 1.7.8 → 1.8.0
- ⬆️ Bump com.valentinilk.shimmer:compose-shimmer from 1.3.1 to 1.3.2
- ⬆️ Bump coil from 3.0.4 to 3.1.0
- ⬆️ Bump io.github.oshai:kotlin-logging from 7.0.3 → 7.0.4 → 7.0.5 → 7.0.6 → 7.0.7
- ⬆️ Bump ktor from 3.0.3 → 3.1.0 → 3.1.1 → 3.1.2
- ⬆️ Bump org.yaml:snakeyaml from 2.3 to 2.4
- ⬆️ Bump org.jetbrains.kotlinx:kotlinx-datetime from 0.6.1 to 0.6.2
- ⬆️ Bump kotlin from 2.0.21 → 2.1.10 → 2.1.20
- ⬆️ Bump org.jlleitschuh.gradle.ktlint from 12.1.2 to 12.2.0
- ⬆️ Bump ch.qos.logback:logback-classic from 1.5.16 → 1.5.17 → 1.5.18
- ⬆️ Bump io.mockk:mockk from 1.13.16 → 1.13.17 → 1.14.0
- ⬆️ Bump org.jsoup:jsoup from 1.18.3 to 1.19.1
- ⬆️ Bump jna from 5.16.0 to 5.17.0
- ⬆️ Bump org.jmdns:jmdns from 3.6.0 to 3.6.1
- ⬆️ Bump com.google.guava:guava from 33.4.0 → 33.4.5 → 33.4.6 → 33.4.7 → 33.4.8
- ⬆️ Bump io.github.z4kn4fein:semver from 2.0.0 to 3.0.0
- ⬆️ Bump androidx.compose.material3:material3 from 1.3.1 to 1.3.2
- ⬆️ Bump com.squareup.okio:okio from 3.10.2 to 3.11.0
- ⬆️ Bump org.jetbrains.kotlinx:kotlinx-serialization-json from 1.8.0 to 1.8.1
- ⬆️ Bump kotlinx-coroutines from 1.10.1 to 1.10.2
- ⬆️ Bump koin from 4.0.2 → 4.0.3 → 4.0.4
- ⬆️ Bump io.insert-koin:koin-compose from 4.0.2 to 4.0.4

## Documentation 📝
- :memo: Add DeepWiki link to README (#2671)
- :bookmark: Update version to 1.1.2 (#2675)

# [1.1.1] - 2025-1-30
## Bug Fixes 🐛
- :bug: Fix switch component with label text (#2310)
- :bug: Support automatic type conversion in config copying (#2321)
- :bug: Incorrect background color of contrast button (#2325)
- :bug: Fix color copy failure issue (#2341)
- :bug: The log files can sometimes be very large (#2342)
- :bug: Ensure UI updates correctly when Realm object state changes (#2348)
- :bug: Catch exceptions thrown by existFile (#2355)

## New Features ✨
- :sparkles: Add dynamic theme support (#2312)
- :sparkles: Make logo adapt to app theme (#2329)
- :sparkles: Add dynamic parameter formatting support for i18n API (#2387)
- :sparkles: Support direct access to the web URL path with i18n support (#2383)

## UI Improvements 💄
- :lipstick: Increase touch targets size according to Google Play report (#2306)
- :lipstick: Improve UI contrast ratios based on Google Play report (#2308)
- :lipstick: Add three contrast levels for theme settings (#2323)
- 💄 Adaptive status colors based on background (#2334)
- :lipstick: Adaptive notification colors based on background (#2339)
- :lipstick: Improve Counter component contrast ratio (#2344)
- :bug: Standardize preview image sizes using default screen density (#2388)

## Multiplatform & Refactor & Code Style 🔨
- :hammer: Move logo view to expect implementation in commonMain (#2331)
- :hammer: Add openTopBar parameter to PasteboardScreen (#2346)
- :hammer: Remove unused commented code (#2357)
- :hammer: Refactor RealmManagerFactory (#2360)
- :hammer: Implement dependency injection by modules (#2362)
- :hammer: Add utility method to get current timestamp (#2368)
- :hammer: Extract common signature logic in CryptographyUtils (#2370)
- :hammer: Restructure UI implementation for better multiplatform reusability (#2372)
- :hammer: Convert interface to actual/expect implementation (#2374)
- :hammer: Refactor settings UI for mobile customization (#2376)
- :hammer: Refactor AppLaunch to improve mobile usability (#2385)

## Dependencies ⬆️
- ⬆️ Bump ktor from 3.0.2 to 3.0.3
- ⬆️ Bump kotlinx-coroutines from 1.9.0 to 1.10.1
- ⬆️ Bump jna from 5.15.0 to 5.16.0
- ⬆️ Bump guava from 33.3.1-jre to 33.4.0-jre
- ⬆️ Bump compose-plugin from 1.7.1 to 1.7.3
- ⬆️ Bump webp-imageio from 0.8.0 to 0.9.0
- ⬆️ Bump koin from 4.0.0 to 4.0.1
- ⬆️ Bump logback-classic from 1.5.12 to 1.5.15
- ⬆️ Bump koin-compose from 4.0.0 to 4.0.1
- ⬆️ Bump mockk from 1.13.13 to 1.13.14
- ⬆️ Bump logback-classic from 1.5.15 to 1.5.16
- ⬆️ Bump okio from 3.9.1 to 3.10.2
- ⬆️ Bump kotlinx-serialization-json from 1.7.3 to 1.8.0
- ⬆️ Bump mockk from 1.13.14 to 1.13.16
- ⬆️ Bump koin from 4.0.1 to 4.0.2
- ⬆️ Bump koin-compose from 4.0.1 to 4.0.2

## Documentation 📝
- :bookmark: Update version to 1.1.1 (#2400)

# [1.1.0] - 2024-12-20
## Bug Fixes
- :bug: Resolve custom encryption related bugs
- :bug: Resolve incorrect deletion of folder pasteboard
- :bug: Fix bugs related to multi-file and multi-image pasteboard handling
- :bug: Fix commonMain implementation to support iOS compilation
- :bug: Avoid circular reference between fileUtils and CodecsUtils
- :bug: Fix code style issues
- :bug: Fix PasteTaskExtraInfo serialization issue on iOS
- :bug: Use class instead of object for serialization to prevent iOS crashes
- :bug: Disable encryption on error response
- :bug: Fix FileInfoTree serialization issue on iOS
- :bug: Fix storage migration error where multi-language conversion was incorrect
- :bug: Display AdaptiveTextButton correctly on Android

## New Features
- :sparkles: Implement custom encryption protocol to replace signal
- :sparkles: Add click-to-copy feature for pasteboard
- :sparkles: Add toggle switch for sound effects
- :sparkles: Support Beta AppEnv to enable mobile beta version public testing
- :sparkles: Abstract application launch states
- :sparkles: Implement RealmManagerFactory for custom database storage across platforms
- :sparkles: Add placeholder and leadingIcon to DefaultTextField

## UI Improvements
- :lipstick: Auto-scroll pasteboard list to latest item
- :lipstick: Enhance UI contrast in device and settings screen
- :lipstick: Enhance UI components visibility and theming
- :lipstick: Add padding to Counter component UI

## Multiplatform & Refactor & Code Style
- :hammer: Optimize urlBuilder related interfaces to simplify usage
- :hammer: Move ExceptionHandler to commonMain for multiplatform support
- :hammer: Remove accidentally committed debug logs
- :hammer: Refactor single file and image view
- :hammer: Migrate FileIcon to Material 3 icon
- :hammer: Move file hash algorithm to commonMain for multiplatform reuse
- :hammer: Remove unused Base64 MIME encode/decode functions
- :hammer: Move SHA256 algorithm to commonMain for multiplatform reuse
- :hammer: Replace manual path separator with Okio Path API
- :hammer: Make FileInfoTree creation multiplatform compatible
- :hammer: Replace javaClass comparison with platform-independent implementation in equals method
- :hammer: Abstract common logic into CacheManager interface
- :hammer: Base64 implementation using kotlin.io, better multiplatform equivalent implementation
- :hammer: Add Server interface for better iOS SwiftUI integration
- :hammer: Migrate state variables to StateFlow in DeviceManager
- :hammer: Optimize app sync api compatibility check
- :hammer: Refactor Data Communication Layer to Avoid Direct Realm Object Serialization
- :hammer: Make PasteServer extensible for mobile platforms
- :hammer: Implement multiplatform dateUtils for reusability
- :hammer: Convert RealmInstant utils to extension functions
- :hammer: Make launch function suspendable
- :zap: Optimize heartbeat performance by caching sync information

## Dependencies
- ⬆️ Bump coil from 3.0.0-rc02 to 3.0.2
- ⬆️ Bump org.jmdns:jmdns from 3.5.12 to 3.6.0
- ⬆️ Bump ktor from 2.3.12 to 3.0.1
- ⬆️ Bump lifecycle from 2.8.3 to 2.8.4
- ⬆️ Bump coil from 3.0.2 to 3.0.3
- ⬆️ Bump compose-plugin from 1.7.0 to 1.7.1
- ⬆️ Bump io.github.oshai:kotlin-logging from 7.0.0 to 7.0.3
- ⬆️ Bump org.jlleitschuh.gradle.ktlint from 12.1.1 to 12.1.2
- ⬆️ Bump coil from 3.0.3 to 3.0.4
- ⬆️ Bump org.jsoup:jsoup from 1.18.1 to 1.18.3
- ⬆️ Bump ktor from 3.0.1 to 3.0.2
- ⬆️ Bump compose from 1.7.5 to 1.7.6

## Documentation
- :memo: Add tech blog links to README
- :memo: Remove signal documentation
- :bookmark: Update version to 1.1.0

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.13.1121...1.1.0.1184


# [1.0.13] - 2024-11-6
## Bug Fixes
* :bug: Initialize copywriter and notificationManager in configManager by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2115
* :bug: Correct image cropping and centering on Android platform by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2144
* :bug: Improve color format parsing and add conversion tests by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2153
* :bug: Actively close Realm database when exiting the app to ensure data persistence by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2170
* :bug: Fix regression issue with image type pasteboard display by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2176

## New Features
* :sparkles: Enable ThemeDetector to get current ColorScheme by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2107
* :sparkles: Enhance QR code generation and parsing by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2133
* :sparkles: Support auto-filling verification token from cache by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2140
* :sparkles: Add NoneTransferData to handle invalid data by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2147
* :sparkles: Support for color data in pasteboard by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2151
* :sparkles: Add support for updating color palette by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2155

## UI Improvements
* :lipstick: Add About item to main settings menu by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2105
* :art: Wrap DeviceConnectView inside Column for better layout isolation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2111
* :lipstick: Define QR code scanning interface for mobile by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2129
* :zap: Improve pasteboard loading logic by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2159
* :zap: Improve search window state management by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2161

## Multiplatform  & Refactor & Code Style
* :hammer: Make AppTokenService multiplatform reusable by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2109
* :hammer: Move EndpointInfoFactory to commonMain for multiplatform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2113
* :hammer: Move common pasteboard consumption logic to TransferableConsumer for multiplatform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2117
* :hammer: Extract remote pasteboard listening service to common interface by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2120
* :hammer: Refactor QR code UI for multiplatform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2126
* :hammer: Restructure notification component for multiplatform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2131
* :hammer: Optimize SyncManager implementation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2138
* :hammer: Extract PasteMenuService interface for multiplatform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2142
* :hammer: Migrate pasteboard process plugin to common module for multiplatform support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2149
* :hammer: Move shared utils implementation to commonMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2157
* :hammer: Refactor search input into separate component by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2163
* :hammer: enhance pastetype from object to data class by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2172

## Dependencies
* ⬆️ Bump ch.qos.logback:logback-classic from 1.5.8 to 1.5.12 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2136
* ⬆️ Bump dev.hydraulic.conveyor from 1.11 to 1.12 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2135
* ⬆️ Bump coil from 3.0.0-rc01 to 3.0.0-rc02 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2164
* ⬆️ Bump androidx.compose.material3:material3 from 1.3.0 to 1.3.1 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2167
* ⬆️ Bump compose from 1.7.4 to 1.7.5 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2166

## Documentation
* :memo: Update changelog / download to 1.0.12 by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2122
* :memo: Add QR code scanner and token SVG support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2124
* 📝 Update `SortPlugin.kt` reference by @emmanuel-ferdman in https://github.com/CrossPaste/crosspaste-desktop/pull/2150
* :memo: Update version to 1.0.13 by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2174

## New Contributors
* @emmanuel-ferdman made their first contribution in https://github.com/CrossPaste/crosspaste-desktop/pull/2150

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.12.1084...1.0.13.1121

# [1.0.12] - 2024-10-19
## Bug Fixes

* :bug: Fix issue where clicking on the main interface causes hidden windows to be hidden by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2035
* :bug: Fix simple code smells by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2066
* :bug: Fix the path for referencing resource files in conveyor by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2088
* :bug: Fix icon path error issue on Linux by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2102


## New Features

* :sparkles: Enhance desktop plugin class implementation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2044
* :sparkles: Store only image type when copying browser images, remove HTML type by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2046
* :sparkles: Add separate right-click menu for pasteboard by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2047
* :sparkles: Add support for RTF format pasteboard data by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2052

## UI Improvements

* :zap: Enhance Transparency Checkerboard for improved image background by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2057
* :zap: Improve device sync logic by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2090
* :lipstick: Implement backspace functionality in DeviceVerifyView token input by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2092

## Refactor & Code Style

* :hammer: Fix issues found by code inspection by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2031
* :hammer: Modify HtmlRenderingService API to support asynchronous HTML rendering by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2037
* :art: Modify plugin interface to add pasteboard source parameter by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2042
* :hammer: Improve screen routing implementation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2049
* :hammer: Move getPasteTitle api to PasteItem interface by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2055
* :memo: Implement ReadWriteConfig to decouple services from specific configurations, facilitating the creation of unit tests by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2074
* :fire: Remove theme listener interface as it's unnecessary; Compose UI will automatically recompose based on state by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2076
* :hammer: Implement DialogService in commonMain for multi-platform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2078
* :hammer: Refactor theme implementation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2080
* :hammer: Improve UI Reusability and multiplatform Compatibility by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2082
* :hammer: Optimize code style by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2084

## Dependencies

* ⬆️ Bump realm from 2.3.0 to 3.0.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2028
* ⬆️ Bump compose from 1.7.2 to 1.7.3 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2026
* ⬆️ Bump kotlin from 2.0.20 to 2.0.21 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2061
* ⬆️ Bump imageio from 3.11.0 to 3.12.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2060
* ⬆️ Bump coil from 3.0.0-alpha10 to 3.0.0-rc01 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2058
* :arrow_up: Bump compose plugin to 1.7.0-rc01 by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2068
* ⬆️ Bump compose from 1.7.3 to 1.7.4 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2096
* ⬆️ Bump lifecycle from 2.8.2 to 2.8.3 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2095
* ⬆️ Bump io.mockk:mockk from 1.13.12 to 1.13.13 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/2094
* :arrow_up: Bump compose-plugin from 1.7.0-rc01 to 1.7.0 by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2098

## Documentation

* :memo: Update pasteboard concept, add RTF type support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2054
* :memo: Update the current roadmap by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2072

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.11.1046...1.0.12.1084

# [1.0.11] - 2024-10-04

## Bug Fixes
* :bug: Improve network interface handling and error management by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1956
* :bug: Fix repeated reading of ImageBitmap by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1965
* :bug: Fix issue with appSourceFetcher retrieving application icons by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1974
* :bug: Fix alignment of HTML preview pasteboard by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1976
* :bug: Fix UI issue where the bottom bar was not displayed in the search window by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2014
* :bug: Fix issue where shortcut key order affects simulated paste by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2025

## New Features
* :sparkles: implement voice prompt functionality by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1945
* :sparkles: Add support for debug mode by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1954
* :sparkles: Add support for unassigned shortcuts by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1961
* :sparkles: Support cross-application paste by double-clicking pasteboard item in main window by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2021

## Performance & UI Improvements
* :heavy_plus_sign: Support lifecycle for better control of memory and resource usage by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1959
* :zap: Use Coil for asynchronous image loading by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1967
* :lipstick: Unified Divider Style by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2009
* :lipstick: Add proper padding when displaying text due to HTML rendering failure by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2020

## Refactor & Code Style
* :hammer: Refactor routing impl for early returns and reduced nesting by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1953
* :hammer: Refactor pasteboard preview UI using ViewModel by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1963
* :hammer: Refactor application window implementation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1972
* :hammer: Replace desktop click methods with pointerInput for multiplatform support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1980
* :hammer: Refactor PlatformContext retrieval for multi-platform compatibility by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1982
* :hammer: Use official method to load drawable resources for multiplatform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1984
* :hammer: Use expect/actual for FileSystem to support multiple platforms by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1986
* :hammer: Fix UI multiplatform reuse issues by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1988
* :hammer: Use official method to load fonts for multiplatform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1990
* :hammer: Refactor Coil implementation and introduce dependency injection by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1992
* :hammer: Refactor UI components, move desktop-related component UI abstractions to desktopMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1994
* :hammer: Use dependency injection to obtain LocaleUtils, facilitating multiplatform implementation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1996
* :hammer: Abstract PasteShimmer to allow independent impl of shimmer effects on different platforms by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1998
* :hammer: Provide AppEnvUtils to allow multiple platforms to impl equivalent functionality by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2000
* :hammer: Replace unnecessary BoxWithConstraints with Box by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2002
* :hammer: Refactor commonMain for multiplatform compatibility by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2011
* :hammer: Abstract AbstractFaviconLoader and AbstractThumbnailLoader to allow maximum reuse across multiple platforms by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2016
* :hammer: Use direct import instead of referencing through package by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2018
* :hammer: Rename ChromeService to HtmlRenderingService by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/2023

## Dependencies
* ⬆️ Bump org.jetbrains.kotlinx:kotlinx-serialization-json from 1.7.2 to 1.7.3 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1950
* ⬆️ Bump io.insert-koin:koin-compose from 4.0.0-RC2 to 4.0.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1949
* ⬆️ Bump io.insert-koin:koin-core from 3.5.6 to 4.0.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1946
* ⬆️ Bump compose from 1.7.1 to 1.7.2 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1948
* ⬆️ Bump org.seleniumhq.selenium:selenium-manager from 4.24.0 to 4.25.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1947
* ⬆️ Bump com.google.guava:guava from 33.3.0-jre to 33.3.1-jre by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1969

## Build System
* :construction_worker: Remove the task for extracting selenium-manager, as it is no longer used by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1978

## Documentation
* :memo: Update changelog / download to 1.0.10 by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1939
* :memo: Commit Message Guide with Emojis by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1944

## Testing
* :white_check_mark: Add unit tests for NetworkUtils by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1941

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.10.1001...1.0.11.1037
**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.11.1037...1.0.11.1046

# [1.0.10] - 2024-09-21

## Bug Fixes
* 🐛 [Mac] Skip listening to initial pasteboard change by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1905
* 🐛 Use chrome-headless-shell for HTML rendering without window creation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1925
* 🐛 Fix bug in verifying if proxy is working by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1929
* 🐛 Fix the issue where the hover effect of the search button on the main UI is affected by TokenView by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1931
* 🐛 Relax restrictions on private IP addresses by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1927

## New Features
* ✨ Integrate MurmurHash3 source code and add StreamingMurmurHash3 by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1901
* ✨ Implement native macOS API for thumbnail generation by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1907

## UI Improvements
* 💄 Upgrade UI to Material 3 for reuse on mobile platforms by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1915

## Refactor & Code Style
* 🔨 Merge FileExtUtils into FileUtils by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1889
* 🔨 Constants in PasteTypePlugin are now uniformly recorded within the default companion object by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1891
* 🔨 Fix typos throughout the project by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1897
* 🔨 Refactor ImageWriter into a generic interface for reuse on mobile platforms by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1899
* 🔨 Refactor toByteArray to be platform-independent in commonMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1909
* 🔨 Allow null ext in createRandomFileName for multi-platform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1914
* 🔨 Implement expect/actual pattern for main UI screens by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1921
* 🔨 Optimize NetUtils and DeviceUtils by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1933
* 🔨 Move font file to the resource folder in desktopMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1936

## Dependencies
* ⬆️ Bump jna from 5.14.0 to 5.15.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1893
* ⬆️ Bump compose from 1.7.0 to 1.7.1 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1892
* ⬆️ Bump com.squareup.okio:okio from 3.9.0 to 3.9.1 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1894
* ⬆️ Bump kotlinx-coroutines from 1.8.1 to 1.9.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1895
* ⬆️ Bump realm from 2.1.0 to 2.3.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1902
* ⬆️ Bump kotlin from 2.0.10 to 2.0.20 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1728

## Build System
* 👷 Enable expect/actual classes in JVM target with "-Xexpect-actual-classes" flag by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1911

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.9.974...1.0.10.1001

# [1.0.9] - 2024-09-13

Extensive refactoring has been done to make commonMain reusable across multiple platforms, preparing for mobile implementation

## Bug Fixes
* 🐛 [Win] Fix mouse cursor displacement to bottom-right when invoking search window by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1816
* 🐛 Fix bug where app reads pasteboard on first launch to get CrossPaste source by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1875
* 🐛 Failure to copy images exceeding backup file threshold by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1879

## New Features
* ✨ Add a switch to control whether to read pasteboard content set before application startup by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1877

## UI Improvements
* 💄 Hide tray immediately on application exit by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1810

## Optimizations
* ⚡ Prioritize matching pasteboard when searching and pasting by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1815

## Refactor & Code Style
* 🔨 Refactor atomic operations for cross-platform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1796
* 🔨 Remove endpoint package and refactor code by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1798
* 🔨 Internationalize project by converting Chinese comments to English by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1800
* 🔨 Move Realm storage initialization to commonMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1802
* 🔨 refactor UserDataPathProvider: use cross-platform APIs by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1804
* 🔨 standardize logger creation within respective classes by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1806

<details>
<summary>Click to expand detailed Refactor & Code Style notes</summary>

* 🔨 Refactor TxtRecordUtils for multi-platform support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1809
* 🔨 Refactor Ktor plugin and client code for multi-platform support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1812
* 🔨 Extract cross-platform logic into BaseSyncRouting for iOS/Android reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1818
* 🔨 Move PasteRouting and PullRouting to commonMain for code reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1820
* 🔨 Move AppPathProvider interface to desktopMain for desktop-specific impl by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1824
* 🔨 Merge os package into platform package and rename currentPlatform to getPlatform by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1826
* 🔨 Refactor file persistence to multiplatform impl by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1828
* 🔨 Refactor DesktopDeviceManager to DeviceManager for multi-platform support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1832
* 🔨 Refactor SyncManager and SyncHandler for multi-platform reuse in iOS and Android by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1834
* 🔨 Refactor DesktopPasteServer for multi-platform support by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1836
* 🔨 Refactor QR code generation to support multiplatform by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1847
* 🔨 Refactor task module for multi-platform impl by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1849
* 🔨 Convert TaskUtils to multiplatform impl by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1851
* 🔨 Move Realm query impl to commonMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1853
* 🔨 Migrate clientApi impl to commonMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1855
* 🔨 Migrate SyncInfoFactory to commonMain by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1859
* 🔨 Adopt Ktor's multiplatform concurrent map by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1857
* 🔨 Abstract AbstractFileExtImageLoader for multi-platform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1864
* 🔨 Categorize and sort dependency injection items by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1865
* 🔨 Rename PlatformUtils to DispatcherUtils for better accuracy by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1867
* 🔨 Refactor DesktopPasteSyncProcessManager to commonMain for multi-platform reuse by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1869
* 🔨 Optimize lock usage and replace AtomicLock by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1871
* 🔨 Refactor Compose dependency injection to use official Koin methods by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1873
* 🔨 Remove unused implementation of PasteResourceLoader by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1882
* 🔨 Standardize using 'get' method to obtain utils classes by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1884
* 🔨 Merge two interfaces of NotificationManager, no need for repetition by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1886
</details>

## Documentation
* 📝 Add Frequently Asked Questions (FAQ) document by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1794

## Dependencies
* ⬆️ Bump ch.qos.logback:logback-classic from 1.5.7 to 1.5.8 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1840
* ⬆️ Bump dev.hydraulic.conveyor from 1.10 to 1.11 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1839
* ⬆️ Bump compose from 1.6.8 to 1.7.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1837

## New Contributors
* @sunxiang0918 Thanks for providing multiple detailed bug reproduction processes

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.8.925...1.0.9.974

# [1.0.8] - 2024-09-04

## Bug Fixes
* 🐛 Resolve bug in application version check by @guiyanakuang in [#1726](https://github.com/CrossPaste/crosspaste-desktop/pull/1726)
* 🐛 Fix hash encoding and refactor it to implement as cross-platform code by @guiyanakuang in [#1754](https://github.com/CrossPaste/crosspaste-desktop/pull/1754)
* 🐛 Application crash on system tray icon click sigsegv error by @guiyanakuang in [#1756](https://github.com/CrossPaste/crosspaste-desktop/pull/1756)
* 🐛 [Linux] Fix main window display position by @guiyanakuang in [#1758](https://github.com/CrossPaste/crosspaste-desktop/pull/1758)
* 🐛 Use IPv4 and disable IPv6 addresses by @guiyanakuang in [#1772](https://github.com/CrossPaste/crosspaste-desktop/pull/1772)
* 🐛 Fix pasteboard sync bugs by @guiyanakuang in [#1773](https://github.com/CrossPaste/crosspaste-desktop/pull/1773)
* 🐛 Update trusted device info based on listeners by @guiyanakuang in [#1785](https://github.com/CrossPaste/crosspaste-desktop/pull/1785)
* 🐛 Set ChromeServiceModule files as executable before execution by @guiyanakuang in [#1789](https://github.com/CrossPaste/crosspaste-desktop/pull/1789)

## New Features
* ✨ Add manual IP and port input for connection by @guiyanakuang in [#1731](https://github.com/CrossPaste/crosspaste-desktop/pull/1731)
* ✨ Support direct modification of text pasteboard content by @guiyanakuang in [#1732](https://github.com/CrossPaste/crosspaste-desktop/pull/1732)
* ✨ Add shortcut key for pasting primary type by @guiyanakuang in [#1752](https://github.com/CrossPaste/crosspaste-desktop/pull/1752)
* ✨ Detect and notify API compatibility when different client versions connect by @guiyanakuang in [#1769](https://github.com/CrossPaste/crosspaste-desktop/pull/1769)
* ✨ Support active refreshing of device connections by @guiyanakuang in [#1777](https://github.com/CrossPaste/crosspaste-desktop/pull/1777)

## UI Improvements
* 💄 Enhance device connection refresh interaction by @guiyanakuang in [#1783](https://github.com/CrossPaste/crosspaste-desktop/pull/1783)

## Optimizations
* ⚡ Replace MD5 with Murmur3 128-bit hash for improved large file performance by @guiyanakuang in [#1745](https://github.com/CrossPaste/crosspaste-desktop/pull/1745)

## Refactor & Code Style
* 🔨 Move logic for binding desktop UI in AppWindowManager from commonMain to desktopMain by @guiyanakuang in [#1735](https://github.com/CrossPaste/crosspaste-desktop/pull/1735)
* 🔨 Move cross platform utility methods to commonmain by @guiyanakuang in [#1739](https://github.com/CrossPaste/crosspaste-desktop/pull/1739)
* 🔨 Refactor file operations using okio for cross-platform compatibility and add desktop unit tests by @guiyanakuang in [#1743](https://github.com/CrossPaste/crosspaste-desktop/pull/1743)
* 🔨 Move PasteRealm from desktopMain to commonMain by @guiyanakuang in [#1748](https://github.com/CrossPaste/crosspaste-desktop/pull/1748)
* ✏️ Correct the spelling mistakes in the list of methods. by @sunxiang0918 in [#1737](https://github.com/CrossPaste/crosspaste-desktop/pull/1737)

## Documentation
* 📝 Remove description of first-time chromeDriver / chrome-headless-shell download from README by @guiyanakuang in [#1760](https://github.com/CrossPaste/crosspaste-desktop/pull/1760)
* 📝 Move doc to separate directory to reduce clutter in main source folder by @guiyanakuang in [#1775](https://github.com/CrossPaste/crosspaste-desktop/pull/1775)

## Dependencies
* ⬆️ Bump org.jetbrains.kotlinx:kotlinx-datetime from 0.6.0 to 0.6.1 by @dependabot in [#1727](https://github.com/CrossPaste/crosspaste-desktop/pull/1727)
* ⬆️ Bump org.jmdns:jmdns from 3.5.11 to 3.5.12 by @dependabot in [#1729](https://github.com/CrossPaste/crosspaste-desktop/pull/1729)
* ⬆️ Bump org.seleniumhq.selenium:selenium-manager from 4.23.1 to 4.24.0 by @dependabot in [#1767](https://github.com/CrossPaste/crosspaste-desktop/pull/1767)
* ⬆️ Bump org.jetbrains.kotlinx:kotlinx-serialization-json from 1.7.1 to 1.7.2 by @dependabot in [#1766](https://github.com/CrossPaste/crosspaste-desktop/pull/1766)
* ⬆️ Bump org.yaml:snakeyaml from 2.2 to 2.3 by @dependabot in [#1768](https://github.com/CrossPaste/crosspaste-desktop/pull/1768)

## New Contributors
* @sunxiang0918 made their first contribution in [#1737](https://github.com/CrossPaste/crosspaste-desktop/pull/1737)

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.7.891...1.0.8.925

# [1.0.7] - 2024-08-23

**📦 Reduced installation package size by 50% through optimizations**

## Bug Fixes
* 🐛 Fix pasteboard listener and sync encryption UI refresh by @guiyanakuang in [#1679](https://github.com/CrossPaste/crosspaste-desktop/pull/1679)
* 🐛 Fix DesktopSyncManager exit exception issue by @guiyanakuang in [#1683](https://github.com/CrossPaste/crosspaste-desktop/pull/1683)
* 🐛 Prevent Dev/Test version from modifying boot startup flag by @guiyanakuang in [#1684](https://github.com/CrossPaste/crosspaste-desktop/pull/1684)
* 🐛 Reimplemented opening file copies in temporary directory by @guiyanakuang in [#1685](https://github.com/CrossPaste/crosspaste-desktop/pull/1685)
* 🐛 Correctly detect user proxy settings by @guiyanakuang in [#1703](https://github.com/CrossPaste/crosspaste-desktop/pull/1703)
* 🐛 Add missing listener for backtick (`) key by @guiyanakuang in [#1704](https://github.com/CrossPaste/crosspaste-desktop/pull/1704)
* 🐛 Accurately obtain local ip address by @guiyanakuang in [#1705](https://github.com/CrossPaste/crosspaste-desktop/pull/1705)

## New Features
* ✨ Implement automatic UI display on first app launch by @guiyanakuang in [#1680](https://github.com/CrossPaste/crosspaste-desktop/pull/1680)
* 💄 Add support for displaying creation time in pasteboard details by @guiyanakuang in [#1691](https://github.com/CrossPaste/crosspaste-desktop/pull/1691)
* Add Ctrl+N and Ctrl+P shortcuts to search window by @Blushyes in [#1706](https://github.com/CrossPaste/crosspaste-desktop/pull/1706)

## UI Improvements
* 💄 Token and QR code refresh to add progress bar by @guiyanakuang in [#1688](https://github.com/CrossPaste/crosspaste-desktop/pull/1688)

## Documentation
* 📝 Optimize feature descriptions in README by @guiyanakuang in [#1678](https://github.com/CrossPaste/crosspaste-desktop/pull/1678)
* 📝 Create project roadmap document by @guiyanakuang in [#1687](https://github.com/CrossPaste/crosspaste-desktop/pull/1687)
* 📝 Add badges for technology stack and project information by @guiyanakuang in [#1690](https://github.com/CrossPaste/crosspaste-desktop/pull/1690)
* 📝 Add official website link to README by @guiyanakuang in [#1700](https://github.com/CrossPaste/crosspaste-desktop/pull/1700)

## Dependencies
* ⬆️ Bump selenium from 4.23.0 to 4.23.1 by @dependabot in [#1669](https://github.com/CrossPaste/crosspaste-desktop/pull/1669)
* ⬆️ Bump ch.qos.logback:logback-classic from 1.5.6 to 1.5.7 by @dependabot in [#1710](https://github.com/CrossPaste/crosspaste-desktop/pull/1710)
* ⬆️ Bump com.valentinilk.shimmer:compose-shimmer from 1.3.0 to 1.3.1 by @dependabot in [#1709](https://github.com/CrossPaste/crosspaste-desktop/pull/1709)
* ⬆️ Bump com.google.guava:guava from 33.2.1-jre to 33.3.0-jre by @dependabot in [#1708](https://github.com/CrossPaste/crosspaste-desktop/pull/1708)

## Optimizations
* 🚀 Optimize package size: Avoid bundling chrome-driver and chrome-headless-shell by @guiyanakuang in [#1698](https://github.com/CrossPaste/crosspaste-desktop/pull/1698)
* 📈 [win] Prevent exceptions from URL checks printing by @guiyanakuang in [#1722](https://github.com/CrossPaste/crosspaste-desktop/pull/1722)

## New Contributors
* @Blushyes made their first contribution in [#1706](https://github.com/CrossPaste/crosspaste-desktop/pull/1706)

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.6.862...1.0.7.891

# [1.0.6] - 2024-08-11

## Bug Fixes
* 🐛 Resolve delayed PrevAppName refresh in search UI by @guiyanakuang in [#1649](https://github.com/CrossPaste/crosspaste-desktop/pull/1649)
* 🐛 Correct previous app info retrieval by @guiyanakuang in [#1651](https://github.com/CrossPaste/crosspaste-desktop/pull/1651)
* :bug: Fix check-metadata-url address for version checking by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1667

## New Features
* ✨ Add default configuration to limit auto-backup file size by @guiyanakuang in [#1629](https://github.com/CrossPaste/crosspaste-desktop/pull/1629)
* ✨ Add default configuration to limit file size for auto-sync across devices by @guiyanakuang in [#1630](https://github.com/CrossPaste/crosspaste-desktop/pull/1630)
* ✨ Support customizable pasteboard storage path by @guiyanakuang in [#1633](https://github.com/CrossPaste/crosspaste-desktop/pull/1633)
* ✨ Add shortcut for pasting plain text by @guiyanakuang in [#1640](https://github.com/CrossPaste/crosspaste-desktop/pull/1640)
* ✨ Add double-click quick copy feature by @guiyanakuang in [#1642](https://github.com/CrossPaste/crosspaste-desktop/pull/1642)
* ✨ Add one-click clear clipboard feature excluding favorites by @guiyanakuang in [#1643](https://github.com/CrossPaste/crosspaste-desktop/pull/1643)

## UI Improvements
* 💄 Add UI configuration to modify maxBackupFileSize, enabledSyncFileSizeLimit, and maxSyncFileSize by @guiyanakuang in [#1639](https://github.com/CrossPaste/crosspaste-desktop/pull/1639)
* 💄 Resolve text overflow in DialogButtonsView buttons by @guiyanakuang in [#1652](https://github.com/CrossPaste/crosspaste-desktop/pull/1652)

## Dependencies
* ⬆️ Bump org.jmdns:jmdns from 3.5.9 to 3.5.11 by @dependabot in [#1636](https://github.com/CrossPaste/crosspaste-desktop/pull/1636)
* ⬆️ Bump kotlin from 2.0.0 to 2.0.10 by @dependabot in [#1634](https://github.com/CrossPaste/crosspaste-desktop/pull/1634)

## Refactoring and Code Quality
* ♻️ Abstract SettingItemView component by @guiyanakuang in [#1653](https://github.com/CrossPaste/crosspaste-desktop/pull/1653)
* ✅ Rename test classes to follow naming conventions by @guiyanakuang in [#1659](https://github.com/CrossPaste/crosspaste-desktop/pull/1659)
* 🔨 Decouple dependency injection from koinApplication by @guiyanakuang in [#1661](https://github.com/CrossPaste/crosspaste-desktop/pull/1661)


**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/1.0.5.838...1.0.6.862


# [1.0.5] - 2024-08-05

### Bug Fixes
* 🐛 [Microsoft Store] Fix bug preventing control over startup settings for apps installed from Microsoft Store by @guiyanakuang in [#1604](https://github.com/CrossPaste/crosspaste-desktop/pull/1604)
* 🐛 [Microsoft Store] Fix logic error in determining if the application was installed from the Microsoft Store by @guiyanakuang in [#1610](https://github.com/CrossPaste/crosspaste-desktop/pull/1610)
* 🐛 [Mac] Fix memory leak issue in MacosApi by @guiyanakuang in [#1619](https://github.com/CrossPaste/crosspaste-desktop/pull/1619)
* 🐛 [Linux] Fix clipboard detection and memory leak in pasteboard service by @guiyanakuang in [#1621](https://github.com/CrossPaste/crosspaste-desktop/pull/1621)

### New Features
* ⚡ Get current app's tray icon position using Mac API by @guiyanakuang in [#1612](https://github.com/CrossPaste/crosspaste-desktop/pull/1612)

### Improvements
* 👷 Calculate checksum for the built release files by @guiyanakuang in [#1602](https://github.com/CrossPaste/crosspaste-desktop/pull/1602)
* 👷 Improve Gradle task for Swift compilation by @guiyanakuang in [#1614](https://github.com/CrossPaste/crosspaste-desktop/pull/1614)

### Documents
* 📝 Add badge to readme by @guiyanakuang in [#1608](https://github.com/CrossPaste/crosspaste-desktop/pull/1608)
* 📝 Enhance conceptual documentation by @guiyanakuang in [#1616](https://github.com/CrossPaste/crosspaste-desktop/pull/1616)

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/v1.0.2...v1.0.5

# [1.0.2] - 2024-08-01

### Bug Fixes
* 🐛 On Linux, We Should Retrieve the Distribution Version Instead of the Kernel Version by @guiyanakuang in [#1548](https://github.com/CrossPaste/crosspaste-desktop/pull/1548)
* 🐛 Fixed issue with duplicate unActive main window by @guiyanakuang in [#1575](https://github.com/CrossPaste/crosspaste-desktop/pull/1575)
* 🐛 Fix bug in adjusting the cleanupPercentage control spinner by @guiyanakuang in [#1589](https://github.com/CrossPaste/crosspaste-desktop/pull/1589)
* 🐛 Fix issue where right-clicking to activate the menu on Mac causes a light spot to appear in the top left corner of the desktop by @guiyanakuang in [#1593](https://github.com/CrossPaste/crosspaste-desktop/pull/1593)
* 🐛 Fix issue where modifying one configuration resets other modified configurations to their default values by @guiyanakuang in [#1595](https://github.com/CrossPaste/crosspaste-desktop/pull/1595)
* 🐛 Fix logic for hiding the tutorial button by @guiyanakuang in [#1598](https://github.com/CrossPaste/crosspaste-desktop/pull/1598)
* 🐛 Fix issue where menu does not display on Mac by @guiyanakuang in [#1600](https://github.com/CrossPaste/crosspaste-desktop/pull/1600)

### New Features
* 💄 First time user guide by @guiyanakuang in [#1596](https://github.com/CrossPaste/crosspaste-desktop/pull/1596)
* ✨ Support for identifying whether the installation source is from the microsoft store by @guiyanakuang in [#1554](https://github.com/CrossPaste/crosspaste-desktop/pull/1554)
* ✨ Choose between toast and system notification based on the main UI by @guiyanakuang in [#1560](https://github.com/CrossPaste/crosspaste-desktop/pull/1560)
* ✨ Implement linux notifications using JNA and libnotify by @guiyanakuang in [#1562](https://github.com/CrossPaste/crosspaste-desktop/pull/1562)
* ✨ Support search based on pasteboard source by @guiyanakuang in [#1585](https://github.com/CrossPaste/crosspaste-desktop/pull/1585)

### Improvements
* 💄 Providing i18n for search placeholder by @guiyanakuang in [#1552](https://github.com/CrossPaste/crosspaste-desktop/pull/1552)
* 🔨 Remove Notification References from commonMain by @guiyanakuang in [#1558](https://github.com/CrossPaste/crosspaste-desktop/pull/1558)
* 🔨 Modify the implementation to check the availability of the new version by @guiyanakuang in [#1564](https://github.com/CrossPaste/crosspaste-desktop/pull/1564)
* 💄 Prompt the user through the UI when a new version is available by @guiyanakuang in [#1566](https://github.com/CrossPaste/crosspaste-desktop/pull/1566)
* 💄 Unified system and desktop icons for Windows and Linux by @guiyanakuang in [#1568](https://github.com/CrossPaste/crosspaste-desktop/pull/1568)
* 💄 Applied theme color to default icons by @guiyanakuang in [#1571](https://github.com/CrossPaste/crosspaste-desktop/pull/1571)
* 🔨 Extracted redirect URLs into configuration by @guiyanakuang in [#1573](https://github.com/CrossPaste/crosspaste-desktop/pull/1573)
* 💄 Adjusted pasteboard menu and tooltip positions by @guiyanakuang in [#1577](https://github.com/CrossPaste/crosspaste-desktop/pull/1577)
* 💄 Added tooltip to show source and type when hovering over pasteboard icon by @guiyanakuang in [#1579](https://github.com/CrossPaste/crosspaste-desktop/pull/1579)
* ♻️ Rename Html type to Html Rich Text by @guiyanakuang in [#1587](https://github.com/CrossPaste/crosspaste-desktop/pull/1587)
* 💄 Optimize the UI of the spinner control by @guiyanakuang in [#1591](https://github.com/CrossPaste/crosspaste-desktop/pull/1591)


### Dependency Upgrades
* ⬆️ Bump org.signal:libsignal-client from 0.52.5 to 0.54.0 by @dependabot in [#1570](https://github.com/CrossPaste/crosspaste-desktop/pull/1570)

**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/v1.0.1...v1.0.2

# [1.0.1] - 2024-07-24

### Bug Fixes
* :bug: Fix the issue in build-release.yml where the Alibaba Cloud OSS version path was not set correctly by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1491
* :bug: Fix the issue where the transparent background did not adapt to the theme by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1493
* :bug: Fix the issue that FaviconLoader does not support concurrent loading by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1497
* :bug: Fix the issue of failing to retrieve the paste shortcut key by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1502
* :bug: Fix the bug of getting the wrong resolution of images by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1517
* :bug: Fix incorrect image annotation icon by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1519
* :bug: Avoid adding file type icons to the pasteboard by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1523
* :bug: Avoid writing to the clipboard on the main thread by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1525

### New Features
* :sparkles: Implement Thumbnail Loader by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1509
* :lipstick: get the icon for the current file type by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1500

### Improvements
* :heavy_plus_sign: Add imageio-core / imageio-jpeg for accelerated image loading by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1529
* :hammer: Refactoring ConcurrentLoader and adding UT by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1499
* :hammer: Refactor image loading implementation for better clarity, easier understanding, and improved extensibility by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1511
* :lipstick: Use CircularProgressIndicator as the image loading screen by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1513
* :lipstick: Modifying cursor state when copying pasteboards by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1527
* :lipstick: Avoid that the background of the pasteboard menu affects the recognition of the icons by @guiyanakuang in https://github.com/CrossPaste/crosspaste-desktop/pull/1506

### Dependency Upgrades
* ⬆️ Bump selenium from 4.22.0 to 4.23.0 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1514
* ⬆️ Bump io.mockk:mockk from 1.13.11 to 1.13.12 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1516
* ⬆️ Bump org.signal:libsignal-client from 0.52.2 to 0.52.5 by @dependabot in https://github.com/CrossPaste/crosspaste-desktop/pull/1515


**Full Changelog**: https://github.com/CrossPaste/crosspaste-desktop/compare/v1.0.0...v1.0.1

# [1.0.0] - 2024-07-12

### Release Notes
CrossPaste is a cross-platform pasteboard synchronization tool that supports macOS, Windows, and Linux. This tool provides seamless pasteboard sharing between different devices and operating systems, ensuring immediate data updates and consistency. Since the inception of the project, we have made over 700 commits, dedicated to creating a secure, efficient, and user-friendly pasteboard tool.

### Core Features
- **🖥️ Multi-OS Support**: Seamless operation across Mac, Windows, and Linux — for a truly universal pasteboard.
- **🔄 Real-Time Sync**: Automatically syncs your pasteboard in real time across devices, even between different OS like Mac and Windows.
- **🔒 End-to-End Encryption**: Utilizes Signal’s end-to-end encryption protocol to keep your data secure and private.
- **📋 Rich pasteboard Types**: Supports a wide variety of pasteboard content including text, URLs, rich text, HTML, images, and files.
- **🧹 Automatic Cleanup**: Features various automatic cleanup options to efficiently manage pasteboard space without manual effort.
- **🔌 Software Compatibility**: Supports pasteboard formats of mainstream software, such as Microsoft Office, Apple iWork, and LibreOffice.

### Future Outlook
We will continue to develop new features and optimize existing functionalities to meet user needs and expectations. Stay tuned for updates and improvements in subsequent versions.
