use std::collections::HashSet;

use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, paste_state};
use rusqlite::params;

use super::super::test_support::text_paste;
use super::super::{PasteCursor, PasteSearch, SqlPasteDao};
use super::{Fixture, all, fixture, terms};

#[test]
fn search_without_terms_lists_everything() {
    let f = fixture();
    for text in ["apple", "banana", "cherry"] {
        f.insert_text(text);
    }
    assert_eq!(f.search(all(100)).len(), 3);
    assert_eq!(f.search(all(2)).len(), 2);
    assert_eq!(f.dao.get_paste_data_list(2).unwrap().len(), 2);
    assert_eq!(f.dao.get_active_count().unwrap(), 3);
}

#[test]
fn search_orders_by_create_time_in_the_requested_direction() {
    let f = fixture();
    let older = f.insert_at("older", 1_000);
    let middle1 = f.insert_at("middle1", 2_000);
    let middle2 = f.insert_at("middle2", 2_000);
    let newest = f.insert_at("newest", 3_000);
    let deleted = f.insert_at("deleted", 4_000);
    f.dao
        .update_paste_state(deleted, paste_state::DELETED)
        .unwrap();

    // Newest first, with the larger id breaking ties
    assert_eq!(f.search(all(2)), [newest, middle2]);
    assert_eq!(f.search(all(10)), [newest, middle2, middle1, older]);
    // Oldest first, with the smaller id breaking ties
    let asc = |limit| PasteSearch {
        sort: false,
        ..all(limit)
    };
    assert_eq!(f.search(asc(2)), [older, middle1]);
    assert_eq!(f.search(asc(10)), [older, middle1, middle2, newest]);
    assert_eq!(f.dao.get_paste_data_list(10).unwrap()[0].id, newest);
}

#[test]
fn search_with_terms_orders_both_ways() {
    let f = fixture();
    let old = f.insert_at("common old", 1_000);
    let new = f.insert_at("common new", 2_000);
    assert_eq!(f.search(terms(&["common"])), [new, old]);
    assert_eq!(
        f.search(PasteSearch {
            sort: false,
            ..terms(&["common"])
        }),
        [old, new]
    );
    // Terms match word prefixes, and all of them must match.
    assert_eq!(f.search(terms(&["comm", "ne"])), [new]);
}

#[test]
fn search_treats_punctuation_in_terms_as_literals() {
    let f = fixture();
    let id = f.insert_text("mail foo@bar.com today");
    f.insert_text("unrelated note");

    for term in [
        "bar.com", "don't", "c++", "foo@bar", "3.14", "a-b", "say\"hi",
    ] {
        f.dao.search_paste_data(&terms(&[term])).unwrap();
    }
    assert_eq!(f.search(terms(&["bar.com"])), [id]);
}

#[test]
fn search_filters_by_tag_type_and_device() {
    let f = fixture();
    // Distinct times: a term search orders by createTime alone, as in Kotlin.
    let tagged = f.insert_at("tagged item", 1_000);
    let text = f.insert_at("normal item", 2_000);
    let url_item = create::url(Vec::new(), "https://example.com", None);
    let url = f.insert(PasteData {
        paste_type: PasteType::URL.code,
        size: url_item.size,
        hash: url_item.hash.clone(),
        paste_appear_item: Some(PasteItem::Url(url_item)),
        ..text_paste("")
    });
    let remote = f.insert(PasteData {
        app_instance_id: "other-device".into(),
        remote: true,
        ..text_paste("remote item")
    });
    let tag = f.tags.create_paste_tag("Favorite", 0xFF007AFF).unwrap();
    f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

    assert_eq!(
        f.search(PasteSearch {
            tag: Some(tag),
            ..all(100)
        }),
        [tagged]
    );
    assert_eq!(
        f.search(PasteSearch {
            paste_type_list: vec![PasteType::URL.code],
            ..all(100)
        }),
        [url]
    );
    assert_eq!(
        f.search(PasteSearch {
            paste_type_list: vec![PasteType::URL.code, PasteType::TEXT.code],
            ..all(100)
        })
        .len(),
        4
    );
    assert_eq!(
        f.search(PasteSearch {
            local: Some(false),
            ..all(100)
        }),
        [remote]
    );
    assert_eq!(
        f.search(PasteSearch {
            local: Some(true),
            tag: Some(tag),
            ..terms(&["item"])
        }),
        [tagged]
    );
    assert_eq!(
        f.search(PasteSearch {
            local: Some(true),
            ..terms(&["item"])
        }),
        [text, tagged]
    );
}

