//! Pure frame renderer for `crosspaste pick` (1:1 port of Kotlin `PickRenderer.kt`).

use std::collections::HashSet;

use super::model::{FilterBarKind, PickFilters, PickRow, TYPE_CYCLE, type_stage_index};
use crate::format::{
    display_cells, format_relative_time, format_size, sanitize_terminal_text,
    truncate_to_cell_width,
};
use crate::terminal::AnsiLevel;

/// Everything one frame needs; pure snapshot so rendering is unit-testable.
#[derive(Debug, Clone)]
pub struct PickFrameData<'a> {
    pub query: &'a str,
    pub rows: &'a [PickRow],
    pub selected: usize,
    pub total: i64,
    pub filters: &'a PickFilters,
    pub searching: bool,
    pub spinner_frame: usize,
    pub preview_open: bool,
    pub help_open: bool,
    pub filter_bar: Option<FilterBarKind>,
    pub tag_names: &'a [String],
    pub preview_lines: &'a [String],
    pub preview_link: Option<&'a str>,
    pub flash_selected: bool,
}

/// A rendered frame: `height` lines plus 1-based cursor cell and preview separator row.
#[derive(Debug, Clone)]
pub struct PickFrame {
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub preview_panel_row: Option<usize>,
}

pub const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const BRAND_START: u32 = 0x1E80FF;
const BRAND_END: u32 = 0x00E5C7;
const BRAND_TEXT: &str = "◤ CrossPaste";

pub const COMPACT_WIDTH_THRESHOLD: usize = 60;
pub const PREVIEW_PANEL_LINES: usize = 6;
/// Header + query + at least 3 list rows + separator + panel + footer.
pub const MIN_HEIGHT_FOR_PREVIEW_PANEL: usize = PREVIEW_PANEL_LINES + 1 + 6;

/// Downgrade-aware ANSI style helper (`AnsiLevel::None` outputs plain text; 16/256 skip gradient).
#[derive(Debug, Clone, Copy)]
pub struct StylePalette {
    level: AnsiLevel,
}

impl StylePalette {
    pub const fn new(level: AnsiLevel) -> Self {
        Self { level }
    }

    fn wrap(&self, sgr: &str, text: &str) -> String {
        if self.level == AnsiLevel::None || text.is_empty() {
            text.to_owned()
        } else {
            format!("\x1b[{sgr}m{text}\x1b[0m")
        }
    }

    pub fn accent(&self, text: &str) -> String {
        self.wrap("36", text)
    }

    pub fn accent_bold(&self, text: &str) -> String {
        self.wrap("1;36", text)
    }

    pub fn dim(&self, text: &str) -> String {
        self.wrap("2", text)
    }

    pub fn highlight(&self, text: &str) -> String {
        self.wrap("1;36", text)
    }

    pub fn selected(&self, text: &str) -> String {
        self.wrap("7", text)
    }

    pub fn flash(&self, text: &str) -> String {
        self.wrap("30;42", text)
    }

    pub fn type_styled(&self, type_name: &str, text: &str) -> String {
        let sgr = match type_name {
            "text" => "36",
            "link" => "94",
            "image" => "35",
            "file" => "33",
            "html" => "32",
            "rtf" => "2;32",
            "color" => "37",
            _ => "90",
        };
        self.wrap(sgr, text)
    }

    pub fn rgb(&self, r: u8, g: u8, b: u8, bold: bool, text: &str) -> String {
        if self.level == AnsiLevel::None || text.is_empty() {
            return text.to_owned();
        }
        let prefix = if bold { "1;" } else { "" };
        match self.level {
            AnsiLevel::Truecolor => format!("\x1b[{prefix}38;2;{r};{g};{b}m{text}\x1b[0m"),
            AnsiLevel::Ansi256 => {
                let idx = rgb_to_ansi256(r, g, b);
                format!("\x1b[{prefix}38;5;{idx}m{text}\x1b[0m")
            }
            AnsiLevel::Ansi16 => {
                let code = rgb_to_ansi16(r, g, b);
                format!("\x1b[{prefix}{code}m{text}\x1b[0m")
            }
            AnsiLevel::None => text.to_owned(),
        }
    }

