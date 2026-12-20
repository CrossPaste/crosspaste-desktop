# Step 1: protocol objects and utilities

Status: ✅ done (fixtures pass) · 🚧 in progress · ⬜ not started

| Kotlin (crosspaste-desktop) | Rust (`crosspaste-core`) | Status |
|---|---|---|
| `core/.../utils/MurmurHash3.kt` (128x64, with `StreamingMurmurHash3`) | `codec::murmur3::{hash128_x64, StreamingMurmurHash3}` | ✅ |
| `shared/.../utils/FileUtils.getFileHash` (`CodecsUtils.hash(path)`) | `codec::{hash_file, hash_reader}` | ✅ (matches `kotlin_file_hash_golden.json`; an empty file hashes to its MurmurHash3, not to `""` as the in-memory `hash` does) |
| `core/.../utils/CodecsUtils.kt`, `StringUtils.appendHex` | `codec::{hash, hash_str, hash_strings, base64_*}` | ✅ |
| `core/.../serializer/Base64ByteArraySerializer.kt` | `codec::{base64_bytes, base64_bytes_opt}` | ✅ |
| `core/.../paste/PasteType.kt`, `PasteState.kt`, `item/PasteItemProperties.kt` | `paste::{PasteType, paste_state, properties}` | ✅ |
| `core/.../paste/item/*PasteItem.kt` + `HtmlPasteItemSerializer`, `RtfPasteItemSerializer` | `paste::item` | ✅ (wire/stored formats and accessors; `copy`, `updateExtraInfo`, `applyRenameMap` are in Next steps) |
| `core/.../paste/item/CreatePasteItemHelper.kt`, `utils/UrlNormalizer.kt` | `paste::create` | ✅ |
| `core/.../presist/FileInfoTree.kt` | `paste::FileInfoTree` | ✅ |
| `shared/.../utils/FileUtils.kt` (`getFileInfoTree`, `getFileSize`, `calculateTotalSizeWithLimit`, `copyPath`, `canPreviewImage`, `getImageExtFromFileName`), `OkioPathExtension.kt` (`isDirectory`, `imageExtensions`), `shared/.../presist/FileInfoTreeExt.kt` (`FileInfoTreeBuilder`) | `file_utils` | ✅ (matches `kotlin_file_tree_golden.json`: metadata does not follow symbolic links while hashing and copying do, as with okio's `NioSystemFileSystem`, so a link to a file is a file of the link's size hashed as its target, and a link to a directory or a dangling link fails) |
| `app/.../utils/FileNameNormalizer.kt` | `file_name_normalizer` | ✅ (matches `kotlin_file_tree_golden.json`, but for the lone surrogate listed under divergences) |
| `core/.../paste/PasteData.kt`, `PasteCollection.kt`, `serializer/PasteDataSerializer.kt` | `paste::{PasteData, PasteCollection}` | ✅ |
| `toStoredJson` / `fromStoredJson` (legacy DB/import format) | `paste::stored` | ✅ |
| `core/.../paste/PasteTag.kt` | `paste::PasteTag` | ✅ |
| `core/.../dto/**` (notice, pairing v3, paste, pull, push, secure, sync) | `dto::*` | ✅ |
| `core/.../db/sync/HostInfo.kt` (`mergeRecent`), `SyncInfo.merge` | `dto::sync` | ✅ |
| `core/.../app/AppInfo.kt`, `platform/Platform.kt` | `app_info`, `platform` | ✅ |
| `app/.../net/ws/WsMessage.kt` (header, types, limits), `WsAuthentication.kt` (challenge/proof DTOs) | `net::ws` | ✅ |
| `app/.../net/clientapi/ClientApiResult.kt` (`FailResponse`) | `net::fail` | ✅ |
| `app/.../utils/TxtRecordUtils.kt` | `net::txt_record` | ✅ |
