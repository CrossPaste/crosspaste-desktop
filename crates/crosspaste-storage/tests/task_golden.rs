//! Task extra infos must decode and re-encode as Kotlin's `SharedJsonUtils.JSON` does
//! (`tests/fixtures/kotlin_task_golden.json`, from the Kotlin `generateTask` fixture test; see
//! "Golden fixtures" in `docs/rewrite/golden-fixtures.md`).

use crosspaste_storage::task::PasteTaskExtraInfo;
use serde_json::Value;

#[test]
fn extra_infos_match_kotlin() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/kotlin_task_golden.json")).unwrap();
    let cases = fixture["extraInfos"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let input = case["input"].as_str().unwrap();
        let decoded = PasteTaskExtraInfo::from_json(input)
            .unwrap_or_else(|e| panic!("{name}: decode failed: {e}"));
        assert_eq!(
            decoded.to_json(),
            case["output"].as_str().unwrap(),
            "{name}"
        );
    }
}

#[test]
fn an_unknown_type_does_not_decode() {
    assert!(PasteTaskExtraInfo::from_json(r#"{"type":"htmlToImage"}"#).is_err());
    assert!(PasteTaskExtraInfo::from_json(r#"{"executionHistories":[]}"#).is_err());
}
