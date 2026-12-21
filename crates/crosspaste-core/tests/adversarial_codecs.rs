//! Adversarial input mutation matrix and deterministic fuzz smoke tests for `crosspaste-core`
//! codecs and parsers.
//!
//! Complements the valid-sample Kotlin golden suite (`kotlin_golden.rs`,
//! `kotlin_pasteboard_golden.rs`, `kotlin_file_tree_golden.rs`) by injecting explicit `null`,
//! missing fields, blank strings, type mismatches, unknown enums/tags, extreme integers, non-BMP
//! / combining / RTL text, and malformed paths/markup to guarantee panic-freedom and consistent
//! semantics.

use std::collections::HashSet;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::codec;
use crosspaste_core::dto::notice::{OversizePasteNotice, OversizeReason};
use crosspaste_core::dto::pairing_v3::{
    PairingErrorV3, PairingIntentV3, PairingOfferV3, PairingV3ErrorCode,
};
use crosspaste_core::dto::paste::SyncPasteData;
use crosspaste_core::dto::pull::{PullFileRequest, WsPullFileRequest};
use crosspaste_core::dto::push::{PushCompleteResponse, PushPrepareResponse};
use crosspaste_core::dto::secure::TrustRequest;
use crosspaste_core::dto::sync::{
    AuthenticatedControlRequest, ControlChallenge, ControlOperation, HostInfo, SyncInfo,
};
use crosspaste_core::dto::tls::{TlsBootstrapChallengeResponse, TlsBootstrapConfirmRequest};
use crosspaste_core::file_name_normalizer;
use crosspaste_core::html;
use crosspaste_core::html_color;
use crosspaste_core::net::fail::FailResponse;
use crosspaste_core::net::ws::{WsAuthChallenge, WsAuthProof, WsEnvelopeHeader};
use crosspaste_core::net::{qr_code, sync_info_header, txt_record, uri_path, url_validity};
use crosspaste_core::paste::{
    FileInfoTree, PasteCollection, PasteData, PasteItem, PasteType, color_parser, create,
    paste_state, reader, search_content,
};
use indexmap::IndexMap;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

const ADVERSARIAL_STRINGS: &[&str] = &[
    "",
    " ",
    "   \t\r\n\u{00A0}\u{3000}",
    "null",
    "undefined",
    "\0",
    "a\0b\x07\x1F\x7F",
    "😀👨‍👩‍👧‍👦🇺🇸𠀀",
    "e\u{0301}中\u{0301}あ\u{3099}",
    "\u{202E}txt.exe\u{202C} مرحبا שלום",
    "../secret\\..\\win/file:name*?\"<>|",
    "CON",
    "PRN.txt",
    "...",
    ".",
    "..",
    "0",
    "-1",
    "-2147483648",
    "2147483647",
    "-9223372036854775808",
    "9223372036854775807",
    "NaN",
    "Infinity",
    "-Infinity",
    "{\"type\":null,\"extraInfo\":null}",
    "<noscript><p><script>alert(1)</script></p></noscript>",
    "{\\rtf1\\ansi\\bin2147483647 \\u-32768?\\'zz}}",
    "https://[::1]/a%FF%FE%2F..%00#a#b",
];

fn assert_wire_rejects<T: DeserializeOwned>(cases: &[&str], label: &str) {
    for raw in cases {
        assert!(
            serde_json::from_str::<T>(raw).is_err(),
            "{label} should reject {raw:?}"
        );
    }
}

fn assert_wire_roundtrip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(
    raw: &str,
    label: &str,
) -> T {
    let decoded: T = serde_json::from_str(raw)
        .unwrap_or_else(|err| panic!("{label} failed to decode {raw}: {err}"));
    let encoded = serde_json::to_string(&decoded).expect("re-encode");
    let redecoded: T = serde_json::from_str(&encoded)
        .unwrap_or_else(|err| panic!("{label} failed to re-decode {encoded}: {err}"));
    assert_eq!(redecoded, decoded, "{label} round-trip mismatch");
    decoded
}

