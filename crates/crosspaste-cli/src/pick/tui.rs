//! Interactive alt-screen TUI event loop for `crosspaste pick` (1:1 port of Kotlin `PickTui.kt`).

use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crosspaste_app::cli::api::{CliPasteDetailDto, CliPasteListDto, CliPasteSummaryDto};
use crosspaste_app::cli::image_transcoder::CliRawImage;

use super::model::{PickEffect, PickFilters, PickState, to_pick_action};
use super::renderer::{
    PREVIEW_PANEL_LINES, PickFrame, PickFrameData, pick_list_height, render_pick_frame,
};
use super::sixel_state::{SixelFetchState, SixelRequestKey};
use crate::commands::build_list_query;
use crate::format::format_size;
use crate::terminal::{
    AnsiLevel, RawTerminalSession, TerminalSize, detect_ansi_level, restore_console_modes,
    terminal_size,
};
use crate::terminal_image::{
    TerminalImageDisplay, TerminalImageProtocol, fit_image_cell_box, kitty_delete_images,
    parse_png_dimensions, read_image_within_budget, sixel_pixel_box, write_iterm_inline_image,
    write_kitty_inline_image, write_sixel_inline_image,
};
use crate::transport::{CliClient, CliClientError};

#[derive(Debug, Clone)]
pub enum PickOutcome {
    Copied(CliPasteSummaryDto),
    Edit(CliPasteSummaryDto),
    Cancelled,
}

const KEY_POLL_INTERVAL: Duration = Duration::from_millis(33);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(200);
const SPINNER_INTERVAL: Duration = Duration::from_millis(80);
const COPY_FLASH_DURATION: Duration = Duration::from_millis(120);
const IMAGE_DRAW_IDLE: Duration = Duration::from_millis(250);
const LIST_REFRESH_INTERVAL: Duration = Duration::from_millis(1000);

const MAX_PICK_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
const IMAGE_MAX_COLUMNS: usize = 60;
const MIN_TERMINAL_WIDTH: usize = 20;
const MIN_TERMINAL_HEIGHT: usize = 6;

const ALT_SCREEN_ENTER: &str = "\x1b[?1049h";
const ALT_SCREEN_EXIT: &str = "\x1b[?1049l";
const SYNC_BEGIN: &str = "\x1b[?2026h";
const SYNC_END: &str = "\x1b[?2026l";
const CURSOR_HIDE: &str = "\x1b[?25l";
const CURSOR_SHOW: &str = "\x1b[?25h";
const CURSOR_HOME: &str = "\x1b[H";
const CLEAR_TO_LINE_END: &str = "\x1b[K";
const CLEAR_TO_SCREEN_END: &str = "\x1b[J";

#[derive(Debug, Clone, PartialEq, Eq)]
struct RequestKey {
    seq: u64,
    is_search: bool,
    query: Option<String>,
    filters: PickFilters,
}

enum FetchMsg {
    ListResult {
        key: RequestKey,
        list: CliPasteListDto,
    },
    Preview {
        id: i64,
        detail: CliPasteDetailDto,
    },
    Failed {
        key: RequestKey,
        error: CliClientError,
    },
    SixelPixels {
        key: SixelRequestKey,
        image: Option<CliRawImage>,
    },
}

fn raw_print(s: &str) {
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(s.as_bytes());
    let _ = stdout.flush();
}

/// Interactive picker session wired to the terminal and local `CliClient`.
pub struct PickTui<'a> {
    client: CliClient,
    state: &'a mut PickState,
    limit: i64,
    image_display: Option<TerminalImageDisplay>,
    ansi_level: AnsiLevel,
}

impl<'a> PickTui<'a> {
    pub fn new(
        client: CliClient,
        state: &'a mut PickState,
        limit: i64,
        image_display: Option<TerminalImageDisplay>,
    ) -> Self {
        Self {
            client,
            state,
            limit,
            image_display,
            ansi_level: detect_ansi_level(true),
        }
    }

