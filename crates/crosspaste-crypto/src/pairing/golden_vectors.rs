//! Frozen v3 protocol vectors, copied from Kotlin `PairingV3GoldenVectorTest` (where they are
//! verified on JVM, JS, and native): canonical intent/offer encodings, PIN context and PIN,
//! the full transcript and its hash, the HKDF key schedule, and every confirmation MAC, over
//! one fixed fixture chain.

use crosspaste_core::dto::pairing_v3::{PairingIntentV3, PairingOfferV3};

use super::key_schedule::{
    acceptor_confirmation, commit_mac, derive_session_keys, initiator_confirmation, receipt_mac,
};
use super::pin_generator::derive_pin;
use super::transcript_codec::{
    encode_intent_signature_payload, encode_offer_signature_payload, encode_pin_context,
    encode_transcript, intent_hash, offer_hash, transcript_hash,
};
use super::*;

const INTENT_HASH: &str = "0f9a583e33b56dc11c188e2ef3199ac55c1bea89dd27153e439eee34dcf193ba";
const OFFER_HASH: &str = "a06c9f991f78406138b300f948496961ed918b411559b6877c1506020dc3d496";

fn intent() -> PairingIntentV3 {
    PairingIntentV3 {
        protocol_version: PROTOCOL_VERSION,
        request_id: vec![0x01; REQUEST_ID_SIZE],
        initiator_app_instance_id: "initiator-app".into(),
        target_app_instance_id: "acceptor-app".into(),
        initiator_display_name: "My Phone".into(),
        initiator_sign_public_key: vec![0x11; 32],
        initiator_crypt_public_key: vec![0x22; 32],
        initiator_nonce: vec![0x33; NONCE_SIZE],
        supported_ciphersuites: vec![CIPHERSUITE_SPAKE2_P256.into()],
        signature: vec![0x44; 64],
        initiator_tls_spki_sha256: None,
    }
}

fn offer() -> PairingOfferV3 {
    PairingOfferV3 {
        protocol_version: PROTOCOL_VERSION,
        selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
        session_id: vec![0x55; SESSION_ID_SIZE],
        request_hash: intent_hash(&intent()).to_vec(),
        token_generation: 1,
        pin_expires_at: 1_700_000_000_000,
        initiator_app_instance_id: "initiator-app".into(),
        acceptor_app_instance_id: "acceptor-app".into(),
        acceptor_sign_public_key: vec![0x66; 32],
        acceptor_crypt_public_key: vec![0x77; 32],
        acceptor_nonce: vec![0x88; NONCE_SIZE],
        acceptor_pake_share: vec![0x99; 32],
        signature: vec![0xAA; 64],
        acceptor_tls_spki_sha256: None,
    }
}

fn transcript() -> PairingTranscript {
    let intent = intent();
    let offer = offer();
    PairingTranscript {
        protocol_version: PROTOCOL_VERSION,
        selected_ciphersuite: CIPHERSUITE_SPAKE2_P256.into(),
        session_id: offer.session_id.clone(),
        token_generation: 1,
        initiator_app_instance_id: "initiator-app".into(),
        acceptor_app_instance_id: "acceptor-app".into(),
        initiator_nonce: intent.initiator_nonce.clone(),
        acceptor_nonce: offer.acceptor_nonce.clone(),
        initiator_sign_public_key: intent.initiator_sign_public_key.clone(),
        initiator_crypt_public_key: intent.initiator_crypt_public_key.clone(),
        acceptor_sign_public_key: offer.acceptor_sign_public_key.clone(),
        acceptor_crypt_public_key: offer.acceptor_crypt_public_key.clone(),
        initiator_pake_share: vec![0xCC; 32],
        acceptor_pake_share: offer.acceptor_pake_share.clone(),
        intent_hash: intent_hash(&intent).to_vec(),
        offer_hash: offer_hash(&offer).to_vec(),
        negotiated_capabilities: vec!["cap-a".into()],
    }
}

#[test]
fn intent_signature_payload_vector() {
    assert_eq!(
        hex(&encode_intent_signature_payload(&intent())),
        concat!(
            "0000001c43726f737350617374652d50616972696e672d76332d496e74656e74",
            "000000000400000003010000001001010101010101010101010101010101",
            "020000000d696e69746961746f722d617070030000000c6163636570746f722d617070",
            "04000000084d792050686f6e65",
            "05000000201111111111111111111111111111111111111111111111111111111111111111",
            "060000002022222222222222222222222222222222222222222222222222222222222222",
            "220700000010333333333333333333333333333333330800000032000000010000002a",
            "5350414b45322d503235362d5348413235362d484b44462d5348413235362d484d41432d534841323536",
        )
    );
}

