//! Request-scoped transport metadata injected by [`crate::net::server::PasteServer`].

use crosspaste_crypto::SpkiSha256;

/// Describes the transport security state of an incoming LAN sync request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportContext {
    /// Arrived over plain TCP / HTTP (`http://` or `ws://`).
    Plaintext,
    /// Arrived over TLS 1.3 (`https://` or `wss://`).
    Tls {
        /// SHA-256 of the peer client certificate's SPKI when the client presented a valid
        /// certificate during the TLS 1.3 handshake.
        peer_spki_sha256: Option<SpkiSha256>,
        /// Paired peer `appInstanceId` bound to `peer_spki_sha256` in `SecureStore`, resolved
        /// per request so unpair/pin updates take effect immediately even on keep-alive sockets.
        authenticated_peer: Option<String>,
    },
}

impl TransportContext {
    pub fn is_tls(&self) -> bool {
        matches!(self, Self::Tls { .. })
    }

    #[allow(dead_code)] // Consumed by upcoming pairing/bootstrap routes (Step 6).
    pub fn peer_spki_sha256(&self) -> Option<&SpkiSha256> {
        match self {
            Self::Plaintext => None,
            Self::Tls {
                peer_spki_sha256, ..
            } => peer_spki_sha256.as_ref(),
        }
    }

    pub fn authenticated_peer(&self) -> Option<&str> {
        match self {
            Self::Plaintext => None,
            Self::Tls {
                authenticated_peer, ..
            } => authenticated_peer.as_deref(),
        }
    }
}

/// Request extension attached whenever a TLS 1.3 connection presented a client certificate whose
/// SPKI SHA-256 fingerprint matches a pinned paired peer in `SecureStore`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatedPeer(pub String);
