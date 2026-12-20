//! Terminal inline image rendering (iTerm2 OSC 1337, Kitty Graphics Protocol, and Sixel DCS q),
//! DA1/XTWINOPS terminal probing, median-cut Sixel quantization, and budget-guarded image output
//! (1:1 port of Kotlin `TerminalImage.kt`, `SixelImage.kt`, `TerminalProbe.kt`, and
//! `PasteImageOutput.kt`).

use std::collections::HashMap;
use std::env;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::future::Future;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

use crosspaste_app::cli::image_transcoder::{CliRawImage, MAX_BOX_PX};

use crate::terminal::query_terminal_raw;

/// Inline terminal image protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalImageProtocol {
    /// iTerm2 OSC 1337 `File=` protocol; accepts any common image format.
    Iterm,
    /// Kitty graphics protocol; PNG payloads only (`f=100`).
    Kitty,
    /// Sixel (`DCS q`): quantized raw pixels from `/cli/paste/{id}/image`, confirmed via DA1.
    Sixel,
}

/// Resolved inline image display capabilities for the current terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalImageDisplay {
    pub protocol: TerminalImageProtocol,
    /// Terminal cell width in pixels; only meaningful for Sixel layout.
    pub cell_width_px: u32,
    /// Terminal cell height in pixels; only meaningful for Sixel layout.
    pub cell_height_px: u32,
}

impl TerminalImageDisplay {
    pub const fn new(protocol: TerminalImageProtocol) -> Self {
        Self {
            protocol,
            cell_width_px: DEFAULT_CELL_WIDTH_PX,
            cell_height_px: DEFAULT_CELL_HEIGHT_PX,
        }
    }
}

pub const PNG_SIGNATURE_SIZE: usize = 8;
const PNG_MAGIC: [u8; PNG_SIGNATURE_SIZE] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// Base64-encode in slices of 3072 source bytes: a multiple of 3 (no mid-stream padding) and
/// exactly 4096 base64 chars — Kitty's per-chunk payload limit.
const BASE64_CHUNK_SOURCE_BYTES: usize = 3072;

pub const DEFAULT_CELL_WIDTH_PX: u32 = 10;
pub const DEFAULT_CELL_HEIGHT_PX: u32 = 20;
pub const MAX_SANE_CELL_PX: u32 = 512;
pub const SIXEL_PROBE_TIMEOUT: Duration = Duration::from_millis(250);
pub const SIXEL_PROBE_PAYLOAD: &str = "\x1b[16t\x1b[c";

pub const SIXEL_MAX_COLORS: usize = 256;
pub const SIXEL_OPAQUE_ALPHA_THRESHOLD: u8 = 128;

pub const MAX_PREVIEW_IMAGES: usize = 4;
pub const MAX_PREVIEW_CANDIDATES: usize = 16;
pub const MAX_PREVIEW_TOTAL_BYTES: u64 = 20 * 1024 * 1024;

/// Environment-based detection for iTerm2/Kitty protocols. Multiplexers (`tmux`/`screen`) always
/// fall back to paths to avoid emitting un-wrapped escape sequences.
pub fn detect_terminal_image_protocol() -> Option<TerminalImageProtocol> {
    detect_terminal_image_protocol_with(|key| env::var(key).ok())
}

pub fn detect_terminal_image_protocol_with<F>(env_get: F) -> Option<TerminalImageProtocol>
where
    F: Fn(&str) -> Option<String>,
{
    if env_get("TMUX").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let term = env_get("TERM").unwrap_or_default();
    if term.starts_with("tmux") || term.starts_with("screen") {
        return None;
    }
    let term_program = env_get("TERM_PROGRAM").unwrap_or_default();
    if term.contains("kitty") || env_get("KITTY_WINDOW_ID").is_some_and(|v| !v.is_empty()) {
        return Some(TerminalImageProtocol::Kitty);
    }
    if term.contains("ghostty") || term_program.eq_ignore_ascii_case("ghostty") {
        return Some(TerminalImageProtocol::Kitty);
    }
    if term_program == "iTerm.app" || term_program == "WezTerm" || term_program == "mintty" {
        return Some(TerminalImageProtocol::Iterm);
    }
    None
}

/// Whether the environment nominates a Sixel-capable candidate (still requires DA1 confirmation).
pub fn is_sixel_candidate_with<F>(env_get: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    if env_get("TMUX").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    let term = env_get("TERM").unwrap_or_default();
    if term.starts_with("tmux") || term.starts_with("screen") {
        return false;
    }
    if env_get("WT_SESSION").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    term.contains("foot") || term.contains("mlterm") || term.contains("yaft")
}

/// Resolves which inline-image protocol to use, running the DA1 + XTWINOPS probe when the
/// environment nominates a Sixel candidate.
pub fn resolve_terminal_image_display(
    stdin_interactive: bool,
    stdout_interactive: bool,
) -> Option<TerminalImageDisplay> {
    resolve_terminal_image_display_with(
        stdin_interactive,
        stdout_interactive,
        |key| env::var(key).ok(),
        |payload, timeout, is_complete| query_terminal_raw(payload, timeout, is_complete),
    )
}

