//! Direct KDE `org.kde.kglobalaccel` global shortcut registration and dispatch for KDE Plasma
//! Wayland sessions (Plasma 5 & Plasma 6).
//!
//! On KDE Plasma Wayland, `xdg-desktop-portal` 1.18 (e.g. Ubuntu 24.04 / Plasma 5.27) only exposes
//! `GlobalShortcuts` v1 without `ConfigureShortcuts` and without `org.freedesktop.host.portal.Registry`
//! app-ID registration for portable/non-Flatpak binaries. Talking directly to `org.kde.kglobalaccel`
//! over the session D-Bus lets CrossPaste:
//! - Register and live-update all 10 global shortcuts directly from the in-app Shortcuts page
//!   (matching X11 / macOS / Windows UX) under a regular non-`.desktop` component ID so KGlobalAccel
//!   dispatches `globalShortcutPressed` signals instead of treating it as a `KServiceActionComponent`.
//! - Encode shifted punctuation and digit chords according to the active XKB keyboard layout (via
//!   GDK `map_keyval` + `translate_key`), stripping consumed `Qt::SHIFT` to match KWin's shortcut
//!   matcher (`src/xkb.cpp`).
//! - Detect conflicts against KWin or other KDE components via `actionList` / `action` without
//!   stealing existing system shortcuts.
//! - Pause CrossPaste's own active grabs (`setInactive`) while the in-app shortcut capture dialog
//!   is open, and resume cleanly afterward.
//! - Degrade cleanly (signalling `on_backend_ready(false)`) when `org.kde.kglobalaccel` is
//!   unavailable so the caller can fall back to the XDG `GlobalShortcuts` portal.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crosspaste_ui_core::{ShortcutAction, ShortcutBindingViewModel, ShortcutsSnapshot};
use futures_util::StreamExt;
use gtk4::gdk;
use gtk4::prelude::*;
use tokio::sync::Notify;
use zbus::MatchRule;
use zbus::message::Type as MessageType;
use zbus::zvariant::OwnedObjectPath;

use crate::platform::wayland_shortcuts::{
    PORTAL_SHORTCUT_ACTIONS, action_from_portal_shortcut_id, portal_shortcut_description,
    portal_shortcut_id,
};
use crate::platform::x11_hotkeys::{
    GlobalHotkeyTrigger, HotkeySuppression, is_standalone_function_key,
};

pub const KGLOBALACCEL_BUS_NAME: &str = "org.kde.kglobalaccel";
pub const KGLOBALACCEL_OBJECT_PATH: &str = "/kglobalaccel";
pub const KGLOBALACCEL_IFACE: &str = "org.kde.KGlobalAccel";
pub const KGLOBALACCEL_COMPONENT_IFACE: &str = "org.kde.kglobalaccel.Component";

/// KDE KWin keyboard layout switcher D-Bus service (Plasma 5 & Plasma 6, active when 2+ layouts
/// are configured).
pub const KDE_KEYBOARD_BUS_NAME: &str = "org.kde.keyboard";
pub const KDE_KEYBOARD_OBJECT_PATH: &str = "/Layouts";
pub const KDE_KEYBOARD_IFACE: &str = "org.kde.KeyboardLayouts";

/// Maximum number of XKB keyboard layout groups supported by the XKB specification (`0..=3`).
pub const MAX_XKB_GROUPS: usize = 4;

/// Component unique name registered in `kglobalshortcutsrc`.
///
/// Must NOT end with `.desktop`: KGlobalAccel treats `.desktop`-suffixed components as
/// `KServiceActionComponent` launchers and intercepts key presses instead of emitting
/// `Component.globalShortcutPressed`.
pub const KDE_COMPONENT_UNIQUE: &str = "crosspaste";
/// Legacy `.desktop` component ID cleaned up on startup if previously written.
const LEGACY_DESKTOP_COMPONENT_UNIQUE: &str = "com.crosspaste.desktop";
/// Friendly component name displayed in KDE System Settings -> Shortcuts.
pub const KDE_COMPONENT_FRIENDLY: &str = "CrossPaste";

/// `KGlobalAccel::SetShortcutFlag::SetPresent` (0x2) | `NoAutoloading` (0x4).
const SET_PRESENT_NO_AUTOLOADING: u32 = 0x2 | 0x4;

const DBUS_CALL_TIMEOUT: Duration = Duration::from_secs(3);
const STOP_JOIN_TIMEOUT: Duration = Duration::from_millis(500);

// Qt::KeyboardModifier bitmask values (identical in Qt 5 and Qt 6).
pub const QT_MOD_SHIFT: i32 = 0x0200_0000;
pub const QT_MOD_CTRL: i32 = 0x0400_0000;
pub const QT_MOD_ALT: i32 = 0x0800_0000;
pub const QT_MOD_META: i32 = 0x1000_0000;

// Qt::Key special values (identical in Qt 5 and Qt 6).
const QT_KEY_ESCAPE: i32 = 0x0100_0000;
const QT_KEY_TAB: i32 = 0x0100_0001;
const QT_KEY_BACKTAB: i32 = 0x0100_0002;
const QT_KEY_BACKSPACE: i32 = 0x0100_0003;
const QT_KEY_RETURN: i32 = 0x0100_0004;
const QT_KEY_DELETE: i32 = 0x0100_0007;
const QT_KEY_LEFT: i32 = 0x0100_0012;
const QT_KEY_UP: i32 = 0x0100_0013;
const QT_KEY_RIGHT: i32 = 0x0100_0014;
const QT_KEY_DOWN: i32 = 0x0100_0015;
const QT_KEY_F1: i32 = 0x0100_0030;

// Virtual key codes matching `crosspaste_app::shortcut_keys::VC_*`.
const VC_ESCAPE: i32 = 1;
const VC_1: i32 = 2;
const VC_2: i32 = 3;
const VC_3: i32 = 4;
const VC_4: i32 = 5;
const VC_5: i32 = 6;
const VC_6: i32 = 7;
const VC_7: i32 = 8;
const VC_8: i32 = 9;
const VC_9: i32 = 10;
const VC_0: i32 = 11;
const VC_MINUS: i32 = 12;
const VC_EQUALS: i32 = 13;
const VC_BACKSPACE: i32 = 14;
const VC_TAB: i32 = 15;
const VC_Q: i32 = 16;
const VC_W: i32 = 17;
const VC_E: i32 = 18;
const VC_R: i32 = 19;
const VC_T: i32 = 20;
const VC_Y: i32 = 21;
const VC_U: i32 = 22;
const VC_I: i32 = 23;
const VC_O: i32 = 24;
const VC_P: i32 = 25;
const VC_OPEN_BRACKET: i32 = 26;
const VC_CLOSE_BRACKET: i32 = 27;
const VC_ENTER: i32 = 28;
const VC_CONTROL: i32 = 29;
const VC_A: i32 = 30;
const VC_S: i32 = 31;
const VC_D: i32 = 32;
const VC_F: i32 = 33;
const VC_G: i32 = 34;
const VC_H: i32 = 35;
const VC_J: i32 = 36;
const VC_K: i32 = 37;
const VC_L: i32 = 38;
const VC_SEMICOLON: i32 = 39;
const VC_QUOTE: i32 = 40;
const VC_BACKQUOTE: i32 = 41;
const VC_SHIFT: i32 = 42;
const VC_BACK_SLASH: i32 = 43;
const VC_Z: i32 = 44;
const VC_X: i32 = 45;
const VC_C: i32 = 46;
const VC_V: i32 = 47;
const VC_B: i32 = 48;
const VC_N: i32 = 49;
const VC_M: i32 = 50;
const VC_COMMA: i32 = 51;
const VC_PERIOD: i32 = 52;
const VC_SLASH: i32 = 53;
const VC_ALT: i32 = 56;
const VC_SPACE: i32 = 57;
const VC_F1: i32 = 59;
const VC_F2: i32 = 60;
const VC_F3: i32 = 61;
const VC_F4: i32 = 62;
const VC_F5: i32 = 63;
const VC_F6: i32 = 64;
const VC_F7: i32 = 65;
const VC_F8: i32 = 66;
const VC_F9: i32 = 67;
const VC_F10: i32 = 68;
const VC_F11: i32 = 87;
const VC_F12: i32 = 88;
const VC_F13: i32 = 91;
const VC_F14: i32 = 92;
const VC_F15: i32 = 93;
const VC_F16: i32 = 99;
const VC_F17: i32 = 100;
const VC_F18: i32 = 101;
const VC_F19: i32 = 102;
const VC_F20: i32 = 103;
const VC_DELETE: i32 = 3667;
const VC_META: i32 = 3675;
const VC_UP: i32 = 57416;
const VC_LEFT: i32 = 57419;
const VC_RIGHT: i32 = 57421;
const VC_DOWN: i32 = 57424;

