//! Card body dispatcher and preview builders for all 7 paste types.

use super::paintables::{
    SmartImagePaintable, build_bottom_gradient, build_checkerboard_canvas,
    build_smart_image_picture,
};
use super::*;

// ============================================================================
// Card Body Dispatcher (All 7 Paste Types)
// ============================================================================

pub(super) struct CardBodyParts {
    pub(super) widget: gtk4::Widget,
    pub(super) media_slot: CardMediaSlot,
    pub(super) anim_paintable: Option<SmartImagePaintable>,
    pub(super) loading_spinner: Option<gtk4::Spinner>,
    pub(super) cloud_original_control: Option<CloudOriginalDownloadControl>,
}

impl CardBodyParts {
    fn plain(widget: gtk4::Widget) -> Self {
        Self {
            widget,
            media_slot: CardMediaSlot::None,
            anim_paintable: None,
            loading_spinner: None,
            cloud_original_control: None,
        }
    }
}

pub(super) fn build_card_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    match ctx.card.kind {
        PasteKind::Text | PasteKind::Unknown => CardBodyParts::plain(build_text_body(ctx)),
        PasteKind::Html | PasteKind::Rtf => build_rich_text_body(ctx),
        PasteKind::Color => CardBodyParts::plain(build_color_body(ctx)),
        PasteKind::Url => build_url_body(ctx, viewport_active),
        PasteKind::Image => build_image_body(ctx, viewport_active),
        PasteKind::File => build_file_body(ctx, viewport_active),
    }
}

/// Maximum newline-separated paragraphs passed to a card preview `gtk4::Label`.
/// Pango's `gtk_label_set_lines()` caps lines *per paragraph*, not across `\n` breaks,
/// so bounding paragraphs prevents multi-line text/HTML cards from requesting thousands
/// of pixels of layout height or wasting Pango shaping work off-screen.
pub(super) const MAX_CARD_PREVIEW_PARAGRAPHS: usize = CARD_RICH_TEXT_PREVIEW_MAX_LINES as usize;

/// Maximum Unicode scalar values rendered into a single rich-text card preview label.
pub(super) const MAX_CARD_RICH_PREVIEW_CHARS: usize = CARD_RICH_TEXT_PREVIEW_MAX_CHARS as usize;

/// Truncates `text` to at most `max_lines` newline-separated lines for card preview rendering.
pub(super) fn truncate_card_preview_lines(text: &str, max_lines: usize) -> Cow<'_, str> {
    if max_lines == 0 {
        return Cow::Borrowed("");
    }
    let mut lines_seen = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            lines_seen += 1;
            if lines_seen >= max_lines {
                let mut out = String::with_capacity(idx + '…'.len_utf8());
                out.push_str(&text[..idx]);
                if !out.ends_with('…') {
                    out.push('…');
                }
                return Cow::Owned(out);
            }
        }
    }
    Cow::Borrowed(text)
}

/// 1. TEXT (`TextSidePreviewView.kt`)
fn build_text_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Host the wrapped label as a non-measured, clipped overlay inside a spacer-backed
    // Overlay so its preferred height never pushes `bottom_gradient` off-card or grows
    // the card beyond `metrics.card_size`.
    let pad = gtk4::Overlay::new();
    pad.set_margin_top(12);
    pad.set_margin_bottom(12);
    pad.set_margin_start(12);
    pad.set_margin_end(12);
    pad.set_hexpand(true);
    pad.set_vexpand(true);
    pad.set_overflow(gtk4::Overflow::Hidden);

    let pad_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    pad_spacer.set_hexpand(true);
    pad_spacer.set_vexpand(true);
    pad.set_child(Some(&pad_spacer));

    let safe_text = sanitize_for_gtk_label(&ctx.card.preview);
    let bounded_text = truncate_card_preview_lines(safe_text.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
    let label = gtk4::Label::new(Some(bounded_text.as_ref()));
    // Auto-shrink 16px -> 15px for longer snippets (matching Kotlin `previewAutoSize`).
    if ctx.card.preview.chars().count() > 110 {
        label.add_css_class("cp-text-preview-compact");
    } else {
        label.add_css_class("cp-text-preview");
    }
    label.set_xalign(0.0);
    label.set_yalign(0.0);
    label.set_halign(gtk4::Align::Fill);
    label.set_valign(gtk4::Align::Start);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(9);
    label.set_ellipsize(pango::EllipsizeMode::End);
    pad.add_overlay(&label);
    pad.set_measure_overlay(&label, false);
    pad.set_clip_overlay(&label, true);

    overlay.set_child(Some(&pad));

    let count = ctx
        .card
        .char_count
        .unwrap_or_else(|| ctx.card.preview.chars().count() as u32);
    let count_text = (ctx.callbacks.translate_arg)("character_count", "count", &count.to_string());
    let bg = ArgbColor::from_u32(ctx.palette.ui.paste_background);
    overlay.add_overlay(&build_bottom_gradient(&count_text, bg));
    overlay.upcast()
}