#[test]
fn stored_and_wire_paste_codecs_resist_adversarial_mutations() {
    // 1. Explicit null inside extraInfo (both object and legacy string-encoded) must never yield
    //    literal "null" across accessors.
    for extra_json in [
        json!({"name": null, "title": null, "marketingPath": null, "background": null}),
        json!(r#"{"name":null,"title":null,"marketingPath":null,"background":null}"#),
        json!(null),
        json!("not-json"),
        json!("[1,2,3]"),
        json!(42),
    ] {
        let stored_url = json!({
            "type": 1,
            "identifiers": "Unicode String",
            "hash": "abc",
            "size": 19,
            "url": "https://example.com",
            "extraInfo": extra_json,
        })
        .to_string();
        let item = PasteItem::from_stored_json(&stored_url).expect("url stored json decodes");
        assert_eq!(item.user_edit_name(), None);
        assert_eq!(item.marketing_path(), None);
        let PasteItem::Url(url_item) = &item else {
            panic!("expected Url variant");
        };
        assert_eq!(url_item.title(), None);

        let stored_html = json!({
            "type": 2,
            "identifiers": "text/html",
            "hash": "abc",
            "size": 10,
            "html": "<p>hi</p>",
            "extraInfo": extra_json,
        })
        .to_string();
        let PasteItem::Html(html_item) =
            PasteItem::from_stored_json(&stored_html).expect("html stored json decodes")
        else {
            panic!("expected Html variant");
        };
        assert_eq!(html_item.background_color(), 0);
        assert_eq!(PasteItem::Html(html_item).user_edit_name(), None);
    }

    // 2. Stored PasteItem rejects malformed JSON, missing/null required fields, unknown/overflow
    //    type codes, and non-primitive/null relativePathList entries.
    for bad in [
        "",
        "   ",
        "null",
        "[]",
        "{}",
        r#"{"type":0,"identifiers":null,"hash":"h","size":1,"text":"a"}"#,
        r#"{"type":0,"identifiers":"","hash":null,"size":1,"text":"a"}"#,
        r#"{"type":0,"identifiers":"","hash":"h","size":null,"text":"a"}"#,
        r#"{"type":0,"identifiers":"","hash":"h","size":1,"text":null}"#,
        r#"{"type":0,"identifiers":"","hash":"h","size":"nan","text":"a"}"#,
        r#"{"type":999,"identifiers":"","hash":"h","size":1,"text":"a"}"#,
        r#"{"type":-2,"identifiers":"","hash":"h","size":1,"text":"a"}"#,
        r#"{"type":4294967296,"identifiers":"","hash":"h","size":1,"text":"a"}"#,
        r#"{"type":6,"identifiers":"","hash":"0","size":8,"color":4294967296}"#,
        r#"{"type":3,"identifiers":"","count":1,"hash":"h","size":1,"fileInfoTreeMap":{},"relativePathList":[null]}"#,
        r#"{"type":3,"identifiers":"","count":1,"hash":"h","size":1,"fileInfoTreeMap":null,"relativePathList":["a"]}"#,
        r#"{"type":4,"identifiers":"","count":1,"hash":"h","size":1,"fileInfoTreeMap":{"a":{"type":"future"}},"relativePathList":["a"]}"#,
    ] {
        assert_eq!(
            PasteItem::from_stored_json(bad),
            None,
            "stored PasteItem should reject {bad}"
        );
    }

    // 3. Stored PasteData: rejects null/missing required fields and out-of-i32 pasteType values
    //    that would otherwise silently wrap to valid type codes (e.g. 4294967296 -> 0 = TEXT).
    for bad_paste_type in [
        json!(null),
        json!("abc"),
        json!(4_294_967_296_i64),
        json!(-4_294_967_296_i64),
        json!(i64::MAX),
        json!(i64::MIN),
    ] {
        let raw = json!({
            "appInstanceId": "app-1",
            "favorite": false,
            "pasteAppearItem": null,
            "pasteCollection": "[]",
            "pasteType": bad_paste_type,
            "size": 0,
            "hash": "",
        })
        .to_string();
        assert_eq!(
            PasteData::from_stored_json(&raw),
            None,
            "stored PasteData should reject pasteType={bad_paste_type}"
        );
    }

    // 4. Stored PasteData tolerates explicit null on optional fields and rejects invalid booleans.
    let valid_nullable_stored = json!({
        "appInstanceId": "app-1",
        "favorite": false,
        "pasteAppearItem": null,
        "pasteCollection": "[]",
        "pasteType": 999,
        "source": null,
        "size": i64::MAX,
        "hash": "h",
        "unknownFuture": [1, 2, 3],
    })
    .to_string();
    let decoded_data =
        PasteData::from_stored_json(&valid_nullable_stored).expect("nullable stored PasteData");
    assert_eq!(decoded_data.paste_appear_item, None);
    assert_eq!(decoded_data.source, None);
    assert_eq!(decoded_data.paste_type(), PasteType::INVALID);
    assert!(!decoded_data.has_valid_content());

    // 5. Wire PasteItem / PasteData: unknown discriminators, null required fields, HTML/RTF
    //    extraInfo_as_string tolerance, and extreme values.
    assert_wire_rejects::<PasteItem>(
        &[
            "",
            "null",
            "{}",
            r#"{"type":"unknownFuture","identifiers":[],"hash":"h","size":1}"#,
            r#"{"type":null,"identifiers":[],"hash":"h","size":1}"#,
            r#"{"type":"text","identifiers":null,"hash":"h","size":1,"text":"x"}"#,
            r#"{"type":"text","identifiers":[],"hash":"h","size":1,"text":null}"#,
            r#"{"type":"color","identifiers":[],"hash":"0","size":8,"color":4294967296}"#,
            r#"{"type":"files","identifiers":[],"count":1,"hash":"h","size":1,"fileInfoTreeMap":{"a":{"type":"symlink","size":1,"hash":"h"}},"relativePathList":["a"]}"#,
        ],
        "wire PasteItem",
    );

    // HTML/RTF wire format accepts both string-encoded and object extraInfo, null, and malformed
    // extraInfo strings without failing or fabricating "null".
    for wire_html in [
        r#"{"type":"html","extraInfo":null}"#,
        r#"{"type":"html","extraInfo":"not-json"}"#,
        r#"{"type":"html","extraInfo":"{\"name\":null,\"background\":\"not-int\"}"}"#,
        r#"{"type":"html","extraInfo":{"name":null,"background":null},"unknownKey":true}"#,
        r#"{"type":"rtf","extraInfo":"{\"name\":\"标题😀\"}"}"#,
    ] {
        let item: PasteItem = serde_json::from_str(wire_html).expect("wire html/rtf decodes");
        if let PasteItem::Html(h) = &item {
            assert_eq!(h.background_color(), 0);
            assert_eq!(item.user_edit_name(), None);
        }
    }

    // Wire PasteData defaults cleanly on empty object and explicit null optionals, rejects null
    // non-optionals.
    let empty_wire: PasteData = serde_json::from_str("{}").unwrap();
    assert_eq!(empty_wire.paste_appear_item, None);
    assert_eq!(empty_wire.source, None);
    assert_eq!(empty_wire.paste_state, paste_state::LOADING);
    let null_opts_wire: PasteData =
        serde_json::from_str(r#"{"pasteAppearItem":null,"source":null,"extra":1}"#).unwrap();
    assert_eq!(null_opts_wire.paste_appear_item, None);
    assert_eq!(null_opts_wire.source, None);
    assert_wire_rejects::<PasteData>(
        &[
            r#"{"id":null}"#,
            r#"{"appInstanceId":null}"#,
            r#"{"pasteCollection":null}"#,
            r#"{"pasteType":4294967296}"#,
        ],
        "wire PasteData",
    );

    // 6. Non-BMP / combining / RTL / NUL / extreme values round-trip idempotently in both Wire
    //    and Stored formats, and `create::files` never overflows on extreme tree sizes.
    let exotic = "😀👨‍👩‍👧‍👦 e\u{0301} 中\u{0301} \u{202E}rtl\u{202C} \0 end";
    let items = [
        PasteItem::Text(create::text(
            vec!["Unicode String".into()],
            exotic.into(),
            None,
        )),
        PasteItem::Url(create::url(vec![], "  https://example.com/😀  ", None)),
        PasteItem::Html(create::html(vec![], format!("<p>{exotic}</p>"), None)),
        PasteItem::Rtf(create::rtf(vec![], format!(r"{{\rtf1 {exotic}}}"), None)),
        PasteItem::Color(create::color(vec![], i32::MIN, None)),
        PasteItem::Color(create::color(vec![], i32::MAX, None)),
        PasteItem::Files(create::files(
            vec![],
            Some("   ".into()),
            vec!["a.bin".into(), "b.bin".into()],
            IndexMap::from([
                (
                    "a.bin".to_owned(),
                    FileInfoTree::File {
                        size: i64::MAX,
                        hash: "h1".into(),
                    },
                ),
                (
                    "b.bin".to_owned(),
                    FileInfoTree::File {
                        size: i64::MAX,
                        hash: "h2".into(),
                    },
                ),
            ]),
            None,
        )),
    ];
    for item in items {
        // Stored round-trip idempotence
        let stored_1 = item.to_stored_json();
        let restored = PasteItem::from_stored_json(&stored_1).expect("stored round-trip");
        assert_eq!(restored, item);
        assert_eq!(restored.to_stored_json(), stored_1);

        // Wire round-trip idempotence (note: Files::base_path is #[serde(skip)] and already None)
        let wire_1 = serde_json::to_string(&item).unwrap();
        let wire_restored: PasteItem = serde_json::from_str(&wire_1).unwrap();
        assert_eq!(wire_restored, item);

        // Reader & search_content never panic
        let _ = reader::get_text(&item);
        let _ = reader::get_search_content(&item);
        let _ = reader::get_raw(&item);
    }

    // Tolerant PasteCollection ignores null, non-string, and corrupt entries without panicking.
    let messy_col = json!([
        null,
        123,
        {},
        "not-json",
        r#"{"type":999,"hash":"x"}"#,
        PasteItem::Text(create::text(vec![], "ok".into(), None)).to_stored_json()
    ])
    .to_string();
    assert_eq!(PasteCollection::from_stored_json(&messy_col), None);
    let tolerant = PasteCollection::from_stored_json_tolerant(&messy_col);
    assert_eq!(tolerant.paste_items.len(), 1);
}

#[test]
fn wire_dtos_resist_null_missing_unknown_enum_and_extreme_values() {
    let garbage = ["", "   ", "null", "[]", "123", "{}"];
    let b64 = codec::base64_encode(&[0xDE, 0xAD, 0xBE, 0xEF]);

    // AppInfo: null optionals & unknown fields accepted; bad base64 or null required rejected.
    let app: AppInfo = assert_wire_roundtrip(
        r#"{"appInstanceId":"id😀","appVersion":"","appRevision":"Unknown","userName":"\u202Ebob",
            "pairingVersion":null,"maxTransportVersion":null,"tlsCertSpkiSha256":null,"future":1}"#,
        "AppInfo",
    );
    assert_eq!(app.pairing_version, None);
    assert_eq!(app.tls_cert_spki_sha256, None);
    assert_wire_rejects::<AppInfo>(&garbage, "AppInfo");
    assert_wire_rejects::<AppInfo>(
        &[
            r#"{"appInstanceId":null,"appVersion":"1","appRevision":"1","userName":"u"}"#,
            r#"{"appInstanceId":"a","appVersion":"1","appRevision":"1","userName":"u","tlsCertSpkiSha256":"***"}"#,
            r#"{"appInstanceId":"a","appVersion":"1","appRevision":"1","userName":"u","pairingVersion":4294967296}"#,
        ],
        "AppInfo mutations",
    );

    // SyncPasteData: null optionals accepted, unknown paste item type rejected.
    let spd: SyncPasteData = assert_wire_roundtrip(
        &json!({
            "id": "sync-1",
            "appInstanceId": "app-1",
            "pasteId": i64::MAX,
            "pasteType": i32::MIN,
            "source": null,
            "size": i64::MIN,
            "hash": "",
            "favorite": false,
            "pasteAppearItem": null,
            "pasteCollection": null,
            "labels": [{"id": "l1", "color": i32::MIN, "text": "标签😀"}],
            "unknownField": {"nested": [null]}
        })
        .to_string(),
        "SyncPasteData",
    );
    assert_eq!(spd.source, None);
    assert_eq!(spd.paste_appear_item, None);
    assert_wire_rejects::<SyncPasteData>(
        &[
            "{}",
            r#"{"id":"1","appInstanceId":"a","pasteId":1,"pasteType":0,"source":null,"size":0,"hash":"","favorite":false,"pasteAppearItem":{"type":"future"},"pasteCollection":null,"labels":[]}"#,
        ],
        "SyncPasteData",
    );

    // SyncInfo / EndpointInfo / HostInfo + extreme networkPrefixLength & HostInfo::filter.
    let sync_info: SyncInfo = assert_wire_roundtrip(
        &json!({
            "appInfo": {
                "appInstanceId": "peer-1",
                "appVersion": "3.0.0",
                "appRevision": "1",
                "userName": "u"
            },
            "endpointInfo": {
                "deviceId": "dev-1",
                "deviceName": "mac😀",
                "platform": {"name": "FutureOS", "arch": "riscv128", "bitMode": i32::MAX, "version": ""},
                "hostInfoList": [
                    {"networkPrefixLength": i16::MIN, "hostAddress": "192.168.1.10"},
                    {"networkPrefixLength": i16::MAX, "hostAddress": "::1", "lastSeen": i64::MIN},
                    {"networkPrefixLength": 24, "hostAddress": "host\u{202E}.local", "lastSeen": i64::MAX}
                ],
                "port": i32::MIN
            }
        })
        .to_string(),
        "SyncInfo",
    );
    for h in &sync_info.endpoint_info.host_info_list {
        for probe in ["", "192.168.1.11", "::1", "256.256.256.256", "😀", "a:b:c"] {
            let _ = h.filter(probe);
        }
    }
    let _ = HostInfo::merge_recent(
        &sync_info.endpoint_info.host_info_list,
        &sync_info.endpoint_info.host_info_list,
        i64::MAX,
        0,
    );
    assert_wire_rejects::<HostInfo>(
        &[
            r#"{"networkPrefixLength":40000,"hostAddress":"1.2.3.4"}"#,
            r#"{"networkPrefixLength":24,"hostAddress":null}"#,
        ],
        "HostInfo",
    );

    // ControlOperation, WsPullFileRequest, PairingV3ErrorCode, OversizeReason (unknown enums).
    assert_wire_rejects::<ControlOperation>(
        &[r#""notify_unknown""#, r#""""#, "null", "0"],
        "ControlOperation",
    );
    assert_wire_rejects::<AuthenticatedControlRequest>(
        &[
            &format!(
                r#"{{"challengeId":"{b64}","challengeNonce":"{b64}","targetAppInstanceId":"a","operation":"unknown"}}"#
            ),
            &format!(
                r#"{{"challengeId":"***","challengeNonce":"{b64}","targetAppInstanceId":"a","operation":"notify_exit"}}"#
            ),
        ],
        "AuthenticatedControlRequest",
    );
    assert_wire_rejects::<ControlChallenge>(
        &[
            r#"{"id":"not-base64!","nonce":""}"#,
            r#"{"id":null,"nonce":""}"#,
        ],
        "ControlChallenge",
    );

    let ws_whole: WsPullFileRequest = assert_wire_roundtrip(
        r#"{"mode":"whole","fileName":"report😀.pdf","relativePath":null,"extra":true}"#,
        "WsPullFileRequest::Whole",
    );
    assert!(matches!(
        ws_whole,
        WsPullFileRequest::Whole {
            id: 0,
            relative_path: None,
            ..
        }
    ));
    assert_wire_rejects::<WsPullFileRequest>(
        &[
            r#"{"mode":"stream","id":1}"#,
            r#"{"mode":null,"id":1}"#,
            r#"{"mode":"chunk","id":1}"#,
            r#"{"mode":"whole","fileName":null}"#,
        ],
        "WsPullFileRequest",
    );
    assert_wire_rejects::<PullFileRequest>(
        &[
            r#"{"id":1,"chunkIndex":null}"#,
            r#"{"id":"1","chunkIndex":0}"#,
        ],
        "PullFileRequest",
    );

    let prep: PushPrepareResponse = assert_wire_roundtrip(
        &json!({
            "pasteId": i64::MAX,
            "chunkCount": i32::MAX,
            "chunkSize": i64::MAX,
            "sessionToken": "",
        })
        .to_string(),
        "PushPrepareResponse",
    );
    assert!(!prep.need_icon);
    let _ = assert_wire_roundtrip::<PushCompleteResponse>(
        &json!({"missingChunks": [i32::MIN, 0, i32::MAX]}).to_string(),
        "PushCompleteResponse",
    );

    assert_wire_rejects::<PairingErrorV3>(
        &[
            r#"{"code":"PAIRING_FUTURE_UNKNOWN"}"#,
            r#"{"code":null}"#,
            r#"{"code":""}"#,
        ],
        "PairingErrorV3",
    );
    assert_wire_rejects::<PairingV3ErrorCode>(
        &[r#""pairing_disabled""#, r#""UNKNOWN""#],
        "PairingV3ErrorCode",
    );
    assert_wire_rejects::<PairingIntentV3>(
        &[
            "{}",
            &format!(
                r#"{{"protocolVersion":3,"requestId":"{b64}","initiatorAppInstanceId":"a","targetAppInstanceId":"b",
                   "initiatorDisplayName":"c","initiatorSignPublicKey":"{b64}","initiatorCryptPublicKey":"{b64}",
                   "initiatorNonce":"{b64}","supportedCiphersuites":[],"signature":"{b64}","initiatorTlsSpkiSha256":"bad!"}}"#
            ),
        ],
        "PairingIntentV3",
    );
    assert_wire_rejects::<PairingOfferV3>(&garbage, "PairingOfferV3");
    assert_wire_rejects::<TrustRequest>(&garbage, "TrustRequest");

    let notice: OversizePasteNotice = assert_wire_roundtrip(
        r#"{"reason":"TOTAL_TOO_LARGE","fileName":null,"actualSize":9223372036854775807,"sizeLimitBytes":0}"#,
        "OversizePasteNotice",
    );
    assert_eq!(notice.reason, OversizeReason::TotalTooLarge);
    assert_eq!(notice.file_name, None);
    assert_wire_rejects::<OversizePasteNotice>(
        &[
            r#"{"reason":"UNKNOWN_REASON","actualSize":1,"sizeLimitBytes":1}"#,
            r#"{"reason":null,"actualSize":1,"sizeLimitBytes":1}"#,
        ],
        "OversizePasteNotice",
    );

    assert_wire_rejects::<TlsBootstrapChallengeResponse>(
        &[r#"{"challengeId":"***","serverNonce":""}"#],
        "TlsBootstrapChallengeResponse",
    );
    assert_wire_rejects::<TlsBootstrapConfirmRequest>(&garbage, "TlsBootstrapConfirmRequest");

    // WS headers & auth messages + FailResponse.
    let hdr: WsEnvelopeHeader = assert_wire_roundtrip(
        r#"{"type":"future_message_type","requestId":null,"authSessionId":null,"authSequence":null,"authenticationCode":null,"relaySeen":null}"#,
        "WsEnvelopeHeader",
    );
    assert_eq!(hdr.payload_chunk_count, 1);
    assert_wire_rejects::<WsEnvelopeHeader>(
        &[
            "{}",
            r#"{"type":null}"#,
            r#"{"type":"heartbeat","authenticationCode":"***"}"#,
            r#"{"type":"heartbeat","payloadChunkCount":null}"#,
        ],
        "WsEnvelopeHeader",
    );
    assert_wire_rejects::<WsAuthChallenge>(
        &[
            r#"{"sessionId":"s","nonce":"***"}"#,
            r#"{"sessionId":null,"nonce":""}"#,
        ],
        "WsAuthChallenge",
    );
    assert_wire_rejects::<WsAuthProof>(
        &[
            r#"{"authenticationCode":"***"}"#,
            r#"{"authenticationCode":null}"#,
        ],
        "WsAuthProof",
    );
    let fail: FailResponse = assert_wire_roundtrip(r#"{"errorCode":-1}"#, "FailResponse");
    assert_eq!(fail.message, "");

    // Header, QR code, & TXT record decoders reject corrupt payloads without panicking.
    for bad in [
        "",
        "   ",
        "not-base64!",
        &codec::base64_encode(b"null"),
        &codec::base64_encode(&[0xFF, 0xFF, 0xFF, 0xFF]),
        &codec::base64_encode(&[0, 0, 0, 0]),
    ] {
        assert!(sync_info_header::decode(bad).is_err());
        assert!(qr_code::decode(bad).is_err());
    }
    let messy_txt = IndexMap::from([
        ("not-a-number".to_owned(), b"???".to_vec()),
        ("-999999999999999".to_owned(), vec![0xFF, 0xFE]),
        ("1".to_owned(), b"***".to_vec()),
    ]);
    assert!(txt_record::decode::<SyncInfo>(&messy_txt).is_err());
}

#[test]
fn core_parsers_adversarial_corpus_and_semantic_invariants() {
    let long_a = "a".repeat(16_384);
    let long_emoji = "😀".repeat(2_048);
    let deep_html = format!("{}text{}", "<div>".repeat(120), "</div>".repeat(120));
    let long_rtf = format!(r"{{\rtf1\ansi {}}}", r"\'d6\'d0".repeat(512));

    let extra_cases: &[&str] = &[
        &long_a,
        &long_emoji,
        &deep_html,
        &long_rtf,
        // color_parser edge cases
        "#",
        "#12",
        "#12345",
        "#1234567",
        "#123456789",
        "#\u{FF26}\u{FF26}\u{FF10}",
        "rgb(99999999999999999999, -999999, .)",
        "rgba(255, 0, 0, .)",
        "rgba(255, 0, 0, 9999999999999999999999999999999999999999)",
        "hsl(-8600000000, 50%, 50%)",
        "hsl(-99999999999999999999999999999999999999999, 50%, 50%)",
        "hsl(99999999999999999999999999999999999999999, 100%, 50%)",
        "hsla(0, 0, 0, 0)",
        // html / html_color edge cases
        "<!DOCTYPE html><!-- unclosed",
        "<body style=\"background: gradient); background-color: red ! \u{0130}mportant\">x</body>",
        "<body style=\"background: linear-gradient(red, blue) !ıMPORTANT;\">x</body>",
        "<body style=\"background: /* unclosed comment red\">x</body>",
        "<noscript><noscript><p>nested<br>line</p></noscript></noscript>",
        "<img src=\"https://[::1]/a%2Fb.png\">",
        // rtf edge cases
        "}",
        "{{{{",
        r"{\rtf1\ansi\bin-10 ok}",
        r"{\rtf1\ansi\bin2147483647 ok}",
        r"{\rtf1\ansi\bin99999999999999999999999 ok}",
        r"{\rtf1\ansi\uc-5 \u-2147483648?\u2147483647?}",
        r"{\rtf1\ansi\uc99999999 \u55357?\u56832?tail}",
        r"{\rtf1\ansi \u55357?\u55357? \u56832?}",
        r"{\rtf1\ansi\'",
        r"{\rtf1\ansi\'a",
        r"{\rtf1\ansi\'zz\}",
        r"{\rtf1\ansi\ansicpg932\'83}",
        r"{\rtf1\ansi\ansicpg65001\'ff\'fe}",
        r"{\rtf1\ansi{\*\unknownDest hidden}visible}",
        // uri_path / url_validity edge cases
        "http://[::1]extra/a.png",
        "http://[fe80::1%25]/a.png",
        "http://[fe80::1%25en0]/a%20b.png",
        "https://example.com/%",
        "https://example.com/%2",
        "https://example.com/%ZZ",
        "https://example.com/a%FF%FE.png",
        "https://example.com/a[1].png",
        "data:image/png;base64,AAAA",
        "javascript:alert(1)",
        "file:///tmp/dir/file%20name😀.png",
        // file_name_normalizer long extension & non-BMP boundary
        &format!("{}.{}", "🚀".repeat(90), "x".repeat(300)),
        &format!("{}.txt", "中".repeat(120)),
        "con.aux.txt",
        "   .hidden   ",
    ];

    for &input in ADVERSARIAL_STRINGS.iter().chain(extra_cases.iter()) {
        // color_parser
        let _ = color_parser::to_color(input);
        let _ = color_parser::parse_hex_color(input);

        // html + html_color
        let _ = html::get_html_text(input);
        let _ = html::first_img_src(input);
        let _ = html::is_single_img_in_body(input);
        let _ = html_color::get_background_color(input);

        // rtf
        let _ = crosspaste_core::rtf::get_text(input);

        // uri_path + url_validity
        let _ = uri_path::uri_path(input);
        let _ = uri_path::last_path_segment(input);
        let _ = url_validity::is_valid_url(input);

        // file_name_normalizer invariants
        for preserve_ext in [true, false] {
            let norm = file_name_normalizer::normalize_with(input, '_', preserve_ext);
            assert!(
                !norm.is_empty(),
                "normalize_with({input:?}, '_', {preserve_ext}) returned empty"
            );
            assert!(
                !norm.chars().any(|c| matches!(
                    c,
                    '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'
                ) || (c as u32) < 0x20
                    || c == '\u{7F}'),
                "normalize_with({input:?}, '_', {preserve_ext}) leaked forbidden char in {norm:?}"
            );
        }
        let _ = file_name_normalizer::is_valid(input);

        // search_content invariants: no empty tokens, no duplicates, deterministic
        let terms = search_content::create_search_terms(input);
        let unique: HashSet<&str> = terms.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), terms.len(), "duplicate terms for {input:?}");
        assert!(
            terms.iter().all(|t| !t.is_empty()),
            "empty term for {input:?}"
        );
        assert_eq!(terms, search_content::create_search_terms(input));
        let _ = search_content::create_search_content(Some(input), [input]);
    }
}

/// Deterministic SplitMix64 PRNG so the fuzz smoke test is 100% reproducible without external deps.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

#[test]
fn pure_parsers_deterministic_fuzz_smoke() {
    const TOKENS: &[&str] = &[
        "",
        " ",
        "\t",
        "\n",
        "\r",
        "\0",
        "#",
        "%",
        "%2F",
        "%FF",
        "%ZZ",
        "{",
        "}",
        "\\",
        "\\'",
        "\\u-32768?",
        "\\u55357?",
        "\\u56832?",
        "\\bin9",
        "\\uc2 ",
        "\\*",
        "\\ansicpg932",
        "rgb(",
        "rgba(",
        "hsl(",
        "hsla(",
        ")",
        ",",
        ".",
        "..",
        "/",
        ":",
        "?",
        "*",
        "<",
        ">",
        "\"",
        "|",
        "!",
        "important",
        "gradient(",
        "url(",
        "<p>",
        "<br>",
        "<img src=\"x\">",
        "<noscript>",
        "</noscript>",
        "<script>",
        "</script>",
        "<!--",
        "-->",
        "null",
        "undefined",
        "CON",
        "PRN",
        "http://",
        "https://[::1]/",
        "file:///",
        "data:",
        "0",
        "-1",
        "255",
        "9999999999",
        "😀",
        "👨‍👩‍👧‍👦",
        "中",
        "あ\u{3099}",
        "e\u{0301}",
        "\u{202E}",
        "مرحبا",
        "\u{0130}",
    ];

    let mut rng = SplitMix64(0x5EED_C0DE_2026_0006);
    for _ in 0..400 {
        let count = 1 + rng.next_usize(12);
        let mut s = String::new();
        for _ in 0..count {
            s.push_str(TOKENS[rng.next_usize(TOKENS.len())]);
        }

        let _ = color_parser::to_color(&s);
        let _ = color_parser::parse_hex_color(&s);
        let _ = html::get_html_text(&s);
        let _ = html::first_img_src(&s);
        let _ = html::is_single_img_in_body(&s);
        let _ = html_color::get_background_color(&s);
        let _ = crosspaste_core::rtf::get_text(&s);
        let _ = uri_path::uri_path(&s);
        let _ = uri_path::last_path_segment(&s);
        let _ = url_validity::is_valid_url(&s);

        let norm = file_name_normalizer::normalize(&s);
        assert!(!norm.is_empty());
        assert!(!norm.contains(['/', '\\', '\0']));

        let terms = search_content::create_search_terms(&s);
        let unique: HashSet<&str> = terms.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), terms.len());
        assert!(terms.iter().all(|t| !t.is_empty()));

        if let Some(item) = PasteItem::from_stored_json(&s) {
            let round = item.to_stored_json();
            assert_eq!(PasteItem::from_stored_json(&round), Some(item));
        }
        let _ = PasteData::from_stored_json(&s);
    }
}