/// Result of resolving a shifted non-letter `VC_*` key against the active keyboard layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShiftedKeyResolution {
    /// Resulting `Qt::Key` code when `Shift` is held on the physical key.
    pub qt_key: i32,
    /// True when the active XKB keymap consumes `Shift` to produce `qt_key` (meaning KWin strips
    /// `Qt::SHIFT` before matching `KGlobalAccel` shortcuts).
    pub shift_consumed: bool,
}

/// Returns `true` when `vc_code` is a digit or punctuation key whose shifted symbol depends on
/// the active keyboard layout and may consume `Shift` in XKB/KWin.
pub const fn is_shift_consumable_vc(vc_code: i32) -> bool {
    matches!(
        vc_code,
        VC_0 | VC_1
            | VC_2
            | VC_3
            | VC_4
            | VC_5
            | VC_6
            | VC_7
            | VC_8
            | VC_9
            | VC_COMMA
            | VC_PERIOD
            | VC_SLASH
            | VC_SEMICOLON
            | VC_QUOTE
            | VC_OPEN_BRACKET
            | VC_CLOSE_BRACKET
            | VC_BACK_SLASH
            | VC_EQUALS
            | VC_MINUS
            | VC_BACKQUOTE
    )
}

/// Converts a shift-consumable `VC_*` code to its unshifted `gdk::Key` symbol for XKB lookup.
fn vc_to_base_gdk_key(vc_code: i32) -> Option<gdk::Key> {
    use gdk::Key;
    match vc_code {
        VC_0 => Some(Key::_0),
        VC_1 => Some(Key::_1),
        VC_2 => Some(Key::_2),
        VC_3 => Some(Key::_3),
        VC_4 => Some(Key::_4),
        VC_5 => Some(Key::_5),
        VC_6 => Some(Key::_6),
        VC_7 => Some(Key::_7),
        VC_8 => Some(Key::_8),
        VC_9 => Some(Key::_9),
        VC_COMMA => Some(Key::comma),
        VC_PERIOD => Some(Key::period),
        VC_SLASH => Some(Key::slash),
        VC_SEMICOLON => Some(Key::semicolon),
        VC_QUOTE => Some(Key::apostrophe),
        VC_OPEN_BRACKET => Some(Key::bracketleft),
        VC_CLOSE_BRACKET => Some(Key::bracketright),
        VC_BACK_SLASH => Some(Key::backslash),
        VC_EQUALS => Some(Key::equal),
        VC_MINUS => Some(Key::minus),
        VC_BACKQUOTE => Some(Key::grave),
        _ => None,
    }
}

/// Converts a printable `gdk::Key` produced by `gdk::Display::translate_key` into its `Qt::Key`
/// code (uppercase ASCII/Latin-1 code point per Qt's `Qt::Key` enum).
pub fn gdk_printable_key_to_qt_key(key: gdk::Key) -> Option<i32> {
    let ch = key.to_unicode()?;
    let cp = ch as u32;
    if (0x20..=0x7E).contains(&cp) {
        let upper = if ch.is_ascii_lowercase() {
            ch.to_ascii_uppercase() as u32
        } else {
            cp
        };
        return i32::try_from(upper).ok();
    }
    if (0xA0..=0xFF).contains(&cp) {
        // Qt::Key matches ISO-8859-1 uppercase code points for Latin-1 letters.
        let normalized = if (0xE0..=0xF6).contains(&cp) || (0xF8..=0xFE).contains(&cp) {
            cp - 0x20
        } else {
            cp
        };
        return i32::try_from(normalized).ok();
    }
    None
}

/// Default US QWERTY fallback when no live GDK display is available (e.g. offline unit tests).
pub const fn us_qwerty_shifted_fallback(vc_code: i32) -> Option<ShiftedKeyResolution> {
    let shifted = match vc_code {
        VC_1 => b'!' as i32,
        VC_2 => b'@' as i32,
        VC_3 => b'#' as i32,
        VC_4 => b'$' as i32,
        VC_5 => b'%' as i32,
        VC_6 => b'^' as i32,
        VC_7 => b'&' as i32,
        VC_8 => b'*' as i32,
        VC_9 => b'(' as i32,
        VC_0 => b')' as i32,
        VC_COMMA => b'<' as i32,
        VC_PERIOD => b'>' as i32,
        VC_SLASH => b'?' as i32,
        VC_SEMICOLON => b':' as i32,
        VC_QUOTE => b'"' as i32,
        VC_OPEN_BRACKET => b'{' as i32,
        VC_CLOSE_BRACKET => b'}' as i32,
        VC_BACK_SLASH => b'|' as i32,
        VC_EQUALS => b'+' as i32,
        VC_MINUS => b'_' as i32,
        VC_BACKQUOTE => b'~' as i32,
        _ => return None,
    };
    Some(ShiftedKeyResolution {
        qt_key: shifted,
        shift_consumed: true,
    })
}

/// Resolves a shift-consumable `VC_*` key against a specific XKB layout group (`0..=3`) in the
/// active GTK4/Wayland keymap on the main thread, falling back to US QWERTY when no GDK display
/// is initialized.
pub fn resolve_shifted_vc_for_gdk_group(
    vc_code: i32,
    target_group: i32,
) -> Option<ShiftedKeyResolution> {
    if !is_shift_consumable_vc(vc_code) {
        return None;
    }
    let Some(display) = gdk::Display::default() else {
        return us_qwerty_shifted_fallback(vc_code);
    };
    let base_key = vc_to_base_gdk_key(vc_code)?;
    let candidates = display.map_keyval(base_key)?;
    // Prefer an unshifted (level 0) key in `target_group`, then any level in `target_group`
    // (covers layouts like French AZERTY where digits live on level 1), then group 0 / level 0,
    // then any level-0 entry, then the first entry.
    let chosen = candidates
        .iter()
        .find(|k| k.group() == target_group && k.level() == 0)
        .or_else(|| candidates.iter().find(|k| k.group() == target_group))
        .or_else(|| candidates.iter().find(|k| k.group() == 0 && k.level() == 0))
        .or_else(|| candidates.iter().find(|k| k.level() == 0))
        .or_else(|| candidates.first())?;

    let (shifted_key, _, _, consumed) = display.translate_key(
        chosen.keycode(),
        gdk::ModifierType::SHIFT_MASK,
        chosen.group(),
    )?;
    let qt_key = gdk_printable_key_to_qt_key(shifted_key)?;
    Some(ShiftedKeyResolution {
        qt_key,
        shift_consumed: consumed.contains(gdk::ModifierType::SHIFT_MASK),
    })
}