    pub fn brand(&self) -> String {
        if self.level != AnsiLevel::Truecolor {
            return self.accent_bold(BRAND_TEXT);
        }
        let chars: Vec<char> = BRAND_TEXT.chars().collect();
        let last = chars.len().saturating_sub(1).max(1) as f32;
        let mut out = String::new();
        for (i, ch) in chars.into_iter().enumerate() {
            let t = i as f32 / last;
            let r = lerp_channel((BRAND_START >> 16) as u8, (BRAND_END >> 16) as u8, t);
            let g = lerp_channel((BRAND_START >> 8) as u8, (BRAND_END >> 8) as u8, t);
            let b = lerp_channel(BRAND_START as u8, BRAND_END as u8, t);
            let mut s = [0u8; 4];
            out.push_str(&self.rgb(r, g, b, true, ch.encode_utf8(&mut s)));
        }
        out
    }
}

fn lerp_channel(from: u8, to: u8, t: f32) -> u8 {
    let val = f32::from(from) + (f32::from(to) - f32::from(from)) * t;
    val.clamp(0.0, 255.0) as u8
}

fn rgb_to_ansi256(r: u8, g: u8, b: u8) -> u8 {
    let r6 = (u16::from(r) * 5 / 255) as u8;
    let g6 = (u16::from(g) * 5 / 255) as u8;
    let b6 = (u16::from(b) * 5 / 255) as u8;
    16 + 36 * r6 + 6 * g6 + b6
}

fn rgb_to_ansi16(r: u8, g: u8, b: u8) -> u8 {
    let high_r = r >= 128;
    let high_g = g >= 128;
    let high_b = b >= 128;
    match (high_r, high_g, high_b) {
        (false, false, false) => 90,
        (true, false, false) => 31,
        (false, true, false) => 32,
        (true, true, false) => 33,
        (false, false, true) => 34,
        (true, false, true) => 35,
        (false, true, true) => 36,
        (true, true, true) => 37,
    }
}

pub fn render_pick_frame(
    data: &PickFrameData<'_>,
    width: usize,
    height: usize,
    level: AnsiLevel,
) -> PickFrame {
    let style = StylePalette::new(level);
    let mut lines = Vec::with_capacity(height);

    lines.push(header_line(data, width, style));

    let visible_query = tail_to_cell_width(data.query, width.saturating_sub(4).max(1));
    lines.push(format!("{}{visible_query}", style.accent("❯ ")));

    if let Some(bar_kind) = data.filter_bar {
        lines.push(filter_bar_line(bar_kind, data, width, style));
    }

    let footer = footer_line(width, style);
    let preview_block = if preview_panel_visible(height, data.preview_open, data.help_open) {
        preview_block(data, width, style)
    } else {
        Vec::new()
    };
    let list_height = pick_list_height(
        height,
        data.preview_open,
        data.help_open,
        data.filter_bar.is_some(),
    );

    if data.help_open {
        lines.extend(help_block(list_height, width, style));
    } else {
        lines.extend(list_block(data, list_height, width, style));
    }

    let preview_panel_row = if preview_block.is_empty() {
        None
    } else {
        Some(lines.len() + 1)
    };
    lines.extend(preview_block);
    lines.push(footer);
    lines.truncate(height);

    let cursor_col = (3 + display_cells(&visible_query)).min(width.max(1));
    PickFrame {
        lines,
        cursor_row: 2,
        cursor_col,
        preview_panel_row,
    }
}

/// Longest suffix of `text` fitting in `max_cells`.
pub fn tail_to_cell_width(text: &str, max_cells: usize) -> String {
    let mut current = text;
    while display_cells(current) > max_cells {
        let mut chars = current.chars();
        if chars.next().is_none() {
            break;
        }
        current = chars.as_str();
    }
    current.to_owned()
}

