//! Numeric Counter widget and stepping/parsing logic matching Kotlin `Counter.kt`.

use super::*;

/// Weak handle to a mounted `setting_counter_control` allowing in-place synchronization
/// when a `SettingsSnapshot` arrives without rebuilding the page or discarding a focused
/// sibling counter's draft.
#[derive(Clone)]
pub struct SettingCounterHandle {
    entry: glib::WeakRef<gtk4::Entry>,
    dec_btn: glib::WeakRef<gtk4::Button>,
    inc_btn: glib::WeakRef<gtk4::Button>,
    current: Rc<std::cell::Cell<i64>>,
    updating: Rc<std::cell::Cell<bool>>,
    min: i64,
    max: Option<i64>,
    step: i64,
    enabled: Rc<std::cell::Cell<bool>>,
}

impl SettingCounterHandle {
    /// Updates interactive sensitivity in place without rebuilding the counter widget.
    pub fn set_enabled(&self, enabled: bool) -> bool {
        let (Some(entry), Some(dec), Some(inc)) = (
            self.entry.upgrade(),
            self.dec_btn.upgrade(),
            self.inc_btn.upgrade(),
        ) else {
            return false;
        };
        self.enabled.set(enabled);
        entry.set_sensitive(enabled);
        let base = counter_parse_value(entry.text().as_str(), self.min, self.max)
            .unwrap_or_else(|| self.current.get());
        dec.set_sensitive(
            enabled && counter_stepped_value(base, -self.step, self.min, self.max).is_some(),
        );
        inc.set_sensitive(
            enabled && counter_stepped_value(base, self.step, self.min, self.max).is_some(),
        );
        true
    }

    /// Synchronizes the persisted value in place. Returns `false` if any underlying widget has
    /// been dropped. Preserves uncommitted drafts when this counter's persisted value did not
    /// change or when the user is actively editing this entry.
    pub fn sync_value(&self, next: i64) -> bool {
        self.sync_value_inner(next, false)
    }

    /// Forces the entry text and step buttons to match `next` (used to revert a failed save).
    pub fn force_sync_value(&self, next: i64) -> bool {
        self.sync_value_inner(next, true)
    }

    fn sync_value_inner(&self, next: i64, force: bool) -> bool {
        let (Some(entry), Some(dec), Some(inc)) = (
            self.entry.upgrade(),
            self.dec_btn.upgrade(),
            self.inc_btn.upgrade(),
        ) else {
            return false;
        };
        let enabled = self.enabled.get();
        let prev = self.current.replace(next);
        if !force && prev == next {
            return true;
        }
        let current_text = entry.text();
        if !force && entry.has_focus() && current_text.as_str() != prev.to_string() {
            let base =
                counter_parse_value(current_text.as_str(), self.min, self.max).unwrap_or(next);
            dec.set_sensitive(
                enabled && counter_stepped_value(base, -self.step, self.min, self.max).is_some(),
            );
            inc.set_sensitive(
                enabled && counter_stepped_value(base, self.step, self.min, self.max).is_some(),
            );
            return true;
        }

        let next_str = next.to_string();
        if current_text.as_str() != next_str {
            self.updating.set(true);
            entry.set_text(&next_str);
            self.updating.set(false);
        }
        dec.set_sensitive(
            enabled && counter_stepped_value(next, -self.step, self.min, self.max).is_some(),
        );
        inc.set_sensitive(
            enabled && counter_stepped_value(next, self.step, self.min, self.max).is_some(),
        );
        true
    }
}

