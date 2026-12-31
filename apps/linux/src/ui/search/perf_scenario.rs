//! Opt-in in-process runtime performance scenario driver (`CROSSPASTE_PERF_SCENARIO`).
//!
//! Inactive (zero overhead) unless `CROSSPASTE_PERF_SCENARIO` is set. Drives repeatable
//! Search Window open, long-list horizontal scrolling (via GTK4 `GdkFrameClock` tick callbacks),
//! FTS5 search filtering, and idle teardown settlement while emitting flushed
//! `CROSSPASTE_PERF_JSON:{...}` records to `stderr` for `tools/perf/runtime_benchmark.py`.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::glib;
use gtk4::prelude::*;

use super::ShellController;

pub const ENV_KEY: &str = "CROSSPASTE_PERF_SCENARIO";
const JSON_PREFIX: &str = "CROSSPASTE_PERF_JSON:";

#[derive(Debug, Clone, PartialEq)]
pub struct PerfScenarioConfig {
    pub idle_ms: u64,
    pub scroll_cards: usize,
    pub step_px: f64,
    pub max_scroll_ms: u64,
    pub query: String,
    pub settle_ms: u64,
    pub skip_open: bool,
}

impl Default for PerfScenarioConfig {
    fn default() -> Self {
        Self {
            idle_ms: 0,
            scroll_cards: 0,
            step_px: 240.0,
            max_scroll_ms: 20_000,
            query: String::new(),
            settle_ms: 3_000,
            skip_open: false,
        }
    }
}

impl PerfScenarioConfig {
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var(ENV_KEY).ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(Self::parse(trimmed))
    }

    pub fn parse(raw: &str) -> Self {
        let mut cfg = Self::default();
        for part in raw.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "idle_ms" => {
                    if let Ok(n) = val.parse::<u64>() {
                        cfg.idle_ms = n;
                    }
                }
                "scroll_cards" => {
                    if let Ok(n) = val.parse::<usize>() {
                        cfg.scroll_cards = n;
                    }
                }
                "step_px" => {
                    if let Ok(n) = val.parse::<f64>()
                        && n > 0.0
                    {
                        cfg.step_px = n;
                    }
                }
                "max_scroll_ms" => {
                    if let Ok(n) = val.parse::<u64>()
                        && n >= 100
                    {
                        cfg.max_scroll_ms = n;
                    }
                }
                "query" => {
                    cfg.query = val.to_owned();
                }
                "settle_ms" => {
                    if let Ok(n) = val.parse::<u64>() {
                        cfg.settle_ms = n;
                    }
                }
                "skip_open" => {
                    cfg.skip_open = val == "1" || val.eq_ignore_ascii_case("true");
                }
                _ => {}
            }
        }
        cfg
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PerfFrameStats {
    pub frames: usize,
    pub duration_ms: f64,
    pub avg_fps: f64,
    pub p50_frame_ms: f64,
    pub p95_frame_ms: f64,
    pub p99_frame_ms: f64,
    pub max_frame_ms: f64,
    pub dropped_frames_60hz: usize,
    pub severe_jank_frames: usize,
    pub refresh_hz: f64,
}