/// Resolves a shift-consumable `VC_*` key against XKB layout group 0 in the active GDK display.
pub fn resolve_shifted_vc_with_active_gdk_layout(vc_code: i32) -> Option<ShiftedKeyResolution> {
    resolve_shifted_vc_for_gdk_group(vc_code, 0)
}

/// Converts a CrossPaste persisted `VC_*` code to its `Qt::Key` integer code (respecting
/// `has_shift` for `Tab` -> `Qt::Key_Backtab`).
pub const fn vc_to_qt_key(vc_code: i32, has_shift: bool) -> Option<i32> {
    match vc_code {
        VC_ESCAPE => Some(QT_KEY_ESCAPE),
        VC_TAB => Some(if has_shift {
            QT_KEY_BACKTAB
        } else {
            QT_KEY_TAB
        }),
        VC_BACKSPACE => Some(QT_KEY_BACKSPACE),
        VC_ENTER => Some(QT_KEY_RETURN),
        VC_DELETE => Some(QT_KEY_DELETE),
        VC_SPACE => Some(b' ' as i32),
        VC_LEFT => Some(QT_KEY_LEFT),
        VC_UP => Some(QT_KEY_UP),
        VC_RIGHT => Some(QT_KEY_RIGHT),
        VC_DOWN => Some(QT_KEY_DOWN),
        VC_0 => Some(b'0' as i32),
        VC_1 => Some(b'1' as i32),
        VC_2 => Some(b'2' as i32),
        VC_3 => Some(b'3' as i32),
        VC_4 => Some(b'4' as i32),
        VC_5 => Some(b'5' as i32),
        VC_6 => Some(b'6' as i32),
        VC_7 => Some(b'7' as i32),
        VC_8 => Some(b'8' as i32),
        VC_9 => Some(b'9' as i32),
        VC_A => Some(b'A' as i32),
        VC_B => Some(b'B' as i32),
        VC_C => Some(b'C' as i32),
        VC_D => Some(b'D' as i32),
        VC_E => Some(b'E' as i32),
        VC_F => Some(b'F' as i32),
        VC_G => Some(b'G' as i32),
        VC_H => Some(b'H' as i32),
        VC_I => Some(b'I' as i32),
        VC_J => Some(b'J' as i32),
        VC_K => Some(b'K' as i32),
        VC_L => Some(b'L' as i32),
        VC_M => Some(b'M' as i32),
        VC_N => Some(b'N' as i32),
        VC_O => Some(b'O' as i32),
        VC_P => Some(b'P' as i32),
        VC_Q => Some(b'Q' as i32),
        VC_R => Some(b'R' as i32),
        VC_S => Some(b'S' as i32),
        VC_T => Some(b'T' as i32),
        VC_U => Some(b'U' as i32),
        VC_V => Some(b'V' as i32),
        VC_W => Some(b'W' as i32),
        VC_X => Some(b'X' as i32),
        VC_Y => Some(b'Y' as i32),
        VC_Z => Some(b'Z' as i32),
        VC_COMMA => Some(b',' as i32),
        VC_PERIOD => Some(b'.' as i32),
        VC_SLASH => Some(b'/' as i32),
        VC_SEMICOLON => Some(b';' as i32),
        VC_QUOTE => Some(b'\'' as i32),
        VC_OPEN_BRACKET => Some(b'[' as i32),
        VC_CLOSE_BRACKET => Some(b']' as i32),
        VC_BACK_SLASH => Some(b'\\' as i32),
        VC_EQUALS => Some(b'=' as i32),
        VC_MINUS => Some(b'-' as i32),
        VC_BACKQUOTE => Some(b'`' as i32),
        VC_F1 => Some(QT_KEY_F1),
        VC_F2 => Some(QT_KEY_F1 + 1),
        VC_F3 => Some(QT_KEY_F1 + 2),
        VC_F4 => Some(QT_KEY_F1 + 3),
        VC_F5 => Some(QT_KEY_F1 + 4),
        VC_F6 => Some(QT_KEY_F1 + 5),
        VC_F7 => Some(QT_KEY_F1 + 6),
        VC_F8 => Some(QT_KEY_F1 + 7),
        VC_F9 => Some(QT_KEY_F1 + 8),
        VC_F10 => Some(QT_KEY_F1 + 9),
        VC_F11 => Some(QT_KEY_F1 + 10),
        VC_F12 => Some(QT_KEY_F1 + 11),
        VC_F13 => Some(QT_KEY_F1 + 12),
        VC_F14 => Some(QT_KEY_F1 + 13),
        VC_F15 => Some(QT_KEY_F1 + 14),
        VC_F16 => Some(QT_KEY_F1 + 15),
        VC_F17 => Some(QT_KEY_F1 + 16),
        VC_F18 => Some(QT_KEY_F1 + 17),
        VC_F19 => Some(QT_KEY_F1 + 18),
        VC_F20 => Some(QT_KEY_F1 + 19),
        _ => None,
    }
}

/// Formats a CrossPaste [`ShortcutBindingViewModel`] into a Qt `QKeyCombination` integer
/// (`modifiers | Qt::Key`) matching KWin's shortcut encoder using the provided layout resolver.
///
/// Skips `ShortcutAction::Paste`, bindings with `has_reserved_paste_conflict`, empty bindings,
/// and bare non-function keys (such as bare `Esc`).
pub fn binding_to_qt_key_with_resolver<R>(
    binding: &ShortcutBindingViewModel,
    resolve_shifted: R,
) -> Option<i32>
where
    R: Fn(i32) -> Option<ShiftedKeyResolution>,
{
    if binding.action == ShortcutAction::Paste
        || binding.has_reserved_paste_conflict
        || binding.keys.is_empty()
    {
        return None;
    }

    let mut mods: i32 = 0;
    let mut primary_vc: Option<i32> = None;

    for key in &binding.keys {
        if key.is_modifier {
            match key.code {
                VC_CONTROL => mods |= QT_MOD_CTRL,
                VC_ALT => mods |= QT_MOD_ALT,
                VC_SHIFT => mods |= QT_MOD_SHIFT,
                VC_META => mods |= QT_MOD_META,
                _ => match key.label.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => mods |= QT_MOD_CTRL,
                    "alt" | "option" => mods |= QT_MOD_ALT,
                    "shift" => mods |= QT_MOD_SHIFT,
                    "super" | "meta" | "win" | "cmd" | "command" | "logo" => mods |= QT_MOD_META,
                    _ => {}
                },
            }
        } else {
            primary_vc = Some(key.code);
        }
    }

    let primary_vc = primary_vc?;
    if mods == 0 && !is_standalone_function_key(primary_vc) {
        return None;
    }

    let has_shift = (mods & QT_MOD_SHIFT) != 0;
    if has_shift
        && is_shift_consumable_vc(primary_vc)
        && let Some(resolved) = resolve_shifted(primary_vc)
    {
        let effective_mods = if resolved.shift_consumed {
            mods & !QT_MOD_SHIFT
        } else {
            mods
        };
        // Avoid emitting a bare character without any modifier if the user bound Shift+symbol only.
        if effective_mods != 0 {
            return Some(effective_mods | resolved.qt_key);
        }
    }

    let qt_key = vc_to_qt_key(primary_vc, has_shift)?;
    Some(mods | qt_key)
}