#[test]
fn sizes_and_times() {
    let f = fixture();
    assert_eq!(f.dao.get_size(true).unwrap(), 0);
    assert_eq!(f.dao.get_min_paste_data_create_time().unwrap(), None);

    let old = text_paste("old");
    let new = text_paste("newer");
    let old_id = f.insert(PasteData {
        create_time: 1_000,
        ..old.clone()
    });
    f.insert(PasteData {
        create_time: 5_000,
        ..new.clone()
    });
    let tag = f.tags.create_paste_tag("Favorite", 0xFF007AFF).unwrap();
    f.tags.switch_pin_paste_tag(old_id, tag).unwrap();

    assert_eq!(f.dao.get_size(true).unwrap(), old.size + new.size);
    assert_eq!(f.dao.get_size(false).unwrap(), old.size);
    assert_eq!(f.dao.get_min_paste_data_create_time().unwrap(), Some(1_000));
    assert_eq!(f.dao.get_size_by_time_less_than(3_000).unwrap(), old.size);
}

#[test]
fn deleting_a_tag_unlinks_its_pastes_so_cleanup_can_reclaim_them() {
    let f = fixture();
    let paste = text_paste("hello world");
    let id = f.insert(paste.clone());
    let tag = f.tags.create_paste_tag("to_delete", 0xFF0000).unwrap();
    f.tags.switch_pin_paste_tag(id, tag).unwrap();
    f.tags.delete_paste_tag(tag).unwrap();
    assert_eq!(f.dao.get_size(false).unwrap(), 0);

    f.dao
        .mark_delete_by_clean_time(paste.create_time + 1, None)
        .unwrap();
    assert_eq!(f.dao.get_no_delete_paste_data(id).unwrap(), None);
}

#[test]
fn clean_time_is_where_untagged_sizes_add_up() {
    let f = fixture();
    assert_eq!(f.dao.find_clean_time_by_cumulative_size(1).unwrap(), None);
    // Each "abcd" is 4 bytes.
    let tagged = f.insert_at("abcd", 500);
    f.insert_at("abcd", 1_000);
    f.insert_at("abcd", 2_000);
    f.insert_at("abcd", 2_000);
    let tag = f.tags.create_paste_tag("keep", 0).unwrap();
    f.tags.switch_pin_paste_tag(tagged, tag).unwrap();

    assert_eq!(
        f.dao.find_clean_time_by_cumulative_size(4).unwrap(),
        Some(1_000)
    );
    assert_eq!(
        f.dao.find_clean_time_by_cumulative_size(5).unwrap(),
        Some(2_000)
    );
    assert_eq!(f.dao.find_clean_time_by_cumulative_size(13).unwrap(), None);
}

#[test]
fn sources() {
    let f = fixture();
    let chrome = f.insert(PasteData {
        source: Some("Chrome".into()),
        ..text_paste("a")
    });
    f.insert(PasteData {
        source: Some("Remote App".into()),
        app_instance_id: "other".into(),
        ..text_paste("b")
    });
    f.insert_text("c");

    let ids: Vec<i64> = f
        .dao
        .search_by_source("Chrome")
        .unwrap()
        .iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids, [chrome]);
    assert!(f.dao.search_by_source("Nope").unwrap().is_empty());
    assert_eq!(f.dao.get_distinct_sources().unwrap(), ["Chrome"]);
}

/// Kotlin `PasteDaoTest`: "FTS is rebuilt only when the search content changes".
#[test]
fn fts_is_rebuilt_only_when_the_search_content_changes() {
    let f = fixture();
    let id = f.insert_text("original words");
    let changes_of = |run: &dyn Fn()| {
        let before = f.total_changes();
        run();
        f.total_changes() - before
    };
    let set_search_content = |content: &str| {
        f.database
            .connection()
            .execute(
                "UPDATE PasteDataEntity SET pasteSearchContent = ? WHERE id = ?",
                params![content, id],
            )
            .unwrap();
    };

    assert_eq!(changes_of(&|| f.dao.update_create_time(id).unwrap()), 1);
    assert_eq!(
        changes_of(&|| f.dao.update_paste_state(id, paste_state::LOADED).unwrap()),
        1
    );
    assert_eq!(f.search(terms(&["original"])), [id]);

    assert!(changes_of(&|| set_search_content("replaced words")) > 1);
    assert!(f.search(terms(&["original"])).is_empty());
    assert_eq!(f.search(terms(&["replaced"])), [id]);

    // Updating with the identical content does not rebuild the FTS row
    assert_eq!(changes_of(&|| set_search_content("replaced words")), 1);
    assert_eq!(f.search(terms(&["replaced"])), [id]);
}

