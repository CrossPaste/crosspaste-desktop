use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;

fn sample_card(id: i64, preview: &str) -> PasteCardViewModel {
    PasteCardViewModel {
        id,
        created_at_ms: id * 1000,
        kind: PasteKind::Text,
        preview: preview.to_owned(),
        title: None,
        source_app: Some("Terminal".into()),
        source_icon_path: None,
        thumbnail_path: None,
        color_argb: None,
        file_count: None,
        char_count: Some(preview.chars().count() as u32),
        url_title: None,
        url_raw: None,
        primary_file_name: None,
        primary_file_path: None,
        external_folder_name: None,
        is_ref_files: false,
        image_width: None,
        image_height: None,
        rich_background_argb: None,
        rich_preview_html: None,
        rich_preview_rtf: None,
        size_bytes: preview.len() as i64,
        favorite: false,
        is_remote: false,
        is_loading: false,
        cloud_original_pending: false,
    }
}

struct MockSub {
    queries: Arc<Mutex<Vec<HistoryQuery>>>,
    cancelled: Arc<AtomicBool>,
}

impl HistorySubscription for MockSub {
    fn set_query(&self, query: HistoryQuery) {
        self.queries.lock().unwrap().push(query);
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

struct MockHost {
    queries: Arc<Mutex<Vec<HistoryQuery>>>,
    cancelled: Arc<AtomicBool>,
    listener: Mutex<Option<Arc<dyn HistoryListener>>>,
    rows: Mutex<Vec<PasteCardViewModel>>,
}

impl MockHost {
    fn new() -> Self {
        Self {
            queries: Arc::new(Mutex::new(Vec::new())),
            cancelled: Arc::new(AtomicBool::new(false)),
            listener: Mutex::new(None),
            rows: Mutex::new(Vec::new()),
        }
    }

    fn set_rows(&self, rows: Vec<PasteCardViewModel>) {
        *self.rows.lock().unwrap() = rows;
    }

    fn emit(&self, snapshot: HistorySnapshot) {
        if let Some(listener) = self.listener.lock().unwrap().as_ref() {
            listener.on_snapshot(snapshot);
        }
    }

    fn last_query(&self) -> HistoryQuery {
        self.queries.lock().unwrap().last().cloned().unwrap()
    }
}

impl HistoryHost for MockHost {
    fn subscribe_history(
        &self,
        initial_query: HistoryQuery,
        listener: Arc<dyn HistoryListener>,
    ) -> Result<Box<dyn HistorySubscription>, UiError> {
        self.queries.lock().unwrap().push(initial_query);
        *self.listener.lock().unwrap() = Some(listener);
        Ok(Box::new(MockSub {
            queries: self.queries.clone(),
            cancelled: self.cancelled.clone(),
        }))
    }

    fn query_history_page(&self, query: HistoryQuery) -> Result<HistorySnapshot, UiError> {
        let rows = self.rows.lock().unwrap();
        let filtered: Vec<PasteCardViewModel> = rows
            .iter()
            .filter(|item| match query.after {
                Some(cursor) => {
                    item.created_at_ms < cursor.created_at_ms
                        || (item.created_at_ms == cursor.created_at_ms && item.id < cursor.id)
                }
                None => true,
            })
            .cloned()
            .collect();
        let limit = query.limit as usize;
        let has_more = filtered.len() > limit;
        let page_items: Vec<PasteCardViewModel> = filtered.into_iter().take(limit).collect();
        let next_cursor = if has_more {
            page_items.last().map(|item| HistoryCursor {
                created_at_ms: item.created_at_ms,
                id: item.id,
            })
        } else {
            None
        };
        Ok(HistorySnapshot {
            revision: 1,
            query_generation: query.generation,
            items: page_items,
            next_cursor,
            has_more,
        })
    }
}

#[test]
fn discards_stale_generation_and_preserves_selection_by_stable_id() {
    let host = MockHost::new();
    let wakeups = Arc::new(AtomicUsize::new(0));
    let wakeups_cb = wakeups.clone();
    let mut store = HistoryStore::new(50);

    store
        .attach(&host, move || {
            wakeups_cb.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
    assert_eq!(store.generation(), 1);

    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: vec![sample_card(10, "first")],
        next_cursor: None,
        has_more: false,
    });
    host.emit(HistorySnapshot {
        revision: 2,
        query_generation: 1,
        items: vec![sample_card(20, "newest"), sample_card(10, "first")],
        next_cursor: None,
        has_more: false,
    });
    assert_eq!(wakeups.load(Ordering::SeqCst), 1);
    assert!(store.drain_mailbox());
    assert_eq!(store.items().len(), 2);
    assert_eq!(store.selected_id(), Some(20));

    assert!(store.select_id(10));
    host.emit(HistorySnapshot {
        revision: 3,
        query_generation: 1,
        items: vec![
            sample_card(30, "brand new"),
            sample_card(20, "newest"),
            sample_card(10, "first"),
        ],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.selected_id(), Some(10));

    store.set_search_text("hello".into());
    assert_eq!(store.generation(), 2);
    assert!(!store.apply_snapshot(HistorySnapshot {
        revision: 4,
        query_generation: 1,
        items: vec![sample_card(99, "stale")],
        next_cursor: None,
        has_more: false,
    }));
    assert_eq!(store.items().len(), 3);
}

#[test]
fn typing_immediately_blocks_paste_and_load_more_before_debounce_fires() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(2);
    store.attach(&host, || {}).unwrap();

    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: vec![sample_card(4, "four"), sample_card(3, "three")],
        next_cursor: Some(HistoryCursor {
            created_at_ms: 3000,
            id: 3,
        }),
        has_more: true,
    }));
    assert_eq!(store.selected_paste_id_for_action(), Some(4));
    assert!(store.has_more());

    store.set_pending_search_text("rust".into());
    assert!(!store.is_display_current());
    assert_eq!(store.selected_paste_id_for_action(), None);
    assert!(!store.has_more());
    assert_eq!(store.request_load_more(), LoadMoreAction::None);

    store.set_search_text("rust".into());
    assert!(!store.is_display_current());
    assert_eq!(store.selected_paste_id_for_action(), None);

    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 2,
        query_generation: 2,
        items: vec![sample_card(99, "rust item")],
        next_cursor: None,
        has_more: false,
    }));
    assert!(store.is_display_current());
    assert_eq!(store.selected_paste_id_for_action(), Some(99));
}