    pub async fn run(&mut self) -> Result<PickOutcome, CliClientError> {
        // Enter raw mode first so Windows enables ENABLE_VIRTUAL_TERMINAL_PROCESSING
        // before the alternate-screen enter sequence is written.
        let mut raw = RawTerminalSession::enter().map_err(|e| {
            restore_console_modes();
            CliClientError::Other(format!("Failed to enter terminal raw mode: {e}"))
        })?;
        raw_print(&format!("{ALT_SCREEN_ENTER}{CURSOR_HIDE}"));

        let mut session = Session::new(
            self.client.clone(),
            self.limit,
            self.image_display,
            self.ansi_level,
        );

        let result = session.run_loop(self.state, &mut raw).await;

        // Deterministic teardown on every exit path (Enter, Ctrl-E, Esc, Ctrl-C, or error):
        // emit cursor-show and alt-screen exit while VT output is still enabled, then restore.
        session.abort_tasks();
        session.delete_drawn_kitty_image();
        raw_print(&format!("{CURSOR_SHOW}{ALT_SCREEN_EXIT}"));
        drop(raw);
        restore_console_modes();

        result
    }
}

struct Session {
    client: CliClient,
    limit: i64,
    image_display: Option<TerminalImageDisplay>,
    image_protocol: Option<TerminalImageProtocol>,
    ansi_level: AnsiLevel,

    tx: mpsc::UnboundedSender<FetchMsg>,
    rx: mpsc::UnboundedReceiver<FetchMsg>,
    fetch_seq: u64,
    latest_window_seq: u64,
    latest_search_seq: u64,

    window_task: Option<JoinHandle<()>>,
    search_task: Option<JoinHandle<()>>,
    preview_task: Option<JoinHandle<()>>,
    sixel_task: Option<JoinHandle<()>>,
    window_in_flight: bool,
    search_in_flight: bool,

    last_window_items: Option<Vec<CliPasteSummaryDto>>,
    last_window_total: i64,

    preview_detail: Option<CliPasteDetailDto>,
    preview_requested_id: Option<i64>,
    search_deadline: Option<Instant>,
    preview_deadline: Option<Instant>,
    spinner_at: Instant,
    spinner_frame: usize,
    dirty: bool,
    image_drawn_id: Option<i64>,
    image_failed_id: Option<i64>,
    image_deadline: Option<Instant>,
    sixel_fetch: SixelFetchState,
    last_panel_row: Option<usize>,
    size: TerminalSize,
    last_size: Option<TerminalSize>,
    last_refresh_at: Instant,
}

impl Session {
    fn new(
        client: CliClient,
        limit: i64,
        image_display: Option<TerminalImageDisplay>,
        ansi_level: AnsiLevel,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let now = Instant::now();
        Self {
            client,
            limit,
            image_display,
            image_protocol: image_display.map(|d| d.protocol),
            ansi_level,
            tx,
            rx,
            fetch_seq: 0,
            latest_window_seq: 0,
            latest_search_seq: 0,
            window_task: None,
            search_task: None,
            preview_task: None,
            sixel_task: None,
            window_in_flight: false,
            search_in_flight: false,
            last_window_items: None,
            last_window_total: -1,
            preview_detail: None,
            preview_requested_id: None,
            search_deadline: None,
            preview_deadline: None,
            spinner_at: now,
            spinner_frame: 0,
            dirty: true,
            image_drawn_id: None,
            image_failed_id: None,
            image_deadline: None,
            sixel_fetch: SixelFetchState::new(),
            last_panel_row: None,
            size: terminal_size(),
            last_size: None,
            last_refresh_at: now,
        }
    }

    fn abort_tasks(&mut self) {
        if let Some(t) = self.window_task.take() {
            t.abort();
        }
        if let Some(t) = self.search_task.take() {
            t.abort();
        }
        if let Some(t) = self.preview_task.take() {
            t.abort();
        }
        if let Some(t) = self.sixel_task.take() {
            t.abort();
        }
        self.sixel_fetch.cancel();
    }

