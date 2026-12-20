use crosspaste_ui_core as ui;

use crate::history::PasteKind;

// MARK: - RichTextDocument & Paste Content Editing

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct RichTextStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub foreground_argb: Option<i32>,
    pub background_argb: Option<i32>,
}

impl From<ui::RichTextStyle> for RichTextStyle {
    fn from(s: ui::RichTextStyle) -> Self {
        Self {
            bold: s.bold,
            italic: s.italic,
            underline: s.underline,
            strikethrough: s.strikethrough,
            foreground_argb: s.foreground_argb,
            background_argb: s.background_argb,
        }
    }
}

impl From<RichTextStyle> for ui::RichTextStyle {
    fn from(s: RichTextStyle) -> Self {
        Self {
            bold: s.bold,
            italic: s.italic,
            underline: s.underline,
            strikethrough: s.strikethrough,
            foreground_argb: s.foreground_argb,
            background_argb: s.background_argb,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RichTextRun {
    pub text: String,
    pub style: RichTextStyle,
}

impl From<ui::RichTextRun> for RichTextRun {
    fn from(r: ui::RichTextRun) -> Self {
        Self {
            text: r.text,
            style: r.style.into(),
        }
    }
}

impl From<RichTextRun> for ui::RichTextRun {
    fn from(r: RichTextRun) -> Self {
        Self {
            text: r.text,
            style: r.style.into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct RichTextParagraph {
    pub runs: Vec<RichTextRun>,
}

impl From<ui::RichTextParagraph> for RichTextParagraph {
    fn from(p: ui::RichTextParagraph) -> Self {
        Self {
            runs: p.runs.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<RichTextParagraph> for ui::RichTextParagraph {
    fn from(p: RichTextParagraph) -> Self {
        Self {
            runs: p.runs.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct RichTextDocument {
    pub paragraphs: Vec<RichTextParagraph>,
}

impl From<ui::RichTextDocument> for RichTextDocument {
    fn from(d: ui::RichTextDocument) -> Self {
        Self {
            paragraphs: d.paragraphs.into_iter().map(Into::into).collect(),
        }
    }
}

impl From<RichTextDocument> for ui::RichTextDocument {
    fn from(d: RichTextDocument) -> Self {
        Self {
            paragraphs: d.paragraphs.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PasteEditOutcome {
    Updated,
    Conflict,
    NotEditable,
    InvalidContent { reason: String },
}

impl From<ui::PasteEditOutcome> for PasteEditOutcome {
    fn from(o: ui::PasteEditOutcome) -> Self {
        match o {
            ui::PasteEditOutcome::Updated => Self::Updated,
            ui::PasteEditOutcome::Conflict => Self::Conflict,
            ui::PasteEditOutcome::NotEditable => Self::NotEditable,
            ui::PasteEditOutcome::InvalidContent { reason } => Self::InvalidContent { reason },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PasteEditSession {
    pub paste_id: i64,
    pub kind: PasteKind,
    pub original_content_hash: String,
    pub text: Option<String>,
    pub rich_document: Option<RichTextDocument>,
    pub html_background_argb: Option<i32>,
}

impl From<ui::PasteEditSession> for PasteEditSession {
    fn from(s: ui::PasteEditSession) -> Self {
        Self {
            paste_id: s.paste_id,
            kind: s.kind.into(),
            original_content_hash: s.original_content_hash,
            text: s.text,
            rich_document: s.rich_document.map(Into::into),
            html_background_argb: s.html_background_argb,
        }
    }
}

#[uniffi::export]
pub fn parse_html_to_rich_text(html: String) -> RichTextDocument {
    ui::parse_html_to_rich_text(&html).into()
}

#[uniffi::export]
pub fn rich_text_to_html(document: RichTextDocument) -> String {
    let core_doc: ui::RichTextDocument = document.into();
    ui::rich_text_to_html(&core_doc)
}

#[uniffi::export]
pub fn rich_text_to_plain_text(document: RichTextDocument) -> String {
    let core_doc: ui::RichTextDocument = document.into();
    ui::rich_text_to_plain_text(&core_doc)
}

#[uniffi::export]
pub fn normalize_rich_text_document(document: RichTextDocument) -> RichTextDocument {
    let core_doc: ui::RichTextDocument = document.into();
    core_doc.normalized().into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiEditHistoryPushPlan {
    pub truncate_from: u32,
    pub drop_prefix: u32,
    pub new_index: u32,
    pub new_total_weight: i64,
}

impl From<ui::EditHistoryPushPlan> for UiEditHistoryPushPlan {
    fn from(p: ui::EditHistoryPushPlan) -> Self {
        Self {
            truncate_from: p.truncate_from,
            drop_prefix: p.drop_prefix,
            new_index: p.new_index,
            new_total_weight: p.new_total_weight,
        }
    }
}

#[uniffi::export]
pub fn plan_edit_history_push(
    weights: Vec<i64>,
    current_index: u32,
    next_weight: i64,
    max_size: u32,
    max_total_weight: Option<i64>,
) -> UiEditHistoryPushPlan {
    ui::plan_edit_history_push(
        &weights,
        current_index,
        next_weight,
        max_size,
        max_total_weight,
    )
    .into()
}

#[uniffi::export]
pub fn text_edit_has_changes(original: String, current: String) -> bool {
    ui::text_edit_has_changes(&original, &current)
}