fn insert_text_at(f: &Fixture, text: &str, create_time: i64, local: bool) -> i64 {
    let mut paste = text_paste(text);
    paste.create_time = create_time;
    if !local {
        paste.app_instance_id = "peer-device".into();
        paste.remote = true;
    }
    f.insert(paste)
}

fn collect_list_pages(dao: &SqlPasteDao, page_size: i64) -> Vec<i64> {
    let mut collected = Vec::new();
    let mut cursor = None;
    loop {
        let page = dao.get_paste_data_page(page_size, cursor).unwrap();
        assert!(page.items.len() <= page_size as usize);
        for item in &page.items {
            collected.push(item.id);
        }
        match page.next_cursor {
            Some(next) => {
                assert_eq!(
                    next,
                    PasteCursor::from_paste(page.items.last().unwrap()),
                    "next_cursor must match the last item of the page"
                );
                cursor = Some(next);
            }
            None => break,
        }
    }
    collected
}

fn collect_search_pages(dao: &SqlPasteDao, base: &PasteSearch, page_size: i64) -> Vec<i64> {
    let mut collected = Vec::new();
    let mut cursor = None;
    let query = PasteSearch {
        limit: page_size,
        ..base.clone()
    };
    loop {
        let page = dao.search_paste_data_page(&query, cursor).unwrap();
        assert!(page.items.len() <= page_size as usize);
        for item in &page.items {
            collected.push(item.id);
        }
        match page.next_cursor {
            Some(next) => {
                assert_eq!(
                    next,
                    PasteCursor::from_paste(page.items.last().unwrap()),
                    "next_cursor must match the last item of the page"
                );
                cursor = Some(next);
            }
            None => break,
        }
    }
    collected
}

#[test]
fn list_page_breaks_same_timestamp_ties_and_paginates_without_gaps_or_duplicates() {
    let f = fixture();
    let a1 = insert_text_at(&f, "t1000 a", 1_000, true);
    let a2 = insert_text_at(&f, "t1000 b", 1_000, true);
    let a3 = insert_text_at(&f, "t1000 c", 1_000, true);
    let a4 = insert_text_at(&f, "t1000 d", 1_000, true);
    let b1 = insert_text_at(&f, "t2000 a", 2_000, true);
    let b2 = insert_text_at(&f, "t2000 b", 2_000, true);
    let b3 = insert_text_at(&f, "t2000 c", 2_000, true);
    let c1 = insert_text_at(&f, "t3000 a", 3_000, true);
    let c2 = insert_text_at(&f, "t3000 b", 3_000, true);
    let deleted = insert_text_at(&f, "deleted", 2_000, true);
    f.dao.mark_delete_paste_data(deleted).unwrap();

    let expected = vec![c2, c1, b3, b2, b1, a4, a3, a2, a1];
    let full_ids: Vec<i64> = f
        .dao
        .get_paste_data_list(i64::MAX)
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(full_ids, expected);

    for page_size in [1, 2, 3, 4, 9, 20] {
        let paged = collect_list_pages(&f.dao, page_size);
        assert_eq!(paged, expected, "page_size={page_size}");
        let unique: HashSet<i64> = paged.iter().copied().collect();
        assert_eq!(unique.len(), expected.len(), "no duplicates");
    }

    // Exact multiple (9 rows, page_size=3): 3rd page must have next_cursor == None.
    let p1 = f.dao.get_paste_data_page(3, None).unwrap();
    let p2 = f.dao.get_paste_data_page(3, p1.next_cursor).unwrap();
    let p3 = f.dao.get_paste_data_page(3, p2.next_cursor).unwrap();
    assert_eq!(p3.items.len(), 3);
    assert_eq!(p3.next_cursor, None);

    // Non-positive limit returns an empty page without error.
    for limit in [0, -1] {
        let empty = f.dao.get_paste_data_page(limit, None).unwrap();
        assert!(empty.items.is_empty());
        assert_eq!(empty.next_cursor, None);
    }
}

