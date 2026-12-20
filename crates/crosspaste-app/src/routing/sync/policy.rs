//! Sans-I/O inbound sync validation, authenticated control verification, QR trust TLS binding,
//! and self-peer filtering policy for [`super::SyncRouting`].
//!
//! Pure synchronous functions with no HTTP framework (`axum`), async runtime (`tokio`), storage,
//! or network dependencies.

use crosspaste_core::dto::secure::TrustRequest;
use crosspaste_core::dto::sync::{AuthenticatedControlRequest, ControlOperation, SyncInfo};
use crosspaste_core::exception::StandardErrorCode;
use crosspaste_crypto::SpkiSha256;
use crosspaste_crypto::key_pair::decode_public_key;
use crosspaste_crypto::signature::verify_pairing_request;
use crosspaste_crypto::tls_bootstrap::verify_qr_tls_binding;
use crosspaste_crypto::tls_identity::SPKI_SHA256_LEN;

use crate::device::{is_same_app_instance_id, is_self_sync_info};

/// Result of checking whether the local `SecureStore` holds a peer's pairing key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PeerKeyLookup {
    Present,
    Missing,
    StoreError,
}

/// Result of querying reverse SPKI ownership for a client TLS certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum QrSpkiOwnership {
    Unowned,
    OwnedBy(String),
    LookupFailed,
}

/// Rejection returned by pure QR trust validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QrTrustRejection {
    Standard(StandardErrorCode),
    Unauthorized(&'static str),
}