fn header_line(data: &PickFrameData<'_>, width: usize, style: StylePalette) -> String {
    let counts = format!("{} / {}", data.rows.len(), data.total);
    let mut badge_parts = Vec::new();
    if !data.filters.types.is_empty() {
        badge_parts.push(format!("[{}]", data.filters.types.join("+")));
    }
    if let Some(tag) = &data.filters.tag {
        badge_parts.push(sanitize_terminal_text(&format!("[#{tag}]")));
    }
    badge_parts.push(if data.filters.sort_newest {
        "↓new".to_owned()
    } else {
        "↑old".to_owned()
    });
    let badges = badge_parts.join(" ");
    let spinner = if data.searching {
        format!(
            " {}",
            SPINNER_FRAMES[data.spinner_frame % SPINNER_FRAMES.len()]
        )
    } else {
        String::new()
    };

    let mut remaining = width;
    let mut fit = |text: &str| -> String {
        let fitted = truncate_to_cell_width(text, remaining);
        remaining = remaining.saturating_sub(display_cells(&fitted));
        fitted
    };

    let brand_fit = fit(BRAND_TEXT);
    let brand_styled = if brand_fit == BRAND_TEXT {
        style.brand()
    } else {
        style.accent_bold(&brand_fit)
    };
    let counts_fit = fit(&format!("  {counts}"));
    let badges_fit = fit(&format!("  {badges}"));
    let spinner_fit = fit(&spinner);

    format!(
        "{brand_styled}{}{}{}",
        style.dim(&counts_fit),
        style.accent(&badges_fit),
        style.accent(&spinner_fit)
    )
}

fn filter_bar_line(
    kind: FilterBarKind,
    data: &PickFrameData<'_>,
    width: usize,
    style: StylePalette,
) -> String {
    let (label, candidates, active_index): (&str, Vec<String>, Option<usize>) = match kind {
        FilterBarKind::Type => {
            let index = type_stage_index(&data.filters.types);
            let names = TYPE_CYCLE
                .iter()
                .map(|stage| {
                    if stage.is_empty() {
                        "all".to_owned()
                    } else {
                        stage.join("+")
                    }
                })
                .collect();
            ("type", names, index)
        }
        FilterBarKind::Tag => {
            if data.tag_names.is_empty() {
                return style.dim(&truncate_to_cell_width("  tag ▸ (no tags yet)", width));
            }
            let mut names = Vec::with_capacity(data.tag_names.len() + 1);
            names.push("(none)".to_owned());
            names.extend(data.tag_names.iter().map(|t| sanitize_terminal_text(t)));
            let index = match data.filters.tag.as_deref() {
                None => Some(0),
                Some(active_tag) => data
                    .tag_names
                    .iter()
                    .position(|t| t.eq_ignore_ascii_case(active_tag))
                    .map(|i| i + 1),
            };
            ("tag", names, index)
        }
    };

    let mut remaining = width;
    let mut fit = |text: &str| -> String {
        let fitted = truncate_to_cell_width(text, remaining);
        remaining = remaining.saturating_sub(display_cells(&fitted));
        fitted
    };

    let mut out = String::new();
    let prefix = fit(&format!("  {label} ▸ "));
    out.push_str(&style.accent(&prefix));
    for (i, candidate) in candidates.iter().enumerate() {
        let plain = fit(&format!(" {candidate} "));
        if plain.is_empty() {
            continue;
        }
        if active_index == Some(i) {
            out.push_str(&style.selected(&plain));
        } else {
            out.push_str(&style.dim(&plain));
        }
    }
    let hint = fit("  ←/→ choose · esc close");
    out.push_str(&style.dim(&hint));
    out
}

fn list_block(
    data: &PickFrameData<'_>,
    list_height: usize,
    width: usize,
    style: StylePalette,
) -> Vec<String> {
    if data.rows.is_empty() {
        let message = if data.query.is_empty() {
            "No pastes."
        } else {
            "No matches — esc clears the query."
        };
        let line = style.dim(&truncate_to_cell_width(&format!("  {message}"), width));
        return (0..list_height)
            .map(|i| if i == 0 { line.clone() } else { String::new() })
            .collect();
    }
    let first = scroll_offset(data.selected, data.rows.len(), list_height);
    (0..list_height)
        .map(|i| {
            let idx = first + i;
            let Some(row) = data.rows.get(idx) else {
                return String::new();
            };
            render_row(
                row,
                idx == data.selected,
                data.flash_selected && idx == data.selected,
                width,
                style,
            )
        })
        .collect()
}