#[test]
fn fts_search_breaks_same_timestamp_ties_by_id_in_both_directions() {
    let f = fixture();
    let id1 = insert_text_at(&f, "cursor alpha one", 5_000, true);
    let id2 = insert_text_at(&f, "cursor alpha two", 5_000, true);
    let id3 = insert_text_at(&f, "cursor alpha three", 5_000, true);
    let id4 = insert_text_at(&f, "cursor alpha four", 5_000, true);
    let deleted = insert_text_at(&f, "cursor alpha deleted", 5_000, true);
    f.dao.mark_delete_paste_data(deleted).unwrap();
    insert_text_at(&f, "unrelated beta", 5_000, true);

    let desc: Vec<i64> = f
        .dao
        .search_paste_data(&PasteSearch {
            limit: 10,
            ..terms(&["cursor", "alpha"])
        })
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(desc, vec![id4, id3, id2, id1]);

    let asc: Vec<i64> = f
        .dao
        .search_paste_data(&PasteSearch {
            sort: false,
            limit: 10,
            ..terms(&["cursor", "alpha"])
        })
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(asc, vec![id1, id2, id3, id4]);
}

#[test]
fn search_page_paginates_simple_and_fts_in_both_directions_with_filters() {
    let f = fixture();
    let tag = f.tags.create_paste_tag("pinned", 0x00AAFF).unwrap();

    let l1 = insert_text_at(&f, "needle local one", 1_000, true);
    let l2 = insert_text_at(&f, "needle local two", 1_000, true);
    let r1 = insert_text_at(&f, "needle remote one", 1_000, false);
    let l3 = insert_text_at(&f, "needle local three", 2_000, true);
    let l4 = insert_text_at(&f, "needle local four", 2_000, true);
    let r2 = insert_text_at(&f, "needle remote two", 2_000, false);
    let l5 = insert_text_at(&f, "other local five", 3_000, true);
    // Non-TEXT row that is also local, tagged, and matches "needle" so type filtering is
    // genuinely exercised on both simple and FTS pagination.
    let u1 = {
        let mut url_paste = text_paste("needle local url");
        url_paste.paste_type = PasteType::URL.code;
        url_paste.create_time = 2_000;
        f.insert(url_paste)
    };
    for id in [l1, l2, l4, r1, u1] {
        f.tags.switch_pin_paste_tag(id, tag).unwrap();
    }
    let _ = (l3, l5);

    let local_tagged_all_types = PasteSearch {
        local: Some(true),
        tag: Some(tag),
        ..PasteSearch::new(Vec::new(), i64::MAX)
    };
    let local_tagged_text_simple = PasteSearch {
        local: Some(true),
        paste_type_list: vec![PasteType::TEXT.code],
        tag: Some(tag),
        ..PasteSearch::new(Vec::new(), i64::MAX)
    };
    let local_tagged_text_fts_desc = PasteSearch {
        local: Some(true),
        paste_type_list: vec![PasteType::TEXT.code],
        tag: Some(tag),
        limit: i64::MAX,
        ..terms(&["needle"])
    };
    let local_tagged_text_fts_asc = PasteSearch {
        sort: false,
        ..local_tagged_text_fts_desc.clone()
    };
    let remote_only_desc = PasteSearch {
        local: Some(false),
        ..PasteSearch::new(Vec::new(), i64::MAX)
    };
    let remote_only_fts_asc = PasteSearch {
        local: Some(false),
        sort: false,
        limit: i64::MAX,
        ..terms(&["needle"])
    };

    let cases = [
        PasteSearch::new(Vec::new(), i64::MAX),
        PasteSearch {
            sort: false,
            ..PasteSearch::new(Vec::new(), i64::MAX)
        },
        local_tagged_all_types.clone(),
        local_tagged_text_simple.clone(),
        PasteSearch {
            limit: i64::MAX,
            ..terms(&["needle"])
        },
        PasteSearch {
            sort: false,
            limit: i64::MAX,
            ..terms(&["needle"])
        },
        local_tagged_text_fts_desc.clone(),
        local_tagged_text_fts_asc.clone(),
        remote_only_desc.clone(),
        remote_only_fts_asc.clone(),
    ];

    for (case_idx, base) in cases.iter().enumerate() {
        let expected: Vec<i64> = f
            .dao
            .search_paste_data(base)
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert!(!expected.is_empty(), "case {case_idx} should match rows");
        for page_size in [1, 2, 3, 10] {
            let paged = collect_search_pages(&f.dao, base, page_size);
            assert_eq!(
                paged, expected,
                "case={case_idx} page_size={page_size} sort={}",
                base.sort
            );
            let unique: HashSet<i64> = paged.iter().copied().collect();
            assert_eq!(unique.len(), expected.len());
        }
    }

    // Without type filter, the tagged URL row `u1` is included; with `TEXT` filter it is
    // excluded on both simple and FTS pagination.
    assert_eq!(
        collect_search_pages(&f.dao, &local_tagged_all_types, 1),
        vec![u1, l4, l2, l1]
    );
    assert_eq!(
        collect_search_pages(&f.dao, &local_tagged_text_simple, 1),
        vec![l4, l2, l1]
    );
    assert_eq!(
        collect_search_pages(&f.dao, &local_tagged_text_fts_desc, 1),
        vec![l4, l2, l1]
    );
    assert_eq!(
        collect_search_pages(&f.dao, &local_tagged_text_fts_asc, 1),
        vec![l1, l2, l4]
    );
    // Remote-only (`local: Some(false)`) excludes all local rows in both simple and FTS paths.
    assert_eq!(
        collect_search_pages(&f.dao, &remote_only_desc, 1),
        vec![r2, r1]
    );
    assert_eq!(
        collect_search_pages(&f.dao, &remote_only_fts_asc, 1),
        vec![r1, r2]
    );

    let empty = f
        .dao
        .search_paste_data_page(
            &PasteSearch {
                limit: 0,
                ..terms(&["needle"])
            },
            None,
        )
        .unwrap();
    assert!(empty.items.is_empty());
    assert_eq!(empty.next_cursor, None);
}