const MAX_RICH_TEXT_DOC_CACHE: usize = 64;
type RichTextCacheKey = (i64, bool, u64);
type RichTextDocCache = (
    HashMap<RichTextCacheKey, Rc<Option<RichTextDocument>>>,
    VecDeque<RichTextCacheKey>,
);
type LargeRtfCacheKey = (i64, i64);
type LargeRtfDocCache = (
    HashMap<LargeRtfCacheKey, Option<Rc<RichTextDocument>>>,
    VecDeque<LargeRtfCacheKey>,
);

thread_local! {
    static RICH_TEXT_DOC_CACHE: RefCell<RichTextDocCache> =
        RefCell::new((HashMap::new(), VecDeque::new()));
    static LARGE_RTF_DOC_CACHE: RefCell<LargeRtfDocCache> =
        RefCell::new((HashMap::new(), VecDeque::new()));
}

/// Clears the thread-local parsed rich-text document caches when the Search Window hides.
pub(crate) fn clear_rich_text_doc_cache() {
    RICH_TEXT_DOC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.0.clear();
        cache.0.shrink_to_fit();
        cache.1.clear();
        cache.1.shrink_to_fit();
    });
    LARGE_RTF_DOC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.0.clear();
        cache.0.shrink_to_fit();
        cache.1.clear();
        cache.1.shrink_to_fit();
    });
}

/// Returns `Some(cached)` if an on-demand large (>16 KiB) RTF preview fetch already settled for
/// `(paste_id, size_bytes)` (`Some(Some(doc))` when parsed, `Some(None)` when unavailable/oversized).
pub(crate) fn cached_large_rtf_doc(
    paste_id: i64,
    size_bytes: i64,
) -> Option<Option<Rc<RichTextDocument>>> {
    LARGE_RTF_DOC_CACHE.with(|cell| cell.borrow().0.get(&(paste_id, size_bytes)).cloned())
}

/// Stores the settled result of an off-thread on-demand large (>16 KiB) RTF preview fetch.
pub(crate) fn insert_large_rtf_doc(paste_id: i64, size_bytes: i64, doc: Option<RichTextDocument>) {
    let key = (paste_id, size_bytes);
    LARGE_RTF_DOC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if !cache.0.contains_key(&key) {
            if cache.0.len() >= MAX_RICH_TEXT_DOC_CACHE
                && let Some(oldest) = cache.1.pop_front()
            {
                cache.0.remove(&oldest);
            }
            cache.1.push_back(key);
        }
        cache.0.insert(key, doc.map(Rc::new));
    });
}

/// Truncates and parses a large (>16 KiB, up to 2 MiB) RTF payload into a bounded preview
/// [`RichTextDocument`] off the GTK main thread (matching macOS & Windows on-demand RTF loading).
pub(crate) fn parse_large_rtf_preview_off_thread(raw_rtf: &str) -> Option<RichTextDocument> {
    let snippet = truncate_rtf_for_preview(
        raw_rtf,
        MAX_CARD_PREVIEW_PARAGRAPHS,
        MAX_CARD_RICH_PREVIEW_CHARS,
        RTF_PREVIEW_MAX_OUTPUT_BYTES as usize,
    )?;
    parse_rtf_to_rich_text(&snippet).map(|doc| {
        truncate_rich_text_for_preview(
            &doc,
            MAX_CARD_PREVIEW_PARAGRAPHS,
            MAX_CARD_RICH_PREVIEW_CHARS,
        )
    })
}

