//! Thin compatibility re-exports over `crosspaste_ui_core::glyph`.

pub use crosspaste_ui_core::glyph::{
    CrossPasteGlyphGeometry, DebugTapTracker,
    GLYPH_DEBUG_TAP_REQUIRED_COUNT as DEBUG_TAP_REQUIRED_COUNT,
    GLYPH_DEBUG_TAP_WINDOW_MS as DEBUG_TAP_WINDOW_MS, GLYPH_OFFSET_X, GLYPH_OFFSET_Y,
    GLYPH_OUTLINE_WIDTH as OUTLINE_WIDTH, GLYPH_SHOULDER_FADE_LENGTH as SHOULDER_FADE_LENGTH,
    GLYPH_TEXT_LINE_WIDTH as TEXT_LINE_WIDTH, GLYPH_TRACE_DURATION_SECS as TRACE_DURATION_SECS,
    GLYPH_VIEWPORT as VIEWPORT, GlyphPoint, GlyphSegment, GlyphStrokeSpec,
    glyph_evaluate_easing as evaluate_easing,
};