    async fn run_loop(
        &mut self,
        state: &mut PickState,
        raw: &mut RawTerminalSession,
    ) -> Result<PickOutcome, CliClientError> {
        self.launch_initial_fetches(state);
        loop {
            self.check_resize();
            self.drain_results(state)?;
            self.tick_timers(state);
            self.repaint_if_dirty(state);
            self.draw_image_if_due(state);

            let maybe_key = tokio::task::block_in_place(|| raw.read_key(KEY_POLL_INTERVAL))
                .map_err(|e| {
                    CliClientError::Other(format!("Failed reading terminal input: {e}"))
                })?;

            if let Some(event) = maybe_key
                && let Some(action) = to_pick_action(event, state.query.is_empty())
            {
                let selected_before = state.selected_item().map(|i| i.id);
                let page_size = self.page_size(state);
                let effect = state.handle(action, page_size);
                if let Some(outcome) = self.apply_effect(state, effect).await {
                    return Ok(outcome);
                }
                if state.selected_item().map(|i| i.id) != selected_before {
                    self.preview_detail = None;
                    self.preview_requested_id = None;
                    self.image_failed_id = None;
                }
            }
        }
    }

    fn launch_initial_fetches(&mut self, state: &mut PickState) {
        self.launch_list(state, false, false);
        if !state.query.trim().is_empty() {
            self.launch_list(state, true, false);
        }
    }

    fn delete_drawn_kitty_image(&self) {
        if self.image_drawn_id.is_some()
            && self.image_protocol == Some(TerminalImageProtocol::Kitty)
        {
            kitty_delete_images(raw_print);
        }
    }

    fn refresh_spinner(&self, state: &mut PickState) {
        state.searching = self.window_in_flight || self.search_in_flight;
    }

    fn is_current(&self, state: &PickState, key: &RequestKey) -> bool {
        let latest = if key.is_search {
            self.latest_search_seq
        } else {
            self.latest_window_seq
        };
        key.seq == latest
            && key.filters == state.filters
            && (!key.is_search || key.query.as_deref() == Some(state.query.as_str()))
    }

    fn launch_list(&mut self, state: &mut PickState, is_search: bool, quiet: bool) {
        self.fetch_seq += 1;
        let seq = self.fetch_seq;
        if is_search {
            self.latest_search_seq = seq;
        } else {
            self.latest_window_seq = seq;
        }
        let key = RequestKey {
            seq,
            is_search,
            query: is_search.then(|| state.query.clone()),
            filters: state.filters.clone(),
        };
        if !quiet {
            if is_search {
                self.search_in_flight = true;
            } else {
                self.window_in_flight = true;
                self.last_window_items = None;
                self.last_window_total = -1;
            }
            self.refresh_spinner(state);
        }

        let client = self.client.clone();
        let tx = self.tx.clone();
        let limit = self.limit;
        let task = tokio::spawn(async move {
            let qs = build_list_query(
                limit,
                &key.filters.types,
                key.filters.tag.as_deref(),
                Some(key.filters.sort_order()),
                key.query.as_deref(),
            );
            let path = format!("/cli/history{qs}");
            match client.get_json::<CliPasteListDto>(&path, None).await {
                Ok(list) => {
                    let _ = tx.send(FetchMsg::ListResult { key, list });
                }
                Err(error) => {
                    let _ = tx.send(FetchMsg::Failed { key, error });
                }
            }
        });

        if is_search {
            if let Some(prev) = self.search_task.replace(task) {
                prev.abort();
            }
        } else if let Some(prev) = self.window_task.replace(task) {
            prev.abort();
        }
    }