#[test]
fn tail_fetch_completes_even_if_search_text_is_temporarily_edited_during_debounce() {
    let host = MockHost::new();
    let all_240: Vec<PasteCardViewModel> = (1..=240)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(all_240.clone());

    let mut store = HistoryStore::new(MAX_HISTORY_LIMIT);
    store.attach(&host, || {}).unwrap();

    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: all_240[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 41_000,
            id: 41,
        }),
        has_more: true,
    }));

    let LoadMoreAction::FetchTail(req) = store.request_load_more() else {
        panic!("expected FetchTail");
    };
    assert!(store.is_loading_more());

    store.set_pending_search_text("x".into());
    let fetched = execute_tail_fetch(&host, &req).unwrap();
    assert!(store.apply_tail_fetch(req.request_id, Ok(fetched), req.generation));
    assert!(!store.is_loading_more());
    assert_eq!(store.selected_paste_id_for_action(), None);

    store.set_pending_search_text(String::new());
    assert!(store.is_display_current());
    assert!(!store.is_loading_more());
    assert!(store.items().iter().any(|item| item.id == 40));
}

#[test]
fn window_expansion_stays_pending_until_its_own_generation_snapshot_arrives() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();

    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: (1..=50).rev().map(|id| sample_card(id, "a")).collect(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 1000,
            id: 1,
        }),
        has_more: true,
    }));
    assert_eq!(
        store.request_load_more(),
        LoadMoreAction::SubscriptionExpanded
    );
    assert_eq!(store.generation(), 2);
    assert_eq!(store.window_limit(), 100);

    assert!(
        !store.apply_snapshot(HistorySnapshot {
            revision: 2,
            query_generation: 1,
            items: (1..=50)
                .rev()
                .map(|id| sample_card(id, "stale-50"))
                .collect(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 1000,
                id: 1,
            }),
            has_more: true,
        })
    );
    assert!(store.is_loading_more());
    assert_eq!(store.request_load_more(), LoadMoreAction::None);

    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 3,
        query_generation: 2,
        items: (1..=100).rev().map(|id| sample_card(id, "b")).collect(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 1000,
            id: 1,
        }),
        has_more: true,
    }));
    assert!(!store.is_loading_more());
    assert_eq!(store.items().len(), 100);
}

#[test]
fn rebases_in_flight_first_cursor_request_when_live_boundary_moves() {
    let host = MockHost::new();
    let all_240: Vec<PasteCardViewModel> = (1..=240)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(all_240.clone());

    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();
    // Advance live window to MAX_HISTORY_LIMIT (200) via 3 expansions.
    store.window_limit = MAX_HISTORY_LIMIT;
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: all_240[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 41_000,
            id: 41,
        }),
        has_more: true,
    }));
    assert!(store.select_id(41));

    // First cursor Load more starts from cursor 41.
    let LoadMoreAction::FetchTail(first_req) = store.request_load_more() else {
        panic!("expected FetchTail");
    };
    assert_eq!(first_req.base_query.after.unwrap().id, 41);
    let stale_first_result = execute_tail_fetch(&host, &first_req).unwrap();

    // Before first_req finishes, ID 241 is inserted; live head moves to 241..=42.
    let all_241: Vec<PasteCardViewModel> = (1..=241)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(all_241.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 2,
        query_generation: 1,
        items: all_241[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 42_000,
            id: 42,
        }),
        has_more: true,
    }));

    // While first_req is still in flight, apply_snapshot coalesces the boundary shift
    // instead of spawning a second concurrent worker, and hides ID 41 from paste actions
    // while it is temporarily absent from the rendered list.
    assert!(store.take_tail_fetch_request().is_none());
    assert_eq!(store.selected_id(), Some(41));
    assert_eq!(store.selected_paste_id_for_action(), None);

    // When first_req completes, its coherent (240..=41 + 40..=1) snapshot applies immediately
    // so ID 41 is restored with zero gap and Load more finishes, while ONE coalesced
    // background follow-up catches up with newer item 241.
    assert!(store.apply_tail_fetch(
        first_req.request_id,
        Ok(stale_first_result),
        first_req.generation,
    ));
    assert!(!store.is_loading_more());
    assert_eq!(store.selected_id(), Some(41));
    assert_eq!(store.selected_paste_id_for_action(), Some(41));

    let rebased_req = store
        .take_tail_fetch_request()
        .expect("expected rebased TailFetchRequest after in-flight fetch finished");
    assert_eq!(rebased_req.base_query.after.unwrap().id, 42);

    // Applying rebased_req catches up with ID 241 while keeping ID 41 selected and intact.
    let rebased_result = execute_tail_fetch(&host, &rebased_req).unwrap();
    assert!(store.apply_tail_fetch(
        rebased_req.request_id,
        Ok(rebased_result),
        rebased_req.generation,
    ));
    assert_eq!(store.selected_id(), Some(41));
    assert_eq!(store.selected_paste_id_for_action(), Some(41));
    assert!(store.items().iter().any(|item| item.id == 41));
    assert_eq!(store.items().len(), 241);
}

