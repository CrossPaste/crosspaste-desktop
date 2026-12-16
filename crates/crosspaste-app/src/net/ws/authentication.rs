//! Kotlin's canonical WebSocket handshake and per-envelope authentication.

use std::sync::Arc;

use crosspaste_core::net::ws::{WsAuthChallenge, WsEnvelopeHeader};
use crosspaste_crypto::{SecureMessageProcessor, pairing::CanonicalWriter};

pub(super) const VERSION: &str = "1";
pub(super) const CLIENT_PROOF: &str = "client-proof";
pub(super) const SERVER_PROOF: &str = "server-proof";

pub(super) fn handshake_payload(
    role: &str,
    source: &str,
    target: &str,
    challenge: &WsAuthChallenge,
) -> Vec<u8> {
    CanonicalWriter::new("crosspaste-ws-handshake-v1")
        .string(1, role)
        .string(2, source)
        .string(3, target)
        .string(4, &challenge.session_id)
        .bytes(5, &challenge.nonce)
        .build()
}

fn envelope_payload(
    session_id: &str,
    sequence: i64,
    source: &str,
    target: &str,
    header: &WsEnvelopeHeader,
    payload: &[u8],
) -> Vec<u8> {
    CanonicalWriter::new("crosspaste-ws-envelope-v1")
        .string(1, session_id)
        .long(2, sequence)
        .string(3, source)
        .string(4, target)
        .string(5, &header.kind)
        .int(6, i32::from(header.encrypted))
        .string(7, header.request_id.as_deref().unwrap_or_default())
        .bytes(8, payload)
        .build()
}

pub(super) struct WsAuthenticationContext {
    session_id: String,
    local_id: String,
    peer: String,
    processor: Arc<SecureMessageProcessor>,
    send_sequence: i64,
    receive_sequence: i64,
}

impl WsAuthenticationContext {
    pub(super) fn new(
        session_id: String,
        local_id: String,
        peer: String,
        processor: Arc<SecureMessageProcessor>,
    ) -> Self {
        Self {
            session_id,
            local_id,
            peer,
            processor,
            send_sequence: 0,
            receive_sequence: 0,
        }
    }

    pub(super) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub(super) fn shared_processor(&self) -> Arc<SecureMessageProcessor> {
        self.processor.clone()
    }

    pub(super) fn sign(&mut self, header: &mut WsEnvelopeHeader, payload: &[u8]) -> bool {
        let sequence = self.send_sequence;
        let Some(next) = sequence.checked_add(1) else {
            return false;
        };
        let data = envelope_payload(
            &self.session_id,
            sequence,
            &self.local_id,
            &self.peer,
            header,
            payload,
        );
        header.auth_session_id = Some(self.session_id.clone());
        header.auth_sequence = Some(sequence);
        header.authentication_code = Some(self.processor.authentication_code(&data).to_vec());
        self.send_sequence = next;
        true
    }