pub fn resolve_terminal_image_display_with<FEnv, FQuery>(
    stdin_interactive: bool,
    stdout_interactive: bool,
    env_get: FEnv,
    query: FQuery,
) -> Option<TerminalImageDisplay>
where
    FEnv: Fn(&str) -> Option<String>,
    FQuery: FnOnce(&str, Duration, &dyn Fn(&str) -> bool) -> Option<String>,
{
    if let Some(protocol) = detect_terminal_image_protocol_with(&env_get) {
        return Some(TerminalImageDisplay::new(protocol));
    }
    if !is_sixel_candidate_with(&env_get) {
        return None;
    }
    if !stdin_interactive || !stdout_interactive {
        return None;
    }
    let reply = query(
        SIXEL_PROBE_PAYLOAD,
        SIXEL_PROBE_TIMEOUT,
        &contains_da1_reply,
    )?;
    if !parse_da1_sixel_support(&reply) {
        return None;
    }
    let (cell_width_px, cell_height_px) =
        parse_cell_size_reply(&reply).unwrap_or((DEFAULT_CELL_WIDTH_PX, DEFAULT_CELL_HEIGHT_PX));
    Some(TerminalImageDisplay {
        protocol: TerminalImageProtocol::Sixel,
        cell_width_px,
        cell_height_px,
    })
}

/// Converts a display cell box into the pixel box to request from `/cli/paste/{id}/image`.
pub fn sixel_pixel_box(columns: i64, rows: i64, display: TerminalImageDisplay) -> (u32, u32) {
    let max_box = i64::from(MAX_BOX_PX);
    let width = columns
        .saturating_mul(i64::from(display.cell_width_px))
        .clamp(1, max_box) as u32;
    let height = rows
        .saturating_mul(i64::from(display.cell_height_px))
        .clamp(1, max_box) as u32;
    (width, height)
}

/// True once `buffer` holds a complete DA1 reply (`CSI ? ... c`).
pub fn contains_da1_reply(buffer: &str) -> bool {
    let Some(start) = buffer.find("\x1b[?") else {
        return false;
    };
    buffer[start + 3..].contains('c')
}

/// Whether a DA1 reply advertises Sixel (attribute `4` after the first conformance-class parameter).
pub fn parse_da1_sixel_support(reply: &str) -> bool {
    let Some(start) = reply.find("\x1b[?") else {
        return false;
    };
    let rest = &reply[start + 3..];
    let Some(end) = rest.find('c') else {
        return false;
    };
    rest[..end].split(';').skip(1).any(|part| part == "4")
}

/// Parses XTWINOPS cell-size reply `CSI 6 ; heightPx ; widthPx t` into `(widthPx, heightPx)`.
pub fn parse_cell_size_reply(reply: &str) -> Option<(u32, u32)> {
    const MARKER: &str = "\x1b[6;";
    let start = reply.find(MARKER)?;
    let rest = &reply[start + MARKER.len()..];
    let end = rest.find('t')?;
    let mut parts = rest[..end].split(';');
    let height = parts.next()?.parse::<u32>().ok()?;
    let width = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if !(1..=MAX_SANE_CELL_PX).contains(&height) || !(1..=MAX_SANE_CELL_PX).contains(&width) {
        return None;
    }
    Some((width, height))
}

pub fn is_png(bytes: &[u8]) -> bool {
    bytes.len() >= PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == PNG_MAGIC
}

