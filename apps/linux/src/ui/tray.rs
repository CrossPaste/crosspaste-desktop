//! StatusNotifierItem (SNI) system tray integration for Linux.
//!
//! Uses `ksni` (pure-Rust D-Bus SNI) so it works on KDE Plasma, X11 trays, and GNOME with
//! AppIndicator without requiring C AppIndicator libraries. Left-clicking (activating) the tray
//! icon toggles the search window; right-clicking opens the full Kotlin 1:1 context menu
//! (`TrayView.kt` + `MenuHelper.kt`).

use std::sync::Arc;

use gtk4::gdk_pixbuf;
use gtk4::gdk_pixbuf::prelude::PixbufLoaderExt;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use ksni::{Icon, MenuItem, Tray};
use tracing::warn;

use crate::ui::main_window::MainWindowRoute;

const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../../assets/icons/app/crosspaste.png");
const TRAY_ICON_SIZES: [i32; 2] = [32, 64];

/// Localized menu item labels matching Kotlin `TrayView.kt` + `MenuHelper.kt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayLabels {
    pub open_search_window: String,
    pub devices: String,
    pub settings: String,
    pub extension: String,
    pub shortcut_keys: String,
    pub about: String,
    pub check_for_updates: String,
    pub faq: String,
    pub quit: String,
}

impl Default for TrayLabels {
    fn default() -> Self {
        Self {
            open_search_window: "Open search window".into(),
            devices: "Devices".into(),
            settings: "Settings".into(),
            extension: "Extension".into(),
            shortcut_keys: "Shortcuts".into(),
            about: "About".into(),
            check_for_updates: "Check for updates".into(),
            faq: "FAQ".into(),
            quit: "Quit".into(),
        }
    }
}

/// User action dispatched from the StatusNotifierItem tray onto the GTK main thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    /// Primary (left) click on the tray icon: toggle the search window.
    ToggleWindow { activation_token: Option<String> },
    /// Context menu "Open search window" item.
    OpenWindow { activation_token: Option<String> },
    /// Context menu item navigating to a Main Window root route (`Devices`, `Settings`,
    /// `Extension`, `ShortcutKeys`, `About`).
    OpenMainRoute {
        route: MainWindowRoute,
        activation_token: Option<String>,
    },
    /// Context menu "Check for updates" item.
    CheckForUpdates,
    /// Context menu "FAQ" item.
    OpenFaq,
    /// Context menu "Quit" item.
    Quit,
}

type ActionCallback = Arc<dyn Fn(TrayAction) + Send + Sync>;

struct CrossPasteTray {
    pixmaps: Vec<Icon>,
    labels: TrayLabels,
    on_action: ActionCallback,
}

impl Tray for CrossPasteTray {
    // Primary click must invoke `activate()` (toggle search window) rather than opening the menu.
    const MENU_ON_ACTIVATE: bool = false;

    fn id(&self) -> String {
        "com.crosspaste.desktop".into()
    }