#[test]
fn load_more_completes_while_sync_continuously_prepends_items() {
    let host = MockHost::new();
    let mut db_rows: Vec<PasteCardViewModel> = (1..=350)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(db_rows.clone());

    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();
    store.window_limit = MAX_HISTORY_LIMIT;

    // Start with 250 of 350 rows visible.
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: db_rows[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: db_rows[199].created_at_ms,
            id: db_rows[199].id,
        }),
        has_more: true,
    }));
    let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
        panic!("expected first FetchTail");
    };
    let res1 = execute_tail_fetch(&host, &req1).unwrap();
    assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
    assert_eq!(store.items().len(), 250);

    // Trigger a background refresh, click Load more during it, then prepend a brand-new item
    // before each fetch completes: Load more must finish and show 300 rows instead of staying
    // stuck at 250 on "Loading…".
    db_rows.insert(0, sample_card(351, "item-351"));
    host.set_rows(db_rows.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 2,
        query_generation: 1,
        items: db_rows[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: db_rows[199].created_at_ms,
            id: db_rows[199].id,
        }),
        has_more: true,
    }));
    let bg_req = store
        .take_tail_fetch_request()
        .expect("expected background TailFetchRequest");
    assert_eq!(
        store.request_load_more(),
        LoadMoreAction::QueuedForNextTailFetch
    );
    assert!(store.is_loading_more());

    let bg_res = execute_tail_fetch(&host, &bg_req).unwrap();
    // Prepend another item before bg_req completes.
    db_rows.insert(0, sample_card(352, "item-352"));
    host.set_rows(db_rows.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 3,
        query_generation: 1,
        items: db_rows[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: db_rows[199].created_at_ms,
            id: db_rows[199].id,
        }),
        has_more: true,
    }));
    assert!(store.apply_tail_fetch(bg_req.request_id, Ok(bg_res), bg_req.generation));

    // Queued Load more (depth 2) runs; prepend yet another item before it finishes.
    let lm_req = store
        .take_tail_fetch_request()
        .expect("expected queued Load more TailFetchRequest");
    assert_eq!(lm_req.pages, 2);
    let lm_res = execute_tail_fetch(&host, &lm_req).unwrap();
    db_rows.insert(0, sample_card(353, "item-353"));
    host.set_rows(db_rows.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 4,
        query_generation: 1,
        items: db_rows[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: db_rows[199].created_at_ms,
            id: db_rows[199].id,
        }),
        has_more: true,
    }));

    assert!(store.apply_tail_fetch(lm_req.request_id, Ok(lm_res), lm_req.generation));
    // View immediately advances to 300 rows and Load more exits "Loading…".
    assert_eq!(store.items().len(), 300);
    assert!(!store.is_loading_more());
    assert!(store.has_more());
}