/// Deterministic centered-ish scroll offset.
pub fn scroll_offset(selected: usize, row_count: usize, list_height: usize) -> usize {
    if row_count <= list_height {
        return 0;
    }
    let centered = selected.saturating_sub(list_height / 2);
    centered.min(row_count - list_height)
}

struct RowCells {
    fav: &'static str,
    id: String,
    type_name: String,
    origin: &'static str,
    time: String,
    size: String,
    compact: bool,
    preview: String,
}

fn row_cells(row: &PickRow, width: usize) -> RowCells {
    let item = &row.item;
    let compact = width < COMPACT_WIDTH_THRESHOLD;
    let fav = if item.tagged { "*" } else { " " };
    let id = format!("{:>8}", item.id);
    let type_name = format!("{:<6}", item.type_name);
    let origin = if item.remote { "R" } else { "L" };
    let time = if compact {
        String::new()
    } else {
        format!("{:<8}", format_relative_time(item.create_time))
    };
    let size = if compact {
        String::new()
    } else {
        format!("{:<6}", format_size(item.size))
    };
    let prefix_cells = 1
        + fav.len()
        + 1
        + id.len()
        + 1
        + type_name.len()
        + 1
        + if compact {
            0
        } else {
            origin.len() + 1 + time.len() + 1 + size.len() + 1
        };
    let preview_budget = width.saturating_sub(prefix_cells).max(1);
    let preview = truncate_to_cell_width(&row.display_text, preview_budget);
    RowCells {
        fav,
        id,
        type_name,
        origin,
        time,
        size,
        compact,
        preview,
    }
}

fn render_row(
    row: &PickRow,
    selected: bool,
    flash: bool,
    width: usize,
    style: StylePalette,
) -> String {
    let cells = row_cells(row, width);
    if selected {
        selected_row_line(&cells, flash, style)
    } else {
        plain_row_line(row, &cells, style)
    }
}

fn selected_row_line(cells: &RowCells, flash: bool, style: StylePalette) -> String {
    let columns = if cells.compact {
        format!("{} {} {}", cells.fav, cells.id, cells.type_name)
    } else {
        format!(
            "{} {} {} {} {} {}",
            cells.fav, cells.id, cells.type_name, cells.origin, cells.time, cells.size
        )
    };
    let content = format!("{columns} {}", cells.preview);
    let styled = if flash {
        style.flash(&content)
    } else {
        style.selected(&content)
    };
    format!("{}{styled}", style.accent("▌"))
}

fn plain_row_line(row: &PickRow, cells: &RowCells, style: StylePalette) -> String {
    let item = &row.item;
    let positions: HashSet<usize> = row.match_result.positions.iter().copied().collect();
    let highlighted = highlight_matches(&cells.preview, &positions, style);
    let type_colored = if item.type_name == "color" {
        color_swatch(&row.display_text, style)
            .unwrap_or_else(|| style.type_styled(&item.type_name, &cells.type_name))
    } else {
        style.type_styled(&item.type_name, &cells.type_name)
    };
    let tail = if cells.compact {
        String::new()
    } else {
        format!(
            "{} {} {} ",
            cells.origin,
            style.dim(&cells.time),
            style.dim(&cells.size)
        )
    };
    format!(
        " {} {} {type_colored} {tail}{highlighted}",
        cells.fav, cells.id
    )
}