#[test]
fn intent_hash_vector() {
    assert_eq!(hex(&intent_hash(&intent())), INTENT_HASH);
}

#[test]
fn offer_signature_payload_vector() {
    assert_eq!(
        hex(&encode_offer_signature_payload(&offer())),
        concat!(
            "0000001b43726f737350617374652d50616972696e672d76332d4f66666572",
            "000000000400000003010000002a",
            "5350414b45322d503235362d5348413235362d484b44462d5348413235362d484d41432d534841323536",
            "0200000010555555555555555555555555555555550300000020",
            "0f9a583e33b56dc11c188e2ef3199ac55c1bea89dd27153e439eee34dcf193ba",
            "0400000008000000000000000105000000080000018bcfe56800",
            "060000000d696e69746961746f722d617070070000000c6163636570746f722d617070",
            "08000000206666666666666666666666666666666666666666666666666666666666666666",
            "0900000020777777777777777777777777777777777777777777777777777777777777",
            "77770a0000001088888888888888888888888888888888",
            "0b000000209999999999999999999999999999999999999999999999999999999999999999",
        )
    );
}

#[test]
fn offer_hash_vector() {
    assert_eq!(hex(&offer_hash(&offer())), OFFER_HASH);
}

#[test]
fn pin_context_and_pin_vector() {
    let pin_context = encode_pin_context(
        &[0x55; SESSION_ID_SIZE],
        1,
        "acceptor-app",
        "initiator-app",
        &[0x66; 32],
        &[0x77; 32],
        &[0x11; 32],
        &[0x22; 32],
    );
    assert_eq!(
        hex(&pin_context),
        concat!(
            "0000001943726f737350617374652d50616972696e672d76332d50494e",
            "0000000004000000030100000010555555555555555555555555555555550200000008",
            "0000000000000001030000000c6163636570746f722d617070040000000d696e69746961746f722d617070",
            "05000000206666666666666666666666666666666666666666666666666666666666666666",
            "060000002077777777777777777777777777777777777777777777777777777777777777770700000020",
            "1111111111111111111111111111111111111111111111111111111111111111",
            "08000000202222222222222222222222222222222222222222222222222222222222222222",
        )
    );
    assert_eq!(
        *derive_pin(&[0xBB; PIN_SECRET_SIZE], &pin_context),
        "620632"
    );
}

#[test]
fn transcript_hash_vector() {
    assert_eq!(
        hex(&transcript_hash(&transcript())),
        "19762d8c232bfbbab5a50741863f468b12f313a44f7e4ab7b7ccc8b4f846fdf3"
    );
}

#[test]
fn key_schedule_and_mac_vectors() {
    let th = transcript_hash(&transcript());
    let keys = derive_session_keys(&th, &[0xDD; 32]);

    assert_eq!(
        hex(&keys.confirm_initiator),
        "0f490d9974242f4b2c55b5151d33500b277628009bd044447766b7c63d4fda7d"
    );
    assert_eq!(
        hex(&keys.confirm_acceptor),
        "a4028730ce7201a1e10f726f2d3625e7709b30fc8e48057c6c864a1e40ab9fc3"
    );
    assert_eq!(
        hex(&keys.handshake_aead),
        "3bbf8a39533c5f53532b5cf3839ee1b5ad5a9e35c607fb63a6d678f7ef4af872"
    );
    assert_eq!(
        hex(&keys.receipt),
        "46ea71f85ac78c467626a858385dd93ee7badcc07794fef5a41f29bab3200ace"
    );
    assert_eq!(
        hex(&initiator_confirmation(&keys, &th)),
        "94bcca0048f9705686f9cc469a566bf90a1d913a8e6dec011ee7a4b05003edb4"
    );
    assert_eq!(
        hex(&acceptor_confirmation(&keys, &th)),
        "0045ca697e367408d2418a59f51a10a5538f687ce18c5b75412a4c6a91c441a8"
    );
    assert_eq!(
        hex(&commit_mac(&keys, &th)),
        "d0baeb77b1944a8d4f01d4ab6eceea608bf6be06b1e6c0ae28316e2bda1726b9"
    );
    assert_eq!(
        hex(&receipt_mac(&keys, &th)),
        "f1a5905dcfa005d24b7787fc366802580a20b10e31ea77b1cf4524359b101b60"
    );
}

