//! Diffs successive snapshots of the newest-first paste window into a stream of newly arrived
//! rows for `/cli/watch` (1:1 port of Kotlin `CliWatchTracker.kt`).

use std::collections::HashMap;

use crosspaste_core::paste::{PasteData, paste_state};

struct KnownRow {
    create_time: i64,
    reported: bool,
}

/// Tracks which rows in a bounded newest-first paste window have already been seen/reported.
///
/// A row counts as arrived when it becomes `LOADED` with a `create_time` not yet reported:
/// - a fresh capture (local, remote-synced, or CLI copy),
/// - a `LOADING` row observed earlier finishing its release,
/// - an existing row re-copied (whose `create_time` is bumped).
///
/// Old rows sliding back into the window after newer rows are deleted are silently adopted
/// (identified by `create_time <= baseline_floor && id <= baseline_max_id`).
pub struct CliWatchTracker {
    known: HashMap<i64, KnownRow>,
    baseline_floor: i64,
    baseline_max_id: i64,
}

impl CliWatchTracker {
    pub fn new(baseline: &[PasteData], window_limit: usize) -> Self {
        let baseline_floor = if baseline.len() < window_limit {
            i64::MIN
        } else {
            baseline
                .iter()
                .map(|row| row.create_time)
                .min()
                .unwrap_or(i64::MIN)
        };
        let baseline_max_id = baseline.iter().map(|row| row.id).max().unwrap_or(i64::MIN);
        let mut known = HashMap::with_capacity(baseline.len());
        for row in baseline {
            known.insert(
                row.id,
                KnownRow {
                    create_time: row.create_time,
                    reported: row.paste_state == paste_state::LOADED,
                },
            );
        }
        Self {
            known,
            baseline_floor,
            baseline_max_id,
        }
    }

    /// Returns rows that newly arrived in this snapshot, oldest first (`rows` is newest first).
    pub fn on_window(&mut self, rows: &[PasteData]) -> Vec<PasteData> {
        let mut arrived = Vec::new();
        for row in rows.iter().rev() {
            let loaded = row.paste_state == paste_state::LOADED;
            match self.known.get_mut(&row.id) {
                None => {
                    let preexisting =
                        row.create_time <= self.baseline_floor && row.id <= self.baseline_max_id;
                    let report = loaded && !preexisting;
                    self.known.insert(
                        row.id,
                        KnownRow {
                            create_time: row.create_time,
                            reported: report || preexisting,
                        },
                    );
                    if report {
                        arrived.push(row.clone());
                    }
                }
                Some(known_row) if row.create_time > known_row.create_time => {
                    known_row.create_time = row.create_time;
                    known_row.reported = loaded;
                    if loaded {
                        arrived.push(row.clone());
                    }
                }
                Some(known_row) if !known_row.reported && loaded => {
                    known_row.reported = true;
                    arrived.push(row.clone());
                }
                Some(_) => {}
            }
        }
        arrived
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, create_time: i64, state: i32) -> PasteData {
        PasteData {
            id,
            create_time,
            paste_state: state,
            ..PasteData::default()
        }
    }

    #[test]
    fn reports_fresh_loading_to_loaded_and_recopied_rows_without_replaying_baseline() {
        let baseline = vec![
            row(3, 300, paste_state::LOADING),
            row(2, 200, paste_state::LOADED),
            row(1, 100, paste_state::LOADED),
        ];
        let mut tracker = CliWatchTracker::new(&baseline, 10);

        // No change -> no events.
        assert!(tracker.on_window(&baseline).is_empty());

        // Row 3 finishes loading, row 4 arrives, row 1 is re-copied (create_time bumped).
        let next = vec![
            row(4, 450, paste_state::LOADED),
            row(1, 400, paste_state::LOADED),
            row(3, 300, paste_state::LOADED),
            row(2, 200, paste_state::LOADED),
        ];
        let arrived: Vec<i64> = tracker.on_window(&next).into_iter().map(|r| r.id).collect();
        assert_eq!(arrived, vec![3, 1, 4]);
    }

    #[test]
    fn ignores_old_row_sliding_back_but_reports_lagging_clock_remote_arrival() {
        let baseline = vec![
            row(10, 1000, paste_state::LOADED),
            row(9, 900, paste_state::LOADED),
        ];
        let mut tracker = CliWatchTracker::new(&baseline, 2);

        // Row 10 deleted -> old row 8 (id <= 10, time <= 900) slides in: must NOT report.
        // Remote row 11 arrives with lagging clock (time 500 <= 900, but id 11 > 10): MUST report.
        let next = vec![
            row(9, 900, paste_state::LOADED),
            row(8, 800, paste_state::LOADED),
            row(11, 500, paste_state::LOADED),
        ];
        let arrived: Vec<i64> = tracker.on_window(&next).into_iter().map(|r| r.id).collect();
        assert_eq!(arrived, vec![11]);
    }
}