/// Formats a [`ShortcutBindingViewModel`] into a KWin-compatible `Qt::Key` combination using the
/// active GDK keyboard layout (falling back to US QWERTY when headless).
pub fn binding_to_qt_key(binding: &ShortcutBindingViewModel) -> Option<i32> {
    binding_to_qt_key_with_resolver(binding, resolve_shifted_vc_with_active_gdk_layout)
}

/// Builds the 4-element `actionId` list expected by `org.kde.KGlobalAccel`.
pub fn kde_action_id(action: ShortcutAction) -> Option<[&'static str; 4]> {
    let unique = portal_shortcut_id(action)?;
    Some([
        KDE_COMPONENT_UNIQUE,
        unique,
        KDE_COMPONENT_FRIENDLY,
        portal_shortcut_description(action),
    ])
}

/// Encodes a single `Qt::Key` combination into QtDBus's `QKeySequence` wire struct `([k, 0, 0, 0],)`.
pub fn encode_qkeysequence(qt_key: i32) -> (Vec<i32>,) {
    (vec![qt_key, 0, 0, 0],)
}

/// Decodes the leading key combination integers from `setShortcutKeys` (`a(ai)`) reply.
pub fn decode_qkeysequence_list(raw: &[(Vec<i32>,)]) -> Vec<i32> {
    raw.iter()
        .filter_map(|(seq,)| seq.first().copied().filter(|&k| k != 0))
        .collect()
}

/// Determines whether an `actionList` / `action` owner tuple represents a conflict with another
/// application or another CrossPaste action.
pub fn is_owner_conflict(owner: &[String], expected_action_unique: &str) -> bool {
    let Some(comp) = owner.first().map(String::as_str) else {
        return false;
    };
    if comp.is_empty() {
        return false;
    }
    if comp != KDE_COMPONENT_UNIQUE {
        return true;
    }
    owner
        .get(1)
        .map(String::as_str)
        .is_some_and(|act| !act.is_empty() && act != expected_action_unique)
}

/// Extracts desired `action -> Option<qt_key>` for all 10 global shortcut actions using the active
/// keyboard layout (must be called on the GTK main thread when a GDK display is active).
pub fn compile_kde_shortcut_map(
    snapshot: &ShortcutsSnapshot,
) -> HashMap<ShortcutAction, Option<i32>> {
    compile_kde_shortcut_map_with_resolver(snapshot, resolve_shifted_vc_with_active_gdk_layout)
}

/// Pure variant of [`compile_kde_shortcut_map`] accepting an injected shifted-key layout resolver.
pub fn compile_kde_shortcut_map_with_resolver<R>(
    snapshot: &ShortcutsSnapshot,
    resolve_shifted: R,
) -> HashMap<ShortcutAction, Option<i32>>
where
    R: Fn(i32) -> Option<ShiftedKeyResolution> + Copy,
{
    let mut map = HashMap::with_capacity(PORTAL_SHORTCUT_ACTIONS.len());
    for &action in PORTAL_SHORTCUT_ACTIONS {
        let desired = snapshot
            .bindings
            .iter()
            .find(|b| b.action == action)
            .and_then(|b| binding_to_qt_key_with_resolver(b, resolve_shifted));
        map.insert(action, desired);
    }
    map
}

/// Pre-compiled KGlobalAccel shortcut maps across all 4 XKB keyboard layout groups (`0..=3`),
/// built on the GTK main thread so the D-Bus worker can immediately match KWin's active layout
/// group on startup and on live `org.kde.KeyboardLayouts.layoutChanged` signals without touching
/// GDK from a background thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KdeCompiledShortcuts {
    by_group: [HashMap<ShortcutAction, Option<i32>>; MAX_XKB_GROUPS],
}

impl KdeCompiledShortcuts {
    /// Compiles `snapshot` for all 4 XKB layout groups using the active GDK display.
    pub fn from_active_gdk_display(snapshot: &ShortcutsSnapshot) -> Self {
        Self::with_group_resolver(snapshot, resolve_shifted_vc_for_gdk_group)
    }

    /// Pure constructor accepting an injected `(vc_code, group) -> Option<ShiftedKeyResolution>`
    /// resolver for deterministic multi-layout testing.
    pub fn with_group_resolver<R>(snapshot: &ShortcutsSnapshot, resolve_shifted: R) -> Self
    where
        R: Fn(i32, i32) -> Option<ShiftedKeyResolution> + Copy,
    {
        let by_group = std::array::from_fn(|group| {
            let group_i32 = group as i32;
            compile_kde_shortcut_map_with_resolver(snapshot, |vc| resolve_shifted(vc, group_i32))
        });
        Self { by_group }
    }

    /// Returns the compiled shortcut map for `group` (clamped to `0..MAX_XKB_GROUPS`).
    pub fn for_group(&self, group: u32) -> &HashMap<ShortcutAction, Option<i32>> {
        let idx = (group as usize).min(MAX_XKB_GROUPS - 1);
        &self.by_group[idx]
    }
}

struct KdeSyncState {
    compiled: KdeCompiledShortcuts,
    paused: bool,
}

/// Background service for KDE Plasma `org.kde.kglobalaccel` global shortcuts.
pub struct KdeGlobalShortcutsService {
    state: Arc<Mutex<KdeSyncState>>,
    sync_notify: Arc<Notify>,
    stop_flag: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    active: Arc<AtomicBool>,
    done_rx: Option<std::sync::mpsc::Receiver<()>>,
    join_handle: Option<JoinHandle<()>>,
}

impl KdeGlobalShortcutsService {
    /// Starts the KDE `org.kde.kglobalaccel` background thread.
    ///
    /// Resolves `initial_snapshot` across all 4 XKB layout groups against the active GDK keyboard
    /// layout on the calling (GTK main) thread before spawning the D-Bus worker. Never blocks the
    /// GTK main thread.
    pub fn start<F, C, R, K>(
        initial_snapshot: &ShortcutsSnapshot,
        suppression: Arc<HotkeySuppression>,
        on_trigger: F,
        on_conflicts: C,
        on_backend_ready: R,
        on_keymap_changed: K,
    ) -> Self
    where
        F: Fn(GlobalHotkeyTrigger) + Send + Sync + 'static,
        C: Fn(HashSet<ShortcutAction>) + Send + Sync + 'static,
        R: Fn(bool) + Send + Sync + 'static,
        K: Fn() + Send + Sync + 'static,
    {
        let compiled = KdeCompiledShortcuts::from_active_gdk_display(initial_snapshot);
        let state = Arc::new(Mutex::new(KdeSyncState {
            compiled,
            paused: false,
        }));
        let sync_notify = Arc::new(Notify::new());
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_notify = Arc::new(Notify::new());
        let active = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel(1);

        let state_bg = state.clone();
        let sync_notify_bg = sync_notify.clone();
        let stop_flag_bg = stop_flag.clone();
        let stop_notify_bg = stop_notify.clone();
        let active_bg = active.clone();

        let join_handle = std::thread::Builder::new()
            .name("crosspaste-kde-shortcuts".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(run_kde_shortcuts_loop(
                        state_bg,
                        suppression,
                        sync_notify_bg,
                        stop_flag_bg,
                        stop_notify_bg,
                        active_bg,
                        on_trigger,
                        on_conflicts,
                        on_backend_ready,
                        on_keymap_changed,
                    ));
                } else {
                    tracing::warn!("Failed to build tokio runtime for KDE KGlobalAccel");
                    on_backend_ready(false);
                }
                let _ = done_tx.try_send(());
            })
            .ok();

        Self {
            state,
            sync_notify,
            stop_flag,
            stop_notify,
            active,
            done_rx: Some(done_rx),
            join_handle,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Updates all registered KDE global shortcuts to match `snapshot` (compiling keys across all
    /// 4 XKB groups against the live GDK keyboard layout on the GTK main thread).
    pub fn update_shortcuts(&self, snapshot: &ShortcutsSnapshot) {
        let compiled = KdeCompiledShortcuts::from_active_gdk_display(snapshot);
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.compiled = compiled;
        }
        self.sync_notify.notify_one();
    }

    /// Temporarily deactivates CrossPaste's KDE global shortcuts while the capture dialog is open.
    pub fn set_paused(&self, paused: bool) {
        let changed = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.paused == paused {
                false
            } else {
                guard.paused = paused;
                true
            }
        };
        if changed {
            self.sync_notify.notify_one();
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.stop_notify.notify_waiters();
        let finished = self
            .done_rx
            .take()
            .is_some_and(|rx| rx.recv_timeout(STOP_JOIN_TIMEOUT).is_ok());
        if let Some(handle) = self.join_handle.take()
            && finished
        {
            let _ = handle.join();
        }
    }
}