#[test]
fn publishes_worker_head_when_returned_cursor_differs_and_preserves_new_selection_through_catchup()
{
    let host = MockHost::new();
    let all_350: Vec<PasteCardViewModel> = (1..=350)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(all_350.clone());

    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();
    store.window_limit = MAX_HISTORY_LIMIT;

    // Initial 200-row head (350..=151).
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: all_350[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 151_000,
            id: 151,
        }),
        has_more: true,
    }));

    // Case A: delete ID 350 before worker runs, deliver worker result before live snapshot.
    // Displayed head must switch to worker's 349..=150 so ID 150 is not omitted.
    let without_350: Vec<PasteCardViewModel> = (1..=349)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(without_350.clone());
    let LoadMoreAction::FetchTail(req_a) = store.request_load_more() else {
        panic!("expected FetchTail");
    };
    let res_a = execute_tail_fetch(&host, &req_a).unwrap();
    assert!(store.apply_tail_fetch(req_a.request_id, Ok(res_a), req_a.generation));
    assert!(!store.items().iter().any(|item| item.id == 350));
    assert!(store.items().iter().any(|item| item.id == 150));

    // Case B: start Load more on 349..=1, then live snapshot adds ID 351 and user selects 351
    // before the older worker completes. Selection must remain on 351 through catch-up while
    // paste is disabled until 351 is rendered again.
    let LoadMoreAction::FetchTail(req_b) = store.request_load_more() else {
        panic!("expected second FetchTail");
    };
    let older_res = execute_tail_fetch(&host, &req_b).unwrap();

    let mut with_351 = vec![sample_card(351, "item-351")];
    with_351.extend(without_350);
    host.set_rows(with_351.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 2,
        query_generation: 1,
        items: with_351[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: with_351[199].created_at_ms,
            id: with_351[199].id,
        }),
        has_more: true,
    }));
    assert!(store.select_id(351));

    assert!(store.apply_tail_fetch(req_b.request_id, Ok(older_res), req_b.generation));
    assert_eq!(store.selected_id(), Some(351));
    assert_eq!(store.selected_paste_id_for_action(), None);

    let catchup_req = store
        .take_tail_fetch_request()
        .expect("expected catch-up TailFetchRequest");
    let catchup_res = execute_tail_fetch(&host, &catchup_req).unwrap();
    assert!(store.apply_tail_fetch(
        catchup_req.request_id,
        Ok(catchup_res),
        catchup_req.generation,
    ));
    assert_eq!(store.selected_id(), Some(351));
    assert_eq!(store.selected_paste_id_for_action(), Some(351));
}

#[test]
fn coalesces_burst_of_unchanged_head_refreshes_while_tail_fetch_is_in_flight() {
    let host = MockHost::new();
    let all_350: Vec<PasteCardViewModel> = (1..=350)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(all_350.clone());

    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();
    store.window_limit = MAX_HISTORY_LIMIT;

    // 200 live head rows + 50 tail rows = 250 rows.
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: all_350[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 151_000,
            id: 151,
        }),
        has_more: true,
    }));
    let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
        panic!("expected first FetchTail");
    };
    let res1 = execute_tail_fetch(&host, &req1).unwrap();
    assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
    assert_eq!(store.items().len(), 250);

    // Click Load more at 250 rows (requesting 300 rows).
    let LoadMoreAction::FetchTail(req2) = store.request_load_more() else {
        panic!("expected second FetchTail");
    };
    let res2 = execute_tail_fetch(&host, &req2).unwrap();

    // Deliver 20 unchanged-head revisions while req2 is in flight: zero extra workers spawned.
    for rev in 2..=21 {
        assert!(store.apply_snapshot(HistorySnapshot {
            revision: rev,
            query_generation: 1,
            items: all_350[..200].to_vec(),
            next_cursor: Some(HistoryCursor {
                created_at_ms: 151_000,
                id: 151,
            }),
            has_more: true,
        }));
        assert!(
            store.take_tail_fetch_request().is_none(),
            "must not spawn concurrent tail workers during burst"
        );
    }

    // When req2 completes, the 300 rows apply immediately AND exactly one coalesced follow-up
    // refresh is scheduled to capture any tail-only DB mutations.
    assert!(store.apply_tail_fetch(req2.request_id, Ok(res2), req2.generation));
    assert_eq!(store.items().len(), 300);

    let follow_up = store
        .take_tail_fetch_request()
        .expect("expected single coalesced follow-up refresh");
    assert_eq!(follow_up.pages, 2);
    let follow_up_res = execute_tail_fetch(&host, &follow_up).unwrap();
    assert!(store.apply_tail_fetch(
        follow_up.request_id,
        Ok(follow_up_res),
        follow_up.generation,
    ));
    assert!(store.take_tail_fetch_request().is_none());
    assert!(!store.is_loading_more());
    assert_eq!(store.items().len(), 300);
}

#[test]
fn tail_refresh_blocks_overlapping_load_more_and_removes_deleted_tail_rows() {
    let host = MockHost::new();
    let all_350: Vec<PasteCardViewModel> = (1..=350)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(all_350.clone());

    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();
    store.window_limit = MAX_HISTORY_LIMIT;

    // Live head 350..=151 (200 rows) + first tail page 150..=101 (250 rows total).
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: all_350[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 151_000,
            id: 151,
        }),
        has_more: true,
    }));
    let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
        panic!("expected FetchTail");
    };
    let res1 = execute_tail_fetch(&host, &req1).unwrap();
    assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
    assert_eq!(store.items().len(), 250);

    // Live refresh deletes ID 120 and schedules a background tail refresh; clicking Load more
    // during a background refresh stays usable and queues an increased depth onto the single
    // worker instead of returning None or spawning a second concurrent worker.
    let without_120: Vec<PasteCardViewModel> =
        all_350.into_iter().filter(|item| item.id != 120).collect();
    host.set_rows(without_120.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 2,
        query_generation: 1,
        items: without_120[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 151_000,
            id: 151,
        }),
        has_more: true,
    }));
    let refresh_req = store
        .take_tail_fetch_request()
        .expect("expected TailFetchRequest");
    assert!(!store.is_loading_more());
    assert!(store.has_more());

    assert_eq!(
        store.request_load_more(),
        LoadMoreAction::QueuedForNextTailFetch
    );
    assert!(store.is_loading_more());
    assert_eq!(store.request_load_more(), LoadMoreAction::None);

    let refreshed = execute_tail_fetch(&host, &refresh_req).unwrap();
    assert!(store.apply_tail_fetch(
        refresh_req.request_id,
        Ok(refreshed),
        refresh_req.generation,
    ));
    assert!(!store.items().iter().any(|item| item.id == 120));

    // Queued follow-up fetch runs automatically with depth 2 (300 rows total).
    let req2 = store
        .take_tail_fetch_request()
        .expect("expected queued depth-2 TailFetchRequest");
    assert_eq!(req2.pages, 2);
    let res2 = execute_tail_fetch(&host, &req2).unwrap();
    assert!(store.apply_tail_fetch(req2.request_id, Ok(res2), req2.generation));
    assert!(!store.is_loading_more());
    assert_eq!(store.items().len(), 300);
}