/// Highlights matched char positions in contiguous runs.
pub fn highlight_matches(text: &str, positions: &HashSet<usize>, style: StylePalette) -> String {
    if positions.is_empty() {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut run = String::new();
    let mut run_highlighted = false;

    for (idx, ch) in text.chars().enumerate() {
        let highlighted = positions.contains(&idx);
        if highlighted != run_highlighted {
            if !run.is_empty() {
                if run_highlighted {
                    out.push_str(&style.highlight(&run));
                } else {
                    out.push_str(&run);
                }
                run.clear();
            }
            run_highlighted = highlighted;
        }
        run.push(ch);
    }
    if !run.is_empty() {
        if run_highlighted {
            out.push_str(&style.highlight(&run));
        } else {
            out.push_str(&run);
        }
    }
    out
}

/// Parses a `#?RRGGBB` or `#?RRGGBBAA` color token and returns an RGB swatch (`██    `).
pub fn color_swatch(preview_text: &str, style: StylePalette) -> Option<String> {
    let hex = find_hex_rgb(preview_text)?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    let r = ((value >> 16) & 0xFF) as u8;
    let g = ((value >> 8) & 0xFF) as u8;
    let b = (value & 0xFF) as u8;
    Some(format!("{}    ", style.rgb(r, g, b, false, "██")))
}

fn find_hex_rgb(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let has_hash = bytes[i] == b'#';
        let start = if has_hash { i + 1 } else { i };
        let before_ok = i == 0 || has_hash || !bytes[i - 1].is_ascii_alphanumeric();
        if before_ok && start + 6 <= bytes.len() {
            let mut hex_len = 0usize;
            while start + hex_len < bytes.len() && bytes[start + hex_len].is_ascii_hexdigit() {
                hex_len += 1;
            }
            let end = start + hex_len;
            let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if (hex_len == 6 || hex_len == 8) && after_ok {
                return std::str::from_utf8(&bytes[start..start + 6]).ok();
            }
        }
        i += 1;
    }
    None
}

fn preview_block(data: &PickFrameData<'_>, width: usize, style: StylePalette) -> Vec<String> {
    let title = "─ preview ";
    let title_cells = display_cells(title);
    let separator = format!("{title}{}", "─".repeat(width.saturating_sub(title_cells)));
    let mut lines = Vec::with_capacity(PREVIEW_PANEL_LINES + 1);
    lines.push(style.dim(&truncate_to_cell_width(&separator, width)));

    let content_budget = width.saturating_sub(2).max(1);
    for i in 0..PREVIEW_PANEL_LINES {
        let raw = data.preview_lines.get(i).map(String::as_str).unwrap_or("");
        let truncated = truncate_to_cell_width(&sanitize_terminal_text(raw), content_budget);
        let rendered = if i == 0
            && let Some(url) = data.preview_link
        {
            hyperlink(url, &truncated)
        } else {
            truncated
        };
        lines.push(format!("  {rendered}"));
    }
    lines
}

pub fn preview_panel_visible(height: usize, preview_open: bool, help_open: bool) -> bool {
    preview_open && !help_open && height >= MIN_HEIGHT_FOR_PREVIEW_PANEL
}

/// Single source of truth for how many list rows fit in a frame of `height`.
pub fn pick_list_height(
    height: usize,
    preview_open: bool,
    help_open: bool,
    filter_bar_open: bool,
) -> usize {
    let preview_rows = if preview_panel_visible(height, preview_open, help_open) {
        PREVIEW_PANEL_LINES + 1
    } else {
        0
    };
    let filter_rows = usize::from(filter_bar_open);
    height
        .saturating_sub(2 + filter_rows + preview_rows + 1)
        .max(1)
}

/// OSC 8 hyperlink; refuses URLs containing C0/C1 control characters.
pub fn hyperlink(url: &str, text: &str) -> String {
    if url
        .chars()
        .any(|c| c.is_control() || (0x80..=0x9F).contains(&(c as u32)))
    {
        return text.to_owned();
    }
    format!("\x1b]8;;{url}\x1b\\{text}\x1b]8;;\x1b\\")
}

