use crosspaste_ui_core as ui;

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct UiGlyphPoint {
    pub x: f64,
    pub y: f64,
}

impl From<ui::GlyphPoint> for UiGlyphPoint {
    fn from(p: ui::GlyphPoint) -> Self {
        Self { x: p.x, y: p.y }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum UiGlyphSegment {
    Line {
        start: UiGlyphPoint,
        end: UiGlyphPoint,
        length: f64,
    },
    Cubic {
        start: UiGlyphPoint,
        control1: UiGlyphPoint,
        control2: UiGlyphPoint,
        end: UiGlyphPoint,
        length: f64,
    },
}

impl From<&ui::GlyphSegment> for UiGlyphSegment {
    fn from(seg: &ui::GlyphSegment) -> Self {
        match *seg {
            ui::GlyphSegment::Line { start, end, length } => Self::Line {
                start: start.into(),
                end: end.into(),
                length,
            },
            ui::GlyphSegment::Cubic {
                start,
                c1,
                c2,
                end,
                length,
                ..
            } => Self::Cubic {
                start: start.into(),
                control1: c1.into(),
                control2: c2.into(),
                end: end.into(),
                length,
            },
        }
    }
}

impl From<ui::GlyphSegment> for UiGlyphSegment {
    fn from(seg: ui::GlyphSegment) -> Self {
        Self::from(&seg)
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct UiGlyphStrokeSpec {
    pub start: UiGlyphPoint,
    pub segments: Vec<UiGlyphSegment>,
    pub stroke_width: f64,
    pub flat_cap_when_complete: bool,
    pub length: f64,
}

impl From<&ui::GlyphStrokeSpec> for UiGlyphStrokeSpec {
    fn from(stroke: &ui::GlyphStrokeSpec) -> Self {
        Self {
            start: stroke.start.into(),
            segments: stroke.segments.iter().map(Into::into).collect(),
            stroke_width: stroke.stroke_width,
            flat_cap_when_complete: stroke.flat_cap_when_complete,
            length: stroke.length,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct UiGlyphGeometry {
    pub strokes: Vec<UiGlyphStrokeSpec>,
    pub stroke_start_offsets: Vec<f64>,
    pub shoulder_start: UiGlyphPoint,
    pub shoulder_segments: Vec<UiGlyphSegment>,
    pub shoulder_at: f64,
    pub total_length: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct UiDebugTapOutcome {
    pub triggered: bool,
    pub tap_count: u8,
    pub first_tap_ms: Option<u64>,
}

impl From<ui::DebugTapOutcome> for UiDebugTapOutcome {
    fn from(o: ui::DebugTapOutcome) -> Self {
        Self {
            triggered: o.triggered,
            tap_count: o.tap_count,
            first_tap_ms: o.first_tap_ms,
        }
    }
}

#[uniffi::export]
pub fn crosspaste_glyph_geometry(in_viewport: bool) -> UiGlyphGeometry {
    let geom = ui::CrossPasteGlyphGeometry::for_space(in_viewport);
    UiGlyphGeometry {
        strokes: geom.strokes.iter().map(Into::into).collect(),
        stroke_start_offsets: geom.stroke_start_offsets.clone(),
        shoulder_start: geom.shoulder_start.into(),
        shoulder_segments: geom.shoulder_segments.iter().map(Into::into).collect(),
        shoulder_at: geom.shoulder_at,
        total_length: geom.total_length,
    }
}

#[uniffi::export]
pub fn glyph_trim_stroke(
    stroke_index: u32,
    drawn_length: f64,
    in_viewport: bool,
) -> Vec<UiGlyphSegment> {
    ui::glyph_trim_stroke(stroke_index as usize, drawn_length, in_viewport)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn glyph_evaluate_easing(fraction: f64) -> f64 {
    ui::glyph_evaluate_easing(fraction)
}

#[uniffi::export]
pub fn glyph_compute_shoulder_alpha(progress: f64) -> f64 {
    ui::glyph_compute_shoulder_alpha(progress)
}

#[uniffi::export]
pub fn glyph_record_debug_tap(
    tap_count: u8,
    first_tap_ms: Option<u64>,
    now_ms: u64,
) -> UiDebugTapOutcome {
    ui::glyph_record_debug_tap(tap_count, first_tap_ms, now_ms).into()
}