#[test]
fn full_transcript_encoding_vector() {
    assert_eq!(
        hex(&encode_transcript(&transcript())),
        concat!(
            "0000002043726f737350617374652d50616972696e672d76332d5472616e736372697074",
            "000000000400000003010000002a",
            "5350414b45322d503235362d5348413235362d484b44462d5348413235362d484d41432d534841323536",
            "0200000010555555555555555555555555555555550300000008000000000000000104",
            "0000000d696e69746961746f722d617070050000000c6163636570746f722d617070",
            "0600000010333333333333333333333333333333330700000010",
            "88888888888888888888888888888888080000002011111111111111111111111111",
            "11111111111111111111111111111111111111",
            "0900000020222222222222222222222222222222222222222222222222222222222222",
            "22220a0000002066666666666666666666666666666666666666666666666666666666666666",
            "660b0000002077777777777777777777777777777777777777777777777777777777",
            "777777770c00000020",
            "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "0d000000209999999999999999999999999999999999999999999999999999999999999999",
            "0e00000020",
            "0f9a583e33b56dc11c188e2ef3199ac55c1bea89dd27153e439eee34dcf193ba",
            "0f00000020",
            "a06c9f991f78406138b300f948496961ed918b411559b6877c1506020dc3d496",
            "100000000d00000001000000056361702d61",
        )
    );
}