    pub(super) fn verify(&mut self, header: &WsEnvelopeHeader, payload: &[u8]) -> bool {
        let sequence = self.receive_sequence;
        let (Some(code), Some(next)) = (
            header.authentication_code.as_deref(),
            sequence.checked_add(1),
        ) else {
            return false;
        };
        if header.auth_session_id.as_deref() != Some(&self.session_id)
            || header.auth_sequence != Some(sequence)
        {
            return false;
        }
        let data = envelope_payload(
            &self.session_id,
            sequence,
            &self.peer,
            &self.local_id,
            header,
            payload,
        );
        if !self.processor.verify_authentication(&data, code) {
            return false;
        }
        self.receive_sequence = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use crosspaste_crypto::SecureKeyPair;
    use serde_json::Value;

    fn kotlin_fixture() -> (Value, SecureMessageProcessor, WsAuthChallenge) {
        let vectors: Value =
            serde_json::from_str(include_str!("kotlin_ws_auth_golden.json")).unwrap();
        let keys: Value = serde_json::from_str(include_str!(
            "../../../../crosspaste-crypto/tests/fixtures/kotlin_crypto_golden.json"
        ))
        .unwrap();
        let key = |index: usize| {
            let encoded = keys["keyPairs"][index]["secureKeyPair"].as_str().unwrap();
            SecureKeyPair::from_bytes(&STANDARD.decode(encoded).unwrap()).unwrap()
        };
        let processor = SecureMessageProcessor::new(&key(0).crypt.secret, &key(1).crypt.public);
        let challenge = WsAuthChallenge {
            session_id: "fixture-session".into(),
            nonce: (0..32).map(|i| (i * 31 + 17) as u8).collect(),
            pairing_version: Some(3),
            capabilities: vec!["paste_push_ack".into()],
        };
        (vectors, processor, challenge)
    }

    #[test]
    fn canonical_proofs_and_envelope_match_kotlin() {
        let (vectors, processor, challenge) = kotlin_fixture();
        let client = "fixture-client";
        let server = "fixture-server";
        let mut header = WsEnvelopeHeader::new("paste_push");
        header.encrypted = true;
        header.request_id = Some("request-42".into());
        let envelope = envelope_payload(
            &challenge.session_id,
            42,
            client,
            server,
            &header,
            "Kotlin → Rust 中文".as_bytes(),
        );
        for (name, mac_name, data) in [
            (
                "clientProof",
                "clientMac",
                handshake_payload(CLIENT_PROOF, client, server, &challenge),
            ),
            (
                "serverProof",
                "serverMac",
                handshake_payload(SERVER_PROOF, server, client, &challenge),
            ),
            ("envelope", "envelopeMac", envelope),
        ] {
            assert_eq!(STANDARD.encode(&data), vectors[name].as_str().unwrap());
            assert_eq!(
                STANDARD.encode(processor.authentication_code(&data)),
                vectors[mac_name].as_str().unwrap(),
            );
        }
    }

    #[tokio::test]
    async fn both_handshake_roles_accept_and_emit_the_kotlin_proofs() {
        use crate::net::ws::{
            message_type, read_auth,
            tests::{TestSocket, connector},
            write_auth,
        };
        use crate::sync::test_support::Device;
        use crosspaste_core::net::ws::WsAuthProof;

        let (vectors, processor, challenge) = kotlin_fixture();
        let proof = |name: &str| WsAuthProof {
            authentication_code: STANDARD.decode(vectors[name].as_str().unwrap()).unwrap(),
            pairing_version: None,
            capabilities: Vec::new(),
        };
        let client = connector(&Device::new("fixture-client"));
        let server = connector(&Device::new("fixture-server"));

        let mut socket = TestSocket::default();
        write_auth(&mut socket, message_type::AUTH_CHALLENGE, &challenge)
            .await
            .unwrap();
        write_auth(&mut socket, message_type::AUTH_ACK, &proof("serverMac"))
            .await
            .unwrap();
        assert_eq!(
            client
                .authenticate_server(&mut socket, "fixture-server", &processor)
                .await
                .unwrap()
                .0,
            challenge.session_id
        );
        let client_proof: WsAuthProof = read_auth(&mut socket, message_type::AUTH_PROOF)
            .await
            .unwrap();
        assert_eq!(
            client_proof.authentication_code,
            proof("clientMac").authentication_code
        );

        let mut socket = TestSocket::default();
        write_auth(&mut socket, message_type::AUTH_PROOF, &proof("clientMac"))
            .await
            .unwrap();
        assert_eq!(
            server
                .answer_client_proof(&mut socket, "fixture-client", &processor, challenge.clone())
                .await
                .unwrap()
                .0,
            challenge.session_id
        );
        let sent: WsAuthChallenge = read_auth(&mut socket, message_type::AUTH_CHALLENGE)
            .await
            .unwrap();
        assert_eq!(sent, challenge);
        let ack: WsAuthProof = read_auth(&mut socket, message_type::AUTH_ACK)
            .await
            .unwrap();
        assert_eq!(
            ack.authentication_code,
            proof("serverMac").authentication_code
        );
    }
}