#[test]
fn cursor_list_query_uses_active_create_time_index() {
    let f = fixture();
    let conn = f.database.connection();
    let plan: String = conn
        .query_row(
            "EXPLAIN QUERY PLAN \
             SELECT * FROM PasteDataEntity \
             WHERE pasteState != -1 AND (createTime, id) < (?1, ?2) \
             ORDER BY createTime DESC, id DESC LIMIT ?3",
            params![10_000_i64, 50_i64, 21_i64],
            |row| row.get(3),
        )
        .unwrap();
    assert!(
        plan.contains("IdxPasteDataActiveCreateTime"),
        "expected IdxPasteDataActiveCreateTime in plan: {plan}"
    );
    assert!(
        !plan.contains("TEMP B-TREE"),
        "cursor list query should not require a temp B-tree sort: {plan}"
    );
}

#[test]
fn cumulative_size_scan_uses_consistent_snapshot_across_batches() {
    use std::sync::Arc;

    use crate::Database;
    use crate::paste::paste_dao::test_support::unused_storage;

    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join(crate::DB_NAME);
    let database = Arc::new(Database::open(&db_path).unwrap());
    let app_info = crosspaste_core::app_info::AppInfo {
        app_instance_id: "local".into(),
        app_version: "1.0.0".into(),
        app_revision: "abc".into(),
        user_name: "testUser".into(),
        pairing_version: None,
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    };
    let dao = SqlPasteDao::new(app_info, database.clone(), unused_storage());

    // Seed 501 LOADED untagged rows (size 1 each, total 501) so the scan spans two 500-row
    // batches; `target_size = 502` must never be reached.
    let first_id = {
        let mut conn = database.write_connection();
        let tx = crate::database::immediate(&mut conn).unwrap();
        let mut first = 0_i64;
        for i in 1..=501_i64 {
            tx.execute(
                "INSERT INTO PasteDataEntity(appInstanceId, favorite, pasteAppearItem, pasteCollection, pasteType, source, size, hash, createTime, pasteSearchContent, pasteState, remote, pasteUuid)
                 VALUES ('local', 0, NULL, '[]', 0, NULL, 1, ?1, ?2, '', 1, 0, ?3)",
                params![format!("h-{i}"), i, format!("uuid-batch-{i}")],
            )
            .unwrap();
            if i == 1 {
                first = tx.last_insert_rowid();
            }
        }
        tx.commit().unwrap();
        first
    };

    let mut batches = 0usize;
    let boundary = dao
        .find_clean_cursor_by_cumulative_size_with_hook(502, "pasteState = 1", |batch_index| {
            batches += 1;
            if batch_index == 0 {
                // Move the already-scanned oldest row past the batch cursor before batch 1 runs.
                database
                    .write_connection()
                    .execute(
                        "UPDATE PasteDataEntity SET createTime = 1000 WHERE id = ?1",
                        [first_id],
                    )
                    .unwrap();
            }
        })
        .unwrap();

    assert_eq!(batches, 2);
    assert_eq!(
        boundary, None,
        "moving an already-counted row past the cursor between batches must not double-count it"
    );
}