/// Builds the unified bordered `[- | value unit | +]` counter matching Kotlin `Counter.kt`
/// and macOS `CrossPasteCounterControl` (`34 px` tall), returning both the container widget
/// and a weak [`SettingCounterHandle`] for in-place snapshot sync.
///
/// Text edits validate the draft in place and refresh the `-`/`+` sensitivity immediately without
/// triggering async settings writes mid-keystroke (preventing multi-digit input interruption).
/// Persistence commits on `-`/`+` clicks, `Enter`, or focus leave. All widget handles captured by
/// signal closures use `WeakRef` so destroyed counters drop cleanly without reference cycles.
#[allow(clippy::too_many_arguments)]
pub fn setting_counter_control(
    value: i64,
    min: i64,
    max: Option<i64>,
    step: i64,
    unit: &str,
    enabled: bool,
    on_change: Rc<dyn Fn(i64)>,
) -> (gtk4::Box, SettingCounterHandle) {
    let container = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    container.add_css_class("cp-counter");
    container.set_valign(gtk4::Align::Center);
    container.set_overflow(gtk4::Overflow::Hidden);

    let current = Rc::new(std::cell::Cell::new(value));
    let updating = Rc::new(std::cell::Cell::new(false));

    let dec_btn = gtk4::Button::new();
    dec_btn.add_css_class("cp-counter-btn");
    dec_btn.set_size_request(30, 32);
    dec_btn.set_focus_on_click(false);
    dec_btn.set_child(Some(&icon_image(CrossPasteIcon::Remove, 15)));

    let inc_btn = gtk4::Button::new();
    inc_btn.add_css_class("cp-counter-btn");
    inc_btn.set_size_request(30, 32);
    inc_btn.set_focus_on_click(false);
    inc_btn.set_child(Some(&icon_image(CrossPasteIcon::Add, 15)));

    let entry = gtk4::Entry::new();
    entry.add_css_class("cp-counter-entry");
    entry.set_text(&value.to_string());
    entry.set_width_chars(if unit.is_empty() { 4 } else { 3 });
    entry.set_max_width_chars(5);
    gtk4::prelude::EditableExt::set_alignment(&entry, if unit.is_empty() { 0.5 } else { 1.0 });
    entry.set_sensitive(enabled);

    let enabled_cell = Rc::new(std::cell::Cell::new(enabled));
    let update_step_buttons = {
        let dec_weak = dec_btn.downgrade();
        let inc_weak = inc_btn.downgrade();
        let en = enabled_cell.clone();
        Rc::new(move |val: i64| {
            let is_enabled = en.get();
            if let Some(dec) = dec_weak.upgrade() {
                dec.set_sensitive(
                    is_enabled && counter_stepped_value(val, -step, min, max).is_some(),
                );
            }
            if let Some(inc) = inc_weak.upgrade() {
                inc.set_sensitive(
                    is_enabled && counter_stepped_value(val, step, min, max).is_some(),
                );
            }
        })
    };
    update_step_buttons(value);

    let commit = {
        let cur = current.clone();
        let upd = updating.clone();
        let ent_weak = entry.downgrade();
        let refresh_btns = update_step_buttons.clone();
        let cb = on_change;
        Rc::new(move |next: i64| {
            let prev = cur.get();
            cur.set(next);
            upd.set(true);
            let next_str = next.to_string();
            if let Some(ent) = ent_weak.upgrade()
                && ent.text().as_str() != next_str
            {
                ent.set_text(&next_str);
            }
            upd.set(false);
            refresh_btns(next);
            if next != prev {
                cb(next);
            }
        })
    };

    {
        let cur = current.clone();
        let ent_weak = entry.downgrade();
        let commit_fn = commit.clone();
        dec_btn.connect_clicked(move |_| {
            let base = ent_weak
                .upgrade()
                .and_then(|ent| counter_parse_value(&ent.text(), min, max))
                .unwrap_or_else(|| cur.get());
            if let Some(next) = counter_stepped_value(base, -step, min, max) {
                commit_fn(next);
            }
        });
    }
    {
        let cur = current.clone();
        let ent_weak = entry.downgrade();
        let commit_fn = commit.clone();
        inc_btn.connect_clicked(move |_| {
            let base = ent_weak
                .upgrade()
                .and_then(|ent| counter_parse_value(&ent.text(), min, max))
                .unwrap_or_else(|| cur.get());
            if let Some(next) = counter_stepped_value(base, step, min, max) {
                commit_fn(next);
            }
        });
    }

    // Refresh `-`/`+` sensitivity as the user types a valid draft without writing partial prefixes.
    {
        let upd = updating.clone();
        let cur = current.clone();
        let refresh_btns = update_step_buttons.clone();
        entry.connect_changed(move |e| {
            if upd.get() {
                return;
            }
            let base = counter_parse_value(&e.text(), min, max).unwrap_or_else(|| cur.get());
            refresh_btns(base);
        });
    }

    let normalize_on_commit = {
        let cur = current.clone();
        let upd = updating.clone();
        let en = enabled_cell.clone();
        let refresh_btns = update_step_buttons;
        let commit_fn = commit;
        Rc::new(move |e: &gtk4::Entry| {
            if !en.get() {
                return;
            }
            if let Some(parsed) = counter_parse_value(&e.text(), min, max) {
                commit_fn(parsed);
            } else {
                let fallback = cur.get();
                upd.set(true);
                e.set_text(&fallback.to_string());
                upd.set(false);
                refresh_btns(fallback);
            }
        })
    };
    {
        let norm = normalize_on_commit.clone();
        entry.connect_activate(move |e| norm(e));
    }
    {
        let norm = normalize_on_commit;
        let ent_weak = entry.downgrade();
        let focus = gtk4::EventControllerFocus::new();
        focus.connect_leave(move |_| {
            if let Some(e) = ent_weak.upgrade() {
                norm(&e);
            }
        });
        entry.add_controller(focus);
    }

    let vsep1 = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vsep1.add_css_class("cp-counter-divider");
    let vsep2 = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vsep2.add_css_class("cp-counter-divider");

    let value_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
    value_box.add_css_class("cp-counter-value-box");
    value_box.set_valign(gtk4::Align::Center);
    value_box.set_halign(gtk4::Align::Center);
    value_box.set_size_request(56, -1);
    value_box.append(&entry);
    if !unit.is_empty() {
        let unit_lbl = gtk4::Label::new(Some(unit));
        unit_lbl.add_css_class("cp-counter-unit");
        value_box.append(&unit_lbl);
    }

    let handle = SettingCounterHandle {
        entry: entry.downgrade(),
        dec_btn: dec_btn.downgrade(),
        inc_btn: inc_btn.downgrade(),
        current,
        updating,
        min,
        max,
        step,
        enabled: enabled_cell,
    };

    container.append(&dec_btn);
    container.append(&vsep1);
    container.append(&value_box);
    container.append(&vsep2);
    container.append(&inc_btn);
    (container, handle)
}

/// Pure numeric stepping & draft parsing rules matching Kotlin `Counter.kt` and macOS
/// `CounterControlLogic`.
pub fn counter_stepped_value(current: i64, delta: i64, min: i64, max: Option<i64>) -> Option<i64> {
    let next = current.checked_add(delta)?;
    if next < min {
        return None;
    }
    if let Some(upper) = max
        && next > upper
    {
        return None;
    }
    Some(next)
}

/// Parses an ASCII-digit integer string within `[min, max]` for `Counter` inputs.
pub fn counter_parse_value(raw: &str, min: i64, max: Option<i64>) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: i64 = trimmed.parse().ok()?;
    if parsed < min {
        return None;
    }
    if let Some(upper) = max
        && parsed > upper
    {
        return None;
    }
    Some(parsed)
}
