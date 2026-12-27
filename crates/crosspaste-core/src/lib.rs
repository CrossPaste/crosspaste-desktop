//! Core of CrossPaste Native Desktop: protocol data objects, the paste model and codecs.
//!
//! Every type here is wire-compatible with the Kotlin implementation in
//! `crosspaste-desktop`; `tests/kotlin_golden.rs` checks that byte for byte.

#![forbid(unsafe_code)]

pub mod app_info;
pub mod cloud;
pub mod codec;
pub mod dto;
pub mod exception;
pub mod file_name_normalizer;
pub mod file_utils;
pub mod html;
pub mod html_color;
pub mod net;
pub mod paste;
pub mod platform;
pub mod rtf;
pub mod text;
pub mod time;
