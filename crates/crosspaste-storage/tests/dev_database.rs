//! Repeats the queries the Kotlin DAOs ran on a copy of a real database and compares the
//! results (the phase 4 gate). It needs local data, so it is ignored by default:
//!
//! 1. Copy the development database (see "Development database" in `docs/rewrite/plan.md`).
//! 2. Run the Kotlin `checkDevDatabase` test in `tools/fixture-gen` on the copy, with
//!    `CROSSPASTE_DEV_DB`, `CROSSPASTE_DEV_DB_CHECK_OUT`, and `CROSSPASTE_DEV_APP_INSTANCE_ID`.
//! 3. With the same `CROSSPASTE_DEV_DB` and `CROSSPASTE_DEV_DB_CHECK_OUT`, run
//!    `cargo test -p crosspaste-storage --test dev_database -- --ignored --nocapture`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crosspaste_core::app_info::AppInfo;
use crosspaste_core::paste::search_content::{create_search_content, create_search_terms};
use crosspaste_core::paste::{PasteCollection, PasteItem, PasteType, reader};
use crosspaste_storage::Database;
use crosspaste_storage::paste::{PasteCursor, PasteSearch, SqlPasteDao, SqlPasteTagDao};
use crosspaste_storage::path::UserDataPathProvider;
use crosspaste_storage::sync::SqlSyncRuntimeInfoDao;
use serde_json::{Value, json};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

/// Copies the database with its WAL, if it has one, so uncheckpointed writes come along.
fn copy_database(from: &str, to: &std::path::Path) {
    std::fs::copy(from, to).unwrap();
    let wal = format!("{from}-wal");
    if std::path::Path::new(&wal).exists() {
        std::fs::copy(&wal, format!("{}-wal", to.display())).unwrap();
    }
}

fn sorted_by_id(mut values: Vec<Value>) -> Vec<Value> {
    values.sort_by_key(|v| v["id"].as_i64());
    values
}

fn strings(value: &Value) -> Vec<String> {
    serde_json::from_value(value.clone()).unwrap()
}

