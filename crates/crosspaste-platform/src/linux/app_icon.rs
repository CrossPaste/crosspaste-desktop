//! Linux application icon extraction from freedesktop desktop entries (`hicolor`, common icon
//! themes, `pixmaps`, Flatpak exports, PNG + SVG/SVGZ rasterization) and X11 `_NET_WM_ICON`
//! properties.
//!
//! Freedesktop lookup is ported and extended from Kotlin `LinuxDesktopAppIcon.kt`:
//! - Resolves `.desktop` files by exact filename, case-insensitive `StartupWMClass=`, and
//!   reverse-DNS / Snap filename suffix matching.
//! - Searches `XDG_DATA_HOME`, `XDG_DATA_DIRS`, and standard Flatpak export share directories.
//! - Prefers high-resolution raster PNGs, falling back to pure-Rust `resvg` rasterization of
//!   scalable `.svg` / `.svgz` icons into 128×128 straight-alpha PNGs.
//! - Reads the largest ARGB32 frame from X11 `_NET_WM_ICON` when an X11 window ID is available.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, Window};
use x11rb::rust_connection::RustConnection;

use crate::desktop_entry;
use crate::image::RgbaImage;

use super::image::{encode_argb_icon_png, encode_rgba_to_png};

const ICON_SIZES: &[u32] = &[512, 256, 192, 128, 96, 64, 48];
const COMMON_ICON_THEMES: &[&str] = &[
    "Adwaita",
    "breeze",
    "breeze-dark",
    "Papirus",
    "Yaru",
    "gnome",
];
const THEME_SVG_SUBDIRS: &[&str] = &[
    "scalable/apps",
    "apps/64",
    "apps/48",
    "apps/32",
    "64x64/apps",
    "48x48/apps",
];
/// Target edge length in pixels when rasterizing `.svg` / `.svgz` application icons to PNG.
const SVG_ICON_RENDER_SIZE: u32 = 128;
/// Maximum `.svg` / `.svgz` icon file size accepted for rasterization (2 MiB).
const MAX_SVG_ICON_BYTES: usize = 2 * 1024 * 1024;
/// Maximum PNG icon file size read directly from disk (8 MiB).
const MAX_PNG_ICON_BYTES: usize = 8 * 1024 * 1024;
/// Maximum `.desktop` file size inspected during `StartupWMClass` scans (64 KiB).
const MAX_DESKTOP_FILE_BYTES: usize = 64 * 1024;
/// Maximum `.desktop` files inspected per `applications/` directory scan.
const MAX_DESKTOP_FILES_PER_DIR: usize = 2048;
/// Upper bound on `_NET_WM_ICON` property length read (4 MiB = 1M 32-bit words).
const MAX_WM_ICON_WORDS: u32 = 1024 * 1024;
/// Maximum edge accepted from `_NET_WM_ICON` frames to avoid pathological allocations.
const MAX_WM_ICON_EDGE: u32 = 1024;

/// Resolved icon asset on disk prior to PNG loading or SVG rasterization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconAsset {
    Png(PathBuf),
    Svg(PathBuf),
}

/// Resolves XDG data directories (`$XDG_DATA_HOME` or `$HOME/.local/share`, `$XDG_DATA_DIRS`
/// defaulting to `/usr/local/share:/usr/share`, plus standard Flatpak export directories).
pub fn data_dirs<F>(get_env: F) -> Vec<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    let home = get_env("HOME").filter(|s| !s.trim().is_empty());
    let data_home = get_env("XDG_DATA_HOME")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| home.as_ref().map(|h| format!("{h}/.local/share")));
    let system_dirs = get_env("XDG_DATA_DIRS")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());

    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |path: PathBuf| {
        if seen.insert(path.clone()) {
            dirs.push(path);
        }
    };

    if let Some(home_data) = data_home {
        push_unique(PathBuf::from(home_data));
    }
    for entry in system_dirs.split(':') {
        let trimmed = entry.trim();
        if !trimmed.is_empty() {
            push_unique(PathBuf::from(trimmed));
        }
    }
    if let Some(h) = home {
        push_unique(PathBuf::from(format!(
            "{h}/.local/share/flatpak/exports/share"
        )));
    }
    push_unique(PathBuf::from("/var/lib/flatpak/exports/share"));

    dirs
}

