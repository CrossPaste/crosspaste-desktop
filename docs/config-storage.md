# Cross-Platform Configuration & Runtime State Storage

CrossPaste persists user preferences (`config.json`, schema v2) separately from internal runtime state (`state.json`, schema v1) using a unified, crash-safe JSON storage contract designed for all five platforms: **macOS, Windows, Linux** (Rust desktop) and **Android, iOS** (Kotlin Multiplatform mobile).

## Authoritative Contracts

- User configuration JSON Schema: [`crates/crosspaste-app/schemas/config.v2.schema.json`](../crates/crosspaste-app/schemas/config.v2.schema.json)
- Internal runtime state JSON Schema: [`crates/crosspaste-app/schemas/state.v1.schema.json`](../crates/crosspaste-app/schemas/state.v1.schema.json)
- Legacy v1 → v2 migration golden fixtures: [`crates/crosspaste-app/tests/fixtures/migration_golden_v1_to_v2.json`](../crates/crosspaste-app/tests/fixtures/migration_golden_v1_to_v2.json)

## File Layout & Boundaries

Every platform stores configuration and state in its existing user/app data root (unchanged from 2.x on desktop, `context.filesDir` on Android, and the shared App Group container `group.com.crosspaste.shared` on iOS):

```text
<config_root>/
├── config.json           # Structured user preferences (schemaVersion = 2, pretty-printed UTF-8)
├── config.json.bak       # Last known-good backup for automatic corruption recovery
├── config.json.corrupt   # Quarantined corrupt primary file (created on demand)
├── config.lock           # Advisory cross-process lock file (never replaced by rename)
│
├── state.json            # Runtime cursors, one-time prompts, session tokens (schemaVersion = 1)
├── state.json.bak        # Last known-good state backup
├── state.json.corrupt    # Quarantined corrupt state file (created on demand)
├── state.lock            # Advisory cross-process lock file for state.json
│
├── appConfig.json        # [Desktop legacy, read-only] Preserved untouched after migration
├── .metadata             # [Isolated] Device identity (`appInstanceId`), never merged into config
└── encrypt/              # [Isolated] Cryptographic identity and TLS key material
```

On Unix-like platforms (macOS, Linux, Android, iOS), `config.json`, `state.json`, their `.bak` copies, and sibling temporary files are created with mode `0600`.

### Data Separation

- **`config.json` (v2)**: User-facing preferences organized by domain (`general`, `appearance`, `pasteboard`, `sync`, `storage`, `proxy`, `mcp`, `desktop`, and `platform.{macos,windows,linux,android,ios}`). Structured arrays (`pasteboard.sourceExclusions`, `pasteboard.sourceExclusionPatterns`, `sync.networkInterfaces`, `sync.blacklist`) are stored as native JSON arrays rather than JSON-encoded strings. `appearance.themeMode` (`"system" | "light" | "dark"`) replaces the coupled `isFollowSystemTheme` / `isDarkTheme` booleans.
- **`state.json` (v1)**: High-frequency cursors and internal flags that should never trigger full user-config rewrites:
  - `lastPasteboardChangeCount`
  - `lastSeenChangelogVersion`
  - `platform.macos.showGrantAccessibility`, `platform.macos.showInstallCliPrompt`
  - `platform.windows.networkBlockingDismissedFingerprint`
  - `platform.linux.remoteDesktopRestoreToken`
  - `platform.ios.showShareSyncTip`
- **Identity & Secrets**: `.metadata` (`appInstanceId`) and `encrypt/` remain strictly separate so configuration corruption can never rotate device identity or break existing pairings.

### Platform Default Differences

| Key | Desktop (macOS / Windows / Linux) | Android | iOS |
|---|---|---|---|
| `pasteboard.primaryTypeOnly` | `true` | `false` | `false` |
| `sync.enableAutoPullWriteClipboard` | `false` | `false` | `true` (enforced on foreground catch-up) |
| `general.language` | `null` (follow OS locale) | `null` | `null` |

### Forward Compatibility

All object levels allow unknown properties (`additionalProperties: true`):