impl Drop for KdeGlobalShortcutsService {
    fn drop(&mut self) {
        self.stop();
    }
}

fn is_unknown_method_error(err: &zbus::Error) -> bool {
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("unknownmethod") || lower.contains("no such method")
}

async fn call_do_register(conn: &zbus::Connection, action_id: &[&str; 4]) -> Result<(), String> {
    let slice: &[&str] = action_id.as_slice();
    tokio::time::timeout(
        DBUS_CALL_TIMEOUT,
        conn.call_method(
            Some(KGLOBALACCEL_BUS_NAME),
            KGLOBALACCEL_OBJECT_PATH,
            Some(KGLOBALACCEL_IFACE),
            "doRegister",
            &(slice,),
        ),
    )
    .await
    .map_err(|_| "KGlobalAccel.doRegister timed out".to_owned())?
    .map(|_| ())
    .map_err(|e| format!("KGlobalAccel.doRegister failed: {e}"))
}

async fn call_set_inactive(conn: &zbus::Connection, action_id: &[&str; 4]) {
    let slice: &[&str] = action_id.as_slice();
    let _ = tokio::time::timeout(
        DBUS_CALL_TIMEOUT,
        conn.call_method(
            Some(KGLOBALACCEL_BUS_NAME),
            KGLOBALACCEL_OBJECT_PATH,
            Some(KGLOBALACCEL_IFACE),
            "setInactive",
            &(slice,),
        ),
    )
    .await;
}

async fn cleanup_legacy_desktop_component(conn: &zbus::Connection) {
    for &action in PORTAL_SHORTCUT_ACTIONS {
        let Some(unique) = portal_shortcut_id(action) else {
            continue;
        };
        let _ = tokio::time::timeout(
            DBUS_CALL_TIMEOUT,
            conn.call_method(
                Some(KGLOBALACCEL_BUS_NAME),
                KGLOBALACCEL_OBJECT_PATH,
                Some(KGLOBALACCEL_IFACE),
                "unregister",
                &(LEGACY_DESKTOP_COMPONENT_UNIQUE, unique),
            ),
        )
        .await;
    }
}

async fn query_key_owner(
    conn: &zbus::Connection,
    qt_key: i32,
    use_legacy_api: &mut bool,
) -> Option<Vec<String>> {
    if !*use_legacy_api {
        let qkey = encode_qkeysequence(qt_key);
        match tokio::time::timeout(
            DBUS_CALL_TIMEOUT,
            conn.call_method(
                Some(KGLOBALACCEL_BUS_NAME),
                KGLOBALACCEL_OBJECT_PATH,
                Some(KGLOBALACCEL_IFACE),
                "actionList",
                &(qkey,),
            ),
        )
        .await
        {
            Ok(Ok(reply)) => return reply.body().deserialize::<Vec<String>>().ok(),
            Ok(Err(err)) if is_unknown_method_error(&err) => {
                *use_legacy_api = true;
            }
            _ => return None,
        }
    }

    match tokio::time::timeout(
        DBUS_CALL_TIMEOUT,
        conn.call_method(
            Some(KGLOBALACCEL_BUS_NAME),
            KGLOBALACCEL_OBJECT_PATH,
            Some(KGLOBALACCEL_IFACE),
            "action",
            &(qt_key,),
        ),
    )
    .await
    {
        Ok(Ok(reply)) => reply.body().deserialize::<Vec<String>>().ok(),
        _ => None,
    }
}

async fn call_set_shortcut_keys(
    conn: &zbus::Connection,
    action_id: &[&str; 4],
    keys: &[i32],
    use_legacy_api: &mut bool,
) -> Result<Vec<i32>, String> {
    let slice: &[&str] = action_id.as_slice();
    if !*use_legacy_api {
        let qkeys: Vec<(Vec<i32>,)> = keys.iter().map(|&k| encode_qkeysequence(k)).collect();
        match tokio::time::timeout(
            DBUS_CALL_TIMEOUT,
            conn.call_method(
                Some(KGLOBALACCEL_BUS_NAME),
                KGLOBALACCEL_OBJECT_PATH,
                Some(KGLOBALACCEL_IFACE),
                "setShortcutKeys",
                &(slice, qkeys, SET_PRESENT_NO_AUTOLOADING),
            ),
        )
        .await
        {
            Ok(Ok(reply)) => {
                let decoded = reply
                    .body()
                    .deserialize::<Vec<(Vec<i32>,)>>()
                    .map_err(|e| format!("KGlobalAccel.setShortcutKeys decode: {e}"))?;
                return Ok(decode_qkeysequence_list(&decoded));
            }
            Ok(Err(err)) if is_unknown_method_error(&err) => {
                *use_legacy_api = true;
            }
            Ok(Err(err)) => return Err(format!("KGlobalAccel.setShortcutKeys failed: {err}")),
            Err(_) => return Err("KGlobalAccel.setShortcutKeys timed out".to_owned()),
        }
    }

    let legacy_keys: Vec<i32> = keys.to_vec();
    let reply = tokio::time::timeout(
        DBUS_CALL_TIMEOUT,
        conn.call_method(
            Some(KGLOBALACCEL_BUS_NAME),
            KGLOBALACCEL_OBJECT_PATH,
            Some(KGLOBALACCEL_IFACE),
            "setShortcut",
            &(slice, legacy_keys, SET_PRESENT_NO_AUTOLOADING),
        ),
    )
    .await
    .map_err(|_| "KGlobalAccel.setShortcut timed out".to_owned())?
    .map_err(|e| format!("KGlobalAccel.setShortcut failed: {e}"))?;

    reply
        .body()
        .deserialize::<Vec<i32>>()
        .map_err(|e| format!("KGlobalAccel.setShortcut decode: {e}"))
}

async fn query_kde_active_layout(conn: &zbus::Connection) -> u32 {
    match tokio::time::timeout(
        DBUS_CALL_TIMEOUT,
        conn.call_method(
            Some(KDE_KEYBOARD_BUS_NAME),
            KDE_KEYBOARD_OBJECT_PATH,
            Some(KDE_KEYBOARD_IFACE),
            "getLayout",
            &(),
        ),
    )
    .await
    {
        Ok(Ok(reply)) => reply.body().deserialize::<u32>().unwrap_or(0),
        _ => 0,
    }
}

