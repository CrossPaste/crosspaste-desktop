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
