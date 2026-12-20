# Next steps

Status: ✅ done (fixtures pass) · 🚧 in progress · ⬜ not started

| Area | Kotlin | Status |
|---|---|---|
| Reuse the live receive rules to retire older matching copies when storing a non-file history pull in `complete_pull_receipt`. Use one transaction for the insert, retirement, and receipt settlement. | `PasteReleaseService.releaseRemoteNonFilePaste`, `markDeleteSameHash` | ✅ |
| Streaming MurmurHash3 for file hashing | `MurmurHash3` streaming API, desktop `FileUtils` | ✅ (`codec::hash_file`) |
| File info trees for local file and image pastes | `FileUtils.getFileInfoTree`, `FileInfoTreeBuilder` | ✅ (`file_utils`; symbolic links behave as in Kotlin, see the Step 1 map) |
| Pairing v2 (SAS) fallback for older clients | `app/.../sync/PairingCredential.kt`, `SyncResolver.kt` (v2 path) | ⬜ (deferred, not in the first release) |
| WebSocket non-file clipboard dispatch, acknowledgements, relay and liveness integration | `app/.../net/ws/WsMessageHandler.kt`, `WsPendingRequests.kt`, `sync/SyncResolver.kt`, `GeneralSyncManager.kt` | ✅ (headless live receive and explicit in-process send, with managed sessions and HTTP fallback) |
| Item updates: `copy(extraInfo)`, `copy(update)`, `updateExtraInfo`, `applyRenameMap` + `PasteFiles.computeRenamedFileData`; port the `copy` tests in `CreatePasteItemHelperTest` with them | `core/.../paste/item/*PasteItem.kt`, `PasteFiles.kt` | ⬜ (when UI/sync needs them) |
| Refresh paired peer addresses from Bonjour and passive telnet hints | `app/.../net/routing/SyncRouting.kt`, `sync/GeneralNearbyDeviceManager.kt`, `SyncResolver.kt` | 🚧 (bounded WebSocket probes verified with Kotlin Desktop 2.3.1 and signed HTTP proofs verified on Rust loopback. Mobile interoperability is pending) |
| File binding for downloads and external destinations | `PasteItem.bind`, `PasteCollection.bindItems`, `UserDataPathProvider.resolve` | 🚧 (managed paths and external destinations for HTTP push and pull and for WebSocket pulls from extensions are implemented) |
| Kotlin golden fixture for the encrypted binary record framing (`len BE i32 ‖ IV ‖ ciphertext`) | `EncryptResponse`, `decryptChunkedResponse` | ✅ (`kotlin_binary_records_golden.json`, see [Golden fixtures](../golden-fixtures.md)) |
| UI-only helpers (color rgba, preview text, relative time, i18n dates) | `PasteColor`, `PasteText`, `DateUtils`, `I18nDateTimeFormat` | ✅ (`crosspaste-ui-core::{relative_time, i18n, cards}`) |
| Accept `--minimize` in the GUI CLI entry point and wire `DesktopAppStartUpService::follow_config` on GUI startup (required both for Rust-generated LaunchAgent plists and for plists migrated from Kotlin) | `CrossPaste.kt` (`!headless` startup) | ✅ (macOS, Windows, and Linux GUI entry points accept `--minimize` and `ServiceHost::start` runs `DesktopAppStartUpService::follow_config`) |
| Cross-platform clipboard capture source attribution & conflict policy parity: macOS `org.nspasteboard.source` explicit bundle lookup before falling back to frontmost app, `ClipboardConflictRules` (`dyn.com.rustdesk.owner` → `"RustDesk"` + `LocalOnly`), ordering Universal Clipboard notifications after pre-launch/concealed/source-exclusion filtering, and unifying Search Window (`updateCreateTime = true`) vs Paste Panel (`false`) paste semantics + custom `paste` shortcut / `Ctrl+1..9` modifier-release wait / CGEvent suppression across macOS & Windows shells | `MacosApi.swift` (`getPasteboardSourceAppInfo`, `simulatePasteCommand`), `ClipboardCapturePolicy.kt`, `ClipboardConflictRule.kt`, `MacPasteUtils.kt`, `DesktopPasteMenuService.kt` | ✅ |