async fn get_component_path(conn: &zbus::Connection) -> Result<OwnedObjectPath, String> {
    let reply = tokio::time::timeout(
        DBUS_CALL_TIMEOUT,
        conn.call_method(
            Some(KGLOBALACCEL_BUS_NAME),
            KGLOBALACCEL_OBJECT_PATH,
            Some(KGLOBALACCEL_IFACE),
            "getComponent",
            &(KDE_COMPONENT_UNIQUE,),
        ),
    )
    .await
    .map_err(|_| "KGlobalAccel.getComponent timed out".to_owned())?
    .map_err(|e| format!("KGlobalAccel.getComponent failed: {e}"))?;

    reply
        .body()
        .deserialize::<OwnedObjectPath>()
        .map_err(|e| format!("KGlobalAccel.getComponent decode: {e}"))
}

async fn sync_kde_shortcuts(
    conn: &zbus::Connection,
    desired_map: &HashMap<ShortcutAction, Option<i32>>,
    paused: bool,
    was_paused: &mut bool,
    applied_keys: &mut HashMap<ShortcutAction, Option<i32>>,
    use_legacy_api: &mut bool,
) -> HashSet<ShortcutAction> {
    if paused {
        if !*was_paused {
            for &action in PORTAL_SHORTCUT_ACTIONS {
                if let Some(action_id) = kde_action_id(action) {
                    call_set_inactive(conn, &action_id).await;
                }
            }
            *was_paused = true;
        }
        return HashSet::new();
    }

    let resuming = *was_paused;
    *was_paused = false;

    // Pass 1: Clear any action on initial sync (removing stale or swapped keys persisted in
    // `kglobalshortcutsrc`) and any action whose binding was removed or changed so swaps between
    // two CrossPaste actions never collide with each other in KGlobalAccel.
    for &action in PORTAL_SHORTCUT_ACTIONS {
        let Some(action_id) = kde_action_id(action) else {
            continue;
        };
        let desired = desired_map.get(&action).copied().flatten();
        let is_initial = !applied_keys.contains_key(&action);
        let prev = applied_keys.get(&action).copied().flatten();
        if is_initial || (desired != prev && (desired.is_none() || prev.is_some())) {
            let _ = call_do_register(conn, &action_id).await;
            let _ = call_set_shortcut_keys(conn, &action_id, &[], use_legacy_api).await;
            applied_keys.insert(action, None);
        }
    }

    // Pass 2: Register and bind every desired shortcut, checking for conflicts with KWin or other
    // KDE applications so we never silently steal existing system shortcuts.
    let mut conflicts = HashSet::new();
    for &action in PORTAL_SHORTCUT_ACTIONS {
        let Some(action_id) = kde_action_id(action) else {
            continue;
        };
        let desired = desired_map.get(&action).copied().flatten();
        let prev = applied_keys.get(&action).copied().flatten();

        if resuming || prev != desired || desired.is_none() {
            let _ = call_do_register(conn, &action_id).await;
        }

        let Some(qt_key) = desired else {
            if prev.is_some() || resuming {
                let _ = call_set_shortcut_keys(conn, &action_id, &[], use_legacy_api).await;
                applied_keys.insert(action, None);
            }
            continue;
        };

        if let Some(owner) = query_key_owner(conn, qt_key, use_legacy_api).await
            && is_owner_conflict(&owner, action_id[1])
        {
            tracing::warn!(
                action = action.as_key(),
                owner = ?owner,
                "KDE KGlobalAccel shortcut already owned by another component"
            );
            let _ = call_set_shortcut_keys(conn, &action_id, &[], use_legacy_api).await;
            applied_keys.insert(action, None);
            conflicts.insert(action);
            continue;
        }

        match call_set_shortcut_keys(conn, &action_id, &[qt_key], use_legacy_api).await {
            Ok(assigned) if assigned.contains(&qt_key) => {
                applied_keys.insert(action, Some(qt_key));
            }
            Ok(assigned) => {
                tracing::warn!(
                    action = action.as_key(),
                    requested = qt_key,
                    assigned = ?assigned,
                    "KDE KGlobalAccel refused shortcut assignment (conflict)"
                );
                applied_keys.insert(action, None);
                conflicts.insert(action);
            }
            Err(err) => {
                tracing::warn!(
                    action = action.as_key(),
                    error = %err,
                    "KDE KGlobalAccel setShortcutKeys error"
                );
                applied_keys.insert(action, None);
                conflicts.insert(action);
            }
        }
    }

    conflicts
}