#[test]
fn preserves_paged_depth_when_result_set_temporarily_fits_in_live_window() {
    let host = MockHost::new();
    let all_250: Vec<PasteCardViewModel> = (1..=250)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(all_250.clone());

    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();
    store.window_limit = MAX_HISTORY_LIMIT;

    // Load 250 rows (200 head + 1 tail page) and select ID 51.
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: all_250[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 51_000,
            id: 51,
        }),
        has_more: true,
    }));
    let LoadMoreAction::FetchTail(req1) = store.request_load_more() else {
        panic!("expected FetchTail");
    };
    let res1 = execute_tail_fetch(&host, &req1).unwrap();
    assert!(store.apply_tail_fetch(req1.request_id, Ok(res1), req1.generation));
    assert_eq!(store.items().len(), 250);
    assert!(store.select_id(51));

    // Result set temporarily shrinks to 199 rows (still containing ID 51).
    let shrunk_199: Vec<PasteCardViewModel> = (1..=199)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(shrunk_199.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 2,
        query_generation: 1,
        items: shrunk_199,
        next_cursor: None,
        has_more: false,
    }));
    assert_eq!(store.selected_id(), Some(51));
    assert!(!store.has_more());

    // Same query grows again to 300 rows: preserved tail_target_pages = 1 rebuilds page 1
    // so ID 51 stays visible and selected.
    let grown_300: Vec<PasteCardViewModel> = (1..=300)
        .rev()
        .map(|id| sample_card(id, &format!("item-{id}")))
        .collect();
    host.set_rows(grown_300.clone());
    assert!(store.apply_snapshot(HistorySnapshot {
        revision: 3,
        query_generation: 1,
        items: grown_300[..200].to_vec(),
        next_cursor: Some(HistoryCursor {
            created_at_ms: 101_000,
            id: 101,
        }),
        has_more: true,
    }));
    let rebuild_req = store
        .take_tail_fetch_request()
        .expect("expected automatic tail rebuild for preserved depth");
    assert_eq!(rebuild_req.pages, 1);
    let rebuilt = execute_tail_fetch(&host, &rebuild_req).unwrap();
    assert!(store.apply_tail_fetch(rebuild_req.request_id, Ok(rebuilt), rebuild_req.generation,));
    assert_eq!(store.items().len(), 250);
    assert!(store.items().iter().any(|item| item.id == 51));
    assert_eq!(store.selected_id(), Some(51));
}

#[test]
fn load_more_expands_live_window_and_preserves_pages_and_selection_across_db_updates() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(2);
    store.attach(&host, || {}).unwrap();

    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: vec![sample_card(5, "five"), sample_card(4, "four")],
        next_cursor: Some(HistoryCursor {
            created_at_ms: 4000,
            id: 4,
        }),
        has_more: true,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.window_limit(), 2);

    assert_eq!(
        store.request_load_more(),
        LoadMoreAction::SubscriptionExpanded
    );
    assert_eq!(store.window_limit(), 4);
    assert_eq!(host.last_query().limit, 4);
    let expanded_gen = store.generation();

    host.emit(HistorySnapshot {
        revision: 2,
        query_generation: expanded_gen,
        items: vec![
            sample_card(5, "five"),
            sample_card(4, "four"),
            sample_card(3, "three"),
            sample_card(2, "two"),
        ],
        next_cursor: Some(HistoryCursor {
            created_at_ms: 2000,
            id: 2,
        }),
        has_more: true,
    });
    assert!(store.drain_mailbox());
    assert!(store.select_id(2));

    host.emit(HistorySnapshot {
        revision: 3,
        query_generation: expanded_gen,
        items: vec![
            sample_card(6, "six"),
            sample_card(5, "five"),
            sample_card(4, "four"),
            sample_card(3, "three"),
            sample_card(2, "two"),
        ],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.selected_id(), Some(2));
    assert_eq!(store.items().len(), 5);
}

#[test]
fn detach_cancels_subscription_and_discards_queued_snapshots() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();

    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: vec![sample_card(1, "queued")],
        next_cursor: None,
        has_more: false,
    });

    store.detach();
    assert!(host.cancelled.load(Ordering::SeqCst));
    assert!(!store.drain_mailbox());
    assert!(store.items().is_empty());
}

