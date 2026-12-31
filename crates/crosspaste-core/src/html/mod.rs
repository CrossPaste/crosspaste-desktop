//! Ports of Kotlin `HtmlUtils.getHtmlText` (ksoup: the plain text of an HTML document, used for
//! summaries and the search index; checked against `kotlin_golden.json` `htmlTexts`) and the
//! capture helpers `first_img_src` (`DesktopImageTypePlugin.getImageNameFromHtml`) and
//! `is_single_img_in_body` (`RemoveHtmlImagePlugin.isSingleImgInBody`).
//!
//! The rest of `HtmlUtils` (preview truncation, rich-text sanitizing, charset meta) comes with
//! the UI.

mod extract;
mod fallback;
mod image;
mod scanner;

#[cfg(test)]
mod tests;

/// Inputs larger than this use the linear fallback instead of html5ever DOM tree construction
/// (which is quadratic in nesting depth).
pub const MAX_HTML_PARSE_BYTES: usize = 512 * 1024;
/// Maximum estimated open-element nesting depth allowed for full DOM parsing.
pub const MAX_HTML_NESTING_DEPTH: usize = 512;

pub use extract::get_html_text;
pub use fallback::extract_rich_text_plain_fallback;
pub use image::{first_img_src, is_image_only_html_wrapper, is_single_img_in_body};
pub use scanner::should_use_linear_fallback;