/// Finds the best PNG icon on disk for `app_id` across `data_dirs`.
#[cfg(test)]
pub fn find_icon_png(app_id: &str, data_dirs: &[PathBuf]) -> Option<PathBuf> {
    let icon_name = desktop_entry_icon_name(app_id, data_dirs).unwrap_or_else(|| app_id.to_owned());
    find_icon_png_by_name(&icon_name, data_dirs)
}

/// Finds the best PNG or SVG/SVGZ icon asset on disk for `app_id` across `data_dirs`.
pub fn find_icon_asset(app_id: &str, data_dirs: &[PathBuf]) -> Option<IconAsset> {
    let icon_name = desktop_entry_icon_name(app_id, data_dirs).unwrap_or_else(|| app_id.to_owned());
    find_icon_asset_by_name(&icon_name, data_dirs)
}

/// Finds a PNG icon file by freedesktop icon name (or absolute `.png` path).
pub fn find_icon_png_by_name(icon_name: &str, data_dirs: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = icon_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        let path = PathBuf::from(trimmed);
        if has_extension_ci(&path, "png") && path.is_file() {
            return Some(path);
        }
        return None;
    }

    let base_name = strip_icon_extension(trimmed);
    if !is_safe_icon_name(base_name) {
        return None;
    }

    for &size in ICON_SIZES {
        for dir in data_dirs {
            let candidate = dir.join(format!("icons/hicolor/{size}x{size}/apps/{base_name}.png"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    for theme in COMMON_ICON_THEMES {
        for &size in ICON_SIZES {
            for dir in data_dirs {
                let candidate_sq =
                    dir.join(format!("icons/{theme}/{size}x{size}/apps/{base_name}.png"));
                if candidate_sq.is_file() {
                    return Some(candidate_sq);
                }
                let candidate_kde = dir.join(format!("icons/{theme}/apps/{size}/{base_name}.png"));
                if candidate_kde.is_file() {
                    return Some(candidate_kde);
                }
            }
        }
    }

    for dir in data_dirs {
        let candidate = dir.join(format!("pixmaps/{base_name}.png"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

/// Finds a PNG or SVG/SVGZ icon asset by freedesktop icon name (or absolute path).
pub fn find_icon_asset_by_name(icon_name: &str, data_dirs: &[PathBuf]) -> Option<IconAsset> {
    let trimmed = icon_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        let path = PathBuf::from(trimmed);
        if !path.is_file() {
            return None;
        }
        if has_extension_ci(&path, "png") {
            return Some(IconAsset::Png(path));
        }
        if has_extension_ci(&path, "svg") || has_extension_ci(&path, "svgz") {
            return Some(IconAsset::Svg(path));
        }
        return None;
    }

    if let Some(png) = find_icon_png_by_name(trimmed, data_dirs) {
        return Some(IconAsset::Png(png));
    }

    let base_name = strip_icon_extension(trimmed);
    if !is_safe_icon_name(base_name) {
        return None;
    }

    // 1. hicolor scalable / symbolic SVGs
    for subdir in ["scalable/apps", "symbolic/apps"] {
        for ext in ["svg", "svgz"] {
            for dir in data_dirs {
                let candidate = dir.join(format!("icons/hicolor/{subdir}/{base_name}.{ext}"));
                if candidate.is_file() {
                    return Some(IconAsset::Svg(candidate));
                }
            }
        }
    }

    // 2. Common desktop theme SVGs (Adwaita, KDE Breeze, Papirus, Yaru, GNOME)
    for theme in COMMON_ICON_THEMES {
        for subdir in THEME_SVG_SUBDIRS {
            for ext in ["svg", "svgz"] {
                for dir in data_dirs {
                    let candidate = dir.join(format!("icons/{theme}/{subdir}/{base_name}.{ext}"));
                    if candidate.is_file() {
                        return Some(IconAsset::Svg(candidate));
                    }
                }
            }
        }
    }

    // 3. pixmaps SVGs
    for ext in ["svg", "svgz"] {
        for dir in data_dirs {
            let candidate = dir.join(format!("pixmaps/{base_name}.{ext}"));
            if candidate.is_file() {
                return Some(IconAsset::Svg(candidate));
            }
        }
    }

    None
}

/// Loads a PNG icon directly or rasterizes an SVG/SVGZ icon into a 128×128 PNG.
pub fn read_icon_asset_png(asset: &IconAsset) -> Option<Vec<u8>> {
    match asset {
        IconAsset::Png(path) => read_bounded_bytes(path, MAX_PNG_ICON_BYTES),
        IconAsset::Svg(path) => {
            let bytes = read_bounded_bytes(path, MAX_SVG_ICON_BYTES)?;
            render_svg_icon_png(&bytes, SVG_ICON_RENDER_SIZE)
        }
    }
}

/// Rasterizes raw `.svg` or gzip-compressed `.svgz` bytes into a centered, aspect-ratio-preserved
/// straight-alpha PNG of `target_size × target_size` pixels.
pub fn render_svg_icon_png(svg_bytes: &[u8], target_size: u32) -> Option<Vec<u8>> {
    if svg_bytes.is_empty()
        || svg_bytes.len() > MAX_SVG_ICON_BYTES
        || target_size == 0
        || target_size > MAX_WM_ICON_EDGE
    {
        return None;
    }

    let options = resvg::usvg::Options::default();
    let resolvers = resvg::usvg::Resolvers::default();
    let tree = resvg::usvg::Tree::from_data(svg_bytes, &options, &resolvers).ok()?;
    let tree_size = tree.size();
    let src_w = tree_size.width();
    let src_h = tree_size.height();
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
        return None;
    }

    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_size, target_size)?;
    let target = target_size as f32;
    let scale = (target / src_w).min(target / src_h);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let tx = (target - src_w * scale) * 0.5;
    let ty = (target - src_h * scale) * 0.5;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(tx, ty);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // `tiny_skia::Pixmap` stores premultiplied RGBA; convert back to straight RGBA for PNG.
    let mut rgba = Vec::with_capacity(pixmap.data().len());
    for px in pixmap.pixels() {
        let straight = px.demultiply();
        rgba.extend_from_slice(&[
            straight.red(),
            straight.green(),
            straight.blue(),
            straight.alpha(),
        ]);
    }

    encode_rgba_to_png(&RgbaImage {
        width: target_size,
        height: target_size,
        pixels: rgba,
    })
}

/// Reads the best PNG icon bytes (or rasterized SVG icon PNG) for `app_id` using freedesktop
/// XDG data dirs.
pub fn read_desktop_icon_png(app_id: &str) -> Option<Vec<u8>> {
    let dirs = data_dirs(|key| std::env::var(key).ok());
    let asset = find_icon_asset(app_id, &dirs)?;
    read_icon_asset_png(&asset)
}

/// Reads the PNG icon bytes (or rasterized SVG icon PNG) referenced by a specific `.desktop`
/// file's `Icon=` entry across `data_dirs` (matching Kotlin
/// `LinuxDesktopAppIcon.saveAppIconFromDesktopFile`).
pub fn read_desktop_file_icon_png(desktop_file: &Path, data_dirs: &[PathBuf]) -> Option<Vec<u8>> {
    let content = read_bounded_string(desktop_file, MAX_DESKTOP_FILE_BYTES)?;
    let icon_name = desktop_entry::parse_icon_name(&content)?;
    let asset = find_icon_asset_by_name(&icon_name, data_dirs)?;
    read_icon_asset_png(&asset)
}

/// Reads the PNG icon bytes referenced by `desktop_file` using the process's XDG data directories.
/// Callers persist the returned bytes through `SourceIcon::store` so managed-directory, size, and
/// atomic-publish invariants stay enforced.
pub fn read_desktop_file_icon_png_default(desktop_file: &Path) -> Option<Vec<u8>> {
    let dirs = data_dirs(|key| std::env::var(key).ok());
    read_desktop_file_icon_png(desktop_file, &dirs)
}

/// Reads `_NET_WM_ICON` from an X11 window and encodes the largest valid frame as PNG bytes.
pub fn read_x11_window_icon_png(window: Window) -> Option<Vec<u8>> {
    let (conn, _screen_num) = RustConnection::connect(None).ok()?;
    let atom = conn
        .intern_atom(false, b"_NET_WM_ICON")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let reply = conn
        .get_property(
            false,
            window,
            atom,
            AtomEnum::CARDINAL,
            0,
            MAX_WM_ICON_WORDS,
        )
        .ok()?
        .reply()
        .ok()?;
    if reply.format != 32 {
        return None;
    }
    let words: Vec<u32> = reply.value32()?.collect();
    let (width, height, pixels) = select_largest_wm_icon_frame(&words)?;
    encode_argb_icon_png(width, height, pixels)
}

/// Selects the largest valid `(width, height, argb_slice)` frame from a `_NET_WM_ICON` payload.
///
/// `_NET_WM_ICON` is a concatenated sequence of `[width, height, pixel_0, ..., pixel_(w*h-1)]`.
pub(crate) fn select_largest_wm_icon_frame(words: &[u32]) -> Option<(u32, u32, &[u32])> {
    let mut best: Option<(u32, u32, &[u32])> = None;
    let mut idx = 0usize;
    while idx + 2 <= words.len() {
        let w = words[idx];
        let h = words[idx + 1];
        idx += 2;
        if w == 0 || h == 0 || w > MAX_WM_ICON_EDGE || h > MAX_WM_ICON_EDGE {
            break;
        }
        let count = usize::try_from(w)
            .ok()
            .and_then(|w| usize::try_from(h).ok().and_then(|h| w.checked_mul(h)))?;
        if idx.checked_add(count).is_none_or(|end| end > words.len()) {
            break;
        }
        let pixels = &words[idx..idx + count];
        idx += count;
        let area = u64::from(w) * u64::from(h);
        let best_area = best.map_or(0, |(bw, bh, _)| u64::from(bw) * u64::from(bh));
        if area > best_area {
            best = Some((w, h, pixels));
        }
    }
    best
}

fn desktop_entry_icon_name(app_id: &str, data_dirs: &[PathBuf]) -> Option<String> {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Fast path: exact `<app_id>.desktop` or lowercase `<app_id>.desktop` file name.
    if is_safe_icon_name(trimmed) {
        let lower = trimmed.to_ascii_lowercase();
        let mut names = vec![format!("{trimmed}.desktop")];
        let lower_name = format!("{lower}.desktop");
        if lower_name != names[0] {
            names.push(lower_name);
        }

        for dir in data_dirs {
            let apps_dir = dir.join("applications");
            for file_name in &names {
                let desktop_file = apps_dir.join(file_name);
                if desktop_file.is_file()
                    && let Some(content) =
                        read_bounded_string(&desktop_file, MAX_DESKTOP_FILE_BYTES)
                    && let Some(icon) = desktop_entry::parse_icon_name(&content)
                {
                    return Some(icon);
                }
            }
        }
    }

    // 2. Fallback scan: match `StartupWMClass=` (priority), then case-insensitive file stem,
    // reverse-DNS last segment (`org.gnome.Nautilus` -> `nautilus`), or Snap `<snap>_<app>` stem.
    let mut wm_class_hidden_match: Option<String> = None;
    let mut stem_visible_match: Option<String> = None;
    let mut stem_hidden_match: Option<String> = None;

    for dir in data_dirs {
        let apps_dir = dir.join("applications");
        let Ok(read_dir) = std::fs::read_dir(&apps_dir) else {
            continue;
        };
        let mut desktop_files: Vec<PathBuf> = read_dir
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|p| has_extension_ci(p, "desktop"))
            .take(MAX_DESKTOP_FILES_PER_DIR)
            .collect();
        desktop_files.sort();

        for desktop_file in desktop_files {
            if !desktop_file.is_file() {
                continue;
            }
            let Some(stem) = desktop_file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(content) = read_bounded_string(&desktop_file, MAX_DESKTOP_FILE_BYTES) else {
                continue;
            };
            let Some(icon) = desktop_entry::parse_icon_name(&content) else {
                continue;
            };
            let is_hidden = desktop_entry::value(&content, "NoDisplay")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));

            if desktop_entry::value(&content, "StartupWMClass")
                .is_some_and(|wm| wm.eq_ignore_ascii_case(trimmed))
            {
                if !is_hidden {
                    return Some(icon);
                }
                if wm_class_hidden_match.is_none() {
                    wm_class_hidden_match = Some(icon);
                }
                continue;
            }

            if stem_matches_app_id(stem, trimmed) {
                if !is_hidden {
                    if stem_visible_match.is_none() {
                        stem_visible_match = Some(icon);
                    }
                } else if stem_hidden_match.is_none() {
                    stem_hidden_match = Some(icon);
                }
            }
        }
    }

    wm_class_hidden_match
        .or(stem_visible_match)
        .or(stem_hidden_match)
}

fn stem_matches_app_id(stem: &str, app_id: &str) -> bool {
    if stem.eq_ignore_ascii_case(app_id) {
        return true;
    }
    if let Some((_, last_dot)) = stem.rsplit_once('.')
        && !last_dot.is_empty()
        && last_dot.eq_ignore_ascii_case(app_id)
    {
        return true;
    }
    if let Some((snap_pkg, snap_app)) = stem.split_once('_')
        && !snap_pkg.is_empty()
        && !snap_app.is_empty()
        && !snap_app.contains('_')
        && snap_app.eq_ignore_ascii_case(app_id)
    {
        return true;
    }
    false
}

fn has_extension_ci(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(expected))
}

