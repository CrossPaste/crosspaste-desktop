# Kotlin Desktop Parity & Sync Tasks

Tracks remaining core, macOS, and Windows parity tasks against [crosspaste-desktop](https://github.com/CrossPaste/crosspaste-desktop) (`~/crosspaste-desktop`).

- **Audit baseline**: Kotlin `crosspaste-desktop` `fd0698418` (`2.3.2.2840`, 2026-12-04) vs `crosspaste-native-desktop` `5da43fa` (PR `#169`, 2026-12-04).
- **Maintenance**: Mark items `- [x]` with the landing PR number as each task is completed. Deliberate differences belong in [divergences/](divergences/README.md); improvements deferred until after Kotlin replacement belong in [after-migration.md](after-migration.md).

---

## Priority 1 — Sync Core, Protocol & Security Parity

Most substantive changes in Kotlin `2.3.2` are sync-engine, transport-stability, and security improvements that still need to be ported to `crates/crosspaste-app`.

- [x] **P1-1: Record observed peer source IP on authenticated sync & pairing requests** *(Kotlin `#5350`, PR `#171`)*
  - **Kotlin reference**: `NetUtils.normalizeRoutableIpv4`, `PairingV3Routing.kt`, `SyncRouting.kt`, `GeneralSyncManager.trustSyncInfo`, `SyncResolver.heartbeat`, `AddDeviceDialog.kt` (`updateSyncInfoAndReconnect`).
  - **Rust targets**: `crates/crosspaste-app/src/net/routing/sync.rs`, `crates/crosspaste-app/src/net/routing/pairing_v3.rs`, `crates/crosspaste-app/src/sync/sync_manager.rs`, `crates/crosspaste-app/src/sync/sync_resolver.rs`, `crates/crosspaste-ui-core/src/devices.rs`.
  - **Scope**: Extract `ConnectInfo<SocketAddr>` on authenticated `/sync/pairing/v3/commit`, `/sync/trust`, and `/sync/heartbeat/syncInfo`, normalize non-loopback/non-unspecified IPv4 (unwrapping `::ffff:` IPv4-mapped IPv6), add it as a candidate `HostInfo` without forcing `CONNECTED`, and trigger `fast_reconnect()` when a `DISCONNECTED` peer learns a new candidate address (supporting cross-VPN / Tailscale discovery). On first contact / `force_resolve` / local interface change, send one authenticated `POST /sync/heartbeat/syncInfo` even when no same-subnet host matches. Re-entering an existing peer's IP in Add Device should update it and reconnect immediately.

- [x] **P1-2: Avoid blocking outbound heartbeats when local server port is not ready** *(Kotlin `#5353`, PR `#171`)*
  - **Kotlin reference**: `EndpointInfoFactory.createEndpointInfoIfReady()`, `SyncInfoFactory.createSyncInfoIfReady()`, `SyncResolver.kt` (`pendingHeartbeatAdvertise`, `flushPendingHeartbeatAdvertise()`).
  - **Rust targets**: `crates/crosspaste-app/src/endpoint_info_factory.rs`, `crates/crosspaste-app/src/sync/sync_resolver.rs`.
  - **Scope**: Add non-blocking `create_endpoint_info_if_ready()` / `create_sync_info_if_ready()` returning `None` when `server_port == 0` instead of awaiting `wait_for(|p| *p > 0)`. Fall back to plain `GET /sync/heartbeat` while recording the peer as pending advertisement, then flush the deferred advertisement once `port > 0` (including on healthy WebSocket paths) without tearing down healthy sockets on transient `POST` failures.

- [x] **P1-3: WebSocket pause gating, inbound business queue budget, and `fastReconnect` retry / poll deadline preservation** *(Kotlin `#5345`, `#5346`, `#5369`, PR `#171`)*
  - **Kotlin reference**: `WsSessionManager.kt`, `WsClientConnector.kt`, `WsRouting.kt`, `WsMessageHandler.kt`, `SyncPollingManager.kt`, `SyncResolver.kt`, `GeneralSyncHandler.kt`.
  - **Rust targets**: `crates/crosspaste-app/src/net/ws/{mod,session_manager}.rs`, `crates/crosspaste-app/src/sync/{sync_handler,sync_polling_manager,sync_resolver}.rs`.
  - **Scope**:
    - Add pause/resume gating to WebSocket sessions and routing so pausing atomically rejects new handshakes, cancels in-flight dials, and closes active sessions.
    - Decouple control frames from per-session inbound business message dispatch with a bounded queue (`128 MiB` payload bytes / `256` messages), closing overflowing sessions with `TRY_AGAIN_LATER` (`1013`).
    - Add `reset_backoff_preserving_earlier_deadline()` and `fail_preserving_earlier_deadline()` to `SyncPollingManager` so `fast_reconnect()` preserves any earlier scheduled deadline and falls back to the short retry step when `SyncEvent::ForceResolve` lands in `DISCONNECTED` (instead of waiting the full 60 s default interval).

- [x] **P1-4: Enforce encrypted `/pull/*` requests when `enable_encrypt_sync` is enabled** *(Kotlin `#5355`, PR `#171`)*
  - **Kotlin reference**: `PullRouting.kt`, `ServerEncryptPluginFactory.kt`, `ClientDecryptPlugin.kt`, `PullClientApi.kt`.
  - **Rust targets**: `crates/crosspaste-app/src/net/routing/pull.rs`, `crates/crosspaste-app/src/net/client_api/`.
  - **Scope**: Reject unencrypted `/pull/{file,pasteBatch,pasteBatchById,paste}` requests with `DECRYPT_FAIL` when local `enable_encrypt_sync` is enabled (matching Kotlin `PullRouting.requireSecureIfEnabled`), leaving `/sync/paste` unchanged so Kotlin 2.3.2 senders with encryption disabled keep working over HTTP. Ensure the pull client retries encrypted on `DECRYPT_FAIL` and caches per-peer encryption capability.

- [x] **P1-5: Attach `SyncInfo` header on Pairing v3 `commit` and register peer immediately** *(PR `#171`)*
  - **Kotlin reference**: `PairingV3ClientApi.kt`, `PairingV3Routing.kt`.
  - **Rust targets**: `crates/crosspaste-app/src/net/client_api/pairing_v3.rs`, `crates/crosspaste-app/src/net/routing/pairing_v3.rs`.
  - **Scope**: Wire the existing `crosspaste_core::net::sync_info_header` into `PairingV3ClientApi::send_commit` and have the `/sync/pairing/v3/commit` route call `sync_manager.trust_sync_info` from nearby records or the commit header so paired peers register for sync immediately instead of waiting for the first encrypted heartbeat.

- [x] **P1-6: Live file & image clipboard relay (`enableClipboardRelay`)** *(PR `#171`)*
  - **Kotlin reference**: `PasteReleaseService.kt`, `PasteSyncService.kt`.
  - **Rust targets**: `crates/crosspaste-app/src/sync/{file_pull_service,file_push_service,push_session_manager,paste_sync_service}.rs`, `crates/crosspaste-app/src/net/routing/pull.rs`.
  - **Scope**: When `enable_clipboard_relay` is enabled and a received file or image paste finishes landing, relay its actual payload to eligible downstream peers rather than sending plain `/sync/paste` metadata alone (since `routing/pull.rs` only serves local non-remote pastes). Reuse the existing chunked file-push transport (`FilePushService`) for relayed file/image pastes, define explicit fallback handling and scoped pull authorization if a downstream peer must fall back to `/pull/file`, and verify end-to-end across three devices that downstream receives byte-identical files.

- [x] **P1-7: Active per-device mDNS lookups, multi-record address merging, and virtual adapter MAC OUI detection** *(PR `#171`)*
  - **Kotlin reference**: `DesktopPasteBonjourService.kt`, `AbstractNetworkInterfaceService.kt`.
  - **Rust targets**: `crates/crosspaste-app/src/net/mdns.rs`, `crates/crosspaste-app/src/net/network_interface.rs`, `crates/crosspaste-app/src/sync/sync_handler.rs`.
  - **Scope**: Support per-device active mDNS refresh from `SyncEvent::RefreshSyncInfo`, merge IPv4 addresses across multiple active DNS-SD records for the same peer, and add MAC OUI virtual-adapter detection (VMware, VirtualBox, Hyper-V, Docker, QEMU, Xen) alongside interface-name heuristics.

---

## Priority 2 — Windows Functional & UI Parity

- [x] **P2-1: Search Window IME composition guards** *(PR `#172`)*
  - **Spec / Kotlin reference**: [ui-spec/search-window.md](ui-spec/search-window.md), `SideSearchInputView.kt`, `SearchWindowKeys.kt`.
  - **Windows targets**: `apps/windows/src/CrossPaste.Windows/MainWindow.xaml.cs`, `apps/windows/src/CrossPaste.Core/SearchWindowNavigation.cs`.
  - **Scope**: Track active IME composition (`TextCompositionStarted`/`TextCompositionEnded` or `WM_IME_STARTCOMPOSITION`/`VK_PROCESSKEY`), prevent `RootGrid_PreviewKeyDown` from intercepting `Escape`, `Tab`, arrows, `Enter`, or `HideWindow` while composing, and defer live search query submission until composition commits.

- [x] **P2-2: Hide `Sync to` context submenu on remote paste cards** *(PR `#172`)*
  - **Rust / macOS reference**: `crates/crosspaste-ui-core/src/host.rs` (`sync_paste_to_device` rejects `paste.remote == true`), `apps/macos/Sources/CrossPasteCore/PasteCardRowView.swift`.
  - **Windows target**: `apps/windows/src/CrossPaste.Windows/PasteCardControl.cs`.
  - **Scope**: Gate the `sync_to` submenu on `!_card.IsRemote` so received cards do not expose an action that always returns an error.

- [x] **P2-3: `ShortcutAction.HideWindow` hides the Floating Quick Paste Panel** *(PR `#172`)*
  - **macOS reference**: `apps/macos/Sources/CrossPasteCore/AppDelegate.swift`.
  - **Windows target**: `apps/windows/src/CrossPaste.Windows/MainWindow.xaml.cs`.
  - **Scope**: Call `_pastePanelController.HidePanel()` alongside hiding Bubble Editor, TypeFilterPopup, Main Window, and Search Window when `HideWindow` triggers.

- [x] **P2-4: Portable ZIP tray menu `Update to vX.Y.Z` entry** *(PR `#172`)*
  - **Spec / Kotlin reference**: [ui-spec/bubble-editor-and-paste-panel.md](ui-spec/bubble-editor-and-paste-panel.md), `TrayView.kt`.
  - **Windows target**: `apps/windows/src/CrossPaste.Windows/MainWindow.xaml.cs` (`OpenTrayContextMenu`).
  - **Scope**: When `UpdateCheckStore.HasPortableZipUpdateAvailable` is true, prepend the localized `update_to` (`Update to v<version>`) action and a divider at the top of the tray context menu, triggering the portable ZIP updater flow.

- [x] **P2-5: Windows `legacySoftwareCompatibility` setting & `CF_TEXT` clipboard supplement** *(PR `#172`)*
  - **Kotlin reference**: `WindowsPasteboardSettingsContentView.kt`, `DesktopAppConfig.kt`, `WindowsPasteboardService.kt` (`WindowClipboard.supplementCFText`).
  - **Targets**: `crates/crosspaste-app/src/config.rs`, `crates/crosspaste-platform/src/windows/pasteboard.rs`, `crates/crosspaste-ui-core/src/settings.rs`, `crates/crosspaste-ffi/src/lib.rs`, `apps/windows/src/CrossPaste.Windows/SettingsPagesBuilder.cs`.
  - **Scope**: Model `legacySoftwareCompatibility` in `AppConfig` and settings snapshot, add the Windows-only `legacy_app_compatibility` switch under `Settings → Pasteboard → Pasting`, and supplement ANSI `CF_TEXT` alongside `CF_UNICODETEXT` on text writes when enabled.

- [x] **P2-6: Windows network interface compatibility with migrated Kotlin `useNetworkInterfaces` & localized adapter names** *(PR `#172`)*
  - **Context**: Recorded in [divergences/network.md](divergences/network.md). `if-addrs` returns localized friendly names (`以太网`, `WLAN`), which miss Kotlin's JDK names (`eth0`, `wlan1`) and English LAN prefix ranking.
  - **Targets**: `crates/crosspaste-app/src/net/network_interface.rs`, `crates/crosspaste-ui-core/src/settings.rs`.
  - **Scope**: Use Win32 `GetAdaptersAddresses` (`IfType` Ethernet/IEEE80211, physical MAC address, and LUID/friendly name) to classify LAN vs virtual adapters accurately regardless of OS display language, and handle migrated Kotlin `useNetworkInterfaces` entries (`eth0`, `wlan1`, etc.): map legacy JDK names to their corresponding Win32 adapters when unambiguous, or surface a user-facing notice prompting interface re-selection instead of silently falling back to the top-ranked adapter when mapping cannot be resolved reliably. Verify with a two-adapter Windows setup carrying a migrated Kotlin config.

---

## Priority 3 — macOS Functional & UI Parity

- [x] **P3-1: macOS clipboard image EXIF orientation, Display P3 → sRGB normalization, and DPI/`pHYs` preservation** *(Kotlin `#5367` remainder)*
  - **Kotlin reference**: `DesktopImageHandler.kt`, `MacosPasteboardNativeImageTest.kt`.
  - **Rust target**: `crates/crosspaste-platform/src/macos/image.rs`.
  - **Scope**: Read `kCGImagePropertyOrientation` and apply EXIF rotation on capture decode, normalize embedded wide-gamut ICC profiles (such as Display P3) to sRGB when encoding cross-platform PNG/JPEG assets while keeping untagged grayscale PNGs intact, and preserve DPI/`pHYs` metadata (144 DPI HiDPI screenshots) instead of passing `None` properties to `CGImageDestination::add_image`.

- [x] **P3-2: Guard `Quit` while storage migration is in progress (`isMigrating`)**
  - **Windows reference**: `apps/windows/src/CrossPaste.Windows/MainWindow.xaml.cs` (`QuitApplication`), `PastePanelWindowController.cs`.
  - **macOS target**: `apps/macos/Sources/CrossPasteCore/AppDelegate.swift` (and Sidebar / Tray / Main Menu / Paste Panel exit actions).
  - **Scope**: Disable or block quit actions while `storageStore.isMigrating` is true so storage migration cannot be terminated mid-copy.

- [x] **P3-3: Surface `GlobalHotKeyManager.failedActions` in `ShortcutsStore` and `ShortcutKeysView`**
  - **Windows reference**: `apps/windows/src/CrossPaste.Core/ShortcutsStore.cs`, `apps/windows/src/CrossPaste.Windows/ShortcutsViews.cs`.
  - **macOS targets**: `apps/macos/Sources/CrossPasteCore/{GlobalHotKeyManager,AppDelegate,ShortcutsStore,ShortcutKeysView}.swift`.
  - **Scope**: Forward `GlobalHotKeyManager.failedActions` to `ShortcutsStore` and tint conflicting/failed shortcut keycaps in error colors in `ShortcutKeysView`.

- [x] **P3-4: Play toggle sound when `ShortcutAction.TogglePasteboardMonitoring` fires via global hotkey**
  - **Windows reference**: `apps/windows/src/CrossPaste.Windows/MainWindow.xaml.cs`.
  - **macOS target**: `apps/macos/Sources/CrossPasteCore/AppDelegate.swift`.
  - **Scope**: Call `PasteboardSoundPlayer.playToggleListening(enabled:)` when `enableSoundEffect` is enabled and clipboard monitoring is toggled via global shortcut (matching the Settings toggle).

- [x] **P3-5: Align macOS Search Window empty state and localize remaining hardcoded English strings (macOS & Windows)**
  - **Kotlin / Windows reference**: `PasteEmptyScreenView.kt`, PR `#169` (`MainWindow.xaml.cs`).
  - **Targets**:
    - `apps/macos/Sources/CrossPasteCore/HistoryPanelView.swift`: replace hardcoded `"No clipboard history yet"`, `"No matching items"`, `"Clear filters"`, `"Scroll to start"` with `no_pasteboard_activity_detected_yet` (`22 pt`, no icon when unfiltered) and `scroll_to_top`.
    - `apps/macos/Sources/CrossPasteCore/PasteCardRowView.swift`: localize `"Loading…"` in the tags submenu.
    - `apps/macos/Sources/CrossPasteCore/PasteDetailSheetView.swift`: localize `"No text preview available."` and file count label.
    - `apps/macos/Sources/CrossPasteCore/{FloatingPanelController,SettingsStore,ShortcutsStore}.swift` & `apps/windows/src/CrossPaste.Windows/MainWindow.xaml.cs`: localize startup placeholder text (`"CrossPaste is still starting…"` / `"Starting CrossPaste..."`).
    - `apps/macos/Sources/CrossPasteCore/BubbleEditorView.swift` & `apps/windows/src/CrossPaste.Windows/BubbleEditorWindow.cs`: localize rich-text toolbar tooltips (Bold/Italic/Underline/Strikethrough/Undo/Redo) and plain-text flyout labels.

- [x] **P3-6: Verify image file existence and raster format before showing `Extract text` (OCR) menu item**
  - **Windows reference**: `apps/windows/src/CrossPaste.Windows/PasteCardControl.cs` (`WindowsOcrEligibility.CanExtractText`).
  - **macOS target**: `apps/macos/Sources/CrossPasteCore/PasteCardRowView.swift`.
  - **Scope**: Check that the image file exists on disk and is a Vision-supported raster format (excluding SVG or missing files) before exposing `Extract text`.

---

## Priority 4 — Cross-Platform UI Polish & Secondary Features

- [x] **P4-1: Distinguish `iPhone Duo` (`iPhone19,4`) in device lists** *(Kotlin `#5342`)*
  - **Kotlin reference**: `Platform.kt`, `PlatformIcon.kt`, `IphoneDuoIcon.kt`.
  - **Targets**: `crates/crosspaste-core/src/platform.rs`, `crates/crosspaste-ui-core/src/devices.rs`, `assets/icons/manifest.toml`, `apps/macos/`, `apps/windows/`, `apps/linux/`.
  - **Scope**: Detect the `iPhone19,4` hardware model identifier, add a `DevicePlatformKind::IphoneDuo` variant and folded-chassis icon glyph, and render it with existing sync-state tinting across all shells.

- [x] **P4-2: Upgrade Windows `PasteDetailDialog` & fix macOS `ColorPickerSheetView` contrast**
  - **Targets**: `apps/windows/src/CrossPaste.Windows/PasteDetailDialog.cs`, `apps/macos/Sources/CrossPasteCore/ColorPickerSheetView.swift`.
  - **Scope**:
    - Bring Windows `PasteDetailDialog` up to macOS `PasteDetailSheetView` parity: colored header with source icon and relative time, image pixel dimensions, animated GIF/WebP playback, multi-image file list, URL title, interactive tag toggle strip, checkerboard alpha-composited color preview, and footer actions (`Delete`, `Copy`, `Paste Primary Type`, `Paste`, `Cancel`).
    - Update macOS `ColorPickerSheetView` preview hex text color to composite translucent colors over the checkerboard before choosing black/white text contrast (matching Windows `CardColorAccessibility.ResolveColorCardTextArgb`).

- [x] **P4-3: Wire `InstallCliDialog` first-run prompt (`show_install_cli_prompt`)**
  - **Spec / Kotlin reference**: [ui-spec/main-window-and-settings.md](ui-spec/main-window-and-settings.md), `InstallCliDialog.kt`.
  - **Targets**: `apps/macos/Sources/CrossPasteCore/`, `apps/windows/src/CrossPaste.Windows/`.
  - **Scope**: Wired the one-time macOS `InstallCliDialog` startup overlay (`InstallCliDialogView.swift`, gated on `showInstallCliPrompt`, `.notInstalled` CLI probe state, and higher-priority modals such as `GrantAccessibilityDialog`, matching Kotlin `MainWindow.kt` `StartupPrompts`).

- [x] **P4-4: Evaluate Chrome extension `NativeMessagingHostService`**
  - **Kotlin reference**: `NativeMessagingHostService.kt`, Kotlin `#5356`.
  - **Scope**: Decided to omit Chrome extension `NativeMessagingHostService` for now and re-evaluate when Cloud Clipboard ships; recorded in [divergences/sync.md](divergences/sync.md) and [after-migration.md](after-migration.md).

---

## Reference: Already Synced from Kotlin `2.3.2`

Verified present in `crosspaste-native-desktop` as of `5da43fa`:

- Unified clipboard conflict policy, RustDesk marker (`dyn.com.rustdesk.owner`), Xcode device pasteboard sync, and Universal Clipboard one-time hint (`#5310`, `#5315`, `#5352`)
- Persistent desktop Notifications center, title rename (`Notifications` / `消息中心`), macOS `UNUserNotificationCenter`, and Windows tray balloon alerts (`#5316`, `#5317`, `#5325`, `#5336`)
- MCP server with Streamable HTTP, `get_paste_item` latest-item fallback, absolute file paths, and inline `ImageContent` (`#5326`, `#5338`)
- macOS native `NSPasteboard` file write (`#5361`) and HiDPI raw pixel capture (part of `#5367`)
- Windows multi-monitor/HiDPI active display detection, search-to-main focus handoff, and Win11 acrylic blur (`#5358`)
- Fullscreen suppression of the floating paste panel button (`#5302`)
- Pairing v3-only posture & unverified peer handling (`#5371`)

## Reference: Explicitly Deferred (Post-First-Release)

Tracked elsewhere and intentionally excluded from the first-release parity backlog:

- Pairing v2 (SAS) fallback, browser-extension LAN sync, and Chrome extension `NativeMessagingHostService` ([plan.md](plan.md#decisions), [REWRITE.md](../REWRITE.md#first-release-scope), [divergences/sync.md](divergences/sync.md), [after-migration.md](after-migration.md))
- Persistent SQLite `TaskExecutor` for sync/pull/icon/OpenGraph retries ([divergences/sync.md](divergences/sync.md))
- Migrating `appConfig.json` to an atomic-update storage format, HEIC/SVG web-image retention, bounded HTML text parsing, and failed-capture partial-file cleanup ([after-migration.md](after-migration.md))
- CJK/Hangul search tokenization alignment with ICU4J `CjkBreakEngine` ([divergences/capture.md](divergences/capture.md))