#[test]
fn shift_click_preserves_ordered_multi_selection_and_keeps_at_least_one() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();

    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: vec![
            sample_card(10, "first"),
            sample_card(20, "second"),
            sample_card(30, "third"),
        ],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.selected_ids(), &[10]);

    // Shift+click appends in click order.
    assert!(store.click_select_id(30, true));
    assert!(store.click_select_id(20, true));
    assert_eq!(store.selected_ids(), &[10, 30, 20]);
    assert_eq!(store.selected_paste_ids_for_action(), vec![10, 30, 20]);

    // Shift+click on already selected removes it while >1 remain.
    assert!(store.click_select_id(30, true));
    assert_eq!(store.selected_ids(), &[10, 20]);

    // Normal click collapses to a single selection.
    assert!(store.click_select_id(20, false));
    assert_eq!(store.selected_ids(), &[20]);

    // Shift+click on the sole selected item keeps it selected.
    assert!(!store.click_select_id(20, true));
    assert_eq!(store.selected_ids(), &[20]);
}

#[test]
fn tag_filter_toggles_and_propagates_to_query() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();
    assert_eq!(host.last_query().tag_id, None);

    store.toggle_tag_filter(42);
    assert_eq!(store.tag_filter(), Some(42));
    assert_eq!(host.last_query().tag_id, Some(42));

    store.toggle_tag_filter(42);
    assert_eq!(store.tag_filter(), None);
    assert_eq!(host.last_query().tag_id, None);
}

#[test]
fn paste_id_at_index_for_action_blocks_stale_results_during_pending_search() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();

    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: vec![sample_card(10, "first"), sample_card(20, "second")],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.paste_id_at_index_for_action(0), Some(10));
    assert_eq!(store.paste_id_for_action(20), Some(20));

    // Typing immediately invalidates action lookups before debounce commits.
    store.set_pending_search_text("nomatch".into());
    assert_eq!(store.paste_id_at_index_for_action(0), None);
    assert_eq!(store.paste_id_for_action(20), None);

    // Committing query keeps actions blocked until matching generation snapshot arrives.
    store.set_search_text("nomatch".into());
    assert_eq!(store.paste_id_at_index_for_action(0), None);
}

#[test]
fn deleting_selected_card_selects_adjacent_neighbor_instead_of_jumping_to_first() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();

    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: 1,
        items: vec![
            sample_card(10, "first"),
            sample_card(20, "second"),
            sample_card(30, "third"),
            sample_card(40, "fourth"),
        ],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert!(store.select_id(30));

    // Delete selected middle card (30, index 2) -> next card (40) slides into index 2.
    host.emit(HistorySnapshot {
        revision: 2,
        query_generation: 1,
        items: vec![
            sample_card(10, "first"),
            sample_card(20, "second"),
            sample_card(40, "fourth"),
        ],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.selected_id(), Some(40));

    // Delete selected trailing card (40, index 2) -> selects new last card (20, index 1).
    host.emit(HistorySnapshot {
        revision: 3,
        query_generation: 1,
        items: vec![sample_card(10, "first"), sample_card(20, "second")],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.selected_id(), Some(20));

    // Changing query resets selection to index 0.
    store.set_search_text("first".into());
    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: store.generation(),
        items: vec![sample_card(10, "first")],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.selected_id(), Some(10));
}