#[allow(clippy::too_many_arguments)]
async fn run_kde_shortcuts_loop<F, C, R, K>(
    state: Arc<Mutex<KdeSyncState>>,
    suppression: Arc<HotkeySuppression>,
    sync_notify: Arc<Notify>,
    stop_flag: Arc<AtomicBool>,
    stop_notify: Arc<Notify>,
    active_flag: Arc<AtomicBool>,
    on_trigger: F,
    on_conflicts: C,
    on_backend_ready: R,
    on_keymap_changed: K,
) where
    F: Fn(GlobalHotkeyTrigger) + Send + Sync + 'static,
    C: Fn(HashSet<ShortcutAction>) + Send + Sync + 'static,
    R: Fn(bool) + Send + Sync + 'static,
    K: Fn() + Send + Sync + 'static,
{
    if stop_flag.load(Ordering::Acquire) {
        return;
    }

    let Ok(conn) = zbus::Connection::session().await else {
        tracing::info!("Session D-Bus unavailable; skipping KDE KGlobalAccel");
        on_backend_ready(false);
        return;
    };

    // Probe org.kde.kglobalaccel by registering the first action under the non-.desktop component.
    let Some(first_id) = kde_action_id(PORTAL_SHORTCUT_ACTIONS[0]) else {
        on_backend_ready(false);
        return;
    };
    if let Err(err) = call_do_register(&conn, &first_id).await {
        tracing::info!("KDE KGlobalAccel unavailable ({err}); falling back to portal");
        on_backend_ready(false);
        return;
    }

    // Best-effort remove any legacy `.desktop`-component entries so they cannot shadow our bindings.
    cleanup_legacy_desktop_component(&conn).await;

    let component_path = match get_component_path(&conn).await {
        Ok(path) => path,
        Err(err) => {
            tracing::info!(
                "KDE KGlobalAccel component lookup failed ({err}); falling back to portal"
            );
            on_backend_ready(false);
            return;
        }
    };

    let Ok(rule) = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(KGLOBALACCEL_COMPONENT_IFACE)
        .and_then(|b| b.member("globalShortcutPressed"))
        .and_then(|b| b.path(component_path.as_str()))
        .map(zbus::match_rule::Builder::build)
    else {
        on_backend_ready(false);
        return;
    };

    let Ok(mut stream) = zbus::MessageStream::for_match_rule(rule, &conn, None).await else {
        on_backend_ready(false);
        return;
    };

    // Subscribe to KDE keyboard layout switches (`org.kde.KeyboardLayouts` on `/Layouts`) before
    // querying the initial layout so no switch is missed and single-layout -> multi-layout
    // transitions are picked up automatically.
    let mut layout_stream = match MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(KDE_KEYBOARD_IFACE)
        .and_then(|b| b.path(KDE_KEYBOARD_OBJECT_PATH))
        .map(zbus::match_rule::Builder::build)
    {
        Ok(layout_rule) => zbus::MessageStream::for_match_rule(layout_rule, &conn, None)
            .await
            .ok(),
        Err(_) => None,
    };
    let mut active_layout_group = query_kde_active_layout(&conn).await;

    let mut use_legacy_api = false;
    let mut was_paused = false;
    let mut applied_keys: HashMap<ShortcutAction, Option<i32>> = HashMap::new();
    let mut last_conflicts: HashSet<ShortcutAction> = HashSet::new();

    // Perform initial registration for all 10 actions using KWin's actual active layout group.
    let (initial_desired, initial_paused) = {
        let guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            guard.compiled.for_group(active_layout_group).clone(),
            guard.paused,
        )
    };
    let conflicts = sync_kde_shortcuts(
        &conn,
        &initial_desired,
        initial_paused,
        &mut was_paused,
        &mut applied_keys,
        &mut use_legacy_api,
    )
    .await;

    active_flag.store(true, Ordering::Release);
    on_backend_ready(true);
    if !conflicts.is_empty() {
        last_conflicts = conflicts.clone();
        on_conflicts(conflicts);
    }

    tracing::info!(
        component = %component_path,
        active_layout_group,
        legacy_api = use_legacy_api,
        "Listening for KDE KGlobalAccel global shortcuts"
    );

    loop {
        let stop_notified = stop_notify.notified();
        tokio::pin!(stop_notified);
        stop_notified.as_mut().enable();
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        let next_layout_msg = async {
            match layout_stream.as_mut() {
                Some(ls) => ls.next().await,
                None => std::future::pending().await,
            }
        };

        tokio::select! {
            _ = &mut stop_notified => {
                break;
            }
            _ = sync_notify.notified() => {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let (desired, paused) = {
                    let guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    (
                        guard.compiled.for_group(active_layout_group).clone(),
                        guard.paused,
                    )
                };
                let conflicts = sync_kde_shortcuts(
                    &conn,
                    &desired,
                    paused,
                    &mut was_paused,
                    &mut applied_keys,
                    &mut use_legacy_api,
                )
                .await;
                if !paused && conflicts != last_conflicts {
                    last_conflicts = conflicts.clone();
                    on_conflicts(conflicts);
                }
            }
            maybe_layout = next_layout_msg => {
                let Some(msg) = maybe_layout else {
                    layout_stream = None;
                    continue;
                };
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(msg) = msg else {
                    continue;
                };
                match msg.header().member().map(|m| m.as_str()) {
                    Some("layoutChanged") => {
                        if let Ok(new_group) = msg.body().deserialize::<u32>()
                            && new_group != active_layout_group
                        {
                            tracing::debug!(
                                prev = active_layout_group,
                                next = new_group,
                                "KDE active keyboard layout group changed; refreshing shortcuts"
                            );
                            active_layout_group = new_group;
                            let (desired, paused) = {
                                let guard = state
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                (
                                    guard.compiled.for_group(active_layout_group).clone(),
                                    guard.paused,
                                )
                            };
                            let conflicts = sync_kde_shortcuts(
                                &conn,
                                &desired,
                                paused,
                                &mut was_paused,
                                &mut applied_keys,
                                &mut use_legacy_api,
                            )
                            .await;
                            if !paused && conflicts != last_conflicts {
                                last_conflicts = conflicts.clone();
                                on_conflicts(conflicts);
                            }
                        }
                    }
                    Some("layoutListChanged") => {
                        active_layout_group = query_kde_active_layout(&conn).await;
                        on_keymap_changed();
                    }
                    _ => {}
                }
            }
            maybe_msg = stream.next() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(msg) = msg else {
                    continue;
                };
                let Ok((comp_unique, shortcut_unique, _timestamp)) =
                    msg.body().deserialize::<(String, String, i64)>()
                else {
                    continue;
                };
                if comp_unique != KDE_COMPONENT_UNIQUE {
                    continue;
                }
                if suppression.is_suppressed() {
                    continue;
                }
                if let Some(action) = action_from_portal_shortcut_id(&shortcut_unique) {
                    on_trigger(GlobalHotkeyTrigger {
                        action,
                        watched_release_keycodes: Vec::new(),
                        activation_token: None,
                    });
                }
            }
        }
    }

    active_flag.store(false, Ordering::Release);
    for &action in PORTAL_SHORTCUT_ACTIONS {
        if let Some(action_id) = kde_action_id(action) {
            call_set_inactive(&conn, &action_id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use crosspaste_ui_core::{ShortcutKeyViewModel, default_shortcuts_snapshot};

    use super::*;

    fn key(code: i32, label: &str, is_modifier: bool) -> ShortcutKeyViewModel {
        ShortcutKeyViewModel {
            code,
            raw_code: 0,
            label: label.into(),
            is_modifier,
        }
    }

    #[test]
    fn component_unique_does_not_end_with_desktop_suffix() {
        assert!(!KDE_COMPONENT_UNIQUE.ends_with(".desktop"));
        let id = kde_action_id(ShortcutAction::ShowSearch).expect("action id");
        assert_eq!(id[0], KDE_COMPONENT_UNIQUE);
        assert_eq!(id[1], "show_search");
    }

    #[test]
    fn encodes_modifiers_and_keys_to_qt_key_combinations() {
        let ctrl_space = ShortcutBindingViewModel {
            action: ShortcutAction::ShowSearch,
            keys: vec![key(VC_CONTROL, "Ctrl", true), key(VC_SPACE, "Space", false)],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&ctrl_space, us_qwerty_shifted_fallback),
            Some(QT_MOD_CTRL | (b' ' as i32))
        );

        let alt_f4 = ShortcutBindingViewModel {
            action: ShortcutAction::HideWindow,
            keys: vec![key(VC_ALT, "Alt", true), key(VC_F4, "F4", false)],
            has_reserved_paste_conflict: false,
        };
        // Verified directly against live KWin Window Close = 150994995 (0x09000033).
        assert_eq!(
            binding_to_qt_key_with_resolver(&alt_f4, us_qwerty_shifted_fallback),
            Some(150_994_995)
        );

        let super_shift_right = ShortcutBindingViewModel {
            action: ShortcutAction::ShowMain,
            keys: vec![
                key(VC_META, "Super", true),
                key(VC_SHIFT, "Shift", true),
                key(VC_RIGHT, "→", false),
            ],
            has_reserved_paste_conflict: false,
        };
        // Verified directly against live KWin Window to Next Screen = 318767124 (0x13000014).
        assert_eq!(
            binding_to_qt_key_with_resolver(&super_shift_right, us_qwerty_shifted_fallback),
            Some(318_767_124)
        );

        let shift_tab = ShortcutBindingViewModel {
            action: ShortcutAction::ShowPastePanel,
            keys: vec![
                key(VC_ALT, "Alt", true),
                key(VC_SHIFT, "Shift", true),
                key(VC_TAB, "Tab", false),
            ],
            has_reserved_paste_conflict: false,
        };
        // Verified directly against live KWin Walk Through Windows (Reverse) = 184549378.
        assert_eq!(
            binding_to_qt_key_with_resolver(&shift_tab, us_qwerty_shifted_fallback),
            Some(184_549_378)
        );

        // ASCII letters keep Qt::SHIFT (e.g. Super+Shift+T).
        let super_shift_t = ShortcutBindingViewModel {
            action: ShortcutAction::PastePlainText,
            keys: vec![
                key(VC_META, "Super", true),
                key(VC_SHIFT, "Shift", true),
                key(VC_T, "T", false),
            ],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&super_shift_t, us_qwerty_shifted_fallback),
            Some(QT_MOD_META | QT_MOD_SHIFT | (b'T' as i32))
        );
    }

    #[test]
    fn strips_consumed_shift_for_shifted_punctuation_and_digits() {
        // Default ShowMain = Super+Shift+, -> Meta+< (Shift consumed in US QWERTY, matching KWin).
        let show_main = ShortcutBindingViewModel {
            action: ShortcutAction::ShowMain,
            keys: vec![
                key(VC_META, "Super", true),
                key(VC_SHIFT, "Shift", true),
                key(VC_COMMA, ",", false),
            ],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&show_main, us_qwerty_shifted_fallback),
            Some(QT_MOD_META | (b'<' as i32))
        );

        // Default TogglePasteboardMonitoring = Super+Shift+= -> Meta++
        let toggle_mon = ShortcutBindingViewModel {
            action: ShortcutAction::TogglePasteboardMonitoring,
            keys: vec![
                key(VC_META, "Super", true),
                key(VC_SHIFT, "Shift", true),
                key(VC_EQUALS, "=", false),
            ],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&toggle_mon, us_qwerty_shifted_fallback),
            Some(QT_MOD_META | (b'+' as i32))
        );

        // Super+Shift+1 -> Meta+!
        let super_shift_1 = ShortcutBindingViewModel {
            action: ShortcutAction::ShowSearch,
            keys: vec![
                key(VC_META, "Super", true),
                key(VC_SHIFT, "Shift", true),
                key(VC_1, "1", false),
            ],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&super_shift_1, us_qwerty_shifted_fallback),
            Some(QT_MOD_META | (b'!' as i32))
        );

        // German QWERTZ layout: Shift+, produces ';' (consumed).
        assert_eq!(
            binding_to_qt_key_with_resolver(&show_main, |vc| {
                (vc == VC_COMMA).then_some(ShiftedKeyResolution {
                    qt_key: b';' as i32,
                    shift_consumed: true,
                })
            }),
            Some(QT_MOD_META | (b';' as i32))
        );

        // When a layout reports Shift is NOT consumed, QT_MOD_SHIFT is preserved.
        assert_eq!(
            binding_to_qt_key_with_resolver(&show_main, |vc| {
                (vc == VC_COMMA).then_some(ShiftedKeyResolution {
                    qt_key: b',' as i32,
                    shift_consumed: false,
                })
            }),
            Some(QT_MOD_META | QT_MOD_SHIFT | (b',' as i32))
        );

        // Shift+comma alone (no other modifier) must NOT strip Shift down to a bare '<'.
        let shift_comma_only = ShortcutBindingViewModel {
            action: ShortcutAction::ShowMain,
            keys: vec![key(VC_SHIFT, "Shift", true), key(VC_COMMA, ",", false)],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&shift_comma_only, us_qwerty_shifted_fallback),
            Some(QT_MOD_SHIFT | (b',' as i32))
        );
    }

    #[test]
    fn skips_paste_reserved_conflicts_and_bare_non_function_keys() {
        let paste = ShortcutBindingViewModel {
            action: ShortcutAction::Paste,
            keys: vec![key(VC_CONTROL, "Ctrl", true), key(VC_V, "V", false)],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&paste, us_qwerty_shifted_fallback),
            None
        );

        let bare_esc = ShortcutBindingViewModel {
            action: ShortcutAction::HideWindow,
            keys: vec![key(VC_ESCAPE, "Esc", false)],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&bare_esc, us_qwerty_shifted_fallback),
            None
        );

        let reserved_conflict = ShortcutBindingViewModel {
            action: ShortcutAction::ShowSearch,
            keys: vec![key(VC_CONTROL, "Ctrl", true), key(VC_V, "V", false)],
            has_reserved_paste_conflict: true,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&reserved_conflict, us_qwerty_shifted_fallback),
            None
        );

        let bare_f12 = ShortcutBindingViewModel {
            action: ShortcutAction::ShowSearch,
            keys: vec![key(VC_F12, "F12", false)],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&bare_f12, us_qwerty_shifted_fallback),
            Some(QT_KEY_F1 + 11)
        );

        let bare_f20 = ShortcutBindingViewModel {
            action: ShortcutAction::ToggleEncrypt,
            keys: vec![key(VC_F20, "F20", false)],
            has_reserved_paste_conflict: false,
        };
        assert_eq!(
            binding_to_qt_key_with_resolver(&bare_f20, us_qwerty_shifted_fallback),
            Some(QT_KEY_F1 + 19)
        );
    }

    #[test]
    fn qkeysequence_wire_format_and_owner_conflict_detection() {
        let seq = encode_qkeysequence(150_994_995);
        assert_eq!(seq, (vec![150_994_995, 0, 0, 0],));
        assert_eq!(
            decode_qkeysequence_list(&[seq, (vec![0, 0, 0, 0],)]),
            vec![150_994_995]
        );

        assert!(!is_owner_conflict(&[], "show_search"));
        assert!(!is_owner_conflict(
            &[
                KDE_COMPONENT_UNIQUE.into(),
                "show_search".into(),
                KDE_COMPONENT_FRIENDLY.into(),
                "Show CrossPaste Search Window".into(),
            ],
            "show_search"
        ));
        assert!(is_owner_conflict(
            &[
                KDE_COMPONENT_UNIQUE.into(),
                "show_main".into(),
                KDE_COMPONENT_FRIENDLY.into(),
                "Show CrossPaste Main Window".into(),
            ],
            "show_search"
        ));
        assert!(is_owner_conflict(
            &[
                "kwin".into(),
                "Window Close".into(),
                "KWin".into(),
                "Close Window".into(),
            ],
            "show_search"
        ));
    }

    #[test]
    fn compiles_all_ten_non_paste_actions_from_defaults() {
        let snap = default_shortcuts_snapshot();
        let map = compile_kde_shortcut_map_with_resolver(&snap, us_qwerty_shifted_fallback);
        assert_eq!(map.len(), PORTAL_SHORTCUT_ACTIONS.len());
        assert!(!map.contains_key(&ShortcutAction::Paste));
        assert!(map.contains_key(&ShortcutAction::ShowSearch));
    }

    #[test]
    fn compiles_distinct_bindings_per_active_xkb_group_us_and_de() {
        let mut snap = default_shortcuts_snapshot();
        if let Some(remote) = snap
            .bindings
            .iter_mut()
            .find(|b| b.action == ShortcutAction::PasteRemoteLast)
        {
            remote.keys = vec![
                key(VC_META, "Super", true),
                key(VC_SHIFT, "Shift", true),
                key(VC_PERIOD, ".", false),
            ];
        }
        let compiled = KdeCompiledShortcuts::with_group_resolver(&snap, |vc, group| match group {
            0 => us_qwerty_shifted_fallback(vc),
            1 => match vc {
                VC_COMMA => Some(ShiftedKeyResolution {
                    qt_key: b';' as i32,
                    shift_consumed: true,
                }),
                VC_PERIOD => Some(ShiftedKeyResolution {
                    qt_key: b':' as i32,
                    shift_consumed: true,
                }),
                other => us_qwerty_shifted_fallback(other),
            },
            _ => us_qwerty_shifted_fallback(vc),
        });

        // Default ShowMain = Super+Shift+, -> group 0 (US) = Meta+<, group 1 (DE) = Meta+;.
        assert_eq!(
            compiled
                .for_group(0)
                .get(&ShortcutAction::ShowMain)
                .copied()
                .flatten(),
            Some(QT_MOD_META | (b'<' as i32))
        );
        assert_eq!(
            compiled
                .for_group(1)
                .get(&ShortcutAction::ShowMain)
                .copied()
                .flatten(),
            Some(QT_MOD_META | (b';' as i32))
        );
        assert_eq!(
            compiled
                .for_group(1)
                .get(&ShortcutAction::PasteRemoteLast)
                .copied()
                .flatten(),
            Some(QT_MOD_META | (b':' as i32))
        );
        // Out-of-range group indices clamp cleanly without panicking.
        assert_eq!(
            compiled.for_group(99).get(&ShortcutAction::ShowSearch),
            compiled.for_group(3).get(&ShortcutAction::ShowSearch)
        );
    }
}
