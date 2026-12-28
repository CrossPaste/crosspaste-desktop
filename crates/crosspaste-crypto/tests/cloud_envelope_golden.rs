//! Authoritative cross-platform golden vector and security-matrix tests for `CloudEnvelope` v1/v2
//! and `CloudItemPayloadV1` against `tests/fixtures/cloud-envelope-vectors.json` (shared byte for
//! byte with Android JDK and iOS OpenSSL 3).

use std::io::Cursor;

use crosspaste_core::cloud::CloudTargetScope;
use crosspaste_core::codec::{base64_decode, base64_encode};
use crosspaste_core::paste::{
    ColorPasteItem, FileInfoTree, FilesPasteItem, HtmlPasteItem, PasteCollection, PasteItem,
    PasteType, RtfPasteItem, TextPasteItem, UrlPasteItem,
};
use crosspaste_core::platform::Platform;
use crosspaste_crypto::cloud_envelope::{
    AAD_DOMAIN, ALGORITHM, CloudBlobDescriptor, CloudBlobDownloadCheckpoint, CloudBlobKind,
    CloudEnvelopeError, CloudEnvelopeErrorReason, CloudItemPayloadV1, CloudLargePayloadBodyV1,
    DEFAULT_CHUNK_SIZE_BYTES, DecryptBlobV2Options, INLINE_BLOB_IDX, KEY_SIZE_BYTES,
    MAX_CHUNK_SIZE_BYTES, MAX_INLINE_CIPHER_BYTES, MAX_THUMBNAIL_BYTES, NONCE_SIZE_BYTES,
    TAG_SIZE_BYTES, V1_OVERHEAD_BYTES, V2_HEADER_SIZE_BYTES, V2_NONCE_PREFIX_SIZE_BYTES,
    VERSION_V1, VERSION_V2, build_base_aad, build_v2_chunk_aad, build_v2_chunk_nonce,
    compute_encrypted_blob_size, compute_sha256_hex_and_size, decode_v2_header, decrypt_blob_v2,
    decrypt_blob_v2_from_checkpoint, decrypt_payload_v1, decrypt_v1, encode_v2_header,
    encrypt_blob_v2, encrypt_blob_v2_with_nonce_prefix, encrypt_payload_v1, encrypt_v1,
    encrypt_v1_with_nonce, verify_plaintext_sha256,
};
use indexmap::{IndexMap, IndexSet};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VectorRoot {
    schema_version: u32,
    constants: VectorConstants,
    aad_vectors: Vec<AadVector>,
    v1_vectors: Vec<V1Vector>,
    v2_vectors: Vec<V2Vector>,
    payload_wire_examples: PayloadWireExamples,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VectorConstants {
    aad_domain: String,
    algorithm: String,
    key_size_bytes: usize,
    nonce_size_bytes: usize,
    tag_size_bytes: usize,
    v1_version: u8,
    v1_overhead_bytes: usize,
    inline_blob_idx: i32,
    max_inline_cipher_bytes: usize,
    max_thumbnail_bytes: usize,
    v2_version: u8,
    v2_header_size_bytes: usize,
    v2_nonce_prefix_size_bytes: usize,
    v2_default_chunk_size_bytes: u32,
    v2_max_chunk_size_bytes: u32,
    payload_schema_version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AadVector {
    label: String,
    account_id: String,
    item_id: String,
    blob_idx: i32,
    expected_aad_hex: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V1Vector {
    label: String,
    key_hex: String,
    key_base64: String,
    account_id: String,
    item_id: String,
    blob_idx: i32,
    nonce_hex: String,
    plaintext_hex: String,
    aad_hex: String,
    ciphertext_with_tag_hex: String,
    envelope_hex: String,
    envelope_base64: String,
    plaintext_utf8: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V2ChunkVector {
    chunk_index: u32,
    is_final: bool,
    plaintext_length: usize,
    nonce_hex: String,
    aad_hex: String,
    ciphertext_with_tag_hex: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct V2Vector {
    label: String,
    key_hex: String,
    key_base64: String,
    account_id: String,
    item_id: String,
    blob_idx: i32,
    chunk_size: u32,
    nonce_prefix_hex: String,
    plaintext_length: u64,
    plaintext_hex: String,
    plaintext_sha256_hex: String,
    header_hex: String,
    base_aad_hex: String,
    chunks: Vec<V2ChunkVector>,
    envelope_hex: String,
    envelope_base64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PayloadWireExamples {
    omitted_target_scope_defaults_to_all: Value,
    archive_blob_manifest: Value,
}

fn load_vectors() -> VectorRoot {
    serde_json::from_str(include_str!("fixtures/cloud-envelope-vectors.json"))
        .expect("cloud-envelope-vectors.json parses")
}

fn decode_hex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0, "odd hex length");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("valid hex byte"))
        .collect()
}

fn assert_reason<T: std::fmt::Debug>(
    result: Result<T, CloudEnvelopeError>,
    expected: CloudEnvelopeErrorReason,
) {
    let err = result.expect_err("expected CloudEnvelopeError");
    assert_eq!(err.reason, expected, "unexpected error: {err}");
}

#[test]
fn constants_match_golden_vectors() {
    let root = load_vectors();
    let c = &root.constants;
    assert_eq!(root.schema_version, 1);
    assert_eq!(AAD_DOMAIN, c.aad_domain);
    assert_eq!(ALGORITHM, c.algorithm);
    assert_eq!(KEY_SIZE_BYTES, c.key_size_bytes);
    assert_eq!(NONCE_SIZE_BYTES, c.nonce_size_bytes);
    assert_eq!(TAG_SIZE_BYTES, c.tag_size_bytes);
    assert_eq!(VERSION_V1, c.v1_version);
    assert_eq!(V1_OVERHEAD_BYTES, c.v1_overhead_bytes);
    assert_eq!(INLINE_BLOB_IDX, c.inline_blob_idx);
    assert_eq!(MAX_INLINE_CIPHER_BYTES, c.max_inline_cipher_bytes);
    assert_eq!(MAX_THUMBNAIL_BYTES, c.max_thumbnail_bytes);
    assert_eq!(VERSION_V2, c.v2_version);
    assert_eq!(V2_HEADER_SIZE_BYTES, c.v2_header_size_bytes);
    assert_eq!(V2_NONCE_PREFIX_SIZE_BYTES, c.v2_nonce_prefix_size_bytes);
    assert_eq!(DEFAULT_CHUNK_SIZE_BYTES, c.v2_default_chunk_size_bytes);
    assert_eq!(MAX_CHUNK_SIZE_BYTES, c.v2_max_chunk_size_bytes);
    assert_eq!(CloudItemPayloadV1::SCHEMA_VERSION, c.payload_schema_version);
}

#[test]
fn base_aad_vectors_match_byte_for_byte() {
    let root = load_vectors();
    assert!(!root.aad_vectors.is_empty());
    for v in &root.aad_vectors {
        let actual = build_base_aad(&v.account_id, &v.item_id, v.blob_idx).unwrap();
        assert_eq!(
            actual,
            decode_hex(&v.expected_aad_hex),
            "{}: baseAAD",
            v.label
        );
    }
}

#[test]
fn v1_golden_vectors_and_payload_codecs_match_byte_for_byte() {
    let root = load_vectors();
    assert!(!root.v1_vectors.is_empty());

    for v in &root.v1_vectors {
        let key = decode_hex(&v.key_hex);
        assert_eq!(
            key,
            base64_decode(&v.key_base64).unwrap(),
            "{}: key",
            v.label
        );
        let nonce = decode_hex(&v.nonce_hex);
        let plaintext = decode_hex(&v.plaintext_hex);
        let expected_aad = decode_hex(&v.aad_hex);
        let expected_ct_tag = decode_hex(&v.ciphertext_with_tag_hex);
        let expected_envelope = decode_hex(&v.envelope_hex);
        assert_eq!(
            expected_envelope,
            base64_decode(&v.envelope_base64).unwrap(),
            "{}: envelope base64",
            v.label
        );
        assert_eq!(
            &expected_envelope[1 + NONCE_SIZE_BYTES..],
            expected_ct_tag.as_slice(),
            "{}: envelope layout",
            v.label
        );

        assert_eq!(
            build_base_aad(&v.account_id, &v.item_id, v.blob_idx).unwrap(),
            expected_aad,
            "{}: AAD",
            v.label
        );

        let actual_envelope = encrypt_v1_with_nonce(
            &key,
            &v.account_id,
            &v.item_id,
            &plaintext,
            &nonce,
            v.blob_idx,
        )
        .unwrap();
        assert_eq!(
            actual_envelope, expected_envelope,
            "{}: encrypt_v1_with_nonce",
            v.label
        );

        let decrypted = decrypt_v1(
            &key,
            &v.account_id,
            &v.item_id,
            &expected_envelope,
            v.blob_idx,
        )
        .unwrap();
        assert_eq!(decrypted, plaintext, "{}: decrypt_v1", v.label);

        if let Some(expected_utf8) = &v.plaintext_utf8 {
            assert_eq!(
                std::str::from_utf8(&decrypted).unwrap(),
                expected_utf8,
                "{}: UTF-8",
                v.label
            );
        }
    }

    // Decode AND re-encode both real CloudItemPayloadV1 manifests byte for byte against reference.
    let text_vec = root
        .v1_vectors
        .iter()
        .find(|v| v.label == "inline-text-payload-v1")
        .unwrap();
    let text_payload = decrypt_payload_v1(
        &decode_hex(&text_vec.key_hex),
        &text_vec.account_id,
        &text_vec.item_id,
        &decode_hex(&text_vec.envelope_hex),
    )
    .unwrap();
    assert_eq!(text_payload.schema_version, 1);
    assert_eq!(
        text_payload.paste_uuid,
        "019b58e0-1234-7abc-8def-0123456789ab"
    );
    assert_eq!(text_payload.paste_type, PasteType::TEXT.code);
    assert_eq!(text_payload.source.as_deref(), Some("Notes"));
    assert_eq!(text_payload.size, 11);
    assert!(text_payload.matches_target("mac-office-01", &Platform::named(Platform::MACOS)));
    assert!(!text_payload.matches_target("other-device", &Platform::named(Platform::MACOS)));
    assert_eq!(
        text_payload.encode_to_json().unwrap(),
        text_vec.plaintext_utf8.as_deref().unwrap(),
        "inline-text-payload-v1 re-encoded JSON must match golden plaintext byte for byte"
    );

    let image_vec = root
        .v1_vectors
        .iter()
        .find(|v| v.label == "inline-image-manifest-v1")
        .unwrap();
    let image_payload = decrypt_payload_v1(
        &decode_hex(&image_vec.key_hex),
        &image_vec.account_id,
        &image_vec.item_id,
        &decode_hex(&image_vec.envelope_hex),
    )
    .unwrap();
    assert_eq!(image_payload.paste_type, PasteType::IMAGE.code);
    assert!(!image_payload.matches_target("mac-1", &Platform::named(Platform::MACOS)));
    assert!(!image_payload.matches_target("iphone-1", &Platform::named(Platform::IPHONE)));
    assert!(image_payload.matches_target("ipad-1", &Platform::named(Platform::IPAD)));
    assert!(image_payload.matches_target("android-1", &Platform::named(Platform::ANDROID)));
    assert!(matches!(
        image_payload.appear_item,
        Some(PasteItem::Images(_))
    ));
    assert_eq!(
        base64_decode(image_payload.thumbnail_base64.as_deref().unwrap()).unwrap(),
        b"fake-webp-thumbnail-bytes"
    );
    assert_eq!(image_payload.blobs.len(), 1);
    assert_eq!(image_payload.blobs[0].kind, CloudBlobKind::Image);
    assert_eq!(image_payload.blobs[0].chunk_size, DEFAULT_CHUNK_SIZE_BYTES);
    assert_eq!(
        image_payload.encode_to_json().unwrap(),
        image_vec.plaintext_utf8.as_deref().unwrap(),
        "inline-image-manifest-v1 re-encoded JSON must match golden plaintext byte for byte"
    );
}

#[test]
fn v2_golden_vectors_match_byte_for_byte_on_streaming_encrypt_and_decrypt() {
    let root = load_vectors();
    assert!(!root.v2_vectors.is_empty());

    for v in &root.v2_vectors {
        let key = decode_hex(&v.key_hex);
        assert_eq!(
            key,
            base64_decode(&v.key_base64).unwrap(),
            "{}: key",
            v.label
        );
        let nonce_prefix = decode_hex(&v.nonce_prefix_hex);
        let plaintext = decode_hex(&v.plaintext_hex);
        assert_eq!(plaintext.len() as u64, v.plaintext_length);
        let expected_header = decode_hex(&v.header_hex);
        let expected_base_aad = decode_hex(&v.base_aad_hex);
        let expected_envelope = decode_hex(&v.envelope_hex);
        assert_eq!(
            expected_envelope,
            base64_decode(&v.envelope_base64).unwrap(),
            "{}: envelope base64",
            v.label
        );

        assert_eq!(
            encode_v2_header(v.chunk_size, &nonce_prefix)
                .unwrap()
                .as_slice(),
            expected_header.as_slice(),
            "{}: header",
            v.label
        );
        let parsed_header = decode_v2_header(&expected_header).unwrap();
        assert_eq!(parsed_header.chunk_size, v.chunk_size);
        assert_eq!(
            parsed_header.nonce_prefix.as_slice(),
            nonce_prefix.as_slice()
        );
        assert_eq!(
            compute_encrypted_blob_size(v.plaintext_length, v.chunk_size).unwrap(),
            expected_envelope.len() as u64,
            "{}: compute_encrypted_blob_size",
            v.label
        );

        let actual_base_aad = build_base_aad(&v.account_id, &v.item_id, v.blob_idx).unwrap();
        assert_eq!(actual_base_aad, expected_base_aad, "{}: baseAAD", v.label);
        let mut cursor = V2_HEADER_SIZE_BYTES;
        for chunk in &v.chunks {
            assert_eq!(
                build_v2_chunk_nonce(&nonce_prefix, chunk.chunk_index)
                    .unwrap()
                    .as_slice(),
                decode_hex(&chunk.nonce_hex).as_slice(),
                "{}: chunk {} nonce",
                v.label,
                chunk.chunk_index
            );
            assert_eq!(
                build_v2_chunk_aad(&actual_base_aad, chunk.chunk_index, chunk.is_final),
                decode_hex(&chunk.aad_hex),
                "{}: chunk {} aad",
                v.label,
                chunk.chunk_index
            );
            let expected_chunk_ct = decode_hex(&chunk.ciphertext_with_tag_hex);
            assert_eq!(
                expected_chunk_ct.len(),
                chunk.plaintext_length + TAG_SIZE_BYTES
            );
            assert_eq!(
                &expected_envelope[cursor..cursor + expected_chunk_ct.len()],
                expected_chunk_ct.as_slice()
            );
            cursor += expected_chunk_ct.len();
        }
        assert_eq!(cursor, expected_envelope.len());

        let mut plain_reader = Cursor::new(&plaintext);
        let mut cipher_out = Vec::new();
        let enc_result = encrypt_blob_v2_with_nonce_prefix(
            &key,
            &v.account_id,
            &v.item_id,
            v.blob_idx,
            &mut plain_reader,
            &mut cipher_out,
            v.chunk_size,
            &nonce_prefix,
            None,
        )
        .unwrap();
        assert_eq!(
            cipher_out, expected_envelope,
            "{}: encrypt_blob_v2",
            v.label
        );
        assert_eq!(enc_result.plaintext_bytes, v.plaintext_length);
        assert_eq!(enc_result.ciphertext_bytes, expected_envelope.len() as u64);
        assert_eq!(enc_result.chunk_count, v.chunks.len() as u64);
        assert_eq!(enc_result.chunk_size, v.chunk_size);
        assert_eq!(enc_result.plaintext_sha256_hex, v.plaintext_sha256_hex);

        let mut cipher_reader = Cursor::new(&expected_envelope);
        let mut plain_out = Vec::new();
        let dec_result = decrypt_blob_v2(
            &key,
            &v.account_id,
            &v.item_id,
            v.blob_idx,
            &mut cipher_reader,
            &mut plain_out,
            DecryptBlobV2Options {
                expected_plaintext_sha256_hex: Some(&v.plaintext_sha256_hex),
                expected_plaintext_bytes: Some(v.plaintext_length),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(plain_out, plaintext, "{}: decrypt_blob_v2", v.label);
        assert_eq!(dec_result.plaintext_bytes, v.plaintext_length);
        assert_eq!(dec_result.ciphertext_bytes, expected_envelope.len() as u64);
        assert_eq!(dec_result.chunk_count, v.chunks.len() as u64);
        assert_eq!(dec_result.chunk_size, v.chunk_size);
        assert_eq!(dec_result.plaintext_sha256_hex, v.plaintext_sha256_hex);
    }
}

#[test]
fn payload_wire_examples_and_all_seven_paste_item_types_round_trip() {
    let root = load_vectors();

    let omitted_raw = root
        .payload_wire_examples
        .omitted_target_scope_defaults_to_all
        .to_string();
    let omitted = CloudItemPayloadV1::decode_from_json(&omitted_raw).unwrap();
    assert_eq!(omitted.target_scope, None);
    assert_eq!(*omitted.effective_target_scope(), CloudTargetScope::All);
    assert!(omitted.matches_target("any-device", &Platform::named(Platform::LINUX)));
    assert!(omitted.blobs.is_empty());
    assert!(omitted.collection.paste_items.is_empty());

    let archive_raw = root.payload_wire_examples.archive_blob_manifest.to_string();
    let archive = CloudItemPayloadV1::decode_from_json(&archive_raw).unwrap();
    assert_eq!(*archive.effective_target_scope(), CloudTargetScope::All);
    assert_eq!(archive.appear_item, None);
    assert_eq!(archive.blobs.len(), 1);
    assert_eq!(archive.blobs[0].kind, CloudBlobKind::Archive);
    assert_eq!(archive.blobs[0].file_name, "project-docs.zip");

    let key: Vec<u8> = (0..32u8).map(|i| i.wrapping_add(0x11)).collect();
    let all_items = vec![
        PasteItem::Text(TextPasteItem {
            identifiers: vec!["text/plain".into()],
            hash: "h1".into(),
            size: 5,
            text: "hello".into(),
            extra_info: None,
        }),
        PasteItem::Url(UrlPasteItem {
            identifiers: vec!["public.url".into()],
            hash: "h2".into(),
            size: 22,
            url: "https://crosspaste.com".into(),
            extra_info: None,
        }),
        PasteItem::Color(ColorPasteItem {
            identifiers: vec!["color".into()],
            hash: "h3".into(),
            size: 8,
            color: -0xEE_DD_CD,
            extra_info: None,
        }),
        PasteItem::Html(HtmlPasteItem {
            identifiers: vec!["text/html".into()],
            hash: "h4".into(),
            html: "<b>hi</b>".into(),
            size: 9,
            extra_info: None,
        }),
        PasteItem::Rtf(RtfPasteItem {
            identifiers: vec!["text/rtf".into()],
            hash: "h5".into(),
            rtf: "{\\rtf1 hi}".into(),
            size: 10,
            extra_info: None,
        }),
        PasteItem::Images(FilesPasteItem {
            identifiers: vec!["image/png".into()],
            count: 1,
            hash: "h6".into(),
            size: 1024,
            base_path: None,
            file_info_tree_map: IndexMap::from([(
                "a.png".to_owned(),
                FileInfoTree::File {
                    size: 1024,
                    hash: "h6".into(),
                },
            )]),
            relative_path_list: vec!["dev/2026-12-26/1/a.png".into()],
            extra_info: None,
        }),
        PasteItem::Files(FilesPasteItem {
            identifiers: vec!["application/octet-stream".into()],
            count: 2,
            hash: "h7".into(),
            size: 4096,
            base_path: None,
            file_info_tree_map: IndexMap::from([(
                "folder".to_owned(),
                FileInfoTree::Dir {
                    tree: IndexMap::from([(
                        "a.txt".to_owned(),
                        FileInfoTree::File {
                            size: 4096,
                            hash: "h7".into(),
                        },
                    )]),
                    size: 4096,
                    hash: "h7".into(),
                },
            )]),
            relative_path_list: vec!["dev/2026-12-26/2/folder".into()],
            extra_info: None,
        }),
    ];

    let payload = CloudItemPayloadV1 {
        schema_version: 1,
        paste_uuid: "019b58e0-feed-7000-8000-123456789abc".into(),
        paste_type: PasteType::HTML.code,
        source: Some("Browser".into()),
        size: 1234,
        hash: "composite-hash".into(),
        origin_create_time: 1_766_717_200_000,
        target_scope: Some(CloudTargetScope::ExcludePlatforms {
            platforms: IndexSet::from(["ios".to_owned()]),
            include_device_ids: IndexSet::new(),
        }),
        appear_item: Some(all_items[3].clone()),
        collection: PasteCollection {
            paste_items: all_items.clone(),
        },
        thumbnail_base64: None,
        blobs: vec![CloudBlobDescriptor {
            idx: 0,
            file_name: "body.html".into(),
            relative_path: None,
            size: 9,
            sha256: "0".repeat(64),
            mime_type: Some("text/html".into()),
            kind: CloudBlobKind::Payload,
            chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
        }],
        content_revision: None,
    };

    let encrypted = encrypt_payload_v1(&key, "acc-1", &payload, &payload.paste_uuid, true).unwrap();
    assert!(encrypted.len() <= MAX_INLINE_CIPHER_BYTES);
    let decrypted = decrypt_payload_v1(&key, "acc-1", &payload.paste_uuid, &encrypted).unwrap();
    assert_eq!(decrypted, payload);

    let large_body = CloudLargePayloadBodyV1 {
        schema_version: 1,
        appear_item: all_items[3].clone(),
        collection: PasteCollection {
            paste_items: all_items,
        },
    };
    let large_json = large_body.encode_to_json().unwrap();
    assert_eq!(
        CloudLargePayloadBodyV1::decode_from_json(&large_json).unwrap(),
        large_body
    );
}

#[test]
fn v1_rejects_tampering_context_mismatch_and_invalid_inputs() {
    let key: Vec<u8> = (0..32u8)
        .map(|i| i.wrapping_mul(3).wrapping_add(1))
        .collect();
    let mut wrong_key = key.clone();
    wrong_key[0] ^= 0xFF;
    let plain = b"secret clipboard text";

    let env1 = encrypt_v1(&key, "acc-a", "item-1", plain, INLINE_BLOB_IDX).unwrap();
    let env2 = encrypt_v1(&key, "acc-a", "item-1", plain, INLINE_BLOB_IDX).unwrap();
    assert_ne!(env1, env2);
    assert_eq!(
        decrypt_v1(&key, "acc-a", "item-1", &env1, INLINE_BLOB_IDX).unwrap(),
        plain
    );

    assert_reason(
        decrypt_v1(&wrong_key, "acc-a", "item-1", &env1, INLINE_BLOB_IDX),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );
    assert_reason(
        decrypt_v1(&key, "acc-b", "item-1", &env1, INLINE_BLOB_IDX),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );
    assert_reason(
        decrypt_v1(&key, "acc-a", "item-2", &env1, INLINE_BLOB_IDX),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );
    assert_reason(
        decrypt_v1(&key, "acc-a", "item-1", &env1, 0),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );

    let mut bad_ver = env1.clone();
    bad_ver[0] = VERSION_V2;
    assert_reason(
        decrypt_v1(&key, "acc-a", "item-1", &bad_ver, INLINE_BLOB_IDX),
        CloudEnvelopeErrorReason::UnsupportedVersion,
    );

    for flip_idx in [5, 15, env1.len() - 1] {
        let mut tampered = env1.clone();
        tampered[flip_idx] ^= 0x01;
        assert_reason(
            decrypt_v1(&key, "acc-a", "item-1", &tampered, INLINE_BLOB_IDX),
            CloudEnvelopeErrorReason::AuthenticationFailed,
        );
    }

    assert_reason(
        decrypt_v1(&key, "acc-a", "item-1", &[], INLINE_BLOB_IDX),
        CloudEnvelopeErrorReason::TruncatedData,
    );
    assert_reason(
        decrypt_v1(
            &key,
            "acc-a",
            "item-1",
            &env1[..V1_OVERHEAD_BYTES - 1],
            INLINE_BLOB_IDX,
        ),
        CloudEnvelopeErrorReason::TruncatedData,
    );
    assert_reason(
        encrypt_v1(&[0u8; 16], "acc-a", "item-1", plain, INLINE_BLOB_IDX),
        CloudEnvelopeErrorReason::InvalidKey,
    );

    // Inline manifest > 64 KiB guard.
    let huge_text = "A".repeat(70 * 1024);
    let oversized = CloudItemPayloadV1 {
        schema_version: 1,
        paste_uuid: "019b58e0-1234-7abc-8def-0123456789ab".into(),
        paste_type: PasteType::TEXT.code,
        source: None,
        size: huge_text.len() as i64,
        hash: "huge".into(),
        origin_create_time: 1,
        target_scope: None,
        appear_item: Some(PasteItem::Text(TextPasteItem {
            identifiers: vec!["text/plain".into()],
            hash: "huge".into(),
            size: huge_text.len() as i64,
            text: huge_text,
            extra_info: None,
        })),
        collection: PasteCollection::default(),
        thumbnail_base64: None,
        blobs: Vec::new(),
        content_revision: None,
    };
    assert_reason(
        encrypt_payload_v1(&key, "acc-a", &oversized, &oversized.paste_uuid, true),
        CloudEnvelopeErrorReason::InvalidPayload,
    );

    // Unsupported schemaVersion, oversized thumbnail, and duplicate blob idx.
    assert_reason(
        CloudItemPayloadV1::decode_from_json(
            r#"{"schemaVersion":2,"pasteUuid":"u1","pasteType":0,"size":1,"hash":"h","originCreateTime":1}"#,
        ),
        CloudEnvelopeErrorReason::UnsupportedVersion,
    );
    let oversized_thumb = base64_encode(&vec![0u8; MAX_THUMBNAIL_BYTES + 1]);
    let bad_thumb = CloudItemPayloadV1 {
        schema_version: 1,
        paste_uuid: "u1".into(),
        paste_type: PasteType::IMAGE.code,
        source: None,
        size: 10,
        hash: "h".into(),
        origin_create_time: 1,
        target_scope: None,
        appear_item: None,
        collection: PasteCollection::default(),
        thumbnail_base64: Some(oversized_thumb),
        blobs: Vec::new(),
        content_revision: None,
    };
    assert_reason(
        bad_thumb.validate(),
        CloudEnvelopeErrorReason::InvalidPayload,
    );

    let dup_blobs = CloudItemPayloadV1 {
        schema_version: 1,
        paste_uuid: "u1".into(),
        paste_type: PasteType::FILE.code,
        source: None,
        size: 10,
        hash: "h".into(),
        origin_create_time: 1,
        target_scope: None,
        appear_item: None,
        collection: PasteCollection::default(),
        thumbnail_base64: None,
        blobs: vec![
            CloudBlobDescriptor {
                idx: 0,
                file_name: "a.bin".into(),
                relative_path: None,
                size: 5,
                sha256: "a".repeat(64),
                mime_type: None,
                kind: CloudBlobKind::File,
                chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            },
            CloudBlobDescriptor {
                idx: 0,
                file_name: "b.bin".into(),
                relative_path: None,
                size: 5,
                sha256: "b".repeat(64),
                mime_type: None,
                kind: CloudBlobKind::File,
                chunk_size: DEFAULT_CHUNK_SIZE_BYTES,
            },
        ],
        content_revision: None,
    };
    assert_reason(
        dup_blobs.validate(),
        CloudEnvelopeErrorReason::InvalidPayload,
    );
}

#[test]
fn v2_rejects_truncation_appending_reordering_header_abuse_and_supports_checkpoint_resume() {
    let key: Vec<u8> = (0..32u8).map(|i| i.wrapping_add(5)).collect();
    let chunk_size = 16_u32;
    let plaintext: Vec<u8> = (0..50u8)
        .map(|i| i.wrapping_mul(13).wrapping_add(7))
        .collect();

    let mut full_cipher = Vec::new();
    let enc = encrypt_blob_v2(
        &key,
        "acc-v2",
        "item-v2",
        0,
        &mut Cursor::new(&plaintext),
        &mut full_cipher,
        chunk_size,
        None,
    )
    .unwrap();
    assert_eq!(enc.chunk_count, 4);

    // 1. Truncate final chunk -> chunk 2 tries isFinal=1 -> GCM auth fails.
    let truncated_before_final =
        &full_cipher[..V2_HEADER_SIZE_BYTES + 3 * (chunk_size as usize + TAG_SIZE_BYTES)];
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            0,
            &mut Cursor::new(truncated_before_final),
            &mut Vec::new(),
            DecryptBlobV2Options::default(),
        ),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );

    // 2. Append bytes after exact-multiple stream -> last valid chunk tries isFinal=0 -> auth fails.
    let exact_plain: Vec<u8> = (0..32u8).collect();
    let mut exact_cipher = Vec::new();
    encrypt_blob_v2(
        &key,
        "acc-v2",
        "item-exact",
        0,
        &mut Cursor::new(&exact_plain),
        &mut exact_cipher,
        chunk_size,
        None,
    )
    .unwrap();
    let mut with_junk = exact_cipher.clone();
    with_junk.extend_from_slice(&[0x5Au8; 20]);
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-exact",
            0,
            &mut Cursor::new(&with_junk),
            &mut Vec::new(),
            DecryptBlobV2Options::default(),
        ),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );

    // 3. Swap chunk 0 and chunk 1 -> chunk index mismatch -> auth fails.
    let chunk_wire_len = chunk_size as usize + TAG_SIZE_BYTES;
    let mut swapped = full_cipher.clone();
    let (head, rest) = swapped.split_at_mut(V2_HEADER_SIZE_BYTES + chunk_wire_len);
    head[V2_HEADER_SIZE_BYTES..].swap_with_slice(&mut rest[..chunk_wire_len]);
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            0,
            &mut Cursor::new(&swapped),
            &mut Vec::new(),
            DecryptBlobV2Options::default(),
        ),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );

    // 4. Context mismatch (wrong blobIdx).
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            1,
            &mut Cursor::new(&full_cipher),
            &mut Vec::new(),
            DecryptBlobV2Options::default(),
        ),
        CloudEnvelopeErrorReason::AuthenticationFailed,
    );

    // 5. SHA-256 mismatch.
    let wrong_sha = if enc.plaintext_sha256_hex.starts_with('0') {
        format!("1{}", &enc.plaintext_sha256_hex[1..])
    } else {
        format!("0{}", &enc.plaintext_sha256_hex[1..])
    };
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            0,
            &mut Cursor::new(&full_cipher),
            &mut Vec::new(),
            DecryptBlobV2Options {
                expected_plaintext_sha256_hex: Some(&wrong_sha),
                ..Default::default()
            },
        ),
        CloudEnvelopeErrorReason::Sha256Mismatch,
    );

    // 6. Header-only stream (zero chunks).
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            0,
            &mut Cursor::new(&full_cipher[..V2_HEADER_SIZE_BYTES]),
            &mut Vec::new(),
            DecryptBlobV2Options::default(),
        ),
        CloudEnvelopeErrorReason::TruncatedData,
    );

    // 7. Malicious oversized chunkSize (> 16 MiB OOM guard) & zero chunkSize.
    let huge_header = [VERSION_V2, 0x7F, 0xFF, 0xFF, 0xFF, 1, 2, 3, 4, 5, 6, 7, 8];
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            0,
            &mut Cursor::new(&huge_header),
            &mut Vec::new(),
            DecryptBlobV2Options::default(),
        ),
        CloudEnvelopeErrorReason::InvalidChunkSize,
    );
    let zero_header = [VERSION_V2, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            0,
            &mut Cursor::new(&zero_header),
            &mut Vec::new(),
            DecryptBlobV2Options::default(),
        ),
        CloudEnvelopeErrorReason::InvalidChunkSize,
    );

    // 8. Checkpoint resume after 2 verified chunks.
    let mut partial_out = Vec::new();
    let mut checkpoints: Vec<CloudBlobDownloadCheckpoint> = Vec::new();
    let first_two_chunks_end = V2_HEADER_SIZE_BYTES + 2 * chunk_wire_len;
    let mut on_cp = |cp: CloudBlobDownloadCheckpoint| checkpoints.push(cp);
    // Simulate interruption right after chunk 1 (stream truncated after 2 chunks + expected size).
    assert_reason(
        decrypt_blob_v2(
            &key,
            "acc-v2",
            "item-v2",
            0,
            &mut Cursor::new(&full_cipher[..first_two_chunks_end]),
            &mut partial_out,
            DecryptBlobV2Options {
                expected_plaintext_bytes: Some(plaintext.len() as u64),
                on_chunk_verified: Some(&mut on_cp),
                ..Default::default()
            },
        ),
        CloudEnvelopeErrorReason::TruncatedData,
    );
    let cp = *checkpoints
        .last()
        .expect("checkpoint emitted after chunk 0");
    assert_eq!(cp.completed_chunks, 1);
    assert_eq!(partial_out.len() as u64, cp.plaintext_bytes_written);

    let resumed = decrypt_blob_v2_from_checkpoint(
        &key,
        "acc-v2",
        "item-v2",
        0,
        cp,
        &mut Cursor::new(&full_cipher[cp.ciphertext_bytes_consumed as usize..]),
        &mut partial_out,
        DecryptBlobV2Options {
            expected_plaintext_bytes: Some(plaintext.len() as u64),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(resumed.plaintext_bytes, plaintext.len() as u64);
    assert_eq!(resumed.chunk_count, 4);
    assert_eq!(partial_out, plaintext);
    let (sha, len) = compute_sha256_hex_and_size(&mut Cursor::new(&partial_out)).unwrap();
    assert_eq!(len, plaintext.len() as u64);
    verify_plaintext_sha256(&sha, &enc.plaintext_sha256_hex).unwrap();
}