pub(super) fn apply_rich_text_doc_to_label(
    label: &gtk4::Label,
    doc: &RichTextDocument,
    fallback_preview: &str,
) {
    let (text, attrs) = rich_text_doc_to_pango(doc);
    let safe = sanitize_for_gtk_label(&text);
    if safe.trim().is_empty() {
        let fallback = sanitize_for_gtk_label(fallback_preview);
        let bounded = truncate_card_preview_lines(fallback.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
        label.set_attributes(None);
        label.set_text(bounded.as_ref());
    } else {
        label.set_text(safe.as_ref());
        label.set_attributes(Some(&attrs));
    }
}

fn parse_cached_rich_text(
    paste_id: i64,
    html: Option<&str>,
    rtf: Option<&str>,
) -> Rc<Option<RichTextDocument>> {
    let (is_html, raw) = if let Some(h) = html {
        (true, h)
    } else if let Some(r) = rtf {
        (false, r)
    } else {
        return Rc::new(None);
    };
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    raw.hash(&mut hasher);
    let key = (paste_id, is_html, hasher.finish());

    RICH_TEXT_DOC_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(existing) = cache.0.get(&key) {
            return existing.clone();
        }
        let parsed = if is_html {
            parse_html_preview(
                raw,
                MAX_CARD_PREVIEW_PARAGRAPHS,
                MAX_CARD_RICH_PREVIEW_CHARS,
            )
        } else {
            parse_rtf_to_rich_text(raw).map(|doc| {
                truncate_rich_text_for_preview(
                    &doc,
                    MAX_CARD_PREVIEW_PARAGRAPHS,
                    MAX_CARD_RICH_PREVIEW_CHARS,
                )
            })
        };
        let entry = Rc::new(parsed);
        if cache.0.len() >= MAX_RICH_TEXT_DOC_CACHE
            && let Some(oldest) = cache.1.pop_front()
        {
            cache.0.remove(&oldest);
        }
        cache.1.push_back(key);
        cache.0.insert(key, entry.clone());
        entry
    })
}
fn build_rich_text_body(ctx: &CardRenderContext<'_>) -> CardBodyParts {
    let theme_bg = ArgbColor::from_u32(ctx.palette.scheme.background);
    let item_bg = match ctx.card.rich_background_argb {
        Some(argb) => {
            let raw = ArgbColor::from_argb_i32(argb);
            if raw.a == 0 {
                theme_bg
            } else {
                raw.composite_over(theme_bg)
            }
        }
        None => theme_bg,
    };
    let text_color = if item_bg.is_dark() == ctx.palette.is_dark {
        ArgbColor::from_u32(ctx.palette.scheme.on_background)
    } else {
        ArgbColor::from_u32(ctx.palette.scheme.background)
    };

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    container.set_hexpand(true);
    container.set_vexpand(true);
    container.set_overflow(gtk4::Overflow::Hidden);
    apply_inline_css(
        &container,
        &format!(
            "box {{ background-color: {}; color: {}; padding: 12px; }}",
            item_bg.to_css_rgba(),
            text_color.to_css_rgba(),
        ),
    );

    let label_clip = gtk4::Overlay::new();
    label_clip.set_hexpand(true);
    label_clip.set_vexpand(true);
    label_clip.set_overflow(gtk4::Overflow::Hidden);
    let label_spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    label_spacer.set_hexpand(true);
    label_spacer.set_vexpand(true);
    label_clip.set_child(Some(&label_spacer));

    let label = gtk4::Label::new(None);
    label.add_css_class("cp-rich-preview");
    label.set_xalign(0.0);
    label.set_yalign(0.0);
    label.set_halign(gtk4::Align::Fill);
    label.set_valign(gtk4::Align::Start);
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::WordChar);
    label.set_lines(9);
    label.set_ellipsize(pango::EllipsizeMode::End);

    if ctx.card.rich_preview_html.is_some() || ctx.card.rich_preview_rtf.is_some() {
        let rich_doc = parse_cached_rich_text(
            ctx.card.id,
            ctx.card.rich_preview_html.as_deref(),
            ctx.card.rich_preview_rtf.as_deref(),
        );
        if let Some(doc) = rich_doc.as_ref() {
            apply_rich_text_doc_to_label(&label, doc, &ctx.card.preview);
        } else {
            let fallback = sanitize_for_gtk_label(&ctx.card.preview);
            let bounded =
                truncate_card_preview_lines(fallback.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
            label.set_text(bounded.as_ref());
        }
    } else if ctx.card.kind == PasteKind::Rtf
        && let Some(Some(doc)) = cached_large_rtf_doc(ctx.card.id, ctx.card.size_bytes)
    {
        apply_rich_text_doc_to_label(&label, doc.as_ref(), &ctx.card.preview);
    } else {
        let fallback = sanitize_for_gtk_label(&ctx.card.preview);
        let bounded = truncate_card_preview_lines(fallback.as_ref(), MAX_CARD_PREVIEW_PARAGRAPHS);
        label.set_text(bounded.as_ref());
    }

    label_clip.add_overlay(&label);
    label_clip.set_measure_overlay(&label, false);
    label_clip.set_clip_overlay(&label, true);
    container.append(&label_clip);
    overlay.set_child(Some(&container));

    let count = ctx
        .card
        .char_count
        .unwrap_or_else(|| ctx.card.preview.chars().count() as u32);
    let count_text = (ctx.callbacks.translate_arg)("character_count", "count", &count.to_string());
    overlay.add_overlay(&build_bottom_gradient(&count_text, item_bg));
    CardBodyParts {
        widget: overlay.upcast(),
        media_slot: CardMediaSlot::RichText { label },
        anim_paintable: None,
        loading_spinner: None,
        cloud_original_control: None,
    }
}