#[test]
fn deleting_selected_card_preserves_adjacent_neighbor_across_deferred_tail_refresh() {
    let host = MockHost::new();
    // 350 descending rows: IDs 350 down to 1 (exceeds MAX_HISTORY_LIMIT = 200).
    let mut rows: Vec<PasteCardViewModel> = (1..=350)
        .rev()
        .map(|id| sample_card(id, &format!("item {id}")))
        .collect();
    host.set_rows(rows.clone());

    let mut store = HistoryStore::new(MAX_HISTORY_LIMIT);
    store.attach(&host, || {}).unwrap();

    let head_snap = host
        .query_history_page(HistoryQuery {
            generation: store.generation(),
            limit: MAX_HISTORY_LIMIT,
            ..Default::default()
        })
        .unwrap();
    host.emit(head_snap);
    assert!(store.drain_mailbox());
    assert_eq!(store.items().len(), MAX_HISTORY_LIMIT as usize);

    // Load one tail page beyond MAX_HISTORY_LIMIT so `tail_target_pages == 1`.
    let req = match store.request_load_more() {
        LoadMoreAction::FetchTail(req) => req,
        other => panic!("expected FetchTail, got {other:?}"),
    };
    let tail_res = execute_tail_fetch(&host, &req);
    assert!(store.apply_tail_fetch(req.request_id, tail_res, req.generation));
    assert_eq!(store.items().len(), 350);

    // Select ID 250 (index 100, inside the live head window) and delete it.
    assert!(store.select_id(250));
    rows.retain(|card| card.id != 250);
    host.set_rows(rows.clone());

    // Head snapshot arrives without ID 250 and triggers a deferred tail refresh.
    let mut updated_head = host
        .query_history_page(HistoryQuery {
            generation: store.generation(),
            limit: MAX_HISTORY_LIMIT,
            ..Default::default()
        })
        .unwrap();
    updated_head.revision = 2;
    host.emit(updated_head);
    assert!(store.drain_mailbox());

    let refresh_req = store
        .take_tail_fetch_request()
        .expect("expected deferred tail refresh after head deletion");
    let refresh_res = execute_tail_fetch(&host, &refresh_req);
    assert!(store.apply_tail_fetch(refresh_req.request_id, refresh_res, refresh_req.generation));

    // After the deferred tail refresh settles, selection must land on adjacent ID 249 (index 100),
    // NOT jump back to index 0 (ID 350).
    assert_eq!(store.selected_id(), Some(249));
    assert_eq!(store.items()[100].id, 249);

    // Now select ID 100 (inside the tail page) and delete it while triggering a catch-up refresh.
    assert!(store.select_id(100));
    let idx_before = store
        .items()
        .iter()
        .position(|c| c.id == 100)
        .expect("ID 100 present in tail");
    rows.retain(|card| card.id != 100);
    host.set_rows(rows.clone());

    let mut head_snap_3 = host
        .query_history_page(HistoryQuery {
            generation: store.generation(),
            limit: MAX_HISTORY_LIMIT,
            ..Default::default()
        })
        .unwrap();
    head_snap_3.revision = 3;
    host.emit(head_snap_3);
    assert!(store.drain_mailbox());

    let tail_req = store
        .take_tail_fetch_request()
        .expect("expected tail refresh after tail deletion");
    // Simulate another live DB invalidation arriving while the tail refresh is in flight
    // so `apply_tail_fetch` must chain a catch-up fetch before reconciling selection.
    let mut head_snap_4 = host
        .query_history_page(HistoryQuery {
            generation: store.generation(),
            limit: MAX_HISTORY_LIMIT,
            ..Default::default()
        })
        .unwrap();
    head_snap_4.revision = 4;
    host.emit(head_snap_4);
    assert!(store.drain_mailbox());

    let first_res = execute_tail_fetch(&host, &tail_req);
    assert!(store.apply_tail_fetch(tail_req.request_id, first_res, tail_req.generation));
    let catchup_req = store
        .take_tail_fetch_request()
        .expect("expected catch-up tail fetch");
    let catchup_res = execute_tail_fetch(&host, &catchup_req);
    assert!(store.apply_tail_fetch(catchup_req.request_id, catchup_res, catchup_req.generation));

    assert_eq!(store.selected_id(), Some(99));
    assert_eq!(store.items()[idx_before].id, 99);
}