impl PerfFrameStats {
    pub fn compute(frame_times_ms: &[f64], duration_ms: f64, refresh_hz: f64) -> Self {
        let count = frame_times_ms.len();
        if count == 0 {
            return Self {
                frames: 0,
                duration_ms: duration_ms.max(0.0),
                avg_fps: 0.0,
                p50_frame_ms: 0.0,
                p95_frame_ms: 0.0,
                p99_frame_ms: 0.0,
                max_frame_ms: 0.0,
                dropped_frames_60hz: 0,
                severe_jank_frames: 0,
                refresh_hz,
            };
        }
        let mut sorted = frame_times_ms.to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let avg_fps = if duration_ms > 0.0 {
            (count as f64 * 1000.0) / duration_ms
        } else {
            0.0
        };
        let dropped_frames_60hz = sorted.iter().filter(|&&dt| dt > 20.0).count();
        let severe_jank_frames = sorted.iter().filter(|&&dt| dt > 33.34).count();
        Self {
            frames: count,
            duration_ms,
            avg_fps,
            p50_frame_ms: percentile(&sorted, 0.50),
            p95_frame_ms: percentile(&sorted, 0.95),
            p99_frame_ms: percentile(&sorted, 0.99),
            max_frame_ms: *sorted.last().unwrap_or(&0.0),
            dropped_frames_60hz,
            severe_jank_frames,
            refresh_hz,
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let clamped = p.clamp(0.0, 1.0);
    let idx = ((sorted.len() - 1) as f64 * clamped).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn escape_json_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn emit_json_line(body: &str) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{JSON_PREFIX}{body}");
    let _ = stderr.flush();
}

pub fn is_enabled() -> bool {
    PerfScenarioConfig::from_env().is_some()
}

pub struct PerfScenarioState {
    started: bool,
    process_start: Instant,
    config: PerfScenarioConfig,
}

impl PerfScenarioState {
    pub fn from_env() -> Option<Self> {
        let config = PerfScenarioConfig::from_env()?;
        Some(Self {
            started: false,
            process_start: Instant::now(),
            config,
        })
    }
}

pub fn on_host_ready(shell: &Rc<ShellController>, first_launch: bool) {
    let Some(cfg) = ({
        let mut slot = shell.perf_scenario.borrow_mut();
        let Some(state) = slot.as_mut() else {
            return;
        };
        if state.started {
            return;
        }
        state.started = true;
        let process_ms = state.process_start.elapsed().as_secs_f64() * 1000.0;
        emit_json_line(&format!(
            "{{\"event\":\"host_ready\",\"first_launch\":{first_launch},\"process_ms\":{:.2}}}",
            round2(process_ms)
        ));
        Some(state.config.clone())
    }) else {
        return;
    };

    // Keep GTK alive even after hiding the Search Window when running headless/Xvfb without tray.
    if shell.hold_guard.borrow().is_none()
        && let Some(app) = shell.window.application()
    {
        *shell.hold_guard.borrow_mut() = Some(app.hold());
    }

    let shell_weak = Rc::downgrade(shell);
    let delay = Duration::from_millis(cfg.idle_ms);
    glib::timeout_add_local_once(delay, move || {
        emit_json_line(&format!(
            "{{\"event\":\"idle_complete\",\"idle_ms\":{}}}",
            cfg.idle_ms
        ));
        let Some(shell) = shell_weak.upgrade() else {
            return;
        };
        if cfg.skip_open {
            emit_json_line("{\"event\":\"scenario_complete\"}");
            return;
        }
        begin_open_phase(shell, cfg);
    });
}

fn begin_open_phase(shell: Rc<ShellController>, cfg: PerfScenarioConfig) {
    let open_start = Instant::now();
    shell.reopen_window();
    let sync_open_ms = open_start.elapsed().as_secs_f64() * 1000.0;

    let shell_weak = Rc::downgrade(&shell);
    let cfg_cell = Rc::new(RefCell::new(Some(cfg)));
    glib::timeout_add_local(Duration::from_millis(8), move || {
        let Some(shell) = shell_weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let ready = shell.store.borrow().is_display_current();
        let timed_out = open_start.elapsed() >= Duration::from_secs(5);
        if !ready && !timed_out {
            return glib::ControlFlow::Continue;
        }
        let Some(cfg) = cfg_cell.borrow_mut().take() else {
            return glib::ControlFlow::Break;
        };
        let shell_for_frame = shell.clone();
        // Wait for one composited frame via GTK4 frame clock.
        let fired = Rc::new(RefCell::new(false));
        let fired_tick = fired.clone();
        let cfg_tick = Rc::new(RefCell::new(Some(cfg)));
        let cfg_fallback = cfg_tick.clone();
        let shell_fallback = Rc::downgrade(&shell);

        shell.window.add_tick_callback(move |_, _| {
            if *fired_tick.borrow() {
                return glib::ControlFlow::Break;
            }
            *fired_tick.borrow_mut() = true;
            if let Some(cfg) = cfg_tick.borrow_mut().take() {
                finish_open_and_continue(shell_for_frame.clone(), cfg, open_start, sync_open_ms);
            }
            glib::ControlFlow::Break
        });

        // Safety fallback if display clock is throttled on a headless Xvfb server.
        glib::timeout_add_local_once(Duration::from_millis(120), move || {
            if *fired.borrow() {
                return;
            }
            *fired.borrow_mut() = true;
            if let (Some(shell), Some(cfg)) =
                (shell_fallback.upgrade(), cfg_fallback.borrow_mut().take())
            {
                finish_open_and_continue(shell, cfg, open_start, sync_open_ms);
            }
        });

        glib::ControlFlow::Break
    });
}

fn finish_open_and_continue(
    shell: Rc<ShellController>,
    cfg: PerfScenarioConfig,
    open_start: Instant,
    sync_open_ms: f64,
) {
    let first_frame_ms = open_start.elapsed().as_secs_f64() * 1000.0;
    let loaded_items = shell.store.borrow().items().len();
    let mounted_cards = shell.card_strip.mounted_card_count();
    emit_json_line(&format!(
        "{{\"active_cells\":{mounted_cards},\"event\":\"search_opened\",\"first_frame_ms\":{:.2},\"loaded_items\":{loaded_items},\"open_ms\":{:.2},\"recycled_pool\":0}}",
        round2(first_frame_ms),
        round2(sync_open_ms)
    ));

    if cfg.scroll_cards > 0 {
        begin_scroll_phase(shell, cfg);
    } else {
        begin_filter_or_close_phase(shell, cfg);
    }
}

fn begin_scroll_phase(shell: Rc<ShellController>, cfg: PerfScenarioConfig) {
    struct ScrollRun {
        start: Instant,
        last_frame: Instant,
        last_growth: Instant,
        last_loaded_count: usize,
        frame_times_ms: Vec<f64>,
        total_distance_px: f64,
        max_offset_px: f64,
        done: bool,
    }

    let now = Instant::now();
    let state = Rc::new(RefCell::new(ScrollRun {
        start: now,
        last_frame: now,
        last_growth: now,
        last_loaded_count: shell.store.borrow().items().len(),
        frame_times_ms: Vec::with_capacity(1200),
        total_distance_px: 0.0,
        max_offset_px: 0.0,
        done: false,
    }));

    let shell_weak = Rc::downgrade(&shell);
    let cfg_rc = Rc::new(cfg);

    let state_watchdog = state.clone();
    let shell_watchdog = Rc::downgrade(&shell);
    let cfg_watchdog = cfg_rc.clone();
    glib::timeout_add_local_once(
        Duration::from_millis(cfg_rc.max_scroll_ms + 2_000),
        move || {
            let mut run = state_watchdog.borrow_mut();
            if run.done {
                return;
            }
            run.done = true;
            if let Some(shell) = shell_watchdog.upgrade() {
                let elapsed_ms = run.start.elapsed().as_secs_f64() * 1000.0;
                let stats = PerfFrameStats::compute(&run.frame_times_ms, elapsed_ms, 60.0);
                let card_stride = f64::from(shell.metrics.get().card_stride().max(1));
                let cards_traversed = (run.max_offset_px / card_stride).round() as usize;
                let loaded_count = shell.store.borrow().items().len();
                let active_cells = shell.card_strip.mounted_card_count();
                emit_json_line(&format!(
                    "{{\"active_cells\":{active_cells},\"avg_fps\":{:.2},\"cards_loaded\":{loaded_count},\"cards_traversed\":{cards_traversed},\"distance_px\":{:.2},\"dropped_frames_60hz\":{},\"duration_ms\":{:.2},\"event\":\"scroll_complete\",\"frames\":{},\"max_frame_ms\":{:.2},\"max_offset_px\":{:.2},\"p50_frame_ms\":{:.2},\"p95_frame_ms\":{:.2},\"p99_frame_ms\":{:.2},\"recycled_pool\":0,\"refresh_hz\":{:.2},\"severe_jank_frames\":{}}}",
                    round2(stats.avg_fps),
                    round2(run.total_distance_px),
                    stats.dropped_frames_60hz,
                    round2(stats.duration_ms),
                    stats.frames,
                    round2(stats.max_frame_ms),
                    round2(run.max_offset_px),
                    round2(stats.p50_frame_ms),
                    round2(stats.p95_frame_ms),
                    round2(stats.p99_frame_ms),
                    round2(stats.refresh_hz),
                    stats.severe_jank_frames,
                ));
                let next_cfg = (*cfg_watchdog).clone();
                glib::idle_add_local_once(move || {
                    begin_filter_or_close_phase(shell, next_cfg);
                });
            }
        },
    );

    shell.window.add_tick_callback(move |window, frame_clock| {
        let Some(shell) = shell_weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let mut run = state.borrow_mut();
        if run.done {
            return glib::ControlFlow::Break;
        }
        let now = Instant::now();
        let dt_ms = now.duration_since(run.last_frame).as_secs_f64() * 1000.0;
        run.last_frame = now;
        if dt_ms > 0.0 {
            run.frame_times_ms.push(dt_ms);
        }

        let hadj = shell.card_strip.scrolled.hadjustment();
        let current_x = hadj.value();
        let max_x = (hadj.upper() - hadj.page_size()).max(0.0);
        let card_stride = f64::from(shell.metrics.get().card_stride().max(1));
        let target_max_offset = card_stride * (cfg_rc.scroll_cards as f64);

        let (loaded_count, has_more) = {
            let store = shell.store.borrow();
            (store.items().len(), store.has_more())
        };
        if loaded_count != run.last_loaded_count {
            run.last_loaded_count = loaded_count;
            run.last_growth = now;
        }

        if max_x > current_x {
            let next_x = (current_x + cfg_rc.step_px).min(max_x);
            let moved = next_x - current_x;
            if moved > 0.0 {
                run.total_distance_px += moved;
                run.max_offset_px = run.max_offset_px.max(next_x);
                run.last_growth = now;
                hadj.set_value(next_x);
            }
        }

        if has_more && (max_x - current_x) < card_stride * 12.0 {
            shell.trigger_load_more();
        }

        let elapsed_ms = run.start.elapsed().as_secs_f64() * 1000.0;
        let stalled_ms = run.last_growth.elapsed().as_secs_f64() * 1000.0;
        let reached_target = target_max_offset > 0.0 && run.max_offset_px >= target_max_offset;
        let reached_end = !has_more && (max_x - current_x) <= 1.0 && stalled_ms >= 250.0;
        let timed_out = elapsed_ms >= cfg_rc.max_scroll_ms as f64;
        let stalled_out = stalled_ms >= 2_500.0;

        if reached_target || reached_end || timed_out || stalled_out {
            run.done = true;
            let fps_hint = frame_clock.fps();
            let refresh_hz = if fps_hint > 1.0 { fps_hint } else { 60.0 };
            let stats = PerfFrameStats::compute(&run.frame_times_ms, elapsed_ms, refresh_hz);
            let cards_traversed = (run.max_offset_px / card_stride).round() as usize;
            let active_cells = shell.card_strip.mounted_card_count();
            emit_json_line(&format!(
                "{{\"active_cells\":{active_cells},\"avg_fps\":{:.2},\"cards_loaded\":{loaded_count},\"cards_traversed\":{cards_traversed},\"distance_px\":{:.2},\"dropped_frames_60hz\":{},\"duration_ms\":{:.2},\"event\":\"scroll_complete\",\"frames\":{},\"max_frame_ms\":{:.2},\"max_offset_px\":{:.2},\"p50_frame_ms\":{:.2},\"p95_frame_ms\":{:.2},\"p99_frame_ms\":{:.2},\"recycled_pool\":0,\"refresh_hz\":{:.2},\"severe_jank_frames\":{}}}",
                round2(stats.avg_fps),
                round2(run.total_distance_px),
                stats.dropped_frames_60hz,
                round2(stats.duration_ms),
                stats.frames,
                round2(stats.max_frame_ms),
                round2(run.max_offset_px),
                round2(stats.p50_frame_ms),
                round2(stats.p95_frame_ms),
                round2(stats.p99_frame_ms),
                round2(stats.refresh_hz),
                stats.severe_jank_frames,
            ));
            let next_shell = shell.clone();
            let next_cfg = (*cfg_rc).clone();
            let _ = window;
            glib::idle_add_local_once(move || {
                begin_filter_or_close_phase(next_shell, next_cfg);
            });
            return glib::ControlFlow::Break;
        }

        glib::ControlFlow::Continue
    });
}

fn begin_filter_or_close_phase(shell: Rc<ShellController>, cfg: PerfScenarioConfig) {
    if cfg.query.is_empty() {
        begin_close_phase(shell, cfg);
        return;
    }
    let filter_start = Instant::now();
    let prev_gen = shell.store.borrow().generation();
    let query = cfg.query.clone();
    shell
        .store
        .borrow_mut()
        .set_pending_search_text(query.clone());
    shell.store.borrow_mut().set_search_text(query.clone());

    let shell_weak = Rc::downgrade(&shell);
    let cfg_cell = Rc::new(RefCell::new(Some(cfg)));
    glib::timeout_add_local(Duration::from_millis(8), move || {
        let Some(shell) = shell_weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        let (done, matched) = {
            let store = shell.store.borrow();
            (
                store.is_display_current() && store.generation() != prev_gen,
                store.items().len(),
            )
        };
        if !done && filter_start.elapsed() < Duration::from_secs(5) {
            return glib::ControlFlow::Continue;
        }
        let Some(cfg) = cfg_cell.borrow_mut().take() else {
            return glib::ControlFlow::Break;
        };
        let filter_ms = filter_start.elapsed().as_secs_f64() * 1000.0;
        emit_json_line(&format!(
            "{{\"event\":\"search_filter_complete\",\"filter_ms\":{:.2},\"matched_items\":{matched},\"query\":{}}}",
            round2(filter_ms),
            escape_json_str(&cfg.query),
        ));
        shell
            .store
            .borrow_mut()
            .set_pending_search_text(String::new());
        shell.store.borrow_mut().set_search_text(String::new());
        let next_shell = shell.clone();
        glib::timeout_add_local_once(Duration::from_millis(120), move || {
            begin_close_phase(next_shell, cfg);
        });
        glib::ControlFlow::Break
    });
}

fn begin_close_phase(shell: Rc<ShellController>, cfg: PerfScenarioConfig) {
    let close_start = Instant::now();
    shell.close_or_hide_window();
    let close_ms = close_start.elapsed().as_secs_f64() * 1000.0;
    emit_json_line(&format!(
        "{{\"close_ms\":{:.2},\"event\":\"search_closed\"}}",
        round2(close_ms)
    ));

    glib::timeout_add_local_once(Duration::from_millis(cfg.settle_ms), move || {
        emit_json_line("{\"event\":\"scenario_complete\"}");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_scenario_config_handles_valid_and_invalid_tokens() {
        let cfg = PerfScenarioConfig::parse(
            "idle_ms=30000,scroll_cards=1200,step_px=180.5,max_scroll_ms=15000,query=alpha,settle_ms=4000,skip_open=1,unknown=foo",
        );
        assert_eq!(cfg.idle_ms, 30_000);
        assert_eq!(cfg.scroll_cards, 1200);
        assert!((cfg.step_px - 180.5).abs() < 1e-6);
        assert_eq!(cfg.max_scroll_ms, 15_000);
        assert_eq!(cfg.query, "alpha");
        assert_eq!(cfg.settle_ms, 4_000);
        assert!(cfg.skip_open);
    }

    #[test]
    fn frame_stats_compute_percentiles_and_drops() {
        let samples = vec![16.5, 16.6, 16.7, 22.0, 40.0];
        let stats = PerfFrameStats::compute(&samples, 111.8, 60.0);
        assert_eq!(stats.frames, 5);
        assert_eq!(stats.dropped_frames_60hz, 2);
        assert_eq!(stats.severe_jank_frames, 1);
        assert!((stats.p50_frame_ms - 16.7).abs() < 1e-6);
        assert!((stats.max_frame_ms - 40.0).abs() < 1e-6);
    }
}