    fn title(&self) -> String {
        "CrossPaste".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.pixmaps.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let activation_token = ksni::current_xdg_activation_token();
        (self.on_action)(TrayAction::ToggleWindow { activation_token });
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        // Exact Kotlin `TrayView.kt` + `MenuHelper.kt` Linux item order:
        // 1. Open Search Window
        // 2. Separator
        // 3. Devices, Settings, Extension, Shortcut Keys, About, Check for Updates, FAQ
        // 4. Separator
        // 5. Quit
        vec![
            StandardItem {
                label: self.labels.open_search_window.clone(),
                activate: Box::new(|tray: &mut Self| {
                    let activation_token = ksni::current_xdg_activation_token();
                    (tray.on_action)(TrayAction::OpenWindow { activation_token });
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            route_menu_item(&self.labels.devices, MainWindowRoute::Devices),
            route_menu_item(&self.labels.settings, MainWindowRoute::Settings),
            route_menu_item(&self.labels.extension, MainWindowRoute::Extension),
            route_menu_item(&self.labels.shortcut_keys, MainWindowRoute::ShortcutKeys),
            route_menu_item(&self.labels.about, MainWindowRoute::About),
            StandardItem {
                label: self.labels.check_for_updates.clone(),
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::CheckForUpdates);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.labels.faq.clone(),
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::OpenFaq);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: self.labels.quit.clone(),
                activate: Box::new(|tray: &mut Self| {
                    (tray.on_action)(TrayAction::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn route_menu_item(label: &str, route: MainWindowRoute) -> MenuItem<CrossPasteTray> {
    StandardItem {
        label: label.to_owned(),
        activate: Box::new(move |tray: &mut CrossPasteTray| {
            let activation_token = ksni::current_xdg_activation_token();
            (tray.on_action)(TrayAction::OpenMainRoute {
                route,
                activation_token,
            });
        }),
        ..Default::default()
    }
    .into()
}

/// Handle to the active StatusNotifierItem tray service.
pub struct TrayHandle {
    handle: Handle<CrossPasteTray>,
}

impl TrayHandle {
    pub fn update_labels(&self, labels: TrayLabels) {
        self.handle.update(|tray| {
            tray.labels = labels;
        });
    }

    pub fn shutdown(&self) {
        self.handle.shutdown();
    }
}

/// Spawns the StatusNotifierItem tray icon in a background thread.
///
/// Returns `None` if D-Bus / SNI registration fails (for example on headless environments or
/// sessions without a D-Bus session bus), allowing the normal GTK window to continue running.
pub fn spawn_tray(labels: TrayLabels, on_action: ActionCallback) -> Option<TrayHandle> {
    let pixmaps = decode_tray_icon_pixmaps();
    let tray = CrossPasteTray {
        pixmaps,
        labels,
        on_action,
    };

    match tray.spawn() {
        Ok(handle) => Some(TrayHandle { handle }),
        Err(err) => {
            warn!(error = %err, "Failed to register StatusNotifierItem tray; continuing without tray icon");
            None
        }
    }
}

/// Decodes the embedded CrossPaste PNG into ARGB32 pixmaps suitable for StatusNotifierItem hosts.
pub fn decode_tray_icon_pixmaps() -> Vec<Icon> {
    TRAY_ICON_SIZES
        .into_iter()
        .filter_map(|size| decode_png_to_argb_icon(TRAY_ICON_PNG, size))
        .collect()
}

fn decode_png_to_argb_icon(png_bytes: &[u8], target_size: i32) -> Option<Icon> {
    let loader = gdk_pixbuf::PixbufLoader::with_type("png").ok()?;
    loader.set_size(target_size, target_size);
    loader.write(png_bytes).ok()?;
    loader.close().ok()?;
    let pixbuf = loader.pixbuf()?;

    let width = usize::try_from(pixbuf.width()).ok()?;
    let height = usize::try_from(pixbuf.height()).ok()?;
    let rowstride = usize::try_from(pixbuf.rowstride()).ok()?;
    let has_alpha = pixbuf.has_alpha();
    let pixels = pixbuf.read_pixel_bytes();
    let argb = rgba_to_argb32(&pixels, width, height, rowstride, has_alpha)?;

    Some(Icon {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        data: argb,
    })
}

/// Converts packed RGB or RGBA pixel rows (with optional rowstride padding) into tightly packed
/// network-byte-order ARGB32 bytes as required by the StatusNotifierItem specification.
pub fn rgba_to_argb32(
    pixels: &[u8],
    width: usize,
    height: usize,
    rowstride: usize,
    has_alpha: bool,
) -> Option<Vec<u8>> {
    let channels = if has_alpha { 4 } else { 3 };
    let row_bytes = width.checked_mul(channels)?;
    if rowstride < row_bytes {
        return None;
    }
    let required_len = if height == 0 {
        0
    } else {
        (height - 1)
            .checked_mul(rowstride)?
            .checked_add(row_bytes)?
    };
    if pixels.len() < required_len {
        return None;
    }

    let mut out = Vec::with_capacity(width.checked_mul(height)?.checked_mul(4)?);
    for y in 0..height {
        let row_start = y * rowstride;
        let row = &pixels[row_start..row_start + row_bytes];
        for px in row.chunks_exact(channels) {
            let (r, g, b, a) = if has_alpha {
                (px[0], px[1], px[2], px[3])
            } else {
                (px[0], px[1], px[2], 0xFF)
            };
            out.extend_from_slice(&[a, r, g, b]);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_to_argb32_converts_alpha_and_handles_rowstride_padding() {
        let pixels = vec![
            10, 20, 30, 40, 50, 60, 70, 80, 0xAA, 0xBB, // row 0 + padding
            1, 2, 3, 255, 9, 8, 7, 0, 0xCC, 0xDD, // row 1 + padding
        ];
        let argb = rgba_to_argb32(&pixels, 2, 2, 10, true).expect("valid RGBA conversion");
        assert_eq!(
            argb,
            vec![
                40, 10, 20, 30, 80, 50, 60, 70, // row 0
                255, 1, 2, 3, 0, 9, 8, 7, // row 1
            ]
        );
    }

    #[test]
    fn rgba_to_argb32_converts_opaque_rgb() {
        let pixels = vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let argb = rgba_to_argb32(&pixels, 2, 1, 6, false).expect("valid RGB conversion");
        assert_eq!(argb, vec![0xFF, 0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66]);
    }

    #[test]
    fn decode_tray_icon_pixmaps_produces_expected_argb_sizes() {
        let icons = decode_tray_icon_pixmaps();
        assert_eq!(icons.len(), 2);
        assert_eq!(icons[0].width, 32);
        assert_eq!(icons[0].height, 32);
        assert_eq!(icons[0].data.len(), 32 * 32 * 4);
        assert_eq!(icons[1].width, 64);
        assert_eq!(icons[1].height, 64);
        assert_eq!(icons[1].data.len(), 64 * 64 * 4);
        assert!(icons[0].data.as_chunks::<4>().0.iter().any(|px| px[0] > 0));
    }

    #[test]
    fn tray_menu_matches_kotlin_linux_item_order() {
        let tray = CrossPasteTray {
            pixmaps: Vec::new(),
            labels: TrayLabels::default(),
            on_action: Arc::new(|_| {}),
        };
        let items = tray.menu();
        // Open Search | Sep | Devices, Settings, Extension, Shortcuts, About, CheckUpdate, FAQ | Sep | Quit
        assert_eq!(items.len(), 11);
        assert!(matches!(items[1], MenuItem::Separator));
        assert!(matches!(items[9], MenuItem::Separator));
    }
}