/// Validates self-caller and target-device headers for an inbound heartbeat before touching
/// `SecureStore`.
pub(super) fn validate_heartbeat_target(
    local_app_instance_id: &str,
    caller_app_instance_id: &str,
    target_header: Option<&str>,
) -> Result<(), StandardErrorCode> {
    if is_same_app_instance_id(local_app_instance_id, caller_app_instance_id) {
        return Err(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
    }
    if target_header != Some(local_app_instance_id) {
        return Err(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
    }
    Ok(())
}

/// Evaluates pairing key lookup state for an inbound heartbeat after target validation passed.
pub(super) fn validate_heartbeat_key(
    key_lookup: PeerKeyLookup,
    has_active_v3_session: bool,
) -> Result<(), StandardErrorCode> {
    match key_lookup {
        PeerKeyLookup::Present => Ok(()),
        PeerKeyLookup::Missing if has_active_v3_session => Err(StandardErrorCode::UNKNOWN_ERROR),
        PeerKeyLookup::Missing => Err(StandardErrorCode::DECRYPT_FAIL),
        PeerKeyLookup::StoreError => Err(StandardErrorCode::UNKNOWN_ERROR),
    }
}

/// Validates inbound heartbeat headers and pairing key status (Kotlin `validateHeartbeat`).
#[cfg(test)]
pub(super) fn validate_heartbeat_access(
    local_app_instance_id: &str,
    caller_app_instance_id: &str,
    target_header: Option<&str>,
    key_lookup: PeerKeyLookup,
    has_active_v3_session: bool,
) -> Result<(), StandardErrorCode> {
    validate_heartbeat_target(local_app_instance_id, caller_app_instance_id, target_header)?;
    validate_heartbeat_key(key_lookup, has_active_v3_session)
}

/// Returns whether a request arrived over an authenticated transport (either mTLS authenticated
/// for `caller_app_instance_id`, or legacy AES-encrypted with `X-CrossPaste-Secure: 1`).
pub(super) fn is_authenticated_channel(
    tls_authenticated_peer: Option<&str>,
    caller_app_instance_id: &str,
    secure_header_is_one: bool,
) -> bool {
    tls_authenticated_peer == Some(caller_app_instance_id) || secure_header_is_one
}

/// Verifies an authenticated control request's target and operation prior to consuming a
/// single-use challenge from the challenge store.
pub(super) fn is_control_request_targeted(
    local_app_instance_id: &str,
    expected_operation: ControlOperation,
    request: &AuthenticatedControlRequest,
) -> bool {
    request.target_app_instance_id == local_app_instance_id
        && request.operation == expected_operation
}

/// Evaluates whether an inbound `/sync/telnet` discovery header is well-formed and non-self,
/// before checking whether the peer is paired in `SecureStore`.
pub(super) fn is_valid_telnet_discovery_header(
    local_app_instance_id: &str,
    local_device_id: &str,
    header_app_instance_id: Option<&str>,
    decoded_info: &SyncInfo,
) -> bool {
    header_app_instance_id == Some(decoded_info.app_info.app_instance_id.as_str())
        && !is_self_sync_info(local_app_instance_id, local_device_id, decoded_info)
}

/// Pure preconditions for `/sync/showPairingCode` checked before opening the acceptance window.
pub(super) fn validate_show_pairing_code_preconditions(
    local_app_instance_id: &str,
    caller_header: Option<&str>,
    remote_enabled: bool,
) -> Result<(), StandardErrorCode> {
    if caller_header.is_some_and(|caller| is_same_app_instance_id(local_app_instance_id, caller)) {
        return Err(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID);
    }
    if !remote_enabled {
        return Err(StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_DISABLED);
    }
    Ok(())
}

/// Pure result mapping after attempting to open the remote pairing acceptance window.
pub(super) fn check_show_pairing_code_window(window_opened: bool) -> Result<(), StandardErrorCode> {
    if window_opened {
        Ok(())
    } else {
        Err(StandardErrorCode::REMOTE_SHOW_PAIRING_CODE_LOCKED)
    }
}

/// Validates a QR bearer-token [`TrustRequest`]: signing key, request signature, bearer token,
/// encryption key, and optional Protocol v4 client TLS SPKI binding signature.
///
/// Returns `Ok(Some(observed_spki))` when the request carries a verified TLS SPKI binding
/// (caller must still enforce reverse SPKI ownership via [`verify_qr_spki_ownership`]).
pub(super) fn verify_qr_trust_request(
    trust_request: &TrustRequest,
    token_matches: bool,
    observed_client_spki: Option<SpkiSha256>,
) -> Result<Option<SpkiSha256>, QrTrustRejection> {
    let receive_sign_public_key = decode_public_key(&trust_request.pairing_request.sign_public_key)
        .map_err(|_| QrTrustRejection::Standard(StandardErrorCode::TRUST_FAIL))?;
    if !verify_pairing_request(
        &receive_sign_public_key,
        &trust_request.pairing_request,
        &trust_request.signature,
    ) {
        return Err(QrTrustRejection::Standard(StandardErrorCode::SIGN_INVALID));
    }
    if !token_matches {
        return Err(QrTrustRejection::Standard(StandardErrorCode::TOKEN_INVALID));
    }
    if decode_public_key(&trust_request.pairing_request.crypt_public_key).is_err() {
        return Err(QrTrustRejection::Standard(StandardErrorCode::TRUST_FAIL));
    }
    match (
        trust_request.client_tls_spki_sha256.as_deref(),
        trust_request.client_tls_spki_signature.as_deref(),
    ) {
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => {
            Err(QrTrustRejection::Standard(StandardErrorCode::TRUST_FAIL))
        }
        (Some(claimed_spki), Some(spki_signature)) => {
            let Some(observed_spki) = observed_client_spki else {
                return Err(QrTrustRejection::Unauthorized(
                    "Client TLS certificate required for QR TLS binding",
                ));
            };
            if claimed_spki.len() != SPKI_SHA256_LEN || claimed_spki != observed_spki.as_slice() {
                return Err(QrTrustRejection::Unauthorized("Client TLS SPKI mismatch"));
            }
            if !verify_qr_tls_binding(
                &receive_sign_public_key,
                trust_request.pairing_request.token,
                trust_request.pairing_request.timestamp,
                &observed_spki,
                spki_signature,
            ) {
                return Err(QrTrustRejection::Standard(StandardErrorCode::SIGN_INVALID));
            }
            Ok(Some(observed_spki))
        }
    }
}

/// Checks whether a verified QR client TLS certificate is unbound or already bound to `caller`.
pub(super) fn verify_qr_spki_ownership(
    caller_app_instance_id: &str,
    ownership: QrSpkiOwnership,
) -> Result<(), QrTrustRejection> {
    match ownership {
        QrSpkiOwnership::OwnedBy(owner) if owner != caller_app_instance_id => Err(
            QrTrustRejection::Unauthorized("Client TLS certificate already bound to another peer"),
        ),
        QrSpkiOwnership::Unowned | QrSpkiOwnership::OwnedBy(_) => Ok(()),
        QrSpkiOwnership::LookupFailed => {
            Err(QrTrustRejection::Standard(StandardErrorCode::TRUST_FAIL))
        }
    }
}

/// Returns whether `app_instance_id` (combined with nearby or client-supplied `SyncInfo`)
/// refers to this device or another non-extension instance on the same physical machine.
pub(super) fn is_self_pairing_peer(
    local_app_instance_id: &str,
    local_device_id: &str,
    app_instance_id: &str,
    nearby_info: Option<&SyncInfo>,
    pre_registered: Option<&SyncInfo>,
) -> bool {
    if is_same_app_instance_id(local_app_instance_id, app_instance_id) {
        return true;
    }
    if nearby_info
        .is_some_and(|info| is_self_sync_info(local_app_instance_id, local_device_id, info))
    {
        return true;
    }
    pre_registered
        .is_some_and(|info| is_self_sync_info(local_app_instance_id, local_device_id, info))
}

/// Selects and validates the `SyncInfo` to trust after a pairing completes, preferring nearby
/// mDNS metadata over a matching `pre_registered` header and rejecting self/same-machine peers.
pub(super) fn select_pairing_trust_sync_info(
    local_app_instance_id: &str,
    local_device_id: &str,
    app_instance_id: &str,
    nearby_info: Option<SyncInfo>,
    pre_registered: Option<SyncInfo>,
) -> Option<SyncInfo> {
    if is_same_app_instance_id(local_app_instance_id, app_instance_id) {
        return None;
    }
    let verified_pre_registered =
        pre_registered.filter(|info| info.app_info.app_instance_id == app_instance_id);
    let sync_info = nearby_info.or(verified_pre_registered)?;
    if is_self_sync_info(local_app_instance_id, local_device_id, &sync_info) {
        return None;
    }
    Some(sync_info)
}

/// Extracts the host portion from an HTTP `Host` header value (stripping `:port` and IPv6
/// brackets), matching Ktor's `request.host()`.
pub(super) fn extract_request_host(host_header: Option<&str>) -> Option<String> {
    let host = host_header?;
    let host = match host.strip_prefix('[') {
        // [IPv6]:port
        Some(bracketed) => bracketed.split(']').next()?,
        None => host.rsplit_once(':').map_or(host, |(host, _port)| host),
    };
    Some(host.to_owned())
}

#[cfg(test)]
mod tests {
    use crosspaste_core::app_info::AppInfo;
    use crosspaste_core::dto::secure::PairingRequest;
    use crosspaste_core::dto::sync::EndpointInfo;
    use crosspaste_core::platform::Platform;
    use crosspaste_crypto::SecureKeyPair;
    use crosspaste_crypto::signature::sign_pairing_request;
    use crosspaste_crypto::tls_bootstrap::sign_qr_tls_binding;

    use super::*;

    fn sync_info(app_id: &str, device_id: &str, platform_name: &str) -> SyncInfo {
        SyncInfo {
            app_info: AppInfo {
                app_instance_id: app_id.into(),
                app_version: "3.0.0".into(),
                app_revision: "1".into(),
                user_name: "user".into(),
                pairing_version: Some(3),
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            },
            endpoint_info: EndpointInfo {
                device_id: device_id.into(),
                device_name: format!("Device {app_id}"),
                platform: Platform {
                    name: platform_name.into(),
                    arch: "arm64".into(),
                    bit_mode: 64,
                    version: "15.0".into(),
                },
                host_info_list: Vec::new(),
                port: 13129,
            },
        }
    }

    #[test]
    fn heartbeat_access_checks_target_before_key_and_defers_during_v3_session() {
        assert_eq!(
            validate_heartbeat_access(
                "desktop",
                "desktop",
                Some("desktop"),
                PeerKeyLookup::Present,
                false
            ),
            Err(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID)
        );
        assert_eq!(
            validate_heartbeat_access(
                "desktop",
                "phone",
                Some("other"),
                PeerKeyLookup::Missing,
                false
            ),
            Err(StandardErrorCode::NOT_MATCH_APP_INSTANCE_ID)
        );
        assert_eq!(
            validate_heartbeat_access(
                "desktop",
                "phone",
                Some("desktop"),
                PeerKeyLookup::Missing,
                true
            ),
            Err(StandardErrorCode::UNKNOWN_ERROR)
        );
        assert_eq!(
            validate_heartbeat_access(
                "desktop",
                "phone",
                Some("desktop"),
                PeerKeyLookup::Missing,
                false
            ),
            Err(StandardErrorCode::DECRYPT_FAIL)
        );
        assert_eq!(
            validate_heartbeat_access(
                "desktop",
                "phone",
                Some("desktop"),
                PeerKeyLookup::Present,
                false
            ),
            Ok(())
        );
    }

    #[test]
    fn qr_trust_request_validates_signature_token_and_tls_spki_binding() {
        let keys = SecureKeyPair::generate();
        let spki = [0x55; 32];
        let pairing_request = PairingRequest {
            sign_public_key: keys.sign_public_key_bytes(),
            crypt_public_key: keys.crypt_public_key_bytes(),
            token: 424_242,
            timestamp: 1_700_000_000_000,
        };
        let signature = sign_pairing_request(&keys.sign.secret, &pairing_request);
        let spki_signature = sign_qr_tls_binding(
            &keys.sign.secret,
            pairing_request.token,
            pairing_request.timestamp,
            &spki,
        );

        let tls_req = TrustRequest {
            pairing_request: pairing_request.clone(),
            signature: signature.clone(),
            client_tls_spki_sha256: Some(spki.to_vec()),
            client_tls_spki_signature: Some(spki_signature),
        };

        assert_eq!(
            verify_qr_trust_request(&tls_req, true, Some(spki)),
            Ok(Some(spki))
        );
        assert_eq!(
            verify_qr_trust_request(&tls_req, false, Some(spki)),
            Err(QrTrustRejection::Standard(StandardErrorCode::TOKEN_INVALID))
        );
        assert!(matches!(
            verify_qr_trust_request(&tls_req, true, None),
            Err(QrTrustRejection::Unauthorized(_))
        ));
        assert!(matches!(
            verify_qr_trust_request(&tls_req, true, Some([0x66; 32])),
            Err(QrTrustRejection::Unauthorized(_))
        ));

        let incomplete = TrustRequest {
            pairing_request,
            signature,
            client_tls_spki_sha256: Some(spki.to_vec()),
            client_tls_spki_signature: None,
        };
        assert_eq!(
            verify_qr_trust_request(&incomplete, true, Some(spki)),
            Err(QrTrustRejection::Standard(StandardErrorCode::TRUST_FAIL))
        );

        assert_eq!(
            verify_qr_spki_ownership("phone", QrSpkiOwnership::Unowned),
            Ok(())
        );
        assert!(matches!(
            verify_qr_spki_ownership("phone", QrSpkiOwnership::OwnedBy("tablet".into())),
            Err(QrTrustRejection::Unauthorized(_))
        ));
    }

    #[test]
    fn self_peer_selection_control_and_host_extraction_rules() {
        let same_machine = sync_info("other-desktop", "dev-1", Platform::MACOS);
        let extension = sync_info("ext-1", "dev-1", Platform::CHROME_EXTENSION);
        let remote = sync_info("phone", "dev-2", Platform::IPHONE);

        assert!(is_self_pairing_peer(
            "desktop",
            "dev-1",
            "other-desktop",
            Some(&same_machine),
            None
        ));
        assert!(!is_self_pairing_peer(
            "desktop",
            "dev-1",
            "ext-1",
            Some(&extension),
            None
        ));
        assert!(
            select_pairing_trust_sync_info(
                "desktop",
                "dev-1",
                "other-desktop",
                Some(same_machine),
                None
            )
            .is_none()
        );
        assert_eq!(
            select_pairing_trust_sync_info("desktop", "dev-1", "phone", None, Some(remote.clone()))
                .map(|s| s.app_info.app_instance_id),
            Some("phone".into())
        );

        assert_eq!(
            extract_request_host(Some("192.168.1.5:13129")).as_deref(),
            Some("192.168.1.5")
        );
        assert_eq!(
            extract_request_host(Some("[fe80::1]:13129")).as_deref(),
            Some("fe80::1")
        );
        assert_eq!(
            extract_request_host(Some("studio.local")).as_deref(),
            Some("studio.local")
        );
        assert_eq!(extract_request_host(None), None);
    }
}
