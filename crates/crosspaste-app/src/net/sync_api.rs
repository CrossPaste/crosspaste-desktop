//! Port of Kotlin `SyncApi` (the protocol version and comparing it) and `VersionRelation`.
//! The pairing-version checks belong to the v2 fallback and are not ported.

/// The sync protocol version, answered by `/sync/telnet` and the heartbeats.
pub const VERSION: i32 = 3;

/// Highest sync transport protocol version supported by this build (Protocol v4 TLS/mTLS).
pub const MAX_TRANSPORT_VERSION: i32 = 4;

/// Response header carried by `/sync/telnet` to advertise [`MAX_TRANSPORT_VERSION`] while
/// [`VERSION`] remains `3` during the dual-stack transition.
pub const HEADER_MAX_TRANSPORT_VERSION: &str = "X-CrossPaste-Max-Transport-Version";

pub const ENDPOINT_PROOF_PREFIX: &str = "/sync/heartbeat/proof/";

/// HTTP discovery authenticates the responder and binds its proof to this probe.
pub fn endpoint_proof_message(requester: &str, responder: &str, nonce: uuid::Uuid) -> Vec<u8> {
    let mut message = b"crosspaste-http-endpoint-proof-v1".to_vec();
    message.extend_from_slice(&VERSION.to_be_bytes());
    message.extend_from_slice(nonce.as_bytes());
    for id in [requester, responder] {
        message.extend_from_slice(&(id.len() as u32).to_be_bytes());
        message.extend_from_slice(id.as_bytes());
    }
    message
}

/// How this device's protocol version compares with a peer's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionRelation {
    /// This version is lower than the peer's.
    LowerThan,
    EqualTo,
    /// This version is higher than the peer's.
    HigherThan,
}

/// Kotlin `compareVersion`: this device's version against the peer's `connected_version`.
pub fn compare_version(connected_version: i32) -> VersionRelation {
    match VERSION.cmp(&connected_version) {
        std::cmp::Ordering::Less => VersionRelation::LowerThan,
        std::cmp::Ordering::Equal => VersionRelation::EqualTo,
        std::cmp::Ordering::Greater => VersionRelation::HigherThan,
    }
}

/// The version a telnet or heartbeat response carries: its body as an integer (Kotlin
/// `bodyAsText().toIntOrNull()`), compared with this device's.
pub fn parse_version_relation(body: &[u8]) -> Option<VersionRelation> {
    let version = std::str::from_utf8(body).ok()?.parse::<i32>().ok()?;
    Some(compare_version(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_version_orders_this_device_against_the_peer() {
        assert_eq!(compare_version(VERSION), VersionRelation::EqualTo);
        assert_eq!(compare_version(VERSION + 1), VersionRelation::LowerThan);
        assert_eq!(compare_version(VERSION - 1), VersionRelation::HigherThan);
        assert_eq!(compare_version(i32::MAX), VersionRelation::LowerThan);
    }

    #[test]
    fn a_response_body_is_a_version_only_when_it_is_an_integer() {
        assert_eq!(parse_version_relation(b"3"), Some(VersionRelation::EqualTo));
        assert_eq!(
            parse_version_relation(b"2"),
            Some(VersionRelation::HigherThan)
        );
        assert_eq!(parse_version_relation(b"not-a-number"), None);
        assert_eq!(parse_version_relation(b""), None);
        assert_eq!(parse_version_relation(b"\"3\""), None);
    }

    #[test]
    fn transport_capability_constants_match_protocol_v4_transition() {
        assert_eq!(VERSION, 3);
        assert_eq!(MAX_TRANSPORT_VERSION, 4);
        assert_eq!(
            HEADER_MAX_TRANSPORT_VERSION,
            "X-CrossPaste-Max-Transport-Version"
        );
    }
}
