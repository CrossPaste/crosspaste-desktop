# Phase 1: paths, config, identity (`crosspaste-app`)

Status: ✅ done (fixtures pass) · 🚧 in progress · ⬜ not started

| Kotlin (crosspaste-desktop) | Rust (`crosspaste-app`) | Status |
|---|---|---|
| `shared/.../presist/OneFilePersist.kt` | `persist::OneFilePersist` | ✅ |
| `shared/.../config/AppMetadata.kt`, `AppMetadataRepository.kt`, `app/.../config/DesktopAppMetadataMigration.kt` (`migrateAppInstanceIdIfNeeded`) | `metadata` | ✅ |
| `DeviceUtils.createAppInstanceId`, `getDeviceId`, `getDeviceName` (desktop) | `device::{create_app_instance_id, device_id, device_name}` | ✅ |
| `app/.../path/DesktopAppPathProvider.kt`, `DesktopUserDataPathProvider.kt`, `UserDataPathProvider.getUserDataPath` | `paths` | ✅ (user dir, storage root, `data` dir only) |
| `app/.../config/DesktopAppConfig.kt`, `DesktopConfigManager.kt` | `config::{AppConfig, PasteSyncConfig}` | 🚧 (read-only: storage location, port, discovery and interface selection, paste type switches, sync file size limit, `enableAutoPastePull`, `enableEncryptSync`, `enableClipboardRelay`, `maxNonFilePasteSize`, `maxBackupFileSize`, `largeFileDestinationPath`, and the pasteboard settings `enablePasteboardListening`, `enableSkipPreLaunchPasteboardContent`, `pastePrimaryTypeOnly`, `lastPasteboardChangeCount`, `sourceExclusions`, `sourceExclusionPatterns`) |