    fn launch_preview(&mut self, id: i64) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let task = tokio::spawn(async move {
            if let Ok(detail) = client
                .get_json::<CliPasteDetailDto>(&format!("/cli/paste/{id}"), None)
                .await
            {
                let _ = tx.send(FetchMsg::Preview { id, detail });
            }
        });
        if let Some(prev) = self.preview_task.replace(task) {
            prev.abort();
        }
    }

    fn image_candidate(&self, state: &PickState) -> Option<(CliPasteSummaryDto, String)> {
        if self.image_protocol.is_none() || !state.preview_open || state.help_open {
            return None;
        }
        let item = state.selected_item()?.clone();
        if item.type_name != "image" || self.image_failed_id == Some(item.id) {
            return None;
        }
        let path = self
            .preview_detail
            .as_ref()
            .filter(|d| d.id == item.id)
            .and_then(|d| d.file_paths.first())?
            .clone();
        Some((item, path))
    }

    fn check_resize(&mut self) {
        let now_size = terminal_size();
        self.size = now_size;
        if self.last_size.is_some_and(|prev| prev != now_size) {
            self.dirty = true;
            self.delete_drawn_kitty_image();
            self.image_drawn_id = None;
        }
        self.last_size = Some(now_size);
    }

    fn drain_results(&mut self, state: &mut PickState) -> Result<(), CliClientError> {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                FetchMsg::ListResult { key, list } => self.on_list_result(state, key, list),
                FetchMsg::Preview { id, detail } => self.on_preview(state, id, detail),
                FetchMsg::Failed { key, error } => self.on_failed(state, key, error)?,
                FetchMsg::SixelPixels { key, image } => self.on_sixel_pixels(state, key, image),
            }
            self.refresh_spinner(state);
        }
        Ok(())
    }

    fn clear_in_flight_if_latest(&mut self, key: &RequestKey) {
        let latest = if key.is_search {
            self.latest_search_seq
        } else {
            self.latest_window_seq
        };
        if key.seq == latest {
            if key.is_search {
                self.search_in_flight = false;
            } else {
                self.window_in_flight = false;
            }
        }
    }

    fn on_list_result(&mut self, state: &mut PickState, key: RequestKey, list: CliPasteListDto) {
        self.clear_in_flight_if_latest(&key);
        if !self.is_current(state, &key) {
            self.dirty = true;
            return;
        }
        if key.is_search {
            state.set_search_extra(list.items);
            self.dirty = true;
        } else if self.last_window_items.as_ref() != Some(&list.items)
            || self.last_window_total != list.total
        {
            self.last_window_items = Some(list.items.clone());
            self.last_window_total = list.total;
            state.set_window(list.items, list.total);
            self.dirty = true;
        }
    }

    fn on_preview(&mut self, state: &PickState, id: i64, detail: CliPasteDetailDto) {
        if state.selected_item().is_some_and(|it| it.id == id) {
            self.preview_detail = Some(detail);
        }
        self.dirty = true;
    }

    fn on_failed(
        &mut self,
        state: &PickState,
        key: RequestKey,
        error: CliClientError,
    ) -> Result<(), CliClientError> {
        self.dirty = true;
        self.clear_in_flight_if_latest(&key);
        if self.is_current(state, &key) {
            return Err(error);
        }
        Ok(())
    }

    fn tick_timers(&mut self, state: &mut PickState) {
        if self.last_refresh_at.elapsed() >= LIST_REFRESH_INTERVAL {
            self.last_refresh_at = Instant::now();
            let window_running = self.window_task.as_ref().is_some_and(|t| !t.is_finished());
            if !window_running && self.search_deadline.is_none() {
                self.launch_list(state, false, true);
            }
        }
        if let Some(deadline) = self.search_deadline
            && deadline.elapsed() >= SEARCH_DEBOUNCE
        {
            self.search_deadline = None;
            self.fire_debounced_search(state);
            self.dirty = true;
        }
        if let Some(deadline) = self.preview_deadline
            && deadline.elapsed() >= PREVIEW_DEBOUNCE
        {
            self.preview_deadline = None;
            self.request_preview_for_selection(state);
        }
        if state.searching && self.spinner_at.elapsed() >= SPINNER_INTERVAL {
            self.spinner_at = Instant::now();
            self.spinner_frame = self.spinner_frame.wrapping_add(1);
            self.dirty = true;
        }
    }

    fn fire_debounced_search(&mut self, state: &mut PickState) {
        if !state.query.trim().is_empty() {
            self.launch_list(state, true, false);
        } else {
            if let Some(t) = self.search_task.take() {
                t.abort();
            }
            self.search_in_flight = false;
            self.refresh_spinner(state);
            state.set_search_extra(Vec::new());
        }
    }

    fn request_preview_for_selection(&mut self, state: &PickState) {
        if let Some(item) = state.selected_item()
            && self.preview_requested_id != Some(item.id)
        {
            self.preview_requested_id = Some(item.id);
            self.launch_preview(item.id);
        }
    }

    fn repaint_if_dirty(&mut self, state: &PickState) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if state.preview_open && state.selected_item().map(|i| i.id) != self.preview_requested_id {
            self.preview_deadline.get_or_insert_with(Instant::now);
        }
        self.last_panel_row = self.paint(state, false).preview_panel_row;

        if let Some((item, _)) = self.image_candidate(state)
            && self.last_panel_row.is_some()
        {
            let needs_draw = self.image_drawn_id != Some(item.id)
                || self.image_protocol != Some(TerminalImageProtocol::Kitty);
            if needs_draw {
                self.image_deadline = Some(Instant::now());
            }
        } else {
            self.cancel_sixel_fetch();
            self.delete_drawn_kitty_image();
            self.image_drawn_id = None;
            self.image_deadline = None;
        }
    }

    fn draw_image_if_due(&mut self, state: &PickState) {
        let Some(deadline) = self.image_deadline else {
            return;
        };
        if deadline.elapsed() < IMAGE_DRAW_IDLE {
            return;
        }
        self.image_deadline = None;
        let Some((item, path)) = self.image_candidate(state) else {
            return;
        };
        let Some(panel_row) = self.last_panel_row else {
            return;
        };

        if self.image_protocol == Some(TerminalImageProtocol::Sixel) {
            self.launch_sixel_fetch(item.id);
            return;
        }

        if self.draw_inline_image(&path, panel_row) {
            self.image_drawn_id = Some(item.id);
        } else {
            self.image_failed_id = Some(item.id);
            self.dirty = true;
        }
    }

    fn launch_sixel_fetch(&mut self, id: i64) {
        let Some(display) = self.image_display else {
            return;
        };
        let (max_cols, max_rows) = self.preview_image_cell_box();
        let Some(key) = self.sixel_fetch.next_request(id, max_cols, max_rows) else {
            return;
        };
        let (max_w_px, max_h_px) = sixel_pixel_box(max_cols as i64, max_rows as i64, display);
        if let Some(prev) = self.sixel_task.take() {
            prev.abort();
        }
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.sixel_task = Some(tokio::spawn(async move {
            let image = client.get_raw_image(id, 0, max_w_px, max_h_px).await.ok();
            let _ = tx.send(FetchMsg::SixelPixels { key, image });
        }));
    }

    fn cancel_sixel_fetch(&mut self) {
        if let Some(t) = self.sixel_task.take() {
            t.abort();
        }
        self.sixel_fetch.cancel();
    }

    fn on_sixel_pixels(
        &mut self,
        state: &PickState,
        key: SixelRequestKey,
        image: Option<CliRawImage>,
    ) {
        if !self.sixel_fetch.on_reply(key) {
            return;
        }
        self.sixel_task = None;
        let candidate = self.image_candidate(state);
        let Some(panel_row) = self.last_panel_row else {
            return;
        };
        if candidate.as_ref().map(|(it, _)| it.id) != Some(key.paste_id) || self.dirty {
            return;
        }
        if (key.box_columns, key.box_rows) != self.preview_image_cell_box() {
            return;
        }
        let Some(image) = image else {
            self.image_failed_id = Some(key.paste_id);
            self.dirty = true;
            return;
        };

        let mut stdout = io::stdout().lock();
        let _ = write!(stdout, "\x1b7\x1b[{};3H", panel_row + 2);
        write_sixel_inline_image(
            &image.rgba,
            image.width as usize,
            image.height as usize,
            |s| {
                let _ = stdout.write_all(s.as_bytes());
            },
        );
        let _ = stdout.write_all(b"\x1b8");
        let _ = stdout.flush();

        self.image_drawn_id = Some(key.paste_id);
        self.image_deadline = None;
    }

    async fn apply_effect(
        &mut self,
        state: &mut PickState,
        effect: PickEffect,
    ) -> Option<PickOutcome> {
        match effect {
            PickEffect::None => None,
            PickEffect::Redraw => {
                self.dirty = true;
                None
            }
            PickEffect::RefetchDebounced => {
                self.search_deadline = Some(Instant::now());
                self.dirty = true;
                None
            }
            PickEffect::RefetchNow => {
                state.clear_for_refetch();
                self.launch_initial_fetches(state);
                self.dirty = true;
                None
            }
            PickEffect::Accept(item) => {
                self.paint(state, true);
                tokio::time::sleep(COPY_FLASH_DURATION).await;
                Some(PickOutcome::Copied(item))
            }
            PickEffect::Edit(item) => Some(PickOutcome::Edit(item)),
            PickEffect::Cancel => Some(PickOutcome::Cancelled),
        }
    }

    fn page_size(&self, state: &PickState) -> usize {
        pick_list_height(
            self.size.height,
            state.preview_open,
            state.help_open,
            state.filter_bar.is_some(),
        )
    }

    fn preview_image_cell_box(&self) -> (usize, usize) {
        let max_cols = self
            .size
            .width
            .saturating_sub(6)
            .clamp(10, IMAGE_MAX_COLUMNS);
        (max_cols, PREVIEW_PANEL_LINES - 1)
    }

    fn draw_inline_image(&self, path: &str, panel_row: usize) -> bool {
        let Some(protocol) = self
            .image_protocol
            .filter(|&p| p != TerminalImageProtocol::Sixel)
        else {
            return false;
        };
        let Some(bytes) = read_image_within_budget(
            Path::new(path),
            MAX_PICK_IMAGE_BYTES,
            protocol == TerminalImageProtocol::Kitty,
        ) else {
            return false;
        };
        let (max_cols, max_rows) = self.preview_image_cell_box();
        let (cols, rows) = parse_png_dimensions(&bytes)
            .map(|(w, h)| fit_image_cell_box(w, h, max_cols, max_rows))
            .unwrap_or((max_cols, max_rows));

        let mut stdout = io::stdout().lock();
        let _ = write!(stdout, "\x1b7\x1b[{};3H", panel_row + 2);
        if protocol == TerminalImageProtocol::Kitty {
            kitty_delete_images(|s| {
                let _ = stdout.write_all(s.as_bytes());
            });
            write_kitty_inline_image(
                &bytes,
                |s| {
                    let _ = stdout.write_all(s.as_bytes());
                },
                Some(cols),
                Some(rows),
            );
        } else {
            let name = Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default();
            write_iterm_inline_image(
                &name,
                &bytes,
                |s| {
                    let _ = stdout.write_all(s.as_bytes());
                },
                Some(cols),
                Some(rows),
            );
        }
        let _ = stdout.write_all(b"\x1b8");
        let _ = stdout.flush();
        true
    }

    fn paint(&self, state: &PickState, flash_selected: bool) -> PickFrame {
        if self.size.width < MIN_TERMINAL_WIDTH || self.size.height < MIN_TERMINAL_HEIGHT {
            let notice: String = "pick: terminal too small"
                .chars()
                .take(self.size.width.max(1))
                .collect();
            raw_print(&format!(
                "{SYNC_BEGIN}{CURSOR_HIDE}{CURSOR_HOME}{notice}{CLEAR_TO_SCREEN_END}{SYNC_END}"
            ));
            return PickFrame {
                lines: Vec::new(),
                cursor_row: 1,
                cursor_col: 1,
                preview_panel_row: None,
            };
        }

        let selected = state.selected_item();
        let preview_lines = self.preview_lines(selected);
        let preview_link = resolve_preview_link(selected, self.preview_detail.as_ref());
        let selected_idx = selected
            .and_then(|sel| state.rows.iter().position(|r| r.item.id == sel.id))
            .unwrap_or(0);

        let frame = render_pick_frame(
            &PickFrameData {
                query: &state.query,
                rows: &state.rows,
                selected: selected_idx,
                total: state.total,
                filters: &state.filters,
                searching: state.searching,
                spinner_frame: self.spinner_frame,
                preview_open: state.preview_open,
                help_open: state.help_open,
                filter_bar: state.filter_bar,
                tag_names: &state.tag_names,
                preview_lines: &preview_lines,
                preview_link,
                flash_selected,
            },
            self.size.width,
            self.size.height,
            self.ansi_level,
        );

        let mut out = String::with_capacity(self.size.width * self.size.height * 2);
        out.push_str(SYNC_BEGIN);
        out.push_str(CURSOR_HIDE);
        out.push_str(CURSOR_HOME);
        for (i, line) in frame.lines.iter().enumerate() {
            if i > 0 {
                out.push_str("\r\n");
            }
            out.push_str(line);
            out.push_str(CLEAR_TO_LINE_END);
        }
        out.push_str(CLEAR_TO_SCREEN_END);
        out.push_str(&format!("\x1b[{};{}H", frame.cursor_row, frame.cursor_col));
        out.push_str(CURSOR_SHOW);
        out.push_str(SYNC_END);
        raw_print(&out);
        frame
    }

    fn preview_lines(&self, item: Option<&CliPasteSummaryDto>) -> Vec<String> {
        let Some(item) = item else {
            return Vec::new();
        };
        let fetched = self.preview_detail.as_ref().filter(|d| d.id == item.id);
        match item.type_name.as_str() {
            "image" | "file" => {
                let paths = fetched.map(|d| d.file_paths.as_slice()).unwrap_or(&[]);
                let counter = if paths.len() > 1 {
                    format!(" · showing 1/{}", paths.len())
                } else {
                    String::new()
                };
                let metadata = format!(
                    "{} · {} · {}",
                    item.type_name,
                    format_size(item.size),
                    item.source.as_deref().unwrap_or("unknown source")
                );
                let can_inline = item.type_name == "image"
                    && self.image_protocol.is_some()
                    && !paths.is_empty()
                    && self.image_failed_id != Some(item.id);
                let mut lines = Vec::with_capacity(PREVIEW_PANEL_LINES);
                if can_inline {
                    lines.push(format!("{metadata}{counter}"));
                    lines.resize(PREVIEW_PANEL_LINES, String::new());
                } else {
                    lines.push(metadata);
                    lines.extend(paths.iter().take(PREVIEW_PANEL_LINES - 1).cloned());
                }
                lines
            }
            _ => {
                let content = fetched
                    .and_then(|d| d.content.as_deref())
                    .unwrap_or(&item.preview);
                content
                    .lines()
                    .take(PREVIEW_PANEL_LINES)
                    .map(ToOwned::to_owned)
                    .collect()
            }
        }
    }
}