#[test]
fn qr_v3_frozen_golden_vectors() {
    use crosspaste_core::dto::pairing_v3::PairingQrIntentV3;
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    use super::spake2::derive_w;
    use super::transcript_codec::{
        encode_qr_intent_signature_payload, pairing_v3_qr_capability,
        parse_pairing_v3_qr_capability, qr_intent_hash,
    };
    use crate::tls_bootstrap::pairing_v3_tls_capability;

    let fixture: Value = serde_json::from_str(include_str!(
        "../../../crosspaste-core/tests/fixtures/pairing_v3_qr_vectors.json"
    ))
    .unwrap();
    let proto = &fixture["protocol"];
    let expected = &proto["expected"];

    let qr_token_id: [u8; QR_TOKEN_ID_SIZE] = unhex(proto["qrTokenIdHex"].as_str().unwrap())
        .try_into()
        .unwrap();
    let qr_intent = PairingQrIntentV3 {
        protocol_version: proto["protocolVersion"].as_i64().unwrap() as i32,
        request_id: unhex(proto["requestIdHex"].as_str().unwrap()),
        initiator_app_instance_id: proto["initiatorAppInstanceId"].as_str().unwrap().into(),
        target_app_instance_id: proto["acceptorAppInstanceId"].as_str().unwrap().into(),
        initiator_display_name: proto["initiatorDisplayName"].as_str().unwrap().into(),
        initiator_sign_public_key: unhex(proto["initiatorSignPublicKeyHex"].as_str().unwrap()),
        initiator_crypt_public_key: unhex(proto["initiatorCryptPublicKeyHex"].as_str().unwrap()),
        initiator_nonce: unhex(proto["initiatorNonceHex"].as_str().unwrap()),
        supported_ciphersuites: vec![proto["ciphersuite"].as_str().unwrap().into()],
        qr_token_id: qr_token_id.to_vec(),
        signature: unhex(proto["qrIntentSignatureHex"].as_str().unwrap()),
        initiator_tls_spki_sha256: None,
    };

    let payload = encode_qr_intent_signature_payload(&qr_intent);
    assert_eq!(
        payload.len(),
        expected["qrIntentPayloadLength"].as_u64().unwrap() as usize
    );
    assert_eq!(
        hex(&Sha256::digest(&payload)),
        expected["qrIntentPayloadSha256Hex"].as_str().unwrap()
    );
    let computed_intent_hash = qr_intent_hash(&qr_intent);
    assert_eq!(
        hex(&computed_intent_hash),
        expected["qrIntentHashHex"].as_str().unwrap()
    );

    // Strictly domain-separated from manual `PairingIntentV3`.
    let manual_same_fields = PairingIntentV3 {
        protocol_version: qr_intent.protocol_version,
        request_id: qr_intent.request_id.clone(),
        initiator_app_instance_id: qr_intent.initiator_app_instance_id.clone(),
        target_app_instance_id: qr_intent.target_app_instance_id.clone(),
        initiator_display_name: qr_intent.initiator_display_name.clone(),
        initiator_sign_public_key: qr_intent.initiator_sign_public_key.clone(),
        initiator_crypt_public_key: qr_intent.initiator_crypt_public_key.clone(),
        initiator_nonce: qr_intent.initiator_nonce.clone(),
        supported_ciphersuites: qr_intent.supported_ciphersuites.clone(),
        signature: qr_intent.signature.clone(),
        initiator_tls_spki_sha256: None,
    };
    assert_ne!(
        encode_intent_signature_payload(&manual_same_fields),
        payload
    );

    let session_id = unhex(proto["sessionIdHex"].as_str().unwrap());
    let pin_context = encode_pin_context(
        &session_id,
        proto["tokenGeneration"].as_i64().unwrap(),
        &qr_intent.target_app_instance_id,
        &qr_intent.initiator_app_instance_id,
        &unhex(proto["acceptorSignPublicKeyHex"].as_str().unwrap()),
        &unhex(proto["acceptorCryptPublicKeyHex"].as_str().unwrap()),
        &qr_intent.initiator_sign_public_key,
        &qr_intent.initiator_crypt_public_key,
    );
    assert_eq!(
        hex(&Sha256::digest(&pin_context)),
        expected["pinContextSha256Hex"].as_str().unwrap()
    );

    let qr_secret = proto["qrSecretBase64Url"].as_str().unwrap();
    let w = derive_w(qr_secret.as_bytes(), &pin_context).unwrap();
    assert_eq!(hex(&w.to_bytes()), expected["spake2WHex"].as_str().unwrap());

    // Real SPAKE2 provider agrees on Ke using the 22-char Base64URL secret.
    let provider = Spake2PakeProvider::new();
    let ctx = PakeContext::new(
        &session_id,
        qr_intent.initiator_app_instance_id.clone(),
        qr_intent.target_app_instance_id.clone(),
        pin_context,
    )
    .unwrap();
    let init = provider
        .create_session(PakeRole::Initiator, qr_secret, &ctx)
        .unwrap();
    let acc = provider
        .create_session(PakeRole::Acceptor, qr_secret, &ctx)
        .unwrap();
    assert_eq!(
        init.derive_shared_secret(&acc.local_share()).unwrap(),
        acc.derive_shared_secret(&init.local_share()).unwrap()
    );

    let qr_cap = pairing_v3_qr_capability(&qr_token_id);
    assert_eq!(parse_pairing_v3_qr_capability(&qr_cap), Some(qr_token_id));
    assert_eq!(
        parse_pairing_v3_qr_capability(&qr_cap.to_ascii_uppercase()),
        None
    );

    let init_spki: [u8; 32] = unhex(proto["initiatorTlsSpkiHex"].as_str().unwrap())
        .try_into()
        .unwrap();
    let acc_spki: [u8; 32] = unhex(proto["acceptorTlsSpkiHex"].as_str().unwrap())
        .try_into()
        .unwrap();
    let caps_tls = vec![
        qr_cap.clone(),
        pairing_v3_tls_capability(&init_spki, &acc_spki),
    ];
    let expected_caps_tls: Vec<String> = expected["negotiatedCapabilitiesTls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(caps_tls, expected_caps_tls);

    let base_transcript = PairingTranscript {
        protocol_version: qr_intent.protocol_version,
        selected_ciphersuite: proto["ciphersuite"].as_str().unwrap().into(),
        session_id,
        token_generation: proto["tokenGeneration"].as_i64().unwrap(),
        initiator_app_instance_id: qr_intent.initiator_app_instance_id,
        acceptor_app_instance_id: qr_intent.target_app_instance_id,
        initiator_nonce: qr_intent.initiator_nonce,
        acceptor_nonce: unhex(proto["acceptorNonceHex"].as_str().unwrap()),
        initiator_sign_public_key: qr_intent.initiator_sign_public_key,
        initiator_crypt_public_key: qr_intent.initiator_crypt_public_key,
        acceptor_sign_public_key: unhex(proto["acceptorSignPublicKeyHex"].as_str().unwrap()),
        acceptor_crypt_public_key: unhex(proto["acceptorCryptPublicKeyHex"].as_str().unwrap()),
        initiator_pake_share: unhex(proto["initiatorPakeShareHex"].as_str().unwrap()),
        acceptor_pake_share: unhex(proto["acceptorPakeShareHex"].as_str().unwrap()),
        intent_hash: computed_intent_hash.to_vec(),
        offer_hash: unhex(proto["offerHashHex"].as_str().unwrap()),
        negotiated_capabilities: caps_tls,
    };
    assert_eq!(
        hex(&transcript_hash(&base_transcript)),
        expected["transcriptHashTlsHex"].as_str().unwrap()
    );

    let no_tls_transcript = PairingTranscript {
        negotiated_capabilities: vec![qr_cap],
        ..base_transcript
    };
    assert_eq!(
        hex(&transcript_hash(&no_tls_transcript)),
        expected["transcriptHashNoTlsHex"].as_str().unwrap()
    );
}