/// Reads pixel dimensions from a PNG's IHDR header (first 24 bytes, no pixel decoding).
pub fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || !is_png(bytes) {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// Fits an image into a cell box preserving aspect ratio under a ~1:2 terminal cell assumption.
pub fn fit_image_cell_box(
    pixel_width: u32,
    pixel_height: u32,
    max_columns: usize,
    max_rows: usize,
) -> (usize, usize) {
    let scale = (max_columns as f32 / pixel_width as f32)
        .min((max_rows as f32 * 2.0) / pixel_height as f32);
    let columns = ((pixel_width as f32 * scale) as usize).clamp(1, max_columns.max(1));
    let rows = ((pixel_height as f32 * scale / 2.0) as usize).clamp(1, max_rows.max(1));
    (columns, rows)
}

/// OSC 1337: `ESC ] 1337 ; File = inline=1;size=...;[width=...;][height=...;]name=... : <base64> BEL`
pub fn write_iterm_inline_image<F>(
    name: &str,
    bytes: &[u8],
    mut write: F,
    width_cells: Option<usize>,
    height_cells: Option<usize>,
) where
    F: FnMut(&str),
{
    let name_b64 = BASE64_STANDARD.encode(name.as_bytes());
    let mut header = format!("\x1b]1337;File=inline=1;size={};", bytes.len());
    if let Some(w) = width_cells {
        let _ = write!(header, "width={w};");
    }
    if let Some(h) = height_cells {
        let _ = write!(header, "height={h};");
    }
    let _ = write!(header, "name={name_b64}:");
    write(&header);

    for chunk in bytes.chunks(BASE64_CHUNK_SOURCE_BYTES) {
        let encoded = BASE64_STANDARD.encode(chunk);
        write(&encoded);
    }
    write("\x07");
}

/// Kitty graphics protocol: APC chunks of at most 4096 base64 chars (`a=T,f=100` on first chunk).
pub fn write_kitty_inline_image<F>(
    bytes: &[u8],
    mut write: F,
    columns: Option<usize>,
    rows: Option<usize>,
) where
    F: FnMut(&str),
{
    let total = bytes.len();
    let mut offset = 0usize;
    let mut first = true;
    while offset < total {
        let end = (offset + BASE64_CHUNK_SOURCE_BYTES).min(total);
        let more = usize::from(end < total);
        let mut chunk_out = String::with_capacity(4200);
        chunk_out.push_str("\x1b_G");
        if first {
            chunk_out.push_str("a=T,f=100,");
            if let Some(c) = columns {
                let _ = write!(chunk_out, "c={c},");
            }
            if let Some(r) = rows {
                let _ = write!(chunk_out, "r={r},");
            }
            first = false;
        }
        let _ = write!(chunk_out, "m={more};");
        chunk_out.push_str(&BASE64_STANDARD.encode(&bytes[offset..end]));
        chunk_out.push_str("\x1b\\");
        write(&chunk_out);
        offset = end;
    }
}

/// Deletes all visible Kitty image placements (`a=d`, default `d=a`).
pub fn kitty_delete_images<F>(mut write: F)
where
    F: FnMut(&str),
{
    write("\x1b_Ga=d\x1b\\");
}

// ============================================================================
// Sixel quantization & encoding (1:1 port of Kotlin `SixelImage.kt`)
// ============================================================================

#[derive(Debug, Clone)]
pub struct QuantizedSixelImage {
    pub width: usize,
    pub height: usize,
    /// Palette index per pixel in row-major order, or -1 for transparent.
    pub indices: Vec<i32>,
    /// Packed `0xRRGGBB` palette colors, at most `SIXEL_MAX_COLORS` entries.
    pub palette: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct MedianCutResult {
    pub palette: Vec<u32>,
    pub color_to_index: HashMap<u32, usize>,
}

/// Quantizes straight-alpha RGBA8888 to a Sixel-ready indexed image.
///
/// Images with at most 256 distinct opaque colors preserve them exactly in first-seen order;
/// larger color counts go through deterministic median-cut quantization.
pub fn quantize_for_sixel(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> Result<QuantizedSixelImage, String> {
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| format!("pixel count overflow for {width}x{height}"))?;
    let needed = pixel_count
        .checked_mul(4)
        .ok_or_else(|| format!("byte count overflow for {width}x{height}"))?;
    if rgba.len() < needed {
        return Err(format!(
            "rgba buffer holds {} bytes, need {} for {}x{}",
            rgba.len(),
            needed,
            width,
            height
        ));
    }

    let mut packed = vec![-1i32; pixel_count];
    let mut color_to_index: HashMap<u32, usize> = HashMap::new();
    let mut distinct: Vec<u32> = Vec::new();

    for (i, slot) in packed.iter_mut().enumerate() {
        let o = i * 4;
        if rgba[o + 3] < SIXEL_OPAQUE_ALPHA_THRESHOLD {
            continue;
        }
        let color =
            (u32::from(rgba[o]) << 16) | (u32::from(rgba[o + 1]) << 8) | u32::from(rgba[o + 2]);
        *slot = color as i32;
        if let std::collections::hash_map::Entry::Vacant(entry) = color_to_index.entry(color) {
            let idx = distinct.len();
            entry.insert(idx);
            distinct.push(color);
        }
    }

    let (palette, mapping) = if distinct.len() <= SIXEL_MAX_COLORS {
        (distinct, color_to_index)
    } else {
        let mut counts = vec![0u32; distinct.len()];
        for &c in &packed {
            if c >= 0 {
                let idx = color_to_index[&(c as u32)];
                counts[idx] = counts[idx].saturating_add(1);
            }
        }
        let cut = median_cut_palette(&distinct, &counts, SIXEL_MAX_COLORS);
        (cut.palette, cut.color_to_index)
    };

    let mut indices = vec![-1i32; pixel_count];
    for (slot, &c) in indices.iter_mut().zip(packed.iter()) {
        if c >= 0 {
            *slot = mapping[&(c as u32)] as i32;
        }
    }

    Ok(QuantizedSixelImage {
        width,
        height,
        indices,
        palette,
    })
}

/// Encodes RGBA8888 pixels as a Sixel escape sequence, streaming one 6-row band at a time.
pub fn write_sixel_inline_image<F>(rgba: &[u8], width: usize, height: usize, write: F)
where
    F: FnMut(&str),
{
    if width == 0 || height == 0 {
        return;
    }
    if let Ok(quantized) = quantize_for_sixel(rgba, width, height) {
        write_sixel(&quantized, write);
    }
}

pub fn write_sixel<F>(image: &QuantizedSixelImage, mut write: F)
where
    F: FnMut(&str),
{
    let width = image.width;
    let mut sb = String::new();
    // DCS q with P2=1: unpainted pixels keep the terminal background.
    let _ = write!(sb, "\x1bP0;1;0q\"1;1;{};{}", width, image.height);
    for (i, &color) in image.palette.iter().enumerate() {
        let _ = write!(
            sb,
            "#{};2;{};{};{}",
            i,
            sixel_channel(color >> 16),
            sixel_channel(color >> 8),
            sixel_channel(color)
        );
    }
    write(&sb);
    sb.clear();

    if !image.palette.is_empty() {
        let palette_len = image.palette.len();
        let mut masks = vec![0u8; palette_len * width];
        let mut in_band = vec![false; palette_len];
        let mut band_colors: Vec<usize> = Vec::new();
        let mut band_top = 0usize;

        while band_top < image.height {
            let band_rows = 6.min(image.height - band_top);
            for r in 0..band_rows {
                let bit = 1u8 << r;
                let row_base = (band_top + r) * width;
                for x in 0..width {
                    let ci = image.indices[row_base + x];
                    if ci < 0 {
                        continue;
                    }
                    let ci = ci as usize;
                    let slot = ci * width + x;
                    masks[slot] |= bit;
                    if !in_band[ci] {
                        in_band[ci] = true;
                        band_colors.push(ci);
                    }
                }
            }

            band_colors.sort_unstable();
            for (k, &ci) in band_colors.iter().enumerate() {
                if k > 0 {
                    sb.push('$');
                }
                let _ = write!(sb, "#{ci}");
                append_sixel_runs(&mut sb, &masks[ci * width..(ci + 1) * width]);
            }

            band_top += 6;
            if band_top < image.height {
                sb.push('-');
            }
            if !sb.is_empty() {
                write(&sb);
                sb.clear();
            }

            for &ci in &band_colors {
                masks[ci * width..(ci + 1) * width].fill(0);
                in_band[ci] = false;
            }
            band_colors.clear();
        }
    }

    write("\x1b\\");
}

fn sixel_channel(value: u32) -> u32 {
    ((value & 0xFF) * 100 + 127) / 255
}

fn append_sixel_runs(sb: &mut String, row: &[u8]) {
    let mut last = row.len();
    while last > 0 && row[last - 1] == 0 {
        last -= 1;
    }
    let mut x = 0usize;
    while x < last {
        let mask = row[x];
        let mut run = 1usize;
        while x + run < last && row[x + run] == mask {
            run += 1;
        }
        let ch = (63 + mask) as char;
        if run >= 4 {
            let _ = write!(sb, "!{run}{ch}");
        } else {
            for _ in 0..run {
                sb.push(ch);
            }
        }
        x += run;
    }
}

const ENTRY_COLOR_MASK: u64 = 0xFF_FFFF;
const ENTRY_COUNT_SHIFT: u32 = 24;
const ENTRY_COUNT_MAX: u32 = 0xFF_FFFF;
const ENTRY_KEY_SHIFT: u32 = 48;
const ENTRY_LOW_MASK: u64 = 0xFFFF_FFFF_FFFF;

fn entry_color(entry: u64) -> u32 {
    (entry & ENTRY_COLOR_MASK) as u32
}

fn entry_count(entry: u64) -> u64 {
    (entry >> ENTRY_COUNT_SHIFT) & ENTRY_COLOR_MASK
}

struct SixelColorBox {
    start: usize,
    end: usize,
    total: u64,
    widest_channel_shift: u32,
    splittable: bool,
}

fn make_box(entries: &[u64], start: usize, end: usize) -> SixelColorBox {
    let mut total = 0u64;
    let mut r_min = 255u32;
    let mut r_max = 0u32;
    let mut g_min = 255u32;
    let mut g_max = 0u32;
    let mut b_min = 255u32;
    let mut b_max = 0u32;

    for &entry in &entries[start..end] {
        let color = entry_color(entry);
        total += entry_count(entry);
        let r = (color >> 16) & 0xFF;
        let g = (color >> 8) & 0xFF;
        let b = color & 0xFF;
        r_min = r_min.min(r);
        r_max = r_max.max(r);
        g_min = g_min.min(g);
        g_max = g_max.max(g);
        b_min = b_min.min(b);
        b_max = b_max.max(b);
    }

    let r_range = r_max - r_min;
    let g_range = g_max - g_min;
    let b_range = b_max - b_min;
    let shift = if r_range >= g_range && r_range >= b_range {
        16
    } else if g_range >= b_range {
        8
    } else {
        0
    };

    SixelColorBox {
        start,
        end,
        total,
        widest_channel_shift: shift,
        splittable: end - start > 1,
    }
}

/// Median-cut quantization matching Kotlin's `medianCutPalette` bit-for-bit.
pub fn median_cut_palette(
    distinct_colors: &[u32],
    counts: &[u32],
    max_colors: usize,
) -> MedianCutResult {
    let n = distinct_colors.len();
    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let count = counts[i].min(ENTRY_COUNT_MAX);
        entries.push((u64::from(count) << ENTRY_COUNT_SHIFT) | u64::from(distinct_colors[i]));
    }

    let mut boxes = Vec::with_capacity(max_colors.min(n));
    boxes.push(make_box(&entries, 0, n));

    while boxes.len() < max_colors {
        let mut pick: Option<usize> = None;
        let mut pick_total = 0u64;
        for (i, b) in boxes.iter().enumerate() {
            if b.splittable && (pick.is_none() || b.total > pick_total) {
                pick = Some(i);
                pick_total = b.total;
            }
        }
        let Some(pick_idx) = pick else { break };
        let start = boxes[pick_idx].start;
        let end = boxes[pick_idx].end;
        let total = boxes[pick_idx].total;
        let shift = boxes[pick_idx].widest_channel_shift;

        for entry in &mut entries[start..end] {
            let channel = u64::from((entry_color(*entry) >> shift) & 0xFF);
            *entry = (*entry & ENTRY_LOW_MASK) | (channel << ENTRY_KEY_SHIFT);
        }
        entries[start..end].sort_unstable();

        let half = total / 2;
        let mut acc = 0u64;
        let mut cut = start;
        while cut < end - 1 {
            acc += entry_count(entries[cut]);
            cut += 1;
            if acc >= half {
                break;
            }
        }
        boxes[pick_idx] = make_box(&entries, start, cut);
        boxes.push(make_box(&entries, cut, end));
    }

    let mut palette = Vec::with_capacity(boxes.len());
    let mut color_to_index = HashMap::with_capacity(n * 2);
    for (box_index, b) in boxes.iter().enumerate() {
        let mut r_sum = 0u64;
        let mut g_sum = 0u64;
        let mut b_sum = 0u64;
        let mut count = 0u64;
        for &entry in &entries[b.start..b.end] {
            let color = entry_color(entry);
            let weight = entry_count(entry);
            r_sum += weight * u64::from((color >> 16) & 0xFF);
            g_sum += weight * u64::from((color >> 8) & 0xFF);
            b_sum += weight * u64::from(color & 0xFF);
            count += weight;
            color_to_index.insert(color, box_index);
        }
        let r = ((r_sum + count / 2) / count) as u32;
        let g = ((g_sum + count / 2) / count) as u32;
        let b = ((b_sum + count / 2) / count) as u32;
        palette.push((r << 16) | (g << 8) | b);
    }

    MedianCutResult {
        palette,
        color_to_index,
    }
}

// ============================================================================
// Budget-guarded inline image renderer for `paste` & shared file reader
// ============================================================================

/// Outcome of fetching one Sixel image from `/cli/paste/{id}/image`.
pub enum SixelFetchOutcome {
    Image(CliRawImage),
    /// Per-image skip (404, undecodable, connection error, etc.).
    Skip,
    /// Process-wide backend unavailability (HTTP 503 with structured server message): stop fetching
    /// remaining images and surface the actionable message once.
    Unavailable(String),
}

/// Shared budget-guarded image file read (used by `paste` inline previews and `pick`'s preview panel).
///
/// Checks metadata size first, peeks the 8-byte PNG signature before reading the body when
/// `require_png == true`, and rejects files that grew past the metadata size while being read.
pub fn read_image_within_budget(path: &Path, budget: u64, require_png: bool) -> Option<Vec<u8>> {
    let size = fs::metadata(path).ok()?.len();
    if size == 0 || size > budget || size > usize::MAX as u64 {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(size as usize);

    if require_png {
        let mut sig = [0u8; PNG_SIGNATURE_SIZE];
        file.read_exact(&mut sig).ok()?;
        if !is_png(&sig) {
            return None;
        }
        bytes.extend_from_slice(&sig);
    }

    let remaining = size - bytes.len() as u64;
    let mut limited = file.take(remaining.saturating_add(1));
    limited.read_to_end(&mut bytes).ok()?;
    // Reject files that grew or shrank relative to the checked metadata size.
    if bytes.len() as u64 != size {
        return None;
    }
    Some(bytes)
}

/// Renders inline image previews for `crosspaste paste` under hard resource ceilings.
pub struct InlineImageRenderer<FEmit, FNote> {
    pub protocol: Option<TerminalImageProtocol>,
    pub emit: FEmit,
    pub note: FNote,
    pub max_images: usize,
    pub max_candidates: usize,
    pub max_total_bytes: u64,
}

impl<FEmit, FNote> InlineImageRenderer<FEmit, FNote>
where
    FEmit: FnMut(&str),
    FNote: FnMut(&str),
{
    pub fn new(protocol: Option<TerminalImageProtocol>, emit: FEmit, note: FNote) -> Self {
        Self {
            protocol,
            emit,
            note,
            max_images: MAX_PREVIEW_IMAGES,
            max_candidates: MAX_PREVIEW_CANDIDATES,
            max_total_bytes: MAX_PREVIEW_TOTAL_BYTES,
        }
    }

    pub async fn render<FSixel, Fut>(&mut self, paths: &[String], mut sixel_fetch: FSixel)
    where
        FSixel: FnMut(usize) -> Fut,
        Fut: Future<Output = SixelFetchOutcome>,
    {
        let Some(protocol) = self.protocol else {
            return;
        };
        let mut rendered = 0usize;
        let mut remaining_budget = self.max_total_bytes;
        let mut skipped = 0usize;
        let mut unavailable_message: Option<String> = None;

        for (index, path) in paths.iter().enumerate() {
            if rendered >= self.max_images || index >= self.max_candidates || remaining_budget == 0
            {
                skipped += paths.len() - index;
                break;
            }

            let consumed = match protocol {
                TerminalImageProtocol::Iterm | TerminalImageProtocol::Kitty => {
                    self.emit_from_file(protocol, Path::new(path), remaining_budget)
                }
                TerminalImageProtocol::Sixel => match sixel_fetch(index).await {
                    SixelFetchOutcome::Image(image) => {
                        let byte_len = image.rgba.len() as u64;
                        if byte_len > remaining_budget {
                            None
                        } else {
                            write_sixel_inline_image(
                                &image.rgba,
                                image.width as usize,
                                image.height as usize,
                                |s| (self.emit)(s),
                            );
                            Some(byte_len)
                        }
                    }
                    SixelFetchOutcome::Skip => None,
                    SixelFetchOutcome::Unavailable(msg) => {
                        unavailable_message = Some(msg);
                        skipped += paths.len() - index;
                        break;
                    }
                },
            };

            let Some(used) = consumed else {
                skipped += 1;
                continue;
            };
            remaining_budget = remaining_budget.saturating_sub(used);
            (self.emit)("\n");
            rendered += 1;
        }

        if skipped > 0 {
            (self.note)(&format!(
                "({skipped} image(s) not previewed; file paths listed above)"
            ));
        }
        if let Some(msg) = unavailable_message {
            (self.note)(&msg);
        }
    }

    fn emit_from_file(
        &mut self,
        protocol: TerminalImageProtocol,
        path: &Path,
        budget: u64,
    ) -> Option<u64> {
        let bytes =
            read_image_within_budget(path, budget, protocol == TerminalImageProtocol::Kitty)?;
        match protocol {
            TerminalImageProtocol::Iterm => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default();
                write_iterm_inline_image(&name, &bytes, |s| (self.emit)(s), None, None);
            }
            TerminalImageProtocol::Kitty => {
                write_kitty_inline_image(&bytes, |s| (self.emit)(s), None, None);
            }
            TerminalImageProtocol::Sixel => return None,
        }
        Some(bytes.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_map<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn iterm_sequence(name: &str, bytes: &[u8]) -> String {
        let mut out = String::new();
        write_iterm_inline_image(name, bytes, |s| out.push_str(s), None, None);
        out
    }

    fn kitty_sequence(bytes: &[u8]) -> String {
        let mut out = String::new();
        write_kitty_inline_image(bytes, |s| out.push_str(s), None, None);
        out
    }

    fn sixel_sequence(bytes: &[u8], width: usize, height: usize) -> String {
        let mut out = String::new();
        write_sixel_inline_image(bytes, width, height, |s| out.push_str(s));
        out
    }

    fn make_rgba(
        width: usize,
        height: usize,
        pixel: impl Fn(usize, usize) -> Option<u32>,
    ) -> Vec<u8> {
        let mut bytes = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let o = (y * width + x) * 4;
                if let Some(color) = pixel(x, y) {
                    bytes[o] = ((color >> 16) & 0xFF) as u8;
                    bytes[o + 1] = ((color >> 8) & 0xFF) as u8;
                    bytes[o + 2] = (color & 0xFF) as u8;
                    bytes[o + 3] = 0xFF;
                }
            }
        }
        bytes
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; 24];
        bytes[..8].copy_from_slice(&PNG_MAGIC);
        bytes[11] = 13;
        bytes[12..16].copy_from_slice(b"IHDR");
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        bytes
    }

    #[test]
    fn detects_known_terminals_and_rejects_multiplexers() {
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[
                ("TERM_PROGRAM", "iTerm.app"),
                ("TERM", "xterm-256color")
            ])),
            Some(TerminalImageProtocol::Iterm)
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[
                ("TERM_PROGRAM", "WezTerm"),
                ("TERM", "xterm-256color")
            ])),
            Some(TerminalImageProtocol::Iterm)
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[("TERM", "xterm-kitty")])),
            Some(TerminalImageProtocol::Kitty)
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[
                ("KITTY_WINDOW_ID", "1"),
                ("TERM", "xterm-256color")
            ])),
            Some(TerminalImageProtocol::Kitty)
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[("TERM", "xterm-ghostty")])),
            Some(TerminalImageProtocol::Kitty)
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[("TERM", "xterm-256color")])),
            None
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[
                ("TMUX", "/tmp/tmux-501/default,123,0"),
                ("TERM_PROGRAM", "iTerm.app")
            ])),
            None
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[
                ("TERM", "screen-256color"),
                ("TERM_PROGRAM", "iTerm.app")
            ])),
            None
        );
        assert_eq!(
            detect_terminal_image_protocol_with(env_map(&[
                ("TERM", "tmux-256color"),
                ("KITTY_WINDOW_ID", "1")
            ])),
            None
        );
    }

    #[test]
    fn iterm_and_kitty_sequences_match_kotlin_contract() {
        let bytes = [1u8, 2, 3, 4];
        let expected_name = BASE64_STANDARD.encode("shot.png");
        assert_eq!(
            iterm_sequence("shot.png", &bytes),
            format!(
                "\x1b]1337;File=inline=1;size=4;name={expected_name}:{}\x07",
                BASE64_STANDARD.encode(bytes)
            )
        );

        let large: Vec<u8> = (0..9001).map(|i| (i % 251) as u8).collect();
        let seq = iterm_sequence("a.png", &large);
        let payload = seq.split(':').nth(1).unwrap().trim_end_matches('\x07');
        assert_eq!(payload, BASE64_STANDARD.encode(&large));

        let single = kitty_sequence(&[9, 8, 7]);
        assert_eq!(
            single,
            format!(
                "\x1b_Ga=T,f=100,m=0;{}\x1b\\",
                BASE64_STANDARD.encode([9, 8, 7])
            )
        );

        let nine_k: Vec<u8> = (0..9000).map(|i| (i % 251) as u8).collect();
        let kitty = kitty_sequence(&nine_k);
        let chunks: Vec<&str> = kitty
            .split("\x1b\\")
            .filter(|s| !s.is_empty())
            .map(|s| s.strip_prefix("\x1b_G").unwrap())
            .collect();
        assert_eq!(chunks.len(), 3);
        assert!(chunks[0].starts_with("a=T,f=100,m=1;"));
        assert!(chunks[1].starts_with("m=1;"));
        assert!(chunks[2].starts_with("m=0;"));
        let reassembled: String = chunks
            .iter()
            .map(|c| c.split_once(';').unwrap().1)
            .collect();
        assert_eq!(reassembled, BASE64_STANDARD.encode(&nine_k));
        assert!(
            chunks
                .iter()
                .all(|c| c.split_once(';').unwrap().1.len() <= 4096)
        );
    }

    #[test]
    fn png_dimensions_cell_box_and_display_boxes_match_kotlin() {
        assert_eq!(
            parse_png_dimensions(&png_header(1920, 1080)),
            Some((1920, 1080))
        );
        assert_eq!(parse_png_dimensions(&[0u8; 24]), None);
        assert_eq!(parse_png_dimensions(&png_header(1920, 1080)[..20]), None);
        assert_eq!(parse_png_dimensions(&png_header(0, 5)), None);

        assert_eq!(fit_image_cell_box(2000, 1000, 40, 10), (40, 10));
        assert_eq!(fit_image_cell_box(500, 2000, 40, 10), (5, 10));
        assert_eq!(fit_image_cell_box(1, 10000, 40, 10), (1, 10));

        let mut iterm_box = String::new();
        write_iterm_inline_image(
            "a.png",
            &[1, 2, 3],
            |s| iterm_box.push_str(s),
            Some(12),
            Some(5),
        );
        assert!(iterm_box.contains("width=12;"));
        assert!(iterm_box.contains("height=5;"));

        let mut kitty_box = String::new();
        write_kitty_inline_image(&[0u8; 10], |s| kitty_box.push_str(s), Some(12), Some(5));
        assert!(kitty_box.contains("c=12,"));
        assert!(kitty_box.contains("r=5,"));

        let mut del = String::new();
        kitty_delete_images(|s| del.push_str(s));
        assert_eq!(del, "\x1b_Ga=d\x1b\\");
    }

    #[test]
    fn sixel_golden_outputs_and_median_cut_match_kotlin() {
        const RED: u32 = 0xFF0000;
        const GREEN: u32 = 0x00FF00;
        const BLUE: u32 = 0x0000FF;

        let bytes = make_rgba(2, 6, |x, _| (x == 0).then_some(RED));
        assert_eq!(
            sixel_sequence(&bytes, 2, 6),
            "\x1bP0;1;0q\"1;1;2;6#0;2;100;0;0#0~\x1b\\"
        );

        let bytes = make_rgba(8, 3, |_, _| Some(BLUE));
        assert_eq!(
            sixel_sequence(&bytes, 8, 3),
            "\x1bP0;1;0q\"1;1;8;3#0;2;0;0;100#0!8F\x1b\\"
        );

        let bytes = make_rgba(3, 6, |_, _| Some(RED));
        assert_eq!(
            sixel_sequence(&bytes, 3, 6),
            "\x1bP0;1;0q\"1;1;3;6#0;2;100;0;0#0~~~\x1b\\"
        );

        let bytes = make_rgba(2, 6, |x, _| Some(if x == 0 { RED } else { BLUE }));
        assert_eq!(
            sixel_sequence(&bytes, 2, 6),
            "\x1bP0;1;0q\"1;1;2;6#0;2;100;0;0#1;2;0;0;100#0~$#1?~\x1b\\"
        );

        let bytes = make_rgba(1, 8, |_, _| Some(RED));
        assert_eq!(
            sixel_sequence(&bytes, 1, 8),
            "\x1bP0;1;0q\"1;1;1;8#0;2;100;0;0#0~-#0B\x1b\\"
        );

        let bytes = make_rgba(1, 12, |_, y| (y >= 6).then_some(RED));
        assert_eq!(
            sixel_sequence(&bytes, 1, 12),
            "\x1bP0;1;0q\"1;1;1;12#0;2;100;0;0-#0~\x1b\\"
        );

        let bytes = make_rgba(2, 2, |_, _| None);
        assert_eq!(sixel_sequence(&bytes, 2, 2), "\x1bP0;1;0q\"1;1;2;2\x1b\\");

        // Alpha threshold
        let mut alpha_bytes = make_rgba(2, 1, |_, _| Some(RED));
        alpha_bytes[3] = SIXEL_OPAQUE_ALPHA_THRESHOLD - 1;
        alpha_bytes[7] = SIXEL_OPAQUE_ALPHA_THRESHOLD;
        let q = quantize_for_sixel(&alpha_bytes, 2, 1).unwrap();
        assert_eq!(q.indices, vec![-1, 0]);

        // First-seen palette order
        let bytes = make_rgba(3, 1, |x, _| {
            Some(match x {
                0 => GREEN,
                1 => RED,
                _ => BLUE,
            })
        });
        let q = quantize_for_sixel(&bytes, 3, 1).unwrap();
        assert_eq!(q.palette, vec![GREEN, RED, BLUE]);
        assert_eq!(q.indices, vec![0, 1, 2]);

        // 1024 distinct colors -> 256 via median-cut
        let bytes = make_rgba(32, 32, |x, y| {
            let i = (y * 32 + x) as u32;
            Some((i << 12) | i)
        });
        let q = quantize_for_sixel(&bytes, 32, 32).unwrap();
        assert_eq!(q.palette.len(), SIXEL_MAX_COLORS);
        assert!(
            q.indices
                .iter()
                .all(|&i| (0..SIXEL_MAX_COLORS as i32).contains(&i))
        );

        // Median cut widest axis & weighted average
        let cut = median_cut_palette(&[0x000000, 0x000001, 0xFF0000], &[1, 1, 100], 2);
        assert_eq!(cut.palette, vec![0x000001, 0xFF0000]);
        assert_eq!(cut.color_to_index[&0x000000], 0);
        assert_eq!(cut.color_to_index[&0x000001], 0);
        assert_eq!(cut.color_to_index[&0xFF0000], 1);

        assert!(quantize_for_sixel(&[0u8; 7], 2, 1).is_err());
        assert_eq!(sixel_sequence(&[], 0, 0), "");
    }

    #[test]
    fn terminal_probe_parses_da1_cell_size_and_pixel_box() {
        let wt_sixel = "\x1b[?61;4;6;7;14;21;22;23;24;28;32;42c";
        let wt_no_sixel = "\x1b[?61;6;7;14;21;22;23;24;28;32;42c";
        let cell_reply = "\x1b[6;20;10t";

        assert!(is_sixel_candidate_with(env_map(&[("WT_SESSION", "guid")])));
        assert!(is_sixel_candidate_with(env_map(&[("TERM", "foot-extra")])));
        assert!(!is_sixel_candidate_with(env_map(&[
            ("WT_SESSION", "guid"),
            ("TMUX", "/tmp/tmux-1")
        ])));

        assert!(!contains_da1_reply(cell_reply));
        assert!(contains_da1_reply(&format!("{cell_reply}{wt_sixel}")));

        assert!(parse_da1_sixel_support(wt_sixel));
        assert!(!parse_da1_sixel_support(wt_no_sixel));
        assert!(!parse_da1_sixel_support("\x1b[?4c"));
        assert!(!parse_da1_sixel_support("\x1b[?62;14;42c"));

        assert_eq!(parse_cell_size_reply(cell_reply), Some((10, 20)));
        assert_eq!(parse_cell_size_reply("\x1b[6;0;10t"), None);
        assert_eq!(parse_cell_size_reply("\x1b[6;9999;10t"), None);

        // Known protocol never probes
        let mut calls = 0;
        let display = resolve_terminal_image_display_with(
            true,
            true,
            env_map(&[("TERM", "xterm-kitty")]),
            |_, _, _| {
                calls += 1;
                Some(wt_sixel.to_owned())
            },
        );
        assert_eq!(
            display.map(|d| d.protocol),
            Some(TerminalImageProtocol::Kitty)
        );
        assert_eq!(calls, 0);

        // WT with Sixel + cell size
        let display = resolve_terminal_image_display_with(
            true,
            true,
            env_map(&[("WT_SESSION", "guid")]),
            |payload, _, _| {
                assert_eq!(payload, SIXEL_PROBE_PAYLOAD);
                Some(format!("{cell_reply}{wt_sixel}"))
            },
        )
        .unwrap();
        assert_eq!(display.protocol, TerminalImageProtocol::Sixel);
        assert_eq!((display.cell_width_px, display.cell_height_px), (10, 20));

        // Old WT without attribute 4 falls back
        assert_eq!(
            resolve_terminal_image_display_with(
                true,
                true,
                env_map(&[("WT_SESSION", "guid")]),
                |_, _, _| Some(wt_no_sixel.to_owned()),
            ),
            None
        );

        // Pixel box calculations
        let default_disp = TerminalImageDisplay::new(TerminalImageProtocol::Sixel);
        assert_eq!(sixel_pixel_box(60, 9, default_disp), (600, 180));
        assert_eq!(
            sixel_pixel_box(i64::MAX, 9, default_disp),
            (MAX_BOX_PX, 180)
        );
        assert_eq!(sixel_pixel_box(0, 9, default_disp), (1, 180));
        assert_eq!(sixel_pixel_box(-5, -1, default_disp), (1, 1));
    }

    #[tokio::test]
    async fn inline_image_renderer_respects_ceilings_and_503_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for i in 1..=6 {
            let p = dir.path().join(format!("img{i}.png"));
            let mut bytes = PNG_MAGIC.to_vec();
            bytes.extend_from_slice(&[1u8; 64]);
            fs::write(&p, bytes).unwrap();
            paths.push(p.to_string_lossy().into_owned());
        }

        let mut emitted = String::new();
        let mut notes = Vec::new();
        let mut renderer = InlineImageRenderer::new(
            Some(TerminalImageProtocol::Iterm),
            |s| emitted.push_str(s),
            |n| notes.push(n.to_owned()),
        );
        renderer
            .render(&paths, |_| async { SixelFetchOutcome::Skip })
            .await;
        assert_eq!(emitted.matches("File=inline=1").count(), 4);
        assert_eq!(
            notes,
            vec!["(2 image(s) not previewed; file paths listed above)"]
        );

        // Sixel 503 unavailable stops after first fetch and surfaces remedy once
        let mut emitted = String::new();
        let mut notes = Vec::new();
        let mut fetches = 0usize;
        let mut renderer = InlineImageRenderer::new(
            Some(TerminalImageProtocol::Sixel),
            |s| emitted.push_str(s),
            |n| notes.push(n.to_owned()),
        );
        renderer
            .render(&paths[..3], |_| {
                fetches += 1;
                async { SixelFetchOutcome::Unavailable("Backend unavailable.".to_owned()) }
            })
            .await;
        assert_eq!(fetches, 1);
        assert!(emitted.is_empty());
        assert_eq!(
            notes,
            vec![
                "(3 image(s) not previewed; file paths listed above)",
                "Backend unavailable."
            ]
        );
    }
}