/// Resolves the OSC 8 hyperlink URL for the preview panel.
///
/// Uses the fetched detail `content` (which always carries the real URL even when a link paste
/// was renamed via `userEditName` and its summary `preview` is a display title). Returns `None`
/// before detail arrives so the panel renders plain text instead of linking a title.
fn resolve_preview_link<'a>(
    selected: Option<&CliPasteSummaryDto>,
    detail: Option<&'a CliPasteDetailDto>,
) -> Option<&'a str> {
    let item = selected.filter(|it| it.type_name == "link")?;
    detail
        .filter(|d| d.id == item.id)
        .and_then(|d| d.content.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link_summary(id: i64, preview: &str) -> CliPasteSummaryDto {
        CliPasteSummaryDto {
            id,
            type_name: "link".into(),
            source: None,
            size: preview.len() as i64,
            tagged: false,
            create_time: 0,
            preview: preview.into(),
            remote: false,
        }
    }

    fn link_detail(id: i64, url: &str) -> CliPasteDetailDto {
        CliPasteDetailDto {
            id,
            type_name: "link".into(),
            source: None,
            size: url.len() as i64,
            tagged: false,
            create_time: 0,
            remote: false,
            hash: "h".into(),
            content: Some(url.into()),
            raw_content: None,
            file_paths: Vec::new(),
        }
    }

    #[test]
    fn preview_link_uses_fetched_detail_url_not_renamed_summary_title() {
        let renamed = link_summary(42, "Release notes");
        // Before detail arrives, never hyperlink the display title.
        assert_eq!(resolve_preview_link(Some(&renamed), None), None);
        // Stale detail from another paste is ignored.
        let other_detail = link_detail(99, "https://wrong.example/");
        assert_eq!(
            resolve_preview_link(Some(&renamed), Some(&other_detail)),
            None
        );
        // Matching detail supplies the true URL.
        let detail = link_detail(42, "https://example.org/releases ");
        assert_eq!(
            resolve_preview_link(Some(&renamed), Some(&detail)),
            Some("https://example.org/releases")
        );
    }
}