/// Converts a shared [`crosspaste_ui_core::RichTextDocument`] into bounded UTF-8 text +
/// `pango::AttrList` (WebKit-free styled rich-text preview capped to card preview limits).
pub(super) fn rich_text_doc_to_pango(
    doc: &crosspaste_ui_core::RichTextDocument,
) -> (String, pango::AttrList) {
    let attrs = pango::AttrList::new();
    let mut out = String::new();
    let mut chars_written = 0usize;
    let mut lines_written = 1usize;
    let mut truncated = false;

    'paras: for (p_idx, para) in doc.paragraphs.iter().enumerate() {
        if p_idx > 0 {
            if lines_written >= MAX_CARD_PREVIEW_PARAGRAPHS
                || chars_written >= MAX_CARD_RICH_PREVIEW_CHARS
            {
                truncated = true;
                break;
            }
            out.push('\n');
            chars_written += 1;
            lines_written += 1;
        }
        for run in &para.runs {
            if run.text.is_empty() {
                continue;
            }
            let remaining = MAX_CARD_RICH_PREVIEW_CHARS.saturating_sub(chars_written);
            if remaining == 0 {
                truncated = true;
                break 'paras;
            }
            let start = out.len() as u32;
            let sanitized = sanitize_for_gtk_label(&run.text);
            let mut run_chars = 0usize;
            for ch in sanitized.chars() {
                if run_chars >= remaining {
                    truncated = true;
                    break;
                }
                if ch == '\n' {
                    if lines_written >= MAX_CARD_PREVIEW_PARAGRAPHS {
                        truncated = true;
                        break;
                    }
                    lines_written += 1;
                }
                out.push(ch);
                run_chars += 1;
            }
            chars_written += run_chars;
            let end = out.len() as u32;
            if start >= end {
                if truncated {
                    break 'paras;
                }
                continue;
            }
            let st = run.style;
            if st.bold {
                let mut attr = pango::AttrInt::new_weight(pango::Weight::Bold);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.italic {
                let mut attr = pango::AttrInt::new_style(pango::Style::Italic);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.underline {
                let mut attr = pango::AttrInt::new_underline(pango::Underline::Single);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if st.strikethrough {
                let mut attr = pango::AttrInt::new_strikethrough(true);
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if let Some(fg) = st.foreground_argb {
                let c = ArgbColor::from_argb_i32(fg);
                let mut attr = pango::AttrColor::new_foreground(
                    u16::from(c.r) * 257,
                    u16::from(c.g) * 257,
                    u16::from(c.b) * 257,
                );
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if let Some(bg) = st.background_argb {
                let c = ArgbColor::from_argb_i32(bg);
                let mut attr = pango::AttrColor::new_background(
                    u16::from(c.r) * 257,
                    u16::from(c.g) * 257,
                    u16::from(c.b) * 257,
                );
                attr.set_start_index(start);
                attr.set_end_index(end);
                attrs.insert(attr);
            }
            if truncated {
                break 'paras;
            }
        }
    }
    if truncated && !out.ends_with('…') {
        out.push('…');
    }
    (out, attrs)
}

/// 4. COLOR (`ColorSidePreviewView.kt`)
fn build_color_body(ctx: &CardRenderContext<'_>) -> gtk4::Widget {
    let color = ctx
        .card
        .color_argb
        .map(ArgbColor::from_argb_i32)
        .unwrap_or(ArgbColor::BLACK);
    // Checkerboard tiles painted by `build_checkerboard_canvas()` are `#FFFFFF` and `#E2E2E2`.
    let text_style =
        color.resolve_checkerboard_text_style(ArgbColor::WHITE, ArgbColor::from_u32(0xFFE2_E2E2));

    let hex_text = if !ctx.card.preview.is_empty() && ctx.card.preview.starts_with('#') {
        ctx.card.preview.clone()
    } else {
        color.to_rrggbbaa_hex()
    };

    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);

    // Checkerboard visible behind translucent colors.
    if color.a < 0xFF {
        let checker = build_checkerboard_canvas();
        overlay.set_child(Some(&checker));
    }

    let swatch = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    swatch.set_hexpand(true);
    swatch.set_vexpand(true);
    swatch.set_halign(gtk4::Align::Fill);
    swatch.set_valign(gtk4::Align::Fill);
    apply_inline_css(
        &swatch,
        &format!(
            "box {{ background-color: {}; color: {}; }}",
            color.to_css_rgba(),
            text_style.text.to_css_rgba()
        ),
    );

    let label = gtk4::Label::new(Some(&hex_text));
    label.add_css_class("cp-color-hex-label");
    label.set_halign(gtk4::Align::Center);
    label.set_valign(gtk4::Align::Center);
    label.set_vexpand(true);
    label.set_hexpand(true);
    if let Some(pill) = text_style.backdrop_pill {
        label.set_vexpand(false);
        label.set_hexpand(false);
        let holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        holder.set_halign(gtk4::Align::Center);
        holder.set_valign(gtk4::Align::Center);
        holder.set_vexpand(true);
        holder.set_hexpand(true);
        apply_inline_css(
            &label,
            &format!(
                "label.cp-color-hex-label {{ background-color: {}; color: {}; padding: 3px 10px; border-radius: 6px; }}",
                pill.to_css_rgba(),
                text_style.text.to_css_rgba()
            ),
        );
        holder.append(&label);
        swatch.append(&holder);
    } else {
        swatch.append(&label);
    }

    if color.a < 0xFF {
        overlay.add_overlay(&swatch);
    } else {
        overlay.set_child(Some(&swatch));
    }
    overlay.upcast()
}

/// 5. URL (`UrlSidePreviewView.kt` + `UrlBottomSolid.kt`)
fn build_url_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    // Top OpenGraph preview area (leaves 60px bottom solid bar).
    let preview_slot = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    preview_slot.set_hexpand(true);
    preview_slot.set_vexpand(true);
    preview_slot.set_overflow(gtk4::Overflow::Hidden);

    let mut anim_paintable = None;
    if let Some(Some(cached_img)) = ctx.cached_image
        && cached_img.first_texture().is_some()
    {
        let (picture, paintable) =
            build_smart_image_picture(cached_img.clone(), false, viewport_active);
        preview_slot.append(&picture);
        anim_paintable = Some(paintable);
    } else {
        let fallback_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        fallback_wrap.set_hexpand(true);
        fallback_wrap.set_vexpand(true);
        fallback_wrap.set_halign(gtk4::Align::Center);
        fallback_wrap.set_valign(gtk4::Align::Center);
        let pair = ctx.palette.paste_type_icons.for_kind(PasteKind::Url);
        let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        pill.set_size_request(48, 48);
        pill.set_halign(gtk4::Align::Center);
        pill.set_valign(gtk4::Align::Center);
        apply_inline_css(
            &pill,
            &format!(
                "box {{ border-radius: 12px; background-color: {}; color: {}; }}",
                ArgbColor::from_u32(pair.bg_color).to_css_rgba(),
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        let icon = icon_image(CrossPasteIcon::Link, 26);
        icon.set_hexpand(true);
        icon.set_vexpand(true);
        pill.append(&icon);
        fallback_wrap.append(&pill);
        preview_slot.append(&fallback_wrap);
    }
    vbox.append(&preview_slot);

    // Bottom solid 60px bar (`UrlBottomSolid.kt`).
    let bottom = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bottom.add_css_class("cp-bottom-solid");
    bottom.set_size_request(-1, 60);
    bottom.set_vexpand(false);
    bottom.set_valign(gtk4::Align::End);

    let inner_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    inner_col.set_valign(gtk4::Align::Center);
    inner_col.set_vexpand(true);

    let has_title = ctx
        .card
        .url_title
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if let Some(title) = ctx
        .card
        .url_title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    {
        let title_lbl = gtk4::Label::new(Some(
            sanitize_bounded_gtk_label(title, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
        ));
        title_lbl.add_css_class("cp-bottom-solid-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_lines(1);
        inner_col.append(&title_lbl);
    }

    let raw_url = ctx.card.url_raw.as_deref().unwrap_or(&ctx.card.preview);
    let max_lines = if has_title { 1 } else { 2 };
    let formatted_url =
        format_url_middle_ellipsis_for_width(raw_url, ctx.metrics.card_size, max_lines, 0.6);
    let url_lbl = gtk4::Label::new(Some(sanitize_for_gtk_label(&formatted_url).as_ref()));
    url_lbl.add_css_class("cp-bottom-solid-sub");
    url_lbl.set_xalign(0.0);
    url_lbl.set_wrap(max_lines > 1);
    url_lbl.set_wrap_mode(pango::WrapMode::Char);
    url_lbl.set_lines(max_lines as i32);
    url_lbl.set_ellipsize(if max_lines == 1 {
        pango::EllipsizeMode::End
    } else {
        pango::EllipsizeMode::None
    });
    inner_col.append(&url_lbl);

    bottom.append(&inner_col);
    vbox.append(&bottom);
    CardBodyParts {
        widget: vbox.upcast(),
        media_slot: CardMediaSlot::Url { preview_slot },
        anim_paintable,
        loading_spinner: None,
        cloud_original_control: None,
    }
}

pub(super) fn build_broken_image_fallback() -> gtk4::Box {
    let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    err_box.set_hexpand(true);
    err_box.set_vexpand(true);
    err_box.set_halign(gtk4::Align::Center);
    err_box.set_valign(gtk4::Align::Center);
    err_box.append(&icon_image(CrossPasteIcon::BrokenImage, 48));
    err_box
}

pub(super) fn build_image_info_col(
    card: &PasteCardViewModel,
    cached_image: Option<Option<&CachedCardImage>>,
    callbacks: &CardCallbacks,
) -> Option<gtk4::Box> {
    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    info_col.set_halign(gtk4::Align::Center);
    info_col.set_valign(gtk4::Align::End);
    info_col.set_can_target(false);

    if let Some(folder) = card
        .external_folder_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let folder_text = (callbacks.translate_arg)("in_folder", "folder", folder);
        let pill = gtk4::Label::new(Some(&folder_text));
        pill.add_css_class("cp-image-info-pill");
        pill.set_ellipsize(pango::EllipsizeMode::End);
        pill.set_max_width_chars(24);
        info_col.append(&pill);
    }

    let pills_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    pills_row.set_halign(gtk4::Align::Center);

    if let Some(path) = card.primary_file_path.as_deref()
        && let Some(fmt) = image_format_label(Path::new(path))
    {
        let pill = gtk4::Label::new(Some(&fmt));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    let dims = cached_image
        .flatten()
        .map(|img| (img.intrinsic_width, img.intrinsic_height))
        .or_else(|| card.image_width.zip(card.image_height));
    if let Some((w, h)) = dims
        && w > 0
        && h > 0
    {
        let pill = gtk4::Label::new(Some(&format!("{w}×{h}")));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    let bytes = cached_image
        .flatten()
        .map(|img| img.file_size_bytes)
        .filter(|&b| b > 0)
        .or_else(|| (card.size_bytes > 0).then_some(card.size_bytes as u64));
    if let Some(b) = bytes {
        let pill = gtk4::Label::new(Some(&format_file_bytes(b)));
        pill.add_css_class("cp-image-info-pill");
        pills_row.append(&pill);
    }

    if pills_row.first_child().is_some() {
        info_col.append(&pills_row);
    }
    info_col.first_child().is_some().then_some(info_col)
}

/// 6. IMAGE (`ImageSidePreviewView.kt` + `StaticImageSidePreview.kt` + `AnimatedImageSidePreview.kt`)
fn build_image_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    let overlay = gtk4::Overlay::new();
    overlay.set_hexpand(true);
    overlay.set_vexpand(true);
    overlay.set_overflow(gtk4::Overflow::Hidden);

    let media_holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    media_holder.set_hexpand(true);
    media_holder.set_vexpand(true);
    media_holder.set_overflow(gtk4::Overflow::Hidden);

    let mut anim_paintable = None;
    let mut loading_spinner = None;

    match ctx.cached_image {
        Some(Some(cached_img)) if cached_img.first_texture().is_some() => {
            let (picture, paintable) =
                build_smart_image_picture(cached_img.clone(), true, viewport_active);
            media_holder.append(&picture);
            anim_paintable = Some(paintable);
        }
        Some(None) => {
            media_holder.append(&build_broken_image_fallback());
        }
        _ => {
            // Loading spinner while background worker decodes image; only runs while in viewport.
            let spin_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spin_box.set_hexpand(true);
            spin_box.set_vexpand(true);
            spin_box.set_halign(gtk4::Align::Center);
            spin_box.set_valign(gtk4::Align::Center);
            let spinner = gtk4::Spinner::new();
            spinner.set_size_request(36, 36);
            if viewport_active {
                spinner.start();
            }
            spin_box.append(&spinner);
            media_holder.append(&spin_box);
            loading_spinner = Some(spinner);
        }
    }
    overlay.set_child(Some(&media_holder));

    // Multi-image count badge (top-end, 16px margin, Material 3 `error`/`onError`).
    if let Some(count) = ctx.card.file_count
        && let Some(badge_text) = format_count_badge(count)
    {
        let badge = gtk4::Label::new(Some(&badge_text));
        badge.add_css_class("cp-count-badge");
        badge.set_halign(gtk4::Align::End);
        badge.set_valign(gtk4::Align::Start);
        badge.set_margin_top(16);
        badge.set_margin_end(16);
        badge.set_can_target(false);
        overlay.add_overlay(&badge);
    }

    // Interactive on-demand cloud original image download pill (top-start overlay).
    let cloud_original_control = if ctx.card.cloud_original_pending {
        let ctrl = CloudOriginalDownloadControl::new(
            ctx.card.id,
            ctx.is_downloading_original,
            ctx.sync_progress,
            ctx.callbacks,
        );
        overlay.add_overlay(ctrl.widget());
        overlay.set_measure_overlay(ctrl.widget(), false);
        Some(ctrl)
    } else {
        None
    };

    // Bottom centered info pills (`ImageInfoLabels`: optional `in_folder` + format / resolution / size).
    let info_col_holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    info_col_holder.set_halign(gtk4::Align::Center);
    info_col_holder.set_valign(gtk4::Align::End);
    info_col_holder.set_margin_bottom(12);
    info_col_holder.set_can_target(false);
    if let Some(info_col) = build_image_info_col(ctx.card, ctx.cached_image, ctx.callbacks) {
        info_col_holder.append(&info_col);
    }
    overlay.add_overlay(&info_col_holder);

    CardBodyParts {
        widget: overlay.upcast(),
        media_slot: CardMediaSlot::Image {
            media_holder,
            info_col_holder,
        },
        anim_paintable,
        loading_spinner,
        cloud_original_control,
    }
}

/// 7. FILE (`FilesSidePreviewView.kt` + `VideoFilePreviewContent.kt` + `FileBottomSolid.kt`)
fn build_file_body(ctx: &CardRenderContext<'_>, viewport_active: bool) -> CardBodyParts {
    let body_holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    body_holder.set_hexpand(true);
    body_holder.set_vexpand(true);
    let (content, anim_paintable) = build_file_body_parts(
        ctx.card,
        ctx.metrics,
        ctx.palette,
        ctx.cached_file_meta,
        ctx.cached_video_thumb,
        ctx.callbacks,
        viewport_active,
    );
    body_holder.append(&content);
    CardBodyParts {
        widget: body_holder.clone().upcast(),
        media_slot: CardMediaSlot::File { body_holder },
        anim_paintable,
        loading_spinner: None,
        cloud_original_control: None,
    }
}

pub(super) fn build_file_body_parts(
    card: &PasteCardViewModel,
    metrics: SearchWindowMetrics,
    palette: ThemePalette,
    cached_file_meta: Option<&FileCardMeta>,
    cached_video_thumb: Option<Option<&CachedCardImage>>,
    callbacks: &CardCallbacks,
    viewport_active: bool,
) -> (gtk4::Box, Option<SmartImagePaintable>) {
    let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    vbox.set_hexpand(true);
    vbox.set_vexpand(true);

    let file_count = card.file_count.unwrap_or(1);
    let is_single_video = cached_file_meta.is_some_and(|meta| meta.is_single_video);

    // Main top box (leaves 60px bottom solid bar).
    let main_overlay = gtk4::Overlay::new();
    main_overlay.set_hexpand(true);
    main_overlay.set_vexpand(true);
    main_overlay.set_overflow(gtk4::Overflow::Hidden);

    let mut anim_paintable = None;
    if is_single_video {
        if let Some(Some(thumb)) = cached_video_thumb
            && thumb.first_texture().is_some()
        {
            let (picture, paintable) =
                build_smart_image_picture(thumb.clone(), false, viewport_active);
            main_overlay.set_child(Some(&picture));
            anim_paintable = Some(paintable);
        } else {
            let icon_holder =
                build_file_icon_widget(card, metrics, palette, cached_file_meta, file_count);
            main_overlay.set_child(Some(&icon_holder));
        }

        // Persistent 60px translucent black circle + white Play_arrow (`VideoFilePreviewContent.kt`).
        let play_circle = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        play_circle.add_css_class("cp-video-play-circle");
        play_circle.set_size_request(60, 60);
        play_circle.set_halign(gtk4::Align::Center);
        play_circle.set_valign(gtk4::Align::Center);
        let play_icon = icon_image(CrossPasteIcon::PlayArrow, 36);
        play_icon.set_hexpand(true);
        play_icon.set_vexpand(true);
        play_circle.append(&play_icon);
        play_circle.set_can_target(false);
        main_overlay.add_overlay(&play_circle);
    } else {
        let icon_holder =
            build_file_icon_widget(card, metrics, palette, cached_file_meta, file_count);
        main_overlay.set_child(Some(&icon_holder));
    }

    if let Some(badge_text) = format_count_badge(file_count) {
        let badge = gtk4::Label::new(Some(&badge_text));
        badge.add_css_class("cp-count-badge");
        badge.set_halign(gtk4::Align::End);
        badge.set_valign(gtk4::Align::Start);
        badge.set_margin_top(16);
        badge.set_margin_end(16);
        badge.set_can_target(false);
        main_overlay.add_overlay(&badge);
    }
    vbox.append(&main_overlay);

    // Bottom solid 60px bar (`FileBottomSolid.kt`).
    let bottom = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bottom.add_css_class("cp-bottom-solid");
    bottom.set_size_request(-1, FILE_BOTTOM_BAR_HEIGHT);
    bottom.set_vexpand(false);
    bottom.set_valign(gtk4::Align::End);

    let inner_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    inner_col.set_valign(gtk4::Align::Center);
    inner_col.set_vexpand(true);

    let in_folder = card
        .external_folder_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|f| (callbacks.translate_arg)("in_folder", "folder", f));
    let folder_label = (callbacks.translate)("folder");
    let display_info = resolve_file_card_display_info(
        file_count,
        card.primary_file_name.as_deref(),
        card.primary_file_path.as_deref(),
        &card.preview,
        in_folder.as_deref(),
        card.size_bytes,
        cached_file_meta.map(|m| m.is_dir),
        cached_file_meta
            .filter(|m| !m.is_dir && m.file_size_bytes > 0)
            .map(|m| m.file_size_bytes.min(i64::MAX as u64) as i64),
        &folder_label,
    );
    let title = display_info.title;
    let subtitle = display_info.subtitle;

    if let Some(t) = title.as_deref().filter(|s| !s.is_empty()) {
        let title_lbl = gtk4::Label::new(Some(
            sanitize_bounded_gtk_label(t, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
        ));
        title_lbl.add_css_class("cp-bottom-solid-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.set_lines(1);
        inner_col.append(&title_lbl);
    }

    let sub_lbl = gtk4::Label::new(Some(
        sanitize_bounded_gtk_label(&subtitle, MAX_GTK_LABEL_DISPLAY_CHARS).as_ref(),
    ));
    sub_lbl.add_css_class("cp-bottom-solid-sub");
    sub_lbl.set_xalign(0.0);
    let max_lines = if title.is_none() { 2 } else { 1 };
    sub_lbl.set_wrap(max_lines > 1);
    sub_lbl.set_lines(max_lines);
    sub_lbl.set_ellipsize(pango::EllipsizeMode::End);
    inner_col.append(&sub_lbl);

    bottom.append(&inner_col);
    vbox.append(&bottom);
    (vbox, anim_paintable)
}

/// Height of the solid bottom bar on URL and File cards (`FileBottomSolid.kt`).
pub(super) const FILE_BOTTOM_BAR_HEIGHT: i32 = 60;
/// Safety margin reserved for inner card borders and taller header label metrics at small heights.
const FILE_ICON_VERTICAL_RESERVE: i32 = 16;
/// Vertical offsets used by the multi-file stacked icon (`MultiFileIcon`).
pub(super) const MULTI_FILE_PRIMARY_MARGIN_TOP: i32 = 6;
pub(super) const MULTI_FILE_BACK_MARGIN_BOTTOM: i32 = 10;

/// Computes `(primary_px, back_px)` for file preview icons so the icon slot never pushes
/// the 60 px `FileBottomSolid` bar past the bottom of the card even at minimum window height (250 px).
pub(super) fn file_icon_pixel_sizes(
    metrics: SearchWindowMetrics,
    is_multi_file: bool,
) -> (i32, i32) {
    let available =
        (metrics.card_content_height - FILE_BOTTOM_BAR_HEIGHT - FILE_ICON_VERTICAL_RESERVE).max(24);
    if is_multi_file {
        let primary_px = (available - MULTI_FILE_PRIMARY_MARGIN_TOP).clamp(24, 84);
        let back_px = (available - MULTI_FILE_BACK_MARGIN_BOTTOM).clamp(20, 76);
        (primary_px, back_px)
    } else {
        let primary_px = available.clamp(24, 84);
        (primary_px, 76)
    }
}

fn build_file_icon_widget(
    card: &PasteCardViewModel,
    metrics: SearchWindowMetrics,
    palette: ThemePalette,
    cached_file_meta: Option<&FileCardMeta>,
    file_count: u32,
) -> gtk4::Box {
    let holder = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    holder.set_hexpand(true);
    holder.set_vexpand(true);
    holder.set_halign(gtk4::Align::Center);
    holder.set_valign(gtk4::Align::Center);

    let is_multi_file = file_count > 1;
    let (primary_px, back_px) = file_icon_pixel_sizes(metrics, is_multi_file);
    let primary_icon = resolve_file_gtk_image(card, palette, cached_file_meta, primary_px);
    if is_multi_file {
        // Multi-file stacked look matching Kotlin `MultiFileIcon`.
        let stack_overlay = gtk4::Overlay::new();
        let back_icon = resolve_file_gtk_image(card, palette, cached_file_meta, back_px);
        back_icon.set_opacity(0.45);
        back_icon.set_margin_start(14);
        back_icon.set_margin_bottom(MULTI_FILE_BACK_MARGIN_BOTTOM);
        stack_overlay.set_child(Some(&back_icon));

        primary_icon.set_margin_end(8);
        primary_icon.set_margin_top(MULTI_FILE_PRIMARY_MARGIN_TOP);
        stack_overlay.add_overlay(&primary_icon);
        holder.append(&stack_overlay);
    } else {
        holder.append(&primary_icon);
    }
    holder
}

fn resolve_file_gtk_image(
    card: &PasteCardViewModel,
    palette: ThemePalette,
    cached_file_meta: Option<&FileCardMeta>,
    pixel_size: i32,
) -> gtk4::Image {
    let is_dir = cached_file_meta.is_some_and(|m| m.is_dir);
    if is_dir {
        let img = icon_image(CrossPasteIcon::Folder, pixel_size);
        let pair = palette.paste_type_icons.for_kind(PasteKind::File);
        apply_inline_css(
            &img,
            &format!(
                "image {{ color: {}; }}",
                ArgbColor::from_u32(pair.color).to_css_rgba()
            ),
        );
        return img;
    }

    if let Some(path) = card.primary_file_path.as_deref() {
        let (mime, _) = gio::content_type_guess(Some(path), None);
        let gicon = gio::content_type_get_icon(&mime);
        let img = gtk4::Image::from_gicon(&gicon);
        img.set_pixel_size(pixel_size);
        return img;
    }

    let fallback = icon_image(CrossPasteIcon::Docs, pixel_size);
    let pair = palette.paste_type_icons.for_kind(PasteKind::File);
    apply_inline_css(
        &fallback,
        &format!(
            "image {{ color: {}; }}",
            ArgbColor::from_u32(pair.color).to_css_rgba()
        ),
    );
    fallback
}