fn help_block(list_height: usize, width: usize, style: StylePalette) -> Vec<String> {
    const ENTRIES: &[(&str, &str)] = &[
        ("enter", "copy the selected paste and exit"),
        ("ctrl-e", "edit the selected paste in $EDITOR"),
        ("ctrl-t", "open the type selector (←/→ choose)"),
        ("ctrl-g", "open the tag selector (←/→ choose)"),
        ("ctrl-s", "toggle newest/oldest order"),
        ("tab", "toggle the preview panel"),
        ("up/down, ctrl-p/n", "move the selection"),
        ("pgup/pgdn, home/end", "jump through the list"),
        (
            "esc",
            "close a selector or help, clear the query, or cancel",
        ),
        ("?", "toggle this help (when the query is empty)"),
    ];
    let key_col = if width >= 26 {
        20
    } else {
        width.saturating_sub(4).min(12)
    };
    let mut lines = Vec::with_capacity(ENTRIES.len() + 2);
    lines.push(String::new());
    lines.push(style.accent_bold(&truncate_to_cell_width("  Keys", width)));
    for &(key, desc) in ENTRIES {
        let prefix = truncate_to_cell_width("  ", width);
        let mut remaining = width.saturating_sub(display_cells(&prefix));
        let key_text = truncate_to_cell_width(&format!("{key:<key_col$}"), remaining);
        remaining = remaining.saturating_sub(display_cells(&key_text));
        let sep = if remaining > 0 && !key_text.ends_with(' ') {
            remaining = remaining.saturating_sub(1);
            " "
        } else {
            ""
        };
        let trimmed_desc = truncate_to_cell_width(desc, remaining);
        lines.push(format!(
            "{prefix}{}{sep}{}",
            style.highlight(&key_text),
            style.dim(&trimmed_desc)
        ));
    }
    (0..list_height)
        .map(|i| lines.get(i).cloned().unwrap_or_default())
        .collect()
}

fn footer_line(width: usize, style: StylePalette) -> String {
    let hints = "↵ copy   ^e edit   ^t type   ^g tag   ^s sort   ⇥ preview   ? help   esc quit";
    style.dim(&truncate_to_cell_width(hints, width))
}

#[cfg(test)]
mod tests {
    use crosspaste_cli_protocol::api::CliPasteSummaryDto;

    use super::super::fuzzy::fuzzy_match;
    use super::*;
    use crate::format::collapse_preview_whitespace;

    fn make_row(id: i64, preview: &str, type_name: &str) -> PickRow {
        let display_text = collapse_preview_whitespace(preview);
        PickRow {
            item: CliPasteSummaryDto {
                id,
                type_name: type_name.to_owned(),
                source: None,
                size: preview.len() as i64,
                tagged: false,
                create_time: 0,
                preview: preview.to_owned(),
                remote: false,
            },
            match_result: fuzzy_match("", &display_text).unwrap(),
            display_text,
        }
    }

    fn default_filters() -> PickFilters {
        PickFilters {
            types: Vec::new(),
            tag: None,
            sort_newest: true,
        }
    }

    #[test]
    fn plain_rendering_marks_selection_and_cursor_uses_display_cells() {
        let rows = vec![
            make_row(1, "first row", "text"),
            make_row(2, "second row", "text"),
        ];
        let filters = default_filters();
        let frame = render_pick_frame(
            &PickFrameData {
                query: "",
                rows: &rows,
                selected: 1,
                total: 2,
                filters: &filters,
                searching: false,
                spinner_frame: 0,
                preview_open: false,
                help_open: false,
                filter_bar: None,
                tag_names: &[],
                preview_lines: &[],
                preview_link: None,
                flash_selected: false,
            },
            80,
            24,
            AnsiLevel::None,
        );
        let selected_line = frame
            .lines
            .iter()
            .find(|l| l.contains("second row"))
            .unwrap();
        assert!(selected_line.starts_with('▌'));
        let unselected_line = frame
            .lines
            .iter()
            .find(|l| l.contains("first row"))
            .unwrap();
        assert!(unselected_line.starts_with(' '));

        let ascii = render_pick_frame(
            &PickFrameData {
                query: "ab",
                rows: &[],
                selected: 0,
                total: 0,
                filters: &filters,
                searching: false,
                spinner_frame: 0,
                preview_open: false,
                help_open: false,
                filter_bar: None,
                tag_names: &[],
                preview_lines: &[],
                preview_link: None,
                flash_selected: false,
            },
            80,
            24,
            AnsiLevel::None,
        );
        assert_eq!((ascii.cursor_row, ascii.cursor_col), (2, 5));

        let cjk = render_pick_frame(
            &PickFrameData {
                query: "剪贴",
                rows: &[],
                selected: 0,
                total: 0,
                filters: &filters,
                searching: false,
                spinner_frame: 0,
                preview_open: false,
                help_open: false,
                filter_bar: None,
                tag_names: &[],
                preview_lines: &[],
                preview_link: None,
                flash_selected: false,
            },
            80,
            24,
            AnsiLevel::None,
        );
        assert_eq!(cjk.cursor_col, 7);
    }

