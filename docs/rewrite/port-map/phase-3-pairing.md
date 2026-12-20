# Phase 3: pairing v3 (`crosspaste-crypto::pairing`)

Status: ✅ done (fixtures pass) · 🚧 in progress · ⬜ not started

| Kotlin (crosspaste-desktop) | Rust (`crosspaste-crypto`) | Status |
|---|---|---|
| `core/.../pairing/v3/PairingV3.kt` (protocol constants) | `pairing` (constants) | ✅ (policy durations and limits: see `crosspaste-app::pairing`) |
| `core/.../pairing/v3/CanonicalWriter.kt` | `pairing::CanonicalWriter` | ✅ |
| `core/.../pairing/v3/PairingTranscript.kt`, `PairingTranscriptCodec.kt` | `pairing::{PairingTranscript, transcript_codec}` | ✅ |
| `core/.../pairing/v3/PairingPinGenerator.kt` | `pairing::pin_generator` | ✅ |
| `core/.../pairing/v3/PairingKeyFingerprint.kt` | `pairing::key_fingerprint` | ✅ |
| `core/.../pairing/v3/PairingKeySchedule.kt` (HKDF, session keys, confirmation/commit MACs) | `pairing::{key_schedule, PairingSessionKeys}` | ✅ |
| `core/.../pairing/v3/PakeProvider.kt` (`PakeRole`) | `pairing::PakeRole` | ✅ |
| `core/.../pairing/v3/Spake2P256.kt` (`Spake2P256`, `Spake2PakeProvider`, session), `PakeProvider.kt` (`PakeContext`, `PakeException`) | `pairing::spake2::{Spake2PakeProvider, Spake2Session, PakeContext, PakeError}` | ✅ |
| `PakeEcOps.kt`, `OpenSslPakeEcOps.kt` (per-platform EC backends) | — (RustCrypto `p256` arithmetic used directly; one backend, so no trait) | ✅ |
| `core/.../utils/CryptographyUtils.kt` (`signData`, `verifyData`: ECDSA P-256, SHA-256, DER) | `signature::{sign_data, verify_data}` | ✅ |
| `core/.../pairing/v3/PairingV3InitiatorEngine.kt` | `pairing::initiator_engine::PairingV3InitiatorEngine` | ✅ |
| `app/.../pairing/v3/PairingSessionState.kt` | `crosspaste-app::pairing::session_state` | ✅ |
| `app/.../pairing/v3/PairingRateLimiter.kt` (with `PairingAttemptSource`) | `crosspaste-app::pairing::rate_limiter` | ✅ |
| `app/.../pairing/v3/PairingReceiptCache.kt` | `crosspaste-app::pairing::receipt_cache` | ✅ |
| `app/.../pairing/v3/PairingAcceptanceWindow.kt` (with `WindowOpenSource`) | `crosspaste-app::pairing::acceptance_window` | ✅ (a `ProofAttempt` releases its reservation on drop; the UI flows are one `watch` channel) |
| `app/.../pairing/v3/PairingSession.kt` (with `PairingSessionUiState`), `PairingSessionStore.kt` (with its result types) | `crosspaste-app::pairing::{session, session_store}` | ✅ |
| `core/.../pairing/v3/PairingV3.kt` (policy durations and limits) | `crosspaste-app::pairing` (constants) | ✅ |
| `app/.../pairing/v3/PairingProtocolV3Service.kt` (both roles, rotation and maintenance tasks), `PairingProtocolV3Results.kt` (`PairingV3ServerResult` → `Result<T, PairingV3ErrorCode>`; the initiator result types keep their names) | `crosspaste-app::pairing::protocol_service` | ✅ |
| `app/.../pairing/v3/PairingV3TelemetryObserver.kt` | — | not ported: the desktop wiring uses the no-op observer |
| `app/.../pairing/v3/PairingCapabilityFlag.kt` | the `is_pairing_v3_enabled` closure that `app_module` passes to `PairingProtocolV3Service::new` | ✅ |
| `app/.../pairing/v3/PairingVersionCoordinator.kt` | — | ⬜ (with the v2 fallback: it only serializes legacy trust against v3 session creation) |
| `app/.../pairing/v3/UnavailablePakeProvider.kt` | — | not ported: the Rust SPAKE2 provider is available on every target |
| `app/.../pairing/v3/PairingV3ErrorMapping.kt` | `crosspaste-app::pairing::error_mapping` | ✅ |
| `shared/.../exception/StandardErrorCode.kt` (with `ErrorType`) | `crosspaste-core::exception` | ✅ |
| `app/.../net/clientapi/ClientApiResult.kt` (`request`, `safeApiCall`; `SuccessResult` → `Ok`, the rest → `ClientApiError`) | `crosspaste-app::net::client_api` | ✅ (the platform `ExceptionHandler` is replaced by reqwest's own timeout/connect classification; `PasteClient` reports `EncryptFail`/`DecryptFail` itself) |
| `app/.../net/clientapi/PairingV3Transport.kt`, `PairingV3ClientApi.kt` | `crosspaste-app::net::client_api::pairing_v3` | ✅ (commit without the sync-info header, see divergences) |
| `app/.../net/PasteClient.kt` | `crosspaste-app::net::paste_client` (reqwest, no TLS, no proxy) | 🚧 (JSON `post`, `get`, and `postBinary` for file pushes, with extra headers and encryption for a secure `Target`) |
| `app/.../net/clientapi/SyncClientApi.kt` | `crosspaste-app::net::client_api::sync` | 🚧 (`syncInfo`, `heartbeat`, `showPairingCode`, and the challenge-authenticated `notifyExit`/`notifyRemove` with the legacy GET fallback; the v1/v2 trust calls come with the v2 fallback) |
| `app/.../ui/devices/PairingV3UiController.kt` (initiator flow), `cli/CliPairingService.kt` | `crosspaste-app::pair_command` (`crosspaste pair <host>[:port]`) | interim: a development command to check pairing against a real peer; replaced by the UI and the CLI port |
| `app/.../ui/devices/PairingV3TokenCards.kt` (the acceptor's PIN cards), `CliPairingService.v3AcceptorRequests` | `crosspaste-app::pin_display` | interim: the headless service prints each incoming session's PIN with its remaining validity, and how the session ended, to stdout. Peer names from the network are printed with control and bidi characters escaped. Replaced by the UI |
| `app/.../utils/HostAndPort.kt`, `RequestUtils.buildUrl` | `crosspaste-app::net::HostAndPort` | ✅ |
| `app/.../net/routing/PairingV3Routing.kt` | `crosspaste-app::net::routing::pairing_v3` | ✅ (the v2 pieces and the commit's `trustSyncInfo` are deferred, see divergences) |
| `app/.../utils/ResponseUtils.kt` (server half: `successResponse`, `failResponse`, `getAppInstanceId`), Ktor JSON `receive` | `crosspaste-app::net::response` (`getAppInstanceId` is the `AppInstanceId` extractor) | 🚧 (binary responses come with pull) |
| `app/.../net/DefaultServerModule.kt` (`installModules`) | `crosspaste-app::net::server::server_module` | 🚧 (pairing v3, sync liveness, paste pull, and live paste receive behind the body encryption) |
| `app/.../net/PasteServer.kt`, `DesktopPasteServer.kt`, `DesktopServerFactory.kt` | `crosspaste-app::net::server::PasteServer` (axum, IPv4 on every interface like the Ktor CIO connector) | ✅ |
| `app/.../app/DesktopAppInfoFactory.kt` | `crosspaste-app::app_info_factory` | ✅ (revision is always `Unknown`) |
| `DesktopModule.kt` and its Koin modules, `CrossPaste.startApplication` / `shutdownAllServices` | `crosspaste-app::app_module::AppModule` | 🚧 (the pairing services and the paste server so far) |
| `app/.../secure/GeneralSecureStore.kt` (with the single-implementation `SecureStore` interface) | `crosspaste-app::secure::SecureStore` | ✅ (one lock over the processor cache instead of Kotlin's striped per-peer mutex) |

SPAKE2 is checked against the RFC 9382 Appendix B vectors and against `kotlin_pake_golden.json` (see [Golden fixtures](../golden-fixtures.md)), which pins the PIN-to-`w` derivation the Kotlin tests leave unpinned. The codec, transcript, PIN, and key-schedule vectors are the frozen ones from Kotlin `PairingV3GoldenVectorTest` (verified there on JVM, JS, and native), copied into `pairing/golden_vectors.rs`.