fn strip_icon_extension(name: &str) -> &str {
    for suffix in [".png", ".svg", ".svgz"] {
        if let Some(split) = name.len().checked_sub(suffix.len())
            && split > 0
            && name
                .get(split..)
                .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
        {
            return &name[..split];
        }
    }
    name
}

fn is_safe_icon_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
        && name != "."
        && name != ".."
}

fn read_bounded_bytes(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let pre_meta = std::fs::metadata(path).ok()?;
    if !pre_meta.is_file() || pre_meta.len() > max_bytes as u64 {
        return None;
    }
    let file = File::open(path).ok()?;
    if let Ok(meta) = file.metadata()
        && (!meta.is_file() || meta.len() > max_bytes as u64)
    {
        return None;
    }
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

fn read_bounded_string(path: &Path, max_bytes: usize) -> Option<String> {
    let bytes = read_bounded_bytes(path, max_bytes)?;
    String::from_utf8(bytes).ok()
}

/// Reads an application's icon PNG, preferring X11 `_NET_WM_ICON` when `x11_window` is available
/// and falling back to freedesktop `.desktop` / `hicolor` / theme / `pixmaps` PNG & SVG lookup.
pub fn resolve_app_icon_png(app_id: &str, x11_window: Option<Window>) -> Option<Vec<u8>> {
    if let Some(window) = x11_window
        && let Some(png) = read_x11_window_icon_png(window)
    {
        return Some(png);
    }
    read_desktop_icon_png(app_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <rect x="2" y="2" width="20" height="20" rx="4" fill="#3b82f6"/>
    </svg>"##;

    #[test]
    fn data_dirs_includes_flatpak_exports_and_deduplicates() {
        let dirs = data_dirs(|k| match k {
            "HOME" => Some("/home/tester".into()),
            "XDG_DATA_DIRS" => Some("/usr/share:/var/lib/flatpak/exports/share".into()),
            _ => None,
        });
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/home/tester/.local/share"),
                PathBuf::from("/usr/share"),
                PathBuf::from("/var/lib/flatpak/exports/share"),
                PathBuf::from("/home/tester/.local/share/flatpak/exports/share"),
            ]
        );
    }

    #[test]
    fn finds_largest_hicolor_icon_via_desktop_entry() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(share.join("applications")).unwrap();
        std::fs::write(
            share.join("applications/org.example.Editor.desktop"),
            "[Desktop Entry]\nName=Editor\nIcon=example-editor\n",
        )
        .unwrap();

        let small = share.join("icons/hicolor/48x48/apps/example-editor.png");
        let large = share.join("icons/hicolor/256x256/apps/example-editor.png");
        std::fs::create_dir_all(small.parent().unwrap()).unwrap();
        std::fs::create_dir_all(large.parent().unwrap()).unwrap();
        std::fs::write(&small, b"small").unwrap();
        std::fs::write(&large, b"large").unwrap();

        assert_eq!(find_icon_png("org.example.Editor", &[share]), Some(large));
    }

    #[test]
    fn matches_startup_wm_class_and_reverse_dns_stem_for_svg_icons() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir_all(share.join("applications")).unwrap();
        std::fs::write(
            share.join("applications/firefox-esr.desktop"),
            "[Desktop Entry]\nName=Firefox\nStartupWMClass=Navigator\nIcon=firefox-svg\n",
        )
        .unwrap();
        std::fs::write(
            share.join("applications/org.gnome.Nautilus.desktop"),
            "[Desktop Entry]\nName=Files\nIcon=org.gnome.Nautilus\n",
        )
        .unwrap();

        let ff_svg = share.join("icons/hicolor/scalable/apps/firefox-svg.svg");
        let naut_svg = share.join("icons/Adwaita/scalable/apps/org.gnome.Nautilus.svg");
        std::fs::create_dir_all(ff_svg.parent().unwrap()).unwrap();
        std::fs::create_dir_all(naut_svg.parent().unwrap()).unwrap();
        std::fs::write(&ff_svg, SAMPLE_SVG).unwrap();
        std::fs::write(&naut_svg, SAMPLE_SVG).unwrap();

        assert_eq!(
            find_icon_asset("Navigator", std::slice::from_ref(&share)),
            Some(IconAsset::Svg(ff_svg.clone()))
        );
        assert_eq!(
            find_icon_asset("nautilus", std::slice::from_ref(&share)),
            Some(IconAsset::Svg(naut_svg))
        );

        let png = read_icon_asset_png(&IconAsset::Svg(ff_svg)).expect("SVG should rasterize");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = image::load_from_memory(&png).expect("valid PNG").to_rgba8();
        assert_eq!(
            decoded.dimensions(),
            (SVG_ICON_RENDER_SIZE, SVG_ICON_RENDER_SIZE)
        );
        // Center pixel should be opaque #3b82f6.
        let center = decoded.get_pixel(SVG_ICON_RENDER_SIZE / 2, SVG_ICON_RENDER_SIZE / 2);
        assert_eq!(center.0, [0x3b, 0x82, 0xf6, 0xff]);
        // Corner pixel should be transparent.
        assert_eq!(decoded.get_pixel(0, 0).0[3], 0);
    }

    #[test]
    fn finds_kde_breeze_svg_and_strips_icon_extension() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let breeze = share.join("icons/breeze/apps/48/utilities-terminal.svg");
        std::fs::create_dir_all(breeze.parent().unwrap()).unwrap();
        std::fs::write(&breeze, SAMPLE_SVG).unwrap();

        assert_eq!(
            find_icon_asset_by_name("utilities-terminal.svg", &[share]),
            Some(IconAsset::Svg(breeze))
        );
    }

    #[test]
    fn falls_back_to_pixmaps_and_app_id_directly() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let pixmap = share.join("pixmaps/alacritty.png");
        std::fs::create_dir_all(pixmap.parent().unwrap()).unwrap();
        std::fs::write(&pixmap, b"png").unwrap();

        assert_eq!(find_icon_png("alacritty", &[share]), Some(pixmap));
    }

    #[test]
    fn rejects_relative_path_traversal_icon_names() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        assert_eq!(find_icon_asset_by_name("../secret", &[share]), None);
    }

    #[test]
    fn selects_largest_net_wm_icon_frame() {
        // Frame 1: 1x1; Frame 2: 2x2
        let words = vec![1, 1, 0xFFFF_0000, 2, 2, 1, 2, 3, 4];
        let (w, h, pixels) = select_largest_wm_icon_frame(&words).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(pixels, &[1, 2, 3, 4]);
    }

    #[test]
    fn ignores_truncated_net_wm_icon_frame() {
        let words = vec![2, 2, 1, 2]; // claims 4 pixels, only 2 present
        assert!(select_largest_wm_icon_frame(&words).is_none());
    }

    #[test]
    fn reads_icon_png_directly_from_desktop_file_including_svg() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let desktop = dir.path().join("custom.desktop");
        std::fs::write(
            &desktop,
            "[Desktop Entry]\nName=Custom\nStartupWMClass=CustomApp\nIcon=custom-app\n",
        )
        .unwrap();
        let icon = share.join("icons/hicolor/scalable/apps/custom-app.svg");
        std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
        std::fs::write(&icon, SAMPLE_SVG).unwrap();

        let png = read_desktop_file_icon_png(&desktop, &[share]).expect("SVG desktop icon");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn rasterizes_gzipped_svgz_icon_to_png() {
        // Gzipped `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#10b981"/></svg>`
        const SAMPLE_SVGZ: &[u8] = &[
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0x1d, 0xcc, 0x3d, 0x0e,
            0xc3, 0x20, 0x0c, 0x40, 0xe1, 0xab, 0x58, 0xce, 0x1e, 0x3b, 0xed, 0x42, 0x23, 0x60,
            0xc8, 0x51, 0xda, 0x52, 0x40, 0x22, 0x3f, 0x4a, 0x2c, 0xcc, 0xf1, 0x93, 0x74, 0x7b,
            0xc3, 0xa7, 0x67, 0x8f, 0x1a, 0xa1, 0xcd, 0x65, 0x39, 0x1c, 0x26, 0x91, 0x6d, 0x24,
            0x52, 0xd5, 0x5e, 0x9f, 0xfd, 0xba, 0x47, 0x7a, 0x30, 0x33, 0x5d, 0x02, 0xa1, 0xe6,
            0xa0, 0xd3, 0xda, 0x1c, 0x32, 0x30, 0x18, 0x30, 0xe8, 0xed, 0x1e, 0x3e, 0x02, 0x9a,
            0xbf, 0x92, 0x1c, 0x1a, 0x84, 0x14, 0x72, 0x4c, 0xf2, 0xcf, 0x5f, 0x2e, 0xc5, 0x61,
            0x37, 0xf0, 0xfb, 0x65, 0x06, 0x24, 0x6f, 0xef, 0x87, 0x3f, 0x01, 0xaa, 0x02, 0x24,
            0x4b, 0x6b, 0x00, 0x00, 0x00,
        ];
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let svgz_path = share.join("icons/breeze/apps/48/org.kde.kate.svgz");
        std::fs::create_dir_all(svgz_path.parent().unwrap()).unwrap();
        std::fs::write(&svgz_path, SAMPLE_SVGZ).unwrap();

        let asset = find_icon_asset_by_name("org.kde.kate", &[share]).expect("found svgz");
        assert_eq!(asset, IconAsset::Svg(svgz_path));
        let png = read_icon_asset_png(&asset).expect("svgz should rasterize");
        let decoded = image::load_from_memory(&png).expect("valid PNG").to_rgba8();
        assert_eq!(
            decoded.dimensions(),
            (SVG_ICON_RENDER_SIZE, SVG_ICON_RENDER_SIZE)
        );
        assert_eq!(decoded.get_pixel(64, 64).0, [0x10, 0xb9, 0x81, 0xff]);
    }

    #[test]
    fn handles_multibyte_utf8_icon_names_without_panicking() {
        assert_eq!(strip_icon_extension("图标"), "图标");
        assert_eq!(strip_icon_extension("图标.png"), "图标");
        assert_eq!(strip_icon_extension("图标.SVGZ"), "图标");
        assert_eq!(strip_icon_extension(".png"), ".png");

        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        let desktop = dir.path().join("utf8.desktop");
        std::fs::write(&desktop, "[Desktop Entry]\nName=UTF8\nIcon=图标\n").unwrap();
        let icon = share.join("icons/hicolor/scalable/apps/图标.svg");
        std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
        std::fs::write(&icon, SAMPLE_SVG).unwrap();

        let png = read_desktop_file_icon_png(&desktop, &[share]).expect("UTF-8 icon name");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }
}
