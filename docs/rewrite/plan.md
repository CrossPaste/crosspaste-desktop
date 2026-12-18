# Steps

Each phase has a gate that must pass before the next one starts.

| # | Phase | Scope | Gate | Status |
|---|---|---|---|---|
| — | Protocol objects and utilities | `crosspaste-core` (see the map above) | Golden fixtures pass | ✅ |
| 0 | Application skeleton | `crosspaste-app` binary with tokio, tracing (stderr), `--headless`. Other crates (crypto, storage, net, platform, ui) and `tools/interop` are added by the phase that brings their first code | A Rust process starts a headless service and logs | ✅ |
| 1 | Paths, config, `AppMetadata` | User directory per platform, storage root from config, `.metadata` with legacy migration and `.corrupt` quarantine, new identity from the machine id. Debug builds use `.dev-data/` | On a real Kotlin data directory, the `appInstanceId` read matches the Kotlin log | ✅ |
| 2 | Identity and crypto | `SecureKeyPair` container (BE-int32 length-prefixed DER sign + crypt key pairs), ECDH → AES-256-CBC, HMAC-SHA256 / HKDF domain strings, `secure.data` (`IV(16) ‖ AES-256-CBC(keyPair)`); key store: macOS Keychain (security-framework), Windows DPAPI, Linux plaintext file (0600) | Decrypt a Kotlin `secure.data`; public keys match what Kotlin reports; CBC round-trips both ways; `PeerAuthenticator` MACs equal Kotlin byte for byte | ✅ (macOS Keychain, Windows DPAPI, and Linux `0600` plaintext `secure.data` all verified on real Kotlin data across physical hosts) |
| 3 | Pairing v3 | Pure logic and key schedule first (`CanonicalWriter`, `TranscriptCodec`, `Transcript`, `PinGenerator`, `KeyFingerprint`, `KeySchedule`), then `Spake2P256` + `PakeEcOps` (p256), then both engines; a minimal axum server for `/sync/pairing/v3/{intent,offer,proof,commit,cancel}` | RFC 9382 vectors and Kotlin golden vectors pass; pair end to end with a peer running a Kotlin v3 implementation, in both roles | ✅ (vectors pass; 2026-11-12 Android 2.3.1 initiator check; 2026-11-17 loopback Kotlin 2.3.1 acceptor check; 2026-12-08 live cross-machine LAN mDNS + Pairing v3 verified in both initiator and acceptor roles between macOS Native `3.0.0`, Windows Kotlin `2.3.2.2845`, Windows Native `3.0.0`, and Linux Native `3.0.0`, logged in [Verification](verification.md)) |
| 4 | Storage | rusqlite port of the six `.sq` schemas and migrations, read and write, against a local copy of a real Kotlin database (see [Development database](#development-database)); confirm bundled SQLite has FTS5 | On the copy, the paste list, favorites, tags, and search match the Kotlin UI; the schema stays identical to Kotlin's | ✅ (schema, migrations 1–8, secure DAO, paste reads/writes/edits/search, tags, item reader, task DAO, cascade file deletion, storage statistics & auto-cleanup, storage migration, import/export, and sync/plugin state DAOs; bundled SQLite has FTS5. New DB matches Kotlin `sqlite_master`; dev copy opens without migrating and passes 46 search parity checks and exact JSON round-trips) |
| 5 | Sync engine | Encrypted HTTP and connection layer → HTTP incremental pull → live HTTP receive → push (chunks + complete) → WebSocket (envelope, auth challenge/proof, relay) → mDNS → file/icon/large-file storage | Text/image/file sync both ways between Rust and Kotlin. Reconnect pulls one bounded recent window. The legacy DB stays intact. | ✅ (encrypted HTTP, enforced encrypted `/pull/*`, connection state machine, observed peer source IP & cross-VPN discovery, non-blocking outbound heartbeats, headless & reconnect history pull, live non-file receive, chunked file/image push & live relay, authenticated WebSocket delivery with pause gating & bounded business queue, active per-device mDNS & virtual-adapter OUI detection, source icon sync, large-file destinations, and device lifecycle notices; loopback interop logged in [Verification](verification.md)) |
| 6 | Platform services | Clipboard capture and write, single-instance startup, and launch-at-login service. macOS first, followed by Windows and Linux platform adapters. | Copying in a real app stores the item, including headless capture where supported. Rust can write a stored item back to the system clipboard. | ✅ (macOS, Windows, and Linux clipboard adapters, EXIF/P3/HiDPI image codecs, source app icons, unified clipboard conflict policy, native `machine_id`, single-instance lock/PID, and launch-at-login services are implemented and verified on physical macOS, Windows 11, and Ubuntu 24.04 KDE Plasma Wayland, GNOME Wayland, and pure X11 hosts. See [Verification](verification.md) and the [Phase 6 map](port-map/phase-6-pasteboard.md).) |
| 7 | Native UI | Native shells with the shared Rust lifecycle and presentation API. Start with the macOS history panel and front-load Windows interoperability and Linux session checks. The shells own tray and panel shortcuts, and the macOS bundle declares local network usage and Bonjour services. See [Native UI architecture](ui-architecture.md). | The installed apps pass the platform acceptance flows for history search, keyboard and IME input, paste and its supported fallback, pairing, and lifecycle. Record installed size, memory, and latency under comparable workloads. | 🚧 (macOS SwiftUI + AppKit, Windows C# + WinUI 3, and Linux GTK4 shells have reached 1:1 Kotlin 2.3.2 UI/feature parity with full CLI, MCP, plugins, notifications, and release packaging pipelines; remaining pre-cutover work is the signed 3-platform `native-preview` release and Kotlin 2.x → 3.0.0 upgrade verification tracked in [release.md](../release.md) and `#163`.) |

For reconnect, `/pull/pasteBatchById` selects the newest rows above the receipt cursor by descending ID, with at most 50 rows before sender-policy and byte-budget filtering. As in Kotlin, the reconnect pull leaves older overflow behind once the receipt cursor advances.

Interop checks against real Kotlin builds are logged in [Verification](verification.md).

Why this order:

- **Identity before pairing.** The pairing sign key and the handshake crypt key both come from the identity. Peers recognize this device by `appInstanceId` + signing public key, so changing either forces a re-pair.
- **Paths/config before crypto.** The key store is addressed by `appInstanceId` (Keychain service `crosspaste-<env>-<appInstanceId>`), so the existing ID must be recovered first.
- **Pairing needs a minimal server early.** The v3 routes are pulled out ahead of the full networking phase; this is the only exception to strict bottom-up order.
- **Storage before sync.** Pull cursors, pending receives, and trusted peers live in the database.
- **Prove the UI with a narrow vertical slice.** Build on the existing application services and validate platform-specific risks before expanding the presentation API.

## Decisions

- **Reuse the existing identity.** The Rust app reads the Kotlin `appInstanceId`, `secure.data`, and the platform key store. No new identity, no forced re-pair.
- **Pairing v3 only for the first release.** v2 (SAS) fallback for older mobile apps and the browser extension is deferred; those clients pair with the Rust desktop once they ship v3. The browser extension is therefore not a first-release client: its production build advertises pairing v2, so a new extension pairing is refused (see [First release scope](../REWRITE.md#first-release-scope)).
- **Develop against a copy of the legacy database, never the live one.** Reads and writes go to the gitignored copy; breaking it is fine, re-copy it.
- **The schema stays identical to Kotlin's until migration is complete.** Same tables, columns, indexes, FTS setup, and `user_version`. Schema changes are allowed only after the Rust app has fully replaced the Kotlin desktop for existing users.
- **Extend golden fixtures to crypto.** The Kotlin generator also emits `secure.data` samples, key DER (to settle PKCS#8/SPKI vs SEC1 by bytes, not by guessing), CBC vectors, HMAC vectors, and SPAKE2 intermediates (scalar `w` reduction, M/N point encoding). Phase 2 and 3 gates run offline against these.
- **Use native shells for desktop integration.** SwiftUI + AppKit, WinUI 3, and GTK4 give each shell direct control over focus, input methods, drag and drop, and accessibility. Rust shares the behavior and data those shells display. Measure installed size and memory on Release builds before setting platform-specific targets. The lifecycle, API, and acceptance criteria are in [Native UI architecture](ui-architecture.md).

## Development database

Debug builds always use `.dev-data/` (gitignored) at the repository root as both the user directory and the storage root: a custom `storagePath` in the snapshot's `appConfig.json` is ignored with a warning, because it would point at the installed app's live data. Release builds use the platform directory and honor `storagePath`. It holds a snapshot of real Kotlin data, laid out like the Kotlin user directory. The installed Kotlin app is at schema `user_version` 8. To (re)create the snapshot on macOS (`.backup` is safe while CrossPaste is running):

```
src="$HOME/Library/Application Support/CrossPaste"
mkdir -p .dev-data/data
mkdir -p .dev-data/encrypt
cp "$src/.metadata" "$src/appConfig.json" .dev-data/
cp "$src/encrypt/secure.data" .dev-data/encrypt/
sqlite3 "$src/data/crosspaste.db" ".backup '.dev-data/data/crosspaste.db'"
```

The Kotlin app names the Keychain entry after its environment (`crosspaste-PRODUCTION-<appInstanceId>`, account = home directory name), so a debug build reads that production entry. For the macOS app bundle (`apps/macos/scripts/build.sh`), signing with a local `Apple Development` certificate gives a stable Designated Requirement so choosing "Always Allow" once persists across launches and rebuilds; unsigned/ad-hoc binaries (e.g. `cargo run -p crosspaste-cli`) still prompt once per rebuild. Denying access stops startup without touching anything.

The full cost estimates and risks are in the maintainer notes (not tracked).
