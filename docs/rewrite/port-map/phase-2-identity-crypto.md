# Phase 2: identity and crypto (`crosspaste-crypto`)

Status: ✅ done (fixtures pass) · 🚧 in progress · ⬜ not started

| Kotlin (crosspaste-desktop) | Rust (`crosspaste-crypto`) | Status |
|---|---|---|
| `core/.../secure/SecureKeyPair.kt`, `SecureKeyPairSerializer.kt`, `CryptographyUtils.generateSecureKeyPair` | `key_pair::{SecureKeyPair, EcKeyPair}` | ✅ |
| `app/.../secure/SecureMessageProcessor.kt`, `core/.../secure/SecureMessageCipher.kt`, `PeerAuthenticator.kt` | `message::SecureMessageProcessor` | ✅ |
| `app/.../utils/EncryptUtils.kt` (`secure.data` on macOS) | `secure_data` | ✅ |
| `app/.../secure/*SecureStoreFactory.kt` | `crosspaste-app::secure_store` | ✅ (macOS verified on real data; Linux by unit tests in CI; Windows only cross-compiled, to verify on a real machine) |
| `MacosKeychainHelper` (Swift `getPassword`/`setPassword`), `WindowDapiHelper` | `crosspaste-platform::{keychain, dpapi}` | ✅ |

Key formats (settled by the fixtures): public keys are X.509 SubjectPublicKeyInfo with an uncompressed point (91 bytes); private keys are PKCS#8 wrapping a SEC1 `ECPrivateKey` with the scalar padded to 32 bytes and no embedded public key (67 bytes), as the JDK writes them. Rust writes exactly that and reads any PKCS#8 P-256 key.