#[test]
#[ignore = "needs a local copy of a real database and the Kotlin output"]
fn queries_match_kotlin_on_the_dev_database() {
    let kotlin: Value =
        serde_json::from_str(&std::fs::read_to_string(env("CROSSPASTE_DEV_DB_CHECK_OUT")).unwrap())
            .unwrap();
    // Work on a copy: opening must not change the input.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crosspaste.db");
    copy_database(&env("CROSSPASTE_DEV_DB"), &path);
    let database = Arc::new(Database::open(&path).unwrap());
    let app_info = AppInfo {
        app_instance_id: kotlin["appInstanceId"].as_str().unwrap().into(),
        app_version: "1.0.0".into(),
        app_revision: "Unknown".into(),
        user_name: "user".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    report_search_content(&database);
    check_stored_json_round_trip(&database);
    // The check only reads; the storage root is never touched.
    let storage = Arc::new(UserDataPathProvider::new(dir.path().join("storage")));
    let dao = SqlPasteDao::new(app_info, database.clone(), storage);
    let tag_dao = SqlPasteTagDao::new(database);

    let tags: Vec<Value> = tag_dao
        .get_all_tags()
        .unwrap()
        .iter()
        .map(|t| json!({"id": t.id, "name": t.name, "color": t.color, "sortOrder": t.sort_order}))
        .collect();
    // Neither side orders ties (tags) or sources at all, so compare them sorted.
    assert_eq!(
        sorted_by_id(tags),
        sorted_by_id(kotlin["tags"].as_array().unwrap().clone())
    );
    assert_eq!(dao.get_active_count().unwrap(), kotlin["activeCount"]);
    assert_eq!(dao.get_size(true).unwrap(), kotlin["size"]);
    assert_eq!(dao.get_size(false).unwrap(), kotlin["taggedSize"]);
    assert_eq!(
        dao.get_min_paste_data_create_time().unwrap(),
        kotlin["minCreateTime"].as_i64()
    );
    let mut sources = dao.get_distinct_sources().unwrap();
    let mut kotlin_sources = strings(&kotlin["distinctSources"]);
    sources.sort();
    kotlin_sources.sort();
    assert_eq!(sources, kotlin_sources);

    // The item reader on every row: text and search text of the appear item and each
    // collection item.
    let rows = dao.get_paste_data_list(i64::MAX).unwrap();
    let create_time_by_id: HashMap<i64, i64> = rows.iter().map(|p| (p.id, p.create_time)).collect();
    let kotlin_rows = kotlin["reader"].as_array().unwrap();
    assert_eq!(rows.len(), kotlin_rows.len());
    let mut items_checked = 0;
    for kotlin_row in kotlin_rows {
        let id = kotlin_row["id"].as_i64().unwrap();
        let paste = rows.iter().find(|p| p.id == id).unwrap();
        let expected = kotlin_row["items"].as_array().unwrap();
        let items: Vec<&PasteItem> = paste.appear_items().collect();
        assert_eq!(items.len(), expected.len(), "row {id} items");
        for (item, expected) in items.into_iter().zip(expected) {
            assert_eq!(reader::get_text(item), expected["text"], "row {id} text");
            assert_eq!(
                reader::get_search_content(item).as_deref(),
                expected["searchContent"].as_str(),
                "row {id} search content"
            );
            items_checked += 1;
        }
    }
    println!("reader: {items_checked} items of {} rows match", rows.len());

    let (mut same_terms, mut term_divergences) = (0, Vec::new());
    for case in kotlin["searches"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let kotlin_terms = strings(&case["terms"]);
        let search = PasteSearch {
            search_terms: kotlin_terms.clone(),
            local: case["local"].as_bool(),
            paste_type_list: serde_json::from_value(case["types"].clone()).unwrap(),
            include_unknown_paste_type: false,
            sort: case["sort"].as_bool().unwrap(),
            tag: case["tag"].as_i64(),
            limit: case["limit"].as_i64().unwrap(),
        };

        // The DAO itself: non-FTS queries match Kotlin's order exactly; FTS queries add an `id`
        // tie-breaker for equal-timestamp rows (see docs/rewrite/divergences/data-and-storage.md).
        let results = dao.search_paste_data(&search).unwrap();
        let ids: Vec<i64> = results.iter().map(|p| p.id).collect();
        let kotlin_ids: Vec<i64> = serde_json::from_value(case["ids"].clone()).unwrap();
        if kotlin_terms.is_empty() {
            assert_eq!(ids, kotlin_ids, "{name}");
            let tags_of_first: Vec<Vec<i64>> = results
                .iter()
                .take(20)
                .map(|p| tag_dao.get_paste_tags(p.id).unwrap())
                .collect();
            assert_eq!(
                Value::from(tags_of_first),
                case["tagsOfFirst"],
                "{name} tags"
            );
        } else {
            check_fts_results_match_kotlin(
                &ids,
                &kotlin_ids,
                &create_time_by_id,
                search.sort,
                search.limit,
            )
            .unwrap_or_else(|err| panic!("{name}: {err}"));
            let kotlin_tags: Vec<Vec<i64>> =
                serde_json::from_value(case["tagsOfFirst"].clone()).unwrap();
            assert_eq!(
                kotlin_tags.len(),
                kotlin_ids.len().min(20),
                "{name} tags len"
            );
            for (id, expected_tags) in kotlin_ids.iter().take(20).zip(&kotlin_tags) {
                assert_eq!(
                    &tag_dao.get_paste_tags(*id).unwrap(),
                    expected_tags,
                    "{name} tags for row {id}"
                );
            }
        }

        // The terms a Rust search would use instead.
        if let Some(query) = case["query"].as_str() {
            let rust_terms = create_search_terms(query);
            if rust_terms == kotlin_terms {
                same_terms += 1;
            } else {
                let rust_ids: Vec<i64> = dao
                    .search_paste_data(&PasteSearch {
                        search_terms: rust_terms.clone(),
                        ..search
                    })
                    .unwrap()
                    .iter()
                    .map(|p| p.id)
                    .collect();
                term_divergences.push(format!(
                    "{name}: kotlin terms {kotlin_terms:?} -> {} rows, rust terms {rust_terms:?} -> {} rows",
                    kotlin_ids.len(),
                    rust_ids.len()
                ));
            }
        }
    }
    println!(
        "{} searches match; {same_terms} queries split the same way",
        kotlin["searches"].as_array().unwrap().len()
    );
    for divergence in &term_divergences {
        println!("search terms differ (CJK segmentation): {divergence}");
    }
}

/// How many stored text rows get the same search text from Rust as Kotlin wrote. Only
/// reported: CJK and Hangul segmentation differs by design. (URL rows also hold the page
/// title, which a later update adds.)
fn report_search_content(database: &Database) {
    let conn = database.connection();
    let mut statement = conn
        .prepare(
            "SELECT id, source, pasteAppearItem, pasteSearchContent FROM PasteDataEntity \
             WHERE pasteType = 0 AND pasteState = 1",
        )
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .unwrap();
    let (mut same, mut differ) = (0, Vec::new());
    for row in rows {
        let (id, source, item, stored) = row.unwrap();
        let text = match item.as_deref().and_then(PasteItem::from_stored_json) {
            Some(PasteItem::Text(item)) => item.text.to_lowercase(),
            _ => continue,
        };
        if Some(create_search_content(source.as_deref(), [text.as_str()])) == stored {
            same += 1;
        } else {
            differ.push(id);
        }
    }
    println!(
        "search text: {same} rows as Kotlin wrote them, {} differ (ids {differ:?})",
        differ.len()
    );
}

/// The guarded edits (`update_paste_content`, `update_paste_appear_item_if_unchanged`) compare
/// the stored JSON with the expected row serialized again, so every stored item and collection
/// must serialize back to exactly the text Kotlin wrote, or the row could never be edited.
fn check_stored_json_round_trip(database: &Database) {
    let conn = database.connection();
    let mut statement = conn
        .prepare("SELECT id, pasteAppearItem, pasteCollection FROM PasteDataEntity WHERE pasteState != -1")
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .unwrap();
    let mut checked = 0;
    for row in rows {
        let (id, item, collection) = row.unwrap();
        if let Some(item) = item {
            let decoded = PasteItem::from_stored_json(&item).unwrap();
            assert_eq!(decoded.to_stored_json(), item, "row {id} appear item");
        }
        let decoded = PasteCollection::from_stored_json(&collection).unwrap();
        assert_eq!(decoded.to_stored_json(), collection, "row {id} collection");
        checked += 1;
    }
    println!("stored JSON: {checked} rows serialize back to the stored text");
}

/// Reads every device of the dev copy through the DAO, and requires each stored host list to
/// serialize back to exactly its stored text (the DAO rewrites it on every change). Needs only
/// `CROSSPASTE_DEV_DB`.
#[test]
#[ignore = "needs a local copy of a real database"]
fn sync_runtime_infos_read_back_on_the_dev_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crosspaste.db");
    copy_database(&env("CROSSPASTE_DEV_DB"), &path);
    let database = Arc::new(Database::open(&path).unwrap());

    let stored: Vec<(String, String)> = {
        let conn = database.connection();
        let mut statement = conn
            .prepare(
                "SELECT appInstanceId, hostInfo FROM SyncRuntimeInfoEntity ORDER BY appInstanceId",
            )
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    // Rows can share a createTime, so pair them by id rather than by the DAO's order
    let mut devices = SqlSyncRuntimeInfoDao::new(database)
        .get_all_sync_runtime_infos()
        .unwrap();
    devices.sort_by(|a, b| a.app_instance_id.cmp(&b.app_instance_id));

    assert!(!devices.is_empty(), "the dev copy has no devices");
    assert_eq!(devices.len(), stored.len());
    for (device, (app_instance_id, host_info)) in devices.iter().zip(&stored) {
        assert_eq!(&device.app_instance_id, app_instance_id);
        // A row that fails to decode reads as `[]`, which only matches a stored `[]`
        assert_eq!(
            &serde_json::to_string(&device.host_info_list).unwrap(),
            host_info,
            "{app_instance_id}"
        );
    }
    println!("sync runtime infos: {} devices read back", devices.len());
}

/// Verifies that `(created_at_ms, id)` cursor pagination on both list and search (simple + FTS,
/// DESC + ASC) matches full queries with zero gaps, zero duplicates, and strict monotonic order
/// on a local copy of a real database. Needs only `CROSSPASTE_DEV_DB`.
#[test]
#[ignore = "needs a local copy of a real database"]
fn cursor_pagination_matches_full_queries_on_the_dev_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crosspaste.db");
    copy_database(&env("CROSSPASTE_DEV_DB"), &path);
    let database = Arc::new(Database::open(&path).unwrap());

    // Pick a real appInstanceId present in the dev database so `local: Some(true/false)` exercises
    // both branches cleanly.
    let app_instance_id: String = database
        .connection()
        .query_row(
            "SELECT appInstanceId FROM PasteDataEntity WHERE pasteState != -1 LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let app_info = AppInfo {
        app_instance_id,
        app_version: "1.0.0".into(),
        app_revision: "Unknown".into(),
        user_name: "user".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let storage = Arc::new(UserDataPathProvider::new(dir.path().join("storage")));
    let dao = SqlPasteDao::new(app_info, database.clone(), storage);

    // 1. Full list pagination across multiple page sizes.
    let full_list: Vec<(i64, i64)> = dao
        .get_paste_data_list(i64::MAX)
        .unwrap()
        .into_iter()
        .map(|p| (p.create_time, p.id))
        .collect();
    assert!(!full_list.is_empty(), "the dev database has no active rows");
    for window in full_list.windows(2) {
        assert!(
            window[0] > window[1],
            "list must be strictly descending by (create_time, id): {:?} vs {:?}",
            window[0],
            window[1]
        );
    }

    for page_size in [1, 7, 50, 200] {
        let mut paged = Vec::new();
        let mut cursor: Option<PasteCursor> = None;
        loop {
            let page = dao.get_paste_data_page(page_size, cursor).unwrap();
            assert!(page.items.len() <= page_size as usize);
            paged.extend(page.items.iter().map(|p| (p.create_time, p.id)));
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        assert_eq!(paged, full_list, "list page_size={page_size}");
        let unique_ids: HashSet<i64> = paged.iter().map(|&(_, id)| id).collect();
        assert_eq!(unique_ids.len(), full_list.len());
    }

    // 2. Sample real FTS search terms from the dev database.
    let sample_terms: Vec<String> = {
        let conn = database.connection();
        let mut stmt = conn
            .prepare(
                "SELECT pasteSearchContent FROM PasteDataEntity \
                 WHERE pasteState != -1 AND pasteSearchContent != '' \
                 ORDER BY createTime DESC, id DESC LIMIT 200",
            )
            .unwrap();
        let contents: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let mut picked = Vec::new();
        for content in contents {
            for token in content.split_whitespace() {
                if token.len() >= 3
                    && token.is_ascii()
                    && token.chars().all(|c| c.is_ascii_alphanumeric())
                    && !picked.contains(&token.to_string())
                {
                    picked.push(token.to_string());
                    break;
                }
            }
            if picked.len() >= 5 {
                break;
            }
        }
        picked
    };
    assert!(
        !sample_terms.is_empty(),
        "expected at least one ASCII search term in the dev database"
    );

    let mut search_cases = vec![
        PasteSearch::new(Vec::new(), i64::MAX),
        PasteSearch {
            sort: false,
            ..PasteSearch::new(Vec::new(), i64::MAX)
        },
        PasteSearch {
            local: Some(true),
            paste_type_list: vec![PasteType::TEXT.code],
            ..PasteSearch::new(Vec::new(), i64::MAX)
        },
    ];
    for term in &sample_terms {
        search_cases.push(PasteSearch::new(vec![term.clone()], i64::MAX));
        search_cases.push(PasteSearch {
            sort: false,
            ..PasteSearch::new(vec![term.clone()], i64::MAX)
        });
    }

    for (idx, base) in search_cases.iter().enumerate() {
        let expected: Vec<(i64, i64)> = dao
            .search_paste_data(base)
            .unwrap()
            .into_iter()
            .map(|p| (p.create_time, p.id))
            .collect();
        for window in expected.windows(2) {
            if base.sort {
                assert!(window[0] > window[1], "case {idx} DESC order violated");
            } else {
                assert!(window[0] < window[1], "case {idx} ASC order violated");
            }
        }

        for page_size in [1, 7, 50] {
            let query = PasteSearch {
                limit: page_size,
                ..base.clone()
            };
            let mut paged = Vec::new();
            let mut cursor = None;
            loop {
                let page = dao.search_paste_data_page(&query, cursor).unwrap();
                assert!(page.items.len() <= page_size as usize);
                paged.extend(page.items.iter().map(|p| (p.create_time, p.id)));
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            assert_eq!(
                paged, expected,
                "search case {idx} (terms={:?}, sort={}) page_size={page_size}",
                base.search_terms, base.sort
            );
            let unique_ids: HashSet<i64> = paged.iter().map(|&(_, id)| id).collect();
            assert_eq!(unique_ids.len(), expected.len());
        }
    }

    println!(
        "cursor pagination verified on dev database: {} total active rows, {} FTS terms ({:?})",
        full_list.len(),
        sample_terms.len(),
        sample_terms
    );
}

/// Compares Rust and Kotlin FTS search results while allowing equal-`createTime` ordering
/// differences introduced by Rust's deterministic `(createTime, id)` tie-breaker.
///
/// - Both result lists must have the same length and identical `createTime` sequence.
/// - Rust results must be strictly monotonic by `(createTime, id)` in `sort_desc` order.
/// - Every `createTime` group must contain the exact same set of IDs on both sides, except the
///   final group when `limit` was reached (where `LIMIT` may split a tied timestamp group
///   differently across implementations).
fn check_fts_results_match_kotlin(
    rust_ids: &[i64],
    kotlin_ids: &[i64],
    create_time_by_id: &HashMap<i64, i64>,
    sort_desc: bool,
    limit: i64,
) -> Result<(), String> {
    if rust_ids.len() != kotlin_ids.len() {
        return Err(format!(
            "result length mismatch: rust={} kotlin={}",
            rust_ids.len(),
            kotlin_ids.len()
        ));
    }

    let mut rust_pairs = Vec::with_capacity(rust_ids.len());
    for &id in rust_ids {
        let ts = *create_time_by_id
            .get(&id)
            .ok_or_else(|| format!("rust id {id} missing from create_time_by_id"))?;
        rust_pairs.push((ts, id));
    }
    for window in rust_pairs.windows(2) {
        let ordered = if sort_desc {
            window[0] > window[1]
        } else {
            window[0] < window[1]
        };
        if !ordered {
            return Err(format!(
                "rust results not strictly ordered (sort_desc={sort_desc}): {:?} before {:?}",
                window[0], window[1]
            ));
        }
    }

    let mut kotlin_pairs = Vec::with_capacity(kotlin_ids.len());
    for &id in kotlin_ids {
        let ts = *create_time_by_id
            .get(&id)
            .ok_or_else(|| format!("kotlin id {id} missing from create_time_by_id"))?;
        kotlin_pairs.push((ts, id));
    }

    let rust_times: Vec<i64> = rust_pairs.iter().map(|&(ts, _)| ts).collect();
    let kotlin_times: Vec<i64> = kotlin_pairs.iter().map(|&(ts, _)| ts).collect();
    if rust_times != kotlin_times {
        return Err(format!(
            "timestamp sequence mismatch: rust={rust_times:?} kotlin={kotlin_times:?}"
        ));
    }

    let hit_limit = i64::try_from(rust_ids.len()).is_ok_and(|len| len == limit);
    let boundary_ts = hit_limit.then(|| rust_times.last().copied()).flatten();

    let mut idx = 0;
    while idx < rust_pairs.len() {
        let ts = rust_pairs[idx].0;
        let start = idx;
        while idx < rust_pairs.len() && rust_pairs[idx].0 == ts {
            idx += 1;
        }
        if boundary_ts == Some(ts) && idx == rust_pairs.len() {
            // `LIMIT` cut inside (or at the end of) this tied timestamp group; counts and
            // timestamps already match, and Rust's `(createTime, id)` order was verified above.
            continue;
        }
        let rust_group: HashSet<i64> = rust_pairs[start..idx].iter().map(|&(_, id)| id).collect();
        let kotlin_group: HashSet<i64> =
            kotlin_pairs[start..idx].iter().map(|&(_, id)| id).collect();
        if rust_group != kotlin_group {
            return Err(format!(
                "id set mismatch at createTime={ts}: rust={rust_group:?} kotlin={kotlin_group:?}"
            ));
        }
    }

    Ok(())
}

#[test]
fn fts_kotlin_comparator_accepts_same_timestamp_reordering_and_limit_ties() {
    let times = HashMap::from([(1, 1000), (2, 1000), (3, 1000), (10, 2000)]);

    // Equal-timestamp group reordered (`[1, 2]` in Kotlin vs `[2, 1]` in Rust).
    assert!(check_fts_results_match_kotlin(&[10, 2, 1], &[10, 1, 2], &times, true, 10).is_ok());
    assert!(check_fts_results_match_kotlin(&[1, 2, 10], &[2, 1, 10], &times, false, 10).is_ok());

    // `LIMIT` cuts inside the equal-timestamp group at 1000: Kotlin picked `{1, 2}`, Rust picked `{3, 2}`.
    assert!(check_fts_results_match_kotlin(&[10, 3, 2], &[10, 1, 2], &times, true, 3).is_ok());

    // Without hitting `LIMIT`, different IDs in the same timestamp group must fail.
    assert!(check_fts_results_match_kotlin(&[10, 3, 2], &[10, 1, 2], &times, true, 10).is_err());

    // A non-boundary timestamp group mismatch must fail even when `LIMIT` is hit.
    let times_two_groups = HashMap::from([(1, 1000), (2, 2000), (3, 2000)]);
    assert!(check_fts_results_match_kotlin(&[3, 1], &[2, 1], &times_two_groups, true, 2).is_err());

    // Rust results violating `(createTime, id)` tie-breaker must fail.
    assert!(check_fts_results_match_kotlin(&[10, 1, 2], &[10, 1, 2], &times, true, 10).is_err());
}