#[test]
fn sync_progress_coalesces_and_survives_window_history_detach() {
    use crosspaste_ui_core::PasteSyncProgressItem;

    struct FakeCancelSub(Arc<AtomicBool>);
    impl CancelableSubscription for FakeCancelSub {
        fn cancel(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct FakeSyncHost {
        listener: Mutex<Option<Arc<dyn SyncProgressListener>>>,
        cancelled: Arc<AtomicBool>,
    }

    impl SyncProgressHost for FakeSyncHost {
        fn subscribe_sync_progress(
            &self,
            listener: Arc<dyn SyncProgressListener>,
        ) -> Result<Box<dyn CancelableSubscription>, UiError> {
            *self.listener.lock().unwrap() = Some(listener);
            Ok(Box::new(FakeCancelSub(self.cancelled.clone())))
        }
    }

    let sync_host = FakeSyncHost {
        listener: Mutex::new(None),
        cancelled: Arc::new(AtomicBool::new(false)),
    };
    let wakeups = Arc::new(AtomicUsize::new(0));
    let w = wakeups.clone();

    let mut store = HistoryStore::new(20);
    store
        .attach_sync_progress(&sync_host, move || {
            w.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();

    let emit = |revision: u64, items: Vec<PasteSyncProgressItem>| {
        sync_host
            .listener
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .on_snapshot(SyncProgressSnapshot { revision, items });
    };

    emit(
        1,
        vec![PasteSyncProgressItem {
            paste_id: 7,
            progress: 0.25,
        }],
    );
    emit(
        2,
        vec![PasteSyncProgressItem {
            paste_id: 7,
            progress: 0.85,
        }],
    );
    assert_eq!(wakeups.load(Ordering::SeqCst), 1);

    // Detaching window-scoped history must NOT cancel app-scoped sync_progress.
    store.detach();
    assert!(!sync_host.cancelled.load(Ordering::SeqCst));

    assert!(store.drain_sync_progress_mailbox());
    assert_eq!(store.sync_progress_map().get(&7).copied(), Some(0.85));

    emit(
        3,
        vec![PasteSyncProgressItem {
            paste_id: 7,
            progress: 1.0,
        }],
    );
    store.detach_sync_progress();
    assert!(sync_host.cancelled.load(Ordering::SeqCst));
    assert!(!store.drain_sync_progress_mailbox());
}

#[test]
fn move_selection_steps_from_min_and_max_bounds_of_multi_selection() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(10);
    store.attach(&host, || {}).unwrap();
    let generation = store.generation();
    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: generation,
        items: vec![
            sample_card(10, "a"),
            sample_card(20, "b"),
            sample_card(30, "c"),
            sample_card(40, "d"),
            sample_card(50, "e"),
        ],
        next_cursor: None,
        has_more: false,
    });
    assert!(store.drain_mailbox());

    // Select index 3 (40) then Shift-select index 1 (20).
    assert!(store.click_select_id(40, false));
    assert!(store.click_select_id(20, true));
    assert_eq!(store.selected_ids(), &[40, 20]);

    // Moving backward steps from min index (1) - 1 = index 0 (10).
    assert!(store.move_selection(-1));
    assert_eq!(store.selected_ids(), &[10]);

    // Re-select [40, 20]; moving forward steps from max index (3) + 1 = index 4 (50).
    assert!(store.click_select_id(40, false));
    assert!(store.click_select_id(20, true));
    assert!(store.move_selection(1));
    assert_eq!(store.selected_ids(), &[50]);
}

#[test]
fn shift_click_during_deferred_tail_refresh_does_not_select_unrelated_first_card() {
    let host = MockHost::new();
    let mut rows: Vec<PasteCardViewModel> = (1..=350)
        .rev()
        .map(|id| sample_card(id, &format!("item {id}")))
        .collect();
    host.set_rows(rows.clone());

    let mut store = HistoryStore::new(MAX_HISTORY_LIMIT);
    store.attach(&host, || {}).unwrap();

    let head_snap = host
        .query_history_page(HistoryQuery {
            generation: store.generation(),
            limit: MAX_HISTORY_LIMIT,
            ..Default::default()
        })
        .unwrap();
    host.emit(head_snap);
    assert!(store.drain_mailbox());

    let req = match store.request_load_more() {
        LoadMoreAction::FetchTail(req) => req,
        other => panic!("expected FetchTail, got {other:?}"),
    };
    let tail_res = execute_tail_fetch(&host, &req);
    assert!(store.apply_tail_fetch(req.request_id, tail_res, req.generation));

    // Select ID 250 and delete it so the head snapshot triggers a deferred tail refresh
    // while keeping ID 250 pending in `selected_ids`.
    assert!(store.select_id(250));
    rows.retain(|card| card.id != 250);
    host.set_rows(rows);

    let mut updated_head = host
        .query_history_page(HistoryQuery {
            generation: store.generation(),
            limit: MAX_HISTORY_LIMIT,
            ..Default::default()
        })
        .unwrap();
    updated_head.revision = 2;
    host.emit(updated_head);
    assert!(store.drain_mailbox());

    let refresh_req = store
        .take_tail_fetch_request()
        .expect("expected deferred tail refresh after head deletion");

    // Between the deletion snapshot and the tail response, Shift-click visible card 200.
    // Must preserve pending ID 250 without falling back to unrelated first card 350.
    assert!(store.click_select_id(200, true));
    assert_eq!(store.selected_ids(), &[250, 200]);
    assert_eq!(store.selected_paste_ids_for_action(), vec![200]);

    // Once the tail refresh settles, deleted ID 250 is pruned and only ID 200 remains.
    let refresh_res = execute_tail_fetch(&host, &refresh_req);
    assert!(store.apply_tail_fetch(refresh_req.request_id, refresh_res, refresh_req.generation));
    assert_eq!(store.selected_ids(), &[200]);
    assert_eq!(store.selected_paste_ids_for_action(), vec![200]);
}

#[test]
fn detach_and_clear_releases_loaded_items_and_pagination_buffers() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(50);
    store.attach(&host, || {}).unwrap();

    let generation = store.generation();
    host.emit(HistorySnapshot {
        revision: 1,
        query_generation: generation,
        items: (1..=60)
            .map(|id| sample_card(id, &format!("item-{id}")))
            .collect(),
        next_cursor: None,
        has_more: true,
    });
    assert!(store.drain_mailbox());
    assert_eq!(store.items().len(), 60);

    store.detach_and_clear();
    assert!(!store.is_attached());
    assert!(store.items().is_empty());
    assert!(store.selected_ids().is_empty());
    assert_eq!(store.items.capacity(), 0);
    assert_eq!(store.head_items.capacity(), 0);
    assert_eq!(store.tail.items.capacity(), 0);
    assert!(!store.has_more());
}

#[test]
fn reset_for_window_open_clears_search_kind_and_tag_filters() {
    let host = MockHost::new();
    let mut store = HistoryStore::new(20);
    store.attach(&host, || {}).unwrap();

    store.set_search_text("hello".into());
    store.set_kind_filter(Some(PasteKind::Image));
    store.set_tag_filter(Some(42));
    let gen_before = store.generation();

    store.reset_for_window_open();

    assert_eq!(store.search_text(), "");
    assert_eq!(store.kind_filter(), None);
    assert_eq!(store.tag_filter(), None);
    assert!(store.generation() > gen_before);
}

#[test]
fn download_original_tracking_deduplicates_and_clears_on_detach() {
    let mut store = HistoryStore::new(20);
    assert!(!store.is_downloading_original(101));
    assert!(store.begin_download_original(101));
    assert!(!store.begin_download_original(101));
    assert!(store.is_downloading_original(101));

    assert!(store.finish_download_original(101));
    assert!(!store.finish_download_original(101));
    assert!(!store.is_downloading_original(101));

    assert!(store.begin_download_original(202));
    store.detach_and_clear();
    assert!(!store.is_downloading_original(202));
    assert!(store.downloading_original_paste_ids().is_empty());
}