    #[test]
    fn help_preview_hyperlink_and_sanitization_match_kotlin() {
        let rows = vec![make_row(
            1,
            "evil\x1b[?1049l\x07payload\u{0090}more",
            "text",
        )];
        let filters = default_filters();
        let preview = vec!["detail\x1b]0;fake\x07".to_owned()];
        let frame = render_pick_frame(
            &PickFrameData {
                query: "",
                rows: &rows,
                selected: 0,
                total: 1,
                filters: &filters,
                searching: false,
                spinner_frame: 0,
                preview_open: true,
                help_open: false,
                filter_bar: None,
                tag_names: &[],
                preview_lines: &preview,
                preview_link: None,
                flash_selected: false,
            },
            80,
            24,
            AnsiLevel::None,
        );
        let body = frame.lines.join("\n");
        assert!(!body.contains('\x1b'));
        assert!(!body.contains('\x07'));
        assert!(!body.contains('\u{0090}'));
        assert!(body.contains("─ preview "));

        assert_eq!(hyperlink("https://x\x1b]0;fake", "text"), "text");
        assert!(hyperlink("https://example.com", "text").contains("\x1b]8;;https://example.com"));

        assert_eq!(tail_to_cell_width("abcdef", 3), "def");
        assert_eq!(tail_to_cell_width("剪贴板", 4), "贴板");
        assert_eq!(tail_to_cell_width("🎉abc", 3), "abc");

        assert!(color_swatch("#1E80FF", StylePalette::new(AnsiLevel::None)).is_some());
        assert!(color_swatch("not a color", StylePalette::new(AnsiLevel::None)).is_none());
    }

    #[test]
    fn list_height_matches_rendered_rows_for_every_layout_combination() {
        let rows: Vec<PickRow> = (1..=50)
            .map(|i| make_row(i, &format!("row {i}"), "text"))
            .collect();
        let filters = default_filters();
        let preview = vec!["x".to_owned()];

        for height in [8, 12, 24, 40] {
            for preview_open in [false, true] {
                for bar_open in [false, true] {
                    let frame = render_pick_frame(
                        &PickFrameData {
                            query: "",
                            rows: &rows,
                            selected: 0,
                            total: 50,
                            filters: &filters,
                            searching: false,
                            spinner_frame: 0,
                            preview_open,
                            help_open: false,
                            filter_bar: bar_open.then_some(FilterBarKind::Type),
                            tag_names: &[],
                            preview_lines: &preview,
                            preview_link: None,
                            flash_selected: false,
                        },
                        80,
                        height,
                        AnsiLevel::None,
                    );
                    let expected = pick_list_height(height, preview_open, false, bar_open);
                    let list_rows = frame
                        .lines
                        .iter()
                        .filter(|l| {
                            (l.starts_with(' ') && l.contains("row ")) || l.starts_with('▌')
                        })
                        .count();
                    assert_eq!(frame.lines.len(), height);
                    assert_eq!(list_rows, expected);
                }
            }
        }
    }

