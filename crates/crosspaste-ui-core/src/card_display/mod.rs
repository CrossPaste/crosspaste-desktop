//! Shared stateless card display, formatting, media strategy, URL/file/image metadata,
//! drag geometry, and rich-text preview helpers across macOS, Windows, and Linux.
//!
//! Consolidated from macOS (`CardDisplayParity.swift`, `ImageCardPreview.swift`,
//! `CardMediaHelpers.swift`, `ColorFormatting.swift`), Windows (`CardDisplayParity.cs`,
//! `CardDragPayload.cs`), and Linux (`card_helpers.rs`) per `docs/rewrite/ui-patterns.md`
//! (Phase 1 / Step 1D). All behavior matches the Kotlin source of truth in
//! `~/crosspaste-desktop` 1:1.

mod media;
mod rich_text_preview;
mod rtf_preview;
mod smart_image;
#[cfg(test)]
mod tests;
mod text_and_url;

pub use media::*;
pub use rich_text_preview::*;
pub use rtf_preview::*;
pub use smart_image::*;
pub use text_and_url::*;