- **Rust**: Every config/state struct carries `#[serde(flatten)] pub extra: IndexMap<String, Value>` (with `serde_json`'s `preserve_order`), round-tripping unrecognized fields verbatim.
- **KMP (Android / iOS)**: Read-modify-write decodes with `ignoreUnknownKeys = true`, encodes with `encodeDefaults = true` + `explicitNulls = true`, and recursively deep-merges onto the existing raw `JsonObject` so newer keys survive untouched.
- **Higher `schemaVersion`**: When a file has `schemaVersion > CURRENT`, older builds decode known fields leniently and preserve the higher `schemaVersion` verbatim on writeback instead of resetting or quarantining the file.

## Atomic Update Protocol (`AtomicJsonFile`)

Every transactional mutation follows the same cross-platform read-modify-write state machine:

1. **In-process mutex**: Serialize threads inside the current process.
2. **Cross-process lock**:
   - macOS / Linux / Windows (Rust): `std::fs::File::lock()` on `<stem>.lock` (`flock` on Unix, `LockFileEx` on Windows).
   - Android (KMP): `FileChannel.lock()` on `<stem>.lock`.
   - iOS (KMP): `NSFileCoordinator.coordinateWritingItemAtURL(..., options = .forReplacing)` on the App Group file URL (never holding a lock across background suspension, avoiding `0xdead10cc`).
3. **Read & decode latest state**:
   - Transient I/O errors abort immediately without quarantining or modifying disk.
   - Corrupt JSON or schema decode failures attempt recovery from `.bak`, falling back to defaults only if `.bak` is missing or also corrupt.
4. **Apply typed mutation & validate**: Returning an error aborts before touching disk.
5. **Rotate backup**: When the previous primary file was valid and differs from the new payload, atomically write the previous valid bytes to `<name>.bak`.
6. **Write & sync sibling temp file**: Create `<name>.<unique>.tmp` with `create_new` (Unix `0600`), write pretty-printed UTF-8 JSON + trailing newline, flush, and call durable sync (`F_FULLFSYNC` on macOS/iOS, `fsync` on Linux/Android, `FlushFileBuffers` on Windows).
7. **Atomic replace**:
   - POSIX (macOS, Linux, Android, iOS): `rename(tmp, target)` followed by `fsync(parent_dir)` (ignoring `EINVAL`/`ENOTSUP`/`EROFS` on virtual filesystems).
   - Windows: `fs::rename(tmp, target)` with bounded exponential backoff retry (`5, 10, 20, 40, 80, 100 ms`) on transient `PermissionDenied` / `ERROR_SHARING_VIOLATION` (32) / `ERROR_LOCK_VIOLATION` (33).
8. **Publish**: Release locks and publish the updated snapshot with a monotonic revision.

### Read-Only Access & Cross-Process Freshness

- **Lock-free readers** (short-lived CLI commands, startup preference pre-reads) never write, quarantine, or mutate disk. They read `config.json`, fall back to `config.json.bak` on corruption, or perform an in-memory legacy `appConfig.json` translation when `config.json` does not exist yet.
- **iOS Extensions** (Keyboard / Share) share `<AppGroup>/config.json` with the main app and check `(inode, mtime, size)` on foregrounding to reload changes cleanly.

## One-Way Migration

- **Desktop**: On owner startup, if neither `config.json` nor `config.json.bak` exists and `appConfig.json` is present, CrossPaste migrates all known settings into `config.json` and `state.json`, expands legacy JSON-encoded string arrays, drops `appInstanceId` (owned by `.metadata`), and preserves unknown keys in root `extra`. `appConfig.json` is left untouched (read-only) so rolling back to 2.x remains safe.
- **Mobile**: Triggered solely by checking whether `<resolved_dir>/config.json` exists (never via a global flag in `NSUserDefaults`, so a transient iOS App Group fallback boot cannot block later migration into the real App Group container). Legacy `SharedPreferences` (Android) / merged `NSUserDefaults` (iOS) are imported once and left read-only.

## Desktop CLI Compatibility

- `GET /cli/config` returns the structured `config.json` v2 object (`crosspaste config --json` outputs raw v2 JSON; `crosspaste config` flattens nested sections into sorted dotted keys).
- `PUT /cli/config` accepts both canonical dotted paths (e.g. `storage.thresholdCleanup.maxStorageMib`, `appearance.themeMode`) and legacy flat camelCase aliases (e.g. `maxStorage`, `isDarkTheme`, `enableEncryptSync`). Both forms enforce identical validation and blocked-key rules (`storage.customPath`, `storage.useDefaultPath`, `sync.port`, `pasteboard.listening`, `pasteboard.skipPreLaunchContent`, `mcp.enabled`, `mcp.port`, and headless `general.enableAutoStartUp`).
