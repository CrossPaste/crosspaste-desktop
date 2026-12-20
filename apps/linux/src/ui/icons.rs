//! GTK4 icon theme registration and widget helpers for shared CrossPaste icons.

use std::fs;
use std::path::PathBuf;

use gtk4::gdk;
use tracing::warn;

use crate::icons::CrossPasteIcon;

/// Materializes bundled SVG icons into a local hicolor icon theme directory and registers it
/// on the display's `gtk4::IconTheme` so `cp-*-symbolic` icons automatically inherit CSS `color`.
#[allow(dead_code)]
pub fn register_bundled_icons(display: &gdk::Display) {
    let base_dir = bundled_icon_theme_dir();
    let actions_dir = base_dir.join("hicolor").join("scalable").join("actions");
    if let Err(err) = fs::create_dir_all(&actions_dir) {
        warn!(error = %err, path = %actions_dir.display(), "failed to create bundled icon directory");
        return;
    }

    for &icon in CrossPasteIcon::ALL {
        let dest = actions_dir.join(format!("{}.svg", icon.icon_name()));
        let expected = icon.svg_bytes();
        let needs_write = match fs::read(&dest) {
            Ok(existing) => existing.as_slice() != expected,
            Err(_) => true,
        };
        if needs_write && let Err(err) = fs::write(&dest, expected) {
            warn!(error = %err, icon = icon.id(), "failed to write bundled icon SVG");
        }
    }

    let theme = gtk4::IconTheme::for_display(display);
    theme.add_search_path(&base_dir);
}

/// Builds a `gtk4::Image` for a shared `CrossPasteIcon` at the requested pixel size.
#[allow(dead_code)]
pub fn icon_image(icon: CrossPasteIcon, pixel_size: i32) -> gtk4::Image {
    let image = gtk4::Image::from_icon_name(icon.icon_name());
    image.set_pixel_size(pixel_size);
    image
}

#[allow(dead_code)]
fn bundled_icon_theme_dir() -> PathBuf {
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME") {
        let path = PathBuf::from(cache_home);
        if !path.as_os_str().is_empty() {
            return path.join("crosspaste").join("icons");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let path = PathBuf::from(home);
        if !path.as_os_str().is_empty() {
            return path.join(".cache").join("crosspaste").join("icons");
        }
    }
    std::env::temp_dir().join("crosspaste-icons")
}