    #[test]
    fn truecolor_frames_carry_ansi_and_plain_frames_do_not() {
        let mut r = make_row(1, "styled", "text");
        r.match_result = fuzzy_match("sty", "styled").unwrap();
        let rows = vec![r];
        let filters = default_filters();
        let data = PickFrameData {
            query: "sty",
            rows: &rows,
            selected: 0,
            total: 1,
            filters: &filters,
            searching: false,
            spinner_frame: 0,
            preview_open: false,
            help_open: false,
            filter_bar: None,
            tag_names: &[],
            preview_lines: &[],
            preview_link: None,
            flash_selected: false,
        };
        let plain = render_pick_frame(&data, 80, 24, AnsiLevel::None)
            .lines
            .join("\n");
        assert!(!plain.contains('\x1b'));
        let styled = render_pick_frame(&data, 80, 24, AnsiLevel::Truecolor)
            .lines
            .join("\n");
        assert!(styled.contains('\x1b'));
    }

    #[test]
    fn color_swatch_accepts_6_digit_rgb_and_8_digit_server_rrggbbaa() {
        let tc = StylePalette::new(AnsiLevel::Truecolor);
        let swatch6 = color_swatch("#1E80FF", tc).expect("6-digit #RRGGBB");
        assert!(swatch6.contains("\x1b[38;2;30;128;255m██\x1b[0m"));

        // Server `reader::to_hex_string` outputs uppercase `#RRGGBBAA`.
        let swatch8 = color_swatch("#FF800080", tc).expect("8-digit #RRGGBBAA");
        assert!(swatch8.contains("\x1b[38;2;255;128;0m██\x1b[0m"));

        assert_eq!(color_swatch("#1234567", tc), None);
        assert_eq!(color_swatch("#123456789", tc), None);
        assert_eq!(color_swatch("not a color", tc), None);
    }

    #[test]
    fn narrow_supported_widths_never_overflow_any_line() {
        let filters = default_filters();
        let rows = vec![make_row(1, "a long paste preview text", "text")];
        let preview = vec!["long preview line content here".to_owned()];

        for width in [20usize, 24, 30] {
            for (label, data) in [
                (
                    "empty_no_query",
                    PickFrameData {
                        query: "",
                        rows: &[],
                        selected: 0,
                        total: 0,
                        filters: &filters,
                        searching: false,
                        spinner_frame: 0,
                        preview_open: false,
                        help_open: false,
                        filter_bar: None,
                        tag_names: &[],
                        preview_lines: &[],
                        preview_link: None,
                        flash_selected: false,
                    },
                ),
                (
                    "empty_with_query",
                    PickFrameData {
                        query: "zzz",
                        rows: &[],
                        selected: 0,
                        total: 5,
                        filters: &filters,
                        searching: false,
                        spinner_frame: 0,
                        preview_open: false,
                        help_open: false,
                        filter_bar: None,
                        tag_names: &[],
                        preview_lines: &[],
                        preview_link: None,
                        flash_selected: false,
                    },
                ),
                (
                    "help_open",
                    PickFrameData {
                        query: "",
                        rows: &rows,
                        selected: 0,
                        total: 1,
                        filters: &filters,
                        searching: false,
                        spinner_frame: 0,
                        preview_open: false,
                        help_open: true,
                        filter_bar: None,
                        tag_names: &[],
                        preview_lines: &[],
                        preview_link: None,
                        flash_selected: false,
                    },
                ),
                (
                    "preview_and_filter_bar",
                    PickFrameData {
                        query: "long",
                        rows: &rows,
                        selected: 0,
                        total: 1,
                        filters: &filters,
                        searching: true,
                        spinner_frame: 0,
                        preview_open: true,
                        help_open: false,
                        filter_bar: Some(FilterBarKind::Type),
                        tag_names: &[],
                        preview_lines: &preview,
                        preview_link: None,
                        flash_selected: false,
                    },
                ),
            ] {
                let frame = render_pick_frame(&data, width, 20, AnsiLevel::None);
                assert_eq!(frame.lines.len(), 20);
                for (row_idx, line) in frame.lines.iter().enumerate() {
                    let cells = display_cells(line);
                    assert!(
                        cells <= width,
                        "width={width} case={label} row={row_idx} overflowed: {cells} > {width} ({line:?})"
                    );
                }
            }
        }
    }
}
