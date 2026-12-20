//! Global shortcut key catalog, Kotlin-compatible `shortcut-keys.properties` persistence,
//! conflict validation, and observable [`ShortcutKeysManager`].
//!
//! Matches Kotlin `DesktopShortcutKeys`, `DesktopShortcutKeysLoader`, `ShortcutKeysCore`,
//! `MacKeyboardKeys`, `WindowsKeyboardKeys`, and `LinuxKeyboardKeys`:
//! - Persists bindings in `<user_dir>/shortcut-keys.properties` as `action=code1+code2+...`
//!   using IBM PC Set-1 / `jnativehook` virtual key codes so existing Kotlin user configurations
//!   load seamlessly and unknown/legacy keys are preserved on write.
//! - Rejects bindings that collide with the reserved system `paste` shortcut (issue #4500) or
//!   with any other assigned action, and marks stale hand-edited `paste` collisions as
//!   `has_reserved_paste_conflict` so runtime dispatch ignores them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use crate::persist::OneFilePersist;

pub const SHORTCUT_KEYS_FILE_NAME: &str = "shortcut-keys.properties";

// Virtual key codes persisted in Kotlin `shortcut-keys.properties` (PC Set-1 / jnativehook VC_*).
pub const VC_ESCAPE: i32 = 1;
pub const VC_1: i32 = 2;
pub const VC_2: i32 = 3;
pub const VC_3: i32 = 4;
pub const VC_4: i32 = 5;
pub const VC_5: i32 = 6;
pub const VC_6: i32 = 7;
pub const VC_7: i32 = 8;
pub const VC_8: i32 = 9;
pub const VC_9: i32 = 10;
pub const VC_0: i32 = 11;
pub const VC_MINUS: i32 = 12;
pub const VC_EQUALS: i32 = 13;
pub const VC_BACKSPACE: i32 = 14;
pub const VC_TAB: i32 = 15;
pub const VC_Q: i32 = 16;
pub const VC_W: i32 = 17;
pub const VC_E: i32 = 18;
pub const VC_R: i32 = 19;
pub const VC_T: i32 = 20;
pub const VC_Y: i32 = 21;
pub const VC_U: i32 = 22;
pub const VC_I: i32 = 23;
pub const VC_O: i32 = 24;
pub const VC_P: i32 = 25;
pub const VC_OPEN_BRACKET: i32 = 26;
pub const VC_CLOSE_BRACKET: i32 = 27;
pub const VC_ENTER: i32 = 28;
pub const VC_CONTROL: i32 = 29;
pub const VC_A: i32 = 30;
pub const VC_S: i32 = 31;
pub const VC_D: i32 = 32;
pub const VC_F: i32 = 33;
pub const VC_G: i32 = 34;
pub const VC_H: i32 = 35;
pub const VC_J: i32 = 36;
pub const VC_K: i32 = 37;
pub const VC_L: i32 = 38;
pub const VC_SEMICOLON: i32 = 39;
pub const VC_QUOTE: i32 = 40;
pub const VC_BACKQUOTE: i32 = 41;
pub const VC_SHIFT: i32 = 42;
pub const VC_BACK_SLASH: i32 = 43;
pub const VC_Z: i32 = 44;
pub const VC_X: i32 = 45;
pub const VC_C: i32 = 46;
pub const VC_V: i32 = 47;
pub const VC_B: i32 = 48;
pub const VC_N: i32 = 49;
pub const VC_M: i32 = 50;
pub const VC_COMMA: i32 = 51;
pub const VC_PERIOD: i32 = 52;
pub const VC_SLASH: i32 = 53;
pub const VC_ALT: i32 = 56;
pub const VC_SPACE: i32 = 57;
pub const VC_F1: i32 = 59;
pub const VC_F2: i32 = 60;
pub const VC_F3: i32 = 61;
pub const VC_F4: i32 = 62;
pub const VC_F5: i32 = 63;
pub const VC_F6: i32 = 64;
pub const VC_F7: i32 = 65;
pub const VC_F8: i32 = 66;
pub const VC_F9: i32 = 67;
pub const VC_F10: i32 = 68;
pub const VC_F11: i32 = 87;
pub const VC_F12: i32 = 88;
pub const VC_F13: i32 = 91;
pub const VC_F14: i32 = 92;
pub const VC_F15: i32 = 93;
pub const VC_F16: i32 = 99;
pub const VC_F17: i32 = 100;
pub const VC_F18: i32 = 101;
pub const VC_F19: i32 = 102;
pub const VC_F20: i32 = 103;
pub const VC_DELETE: i32 = 3667;
pub const VC_META: i32 = 3675;
pub const VC_UP: i32 = 57416;
pub const VC_LEFT: i32 = 57419;
pub const VC_RIGHT: i32 = 57421;
pub const VC_DOWN: i32 = 57424;

/// Desktop OS key-table & default-binding profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShortcutPlatform {
    Macos,
    Windows,
    Linux,
}

impl ShortcutPlatform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// Every shortcut action persisted in `shortcut-keys.properties`, matching Kotlin
/// `DesktopShortcutKeys` companion constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ShortcutAction {
    /// Reserved system paste keystroke simulated by CrossPaste (`Cmd+V` on macOS, `Ctrl+V` on
    /// Windows/Linux). Not displayed as an editable row in `ShortcutKeysContentView`.
    Paste,
    PastePlainText,
    PastePrimaryType,
    PasteLocalLast,
    PasteRemoteLast,
    ShowMain,
    ShowSearch,
    ShowPastePanel,
    HideWindow,
    TogglePasteboardMonitoring,
    ToggleEncrypt,
}

impl ShortcutAction {
    /// All known actions in canonical display/snapshot order.
    pub const ALL: [Self; 11] = [
        Self::Paste,
        Self::PastePlainText,
        Self::PastePrimaryType,
        Self::PasteLocalLast,
        Self::PasteRemoteLast,
        Self::ShowMain,
        Self::ShowSearch,
        Self::ShowPastePanel,
        Self::HideWindow,
        Self::TogglePasteboardMonitoring,
        Self::ToggleEncrypt,
    ];

    /// Property key in `shortcut-keys.properties` (and i18n key for the 10 editable actions).
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::Paste => "paste",
            Self::PastePlainText => "paste_plain_text",
            Self::PastePrimaryType => "paste_primary_type",
            Self::PasteLocalLast => "paste_local_last",
            Self::PasteRemoteLast => "paste_remote_last",
            Self::ShowMain => "show_main",
            Self::ShowSearch => "show_search",
            Self::ShowPastePanel => "show_paste_panel",
            Self::HideWindow => "hide_window",
            Self::TogglePasteboardMonitoring => "toggle_pasteboard_monitoring",
            Self::ToggleEncrypt => "toggle_encrypt",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "paste" => Some(Self::Paste),
            "paste_plain_text" => Some(Self::PastePlainText),
            "paste_primary_type" => Some(Self::PastePrimaryType),
            "paste_local_last" => Some(Self::PasteLocalLast),
            "paste_remote_last" => Some(Self::PasteRemoteLast),
            "show_main" => Some(Self::ShowMain),
            "show_search" => Some(Self::ShowSearch),
            "show_paste_panel" => Some(Self::ShowPastePanel),
            "hide_window" => Some(Self::HideWindow),
            "toggle_pasteboard_monitoring" => Some(Self::TogglePasteboardMonitoring),
            "toggle_encrypt" => Some(Self::ToggleEncrypt),
            _ => None,
        }
    }
}

/// Metadata for a single key in a platform's keyboard catalog.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShortcutKeySpec {
    /// Persisted virtual key code (`VC_*`).
    pub code: i32,
    /// Platform-native virtual key code (macOS Carbon `kVK_*`, Win32 `VK_*`, X11 keycode).
    pub raw_code: u32,
    /// Localized/platform keycap display text (e.g. `"⌘"`, `"⇧"`, `"Space"`, `"Esc"`, `"Ctrl"`).
    pub name: &'static str,
    /// Whether this key is one of the 4 modifier keys (`Ctrl`, `Alt`/`Option`, `Shift`, `Cmd`/`Win`/`Super`).
    pub is_modifier: bool,
}

/// Canonical sort priority matching Kotlin `KeyboardKeys.getSortValue`.
pub const fn key_sort_value(code: i32) -> i32 {
    match code {
        VC_CONTROL => -6,
        VC_ALT => -5,
        VC_SHIFT => -4,
        VC_META => -3,
        VC_ENTER => -2,
        VC_ESCAPE => -1,
        other => other,
    }
}

/// Whether two key-code lists represent the same shortcut combination regardless of order.
/// Mirrors Kotlin `List<KeyboardKey>.sameShortcutAs`.
pub fn same_shortcut_codes(a: &[i32], b: &[i32]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut left = a.to_vec();
    let mut right = b.to_vec();
    left.sort_unstable();
    right.sort_unstable();
    left == right
}

/// Returns the complete 81-key catalog for `platform` (matching Kotlin `MacKeyboardKeys`,
/// `WindowsKeyboardKeys`, and `LinuxKeyboardKeys`).
pub fn key_catalog(platform: ShortcutPlatform) -> Vec<ShortcutKeySpec> {
    match platform {
        ShortcutPlatform::Macos => macos_key_catalog(),
        ShortcutPlatform::Windows => windows_key_catalog(),
        ShortcutPlatform::Linux => linux_key_catalog(),
    }
}

/// Looks up a single [`ShortcutKeySpec`] by its persisted `VC_*` code on `platform`.
pub fn lookup_key(platform: ShortcutPlatform, code: i32) -> Option<ShortcutKeySpec> {
    key_catalog(platform).into_iter().find(|k| k.code == code)
}

/// Normalizes raw `VC_*` codes against `platform`'s catalog: drops unknown codes, deduplicates,
/// and sorts with [`key_sort_value`].
pub fn normalize_key_codes(platform: ShortcutPlatform, codes: &[i32]) -> Vec<ShortcutKeySpec> {
    let by_code: HashMap<i32, ShortcutKeySpec> = key_catalog(platform)
        .into_iter()
        .map(|spec| (spec.code, spec))
        .collect();
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    for &code in codes {
        if seen.insert(code)
            && let Some(spec) = by_code.get(&code)
        {
            keys.push(spec.clone());
        }
    }
    keys.sort_by_key(|k| key_sort_value(k.code));
    keys
}

/// Returns the default `shortcut-keys.properties` entries for `platform`, matching Kotlin's
/// `resources/shortcut_keys/{Macos,Windows,Linux}.properties`.
pub fn default_properties(platform: ShortcutPlatform) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let paste = match platform {
        ShortcutPlatform::Macos => format!("{VC_META}+{VC_V}"),
        ShortcutPlatform::Windows | ShortcutPlatform::Linux => format!("{VC_CONTROL}+{VC_V}"),
    };
    let show_paste_panel = match platform {
        ShortcutPlatform::Macos => format!("{VC_SHIFT}+{VC_META}+{VC_C}"),
        ShortcutPlatform::Windows | ShortcutPlatform::Linux => String::new(),
    };
    map.insert(ShortcutAction::Paste.as_key().into(), paste);
    map.insert(
        ShortcutAction::PastePlainText.as_key().into(),
        String::new(),
    );
    map.insert(
        ShortcutAction::PastePrimaryType.as_key().into(),
        String::new(),
    );
    map.insert(
        ShortcutAction::PasteLocalLast.as_key().into(),
        String::new(),
    );
    map.insert(
        ShortcutAction::PasteRemoteLast.as_key().into(),
        String::new(),
    );
    map.insert(
        ShortcutAction::ShowMain.as_key().into(),
        format!("{VC_SHIFT}+{VC_META}+{VC_COMMA}"),
    );
    map.insert(
        ShortcutAction::ShowSearch.as_key().into(),
        format!("{VC_SHIFT}+{VC_META}+{VC_SPACE}"),
    );
    map.insert(
        ShortcutAction::ShowPastePanel.as_key().into(),
        show_paste_panel,
    );
    map.insert(
        ShortcutAction::HideWindow.as_key().into(),
        VC_ESCAPE.to_string(),
    );
    map.insert(
        ShortcutAction::TogglePasteboardMonitoring.as_key().into(),
        String::new(),
    );
    map.insert(ShortcutAction::ToggleEncrypt.as_key().into(), String::new());
    map
}

/// Complete resolved shortcut map for all 11 known actions on a platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutKeysState {
    pub platform: ShortcutPlatform,
    pub bindings: BTreeMap<ShortcutAction, Vec<ShortcutKeySpec>>,
    /// Non-`paste` actions whose persisted binding collides with `paste` (e.g. from a hand-edited
    /// or stale `shortcut-keys.properties`). Runtime dispatch must ignore these (issue #4500).
    pub reserved_conflict_actions: HashSet<ShortcutAction>,
}

impl ShortcutKeysState {
    pub fn from_properties(
        platform: ShortcutPlatform,
        properties: &BTreeMap<String, String>,
    ) -> Self {
        let mut bindings = BTreeMap::new();
        for action in ShortcutAction::ALL {
            let raw = properties
                .get(action.as_key())
                .map(String::as_str)
                .unwrap_or("");
            let parsed_codes: Vec<i32> = raw
                .split('+')
                .filter(|part| !part.trim().is_empty())
                .filter_map(|part| part.trim().parse::<i32>().ok())
                .collect();
            let normalized = normalize_key_codes(platform, &parsed_codes);
            bindings.insert(action, normalized);
        }

        let paste_codes: Vec<i32> = bindings
            .get(&ShortcutAction::Paste)
            .map(|keys| keys.iter().map(|k| k.code).collect())
            .unwrap_or_default();

        let mut reserved_conflict_actions = HashSet::new();
        if !paste_codes.is_empty() {
            for (&action, keys) in &bindings {
                if action != ShortcutAction::Paste && !keys.is_empty() {
                    let codes: Vec<i32> = keys.iter().map(|k| k.code).collect();
                    if same_shortcut_codes(&codes, &paste_codes) {
                        reserved_conflict_actions.insert(action);
                    }
                }
            }
        }

        Self {
            platform,
            bindings,
            reserved_conflict_actions,
        }
    }

    pub fn defaults(platform: ShortcutPlatform) -> Self {
        Self::from_properties(platform, &default_properties(platform))
    }

    pub fn keys_for(&self, action: ShortcutAction) -> &[ShortcutKeySpec] {
        self.bindings.get(&action).map_or(&[], Vec::as_slice)
    }

    pub fn codes_for(&self, action: ShortcutAction) -> Vec<i32> {
        self.keys_for(action).iter().map(|k| k.code).collect()
    }
}

/// Result of attempting to update a single shortcut binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutUpdateOutcome {
    Updated {
        revision: u64,
        state: ShortcutKeysState,
    },
    ReservedForPaste,
    AlreadyAssigned {
        conflicting_action: ShortcutAction,
    },
}

/// Abstract persistence backend for shortcut properties.
pub trait ShortcutKeysStore: Send + Sync {
    fn load_or_initialize(
        &self,
        platform: ShortcutPlatform,
    ) -> io::Result<BTreeMap<String, String>>;

    fn save_action(
        &self,
        platform: ShortcutPlatform,
        action: ShortcutAction,
        codes: &[i32],
    ) -> io::Result<BTreeMap<String, String>>;
}

/// Kotlin-compatible `shortcut-keys.properties` implementation of [`ShortcutKeysStore`].
pub struct PropertiesShortcutKeysStore {
    persist: OneFilePersist,
    write_lock: Mutex<()>,
}

impl PropertiesShortcutKeysStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            persist: OneFilePersist::new(path),
            write_lock: Mutex::new(()),
        }
    }

    pub fn for_user_dir(user_dir: &Path) -> Self {
        Self::new(user_dir.join(SHORTCUT_KEYS_FILE_NAME))
    }

    pub fn path(&self) -> &Path {
        self.persist.path()
    }

    fn read_properties_unlocked(&self) -> io::Result<Option<BTreeMap<String, String>>> {
        if !self.persist.exists() {
            return Ok(None);
        }
        let bytes = fs::read(self.persist.path())?;
        let text = String::from_utf8_lossy(&bytes);
        Ok(Some(parse_java_properties(&text)))
    }

    fn write_properties_unlocked(&self, properties: &BTreeMap<String, String>) -> io::Result<()> {
        let serialized = format_java_properties(properties);
        self.persist.save_bytes(serialized.as_bytes())
    }
}

impl ShortcutKeysStore for PropertiesShortcutKeysStore {
    fn load_or_initialize(
        &self,
        platform: ShortcutPlatform,
    ) -> io::Result<BTreeMap<String, String>> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let defaults = default_properties(platform);
        match self.read_properties_unlocked()? {
            None => {
                self.write_properties_unlocked(&defaults)?;
                Ok(defaults)
            }
            Some(mut existing) => {
                let mut changed = false;
                for (k, v) in defaults {
                    if let std::collections::btree_map::Entry::Vacant(entry) = existing.entry(k) {
                        entry.insert(v);
                        changed = true;
                    }
                }
                if changed {
                    self.write_properties_unlocked(&existing)?;
                }
                Ok(existing)
            }
        }
    }

    fn save_action(
        &self,
        platform: ShortcutPlatform,
        action: ShortcutAction,
        codes: &[i32],
    ) -> io::Result<BTreeMap<String, String>> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let defaults = default_properties(platform);
        let mut properties = self.read_properties_unlocked()?.unwrap_or(defaults.clone());
        for (k, v) in defaults {
            properties.entry(k).or_insert(v);
        }
        let encoded = codes
            .iter()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join("+");
        properties.insert(action.as_key().to_owned(), encoded);
        self.write_properties_unlocked(&properties)?;
        Ok(properties)
    }
}

/// Observable in-process shortcut manager (mirroring Kotlin `DesktopShortcutKeys`).
pub struct ShortcutKeysManager {
    platform: ShortcutPlatform,
    store: Arc<dyn ShortcutKeysStore>,
    update_lock: Mutex<()>,
    tx: watch::Sender<(u64, ShortcutKeysState)>,
}

impl ShortcutKeysManager {
    pub fn new(platform: ShortcutPlatform, store: Arc<dyn ShortcutKeysStore>) -> Self {
        let initial = match store.load_or_initialize(platform) {
            Ok(props) => ShortcutKeysState::from_properties(platform, &props),
            Err(err) => {
                tracing::error!(%err, "Failed to load shortcut-keys.properties; falling back to defaults");
                ShortcutKeysState::defaults(platform)
            }
        };
        let (tx, _) = watch::channel((1, initial));
        Self {
            platform,
            store,
            update_lock: Mutex::new(()),
            tx,
        }
    }

    pub fn for_user_dir(user_dir: &Path) -> Self {
        Self::new(
            ShortcutPlatform::current(),
            Arc::new(PropertiesShortcutKeysStore::for_user_dir(user_dir)),
        )
    }

    pub fn for_user_dir_with_platform(user_dir: &Path, platform: ShortcutPlatform) -> Self {
        Self::new(
            platform,
            Arc::new(PropertiesShortcutKeysStore::for_user_dir(user_dir)),
        )
    }

    pub fn platform(&self) -> ShortcutPlatform {
        self.platform
    }

    pub fn key_catalog(&self) -> Vec<ShortcutKeySpec> {
        key_catalog(self.platform)
    }

    pub fn current(&self) -> ShortcutKeysState {
        self.tx.borrow().1.clone()
    }

    pub fn current_with_revision(&self) -> (u64, ShortcutKeysState) {
        self.tx.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<(u64, ShortcutKeysState)> {
        self.tx.subscribe()
    }

    /// Validates, persists, and publishes an update to `action`'s shortcut binding.
    pub fn update(
        &self,
        action: ShortcutAction,
        raw_codes: &[i32],
    ) -> io::Result<ShortcutUpdateOutcome> {
        let _guard = self
            .update_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let normalized = normalize_key_codes(self.platform, raw_codes);
        let new_codes: Vec<i32> = normalized.iter().map(|k| k.code).collect();

        let (current_rev, current_state) = self.tx.borrow().clone();

        // 1) System paste shortcut is reserved (issue #4500).
        let paste_codes = current_state.codes_for(ShortcutAction::Paste);
        if action != ShortcutAction::Paste
            && !new_codes.is_empty()
            && !paste_codes.is_empty()
            && same_shortcut_codes(&new_codes, &paste_codes)
        {
            return Ok(ShortcutUpdateOutcome::ReservedForPaste);
        }

        // 2) Duplicate binding check against all other actions.
        if !new_codes.is_empty() {
            for other in ShortcutAction::ALL {
                if other == action {
                    continue;
                }
                let other_codes = current_state.codes_for(other);
                if !other_codes.is_empty() && same_shortcut_codes(&new_codes, &other_codes) {
                    return Ok(ShortcutUpdateOutcome::AlreadyAssigned {
                        conflicting_action: other,
                    });
                }
            }
        }

        // 3) Never clear `paste` (matching Kotlin `if (name != PASTE || currentKeys.isNotEmpty())`).
        if action == ShortcutAction::Paste && new_codes.is_empty() {
            return Ok(ShortcutUpdateOutcome::Updated {
                revision: current_rev,
                state: current_state,
            });
        }

        let updated_props = self.store.save_action(self.platform, action, &new_codes)?;
        let updated_state = ShortcutKeysState::from_properties(self.platform, &updated_props);
        let next_rev = current_rev.saturating_add(1);
        self.tx.send_replace((next_rev, updated_state.clone()));
        Ok(ShortcutUpdateOutcome::Updated {
            revision: next_rev,
            state: updated_state,
        })
    }
}

/// Parses a Java `.properties` file (UTF-8), ignoring `#` and `!` comment lines and blank lines.
pub fn parse_java_properties(input: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in input.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        // Split on the first unescaped '=' or ':'.
        if let Some((key_part, val_part)) = split_property_line(trimmed) {
            let key = unescape_property_token(key_part.trim());
            let val = unescape_property_token(val_part.trim());
            if !key.is_empty() {
                map.insert(key, val);
            }
        }
    }
    map
}

fn split_property_line(line: &str) -> Option<(&str, &str)> {
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '=' || ch == ':' {
            return Some((&line[..idx], &line[idx + ch.len_utf8()..]));
        }
    }
    None
}

fn unescape_property_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => break,
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn escape_property_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for ch in key.chars() {
        match ch {
            '\\' | '=' | ':' | ' ' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn escape_property_value(val: &str) -> String {
    let mut out = String::with_capacity(val.len());
    for ch in val.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// Formats properties in deterministic sorted Java `.properties` format (UTF-8).
pub fn format_java_properties(properties: &BTreeMap<String, String>) -> String {
    let mut out = String::from("#CrossPaste Shortcut Keys\n");
    for (key, value) in properties {
        out.push_str(&escape_property_key(key));
        out.push('=');
        out.push_str(&escape_property_value(value));
        out.push('\n');
    }
    out
}

const fn key(code: i32, raw_code: u32, name: &'static str) -> ShortcutKeySpec {
    ShortcutKeySpec {
        code,
        raw_code,
        name,
        is_modifier: false,
    }
}

const fn modifier(code: i32, raw_code: u32, name: &'static str) -> ShortcutKeySpec {
    ShortcutKeySpec {
        code,
        raw_code,
        name,
        is_modifier: true,
    }
}

fn macos_key_catalog() -> Vec<ShortcutKeySpec> {
    vec![
        // Standard macOS kVK_Return (0x24) for Carbon RegisterEventHotKey / CGEvent.
        key(VC_ENTER, 0x24, "⏎"),
        key(VC_ESCAPE, 0x35, "Esc"),
        key(VC_DELETE, 0x75, "Delete"),
        key(VC_BACKSPACE, 0x33, "⌫"),
        key(VC_TAB, 0x30, "⇥"),
        key(VC_SPACE, 0x31, "Space"),
        key(VC_BACKQUOTE, 0x32, "`"),
        key(VC_UP, 0x7E, "↑"),
        key(VC_DOWN, 0x7D, "↓"),
        key(VC_LEFT, 0x7B, "←"),
        key(VC_RIGHT, 0x7C, "→"),
        modifier(VC_CONTROL, 0x3B, "⌃"),
        modifier(VC_ALT, 0x3A, "⌥"),
        modifier(VC_SHIFT, 0x38, "⇧"),
        modifier(VC_META, 0x37, "⌘"),
        key(VC_COMMA, 0x2B, ","),
        key(VC_PERIOD, 0x2F, "."),
        key(VC_SLASH, 0x2C, "/"),
        key(VC_SEMICOLON, 0x29, ";"),
        key(VC_QUOTE, 0x27, "'"),
        key(VC_OPEN_BRACKET, 0x21, "["),
        key(VC_CLOSE_BRACKET, 0x1E, "]"),
        key(VC_BACK_SLASH, 0x2A, "\\"),
        key(VC_EQUALS, 0x18, "="),
        key(VC_MINUS, 0x1B, "-"),
        key(VC_F1, 0x7A, "F1"),
        key(VC_F2, 0x78, "F2"),
        key(VC_F3, 0x63, "F3"),
        key(VC_F4, 0x76, "F4"),
        key(VC_F5, 0x60, "F5"),
        key(VC_F6, 0x61, "F6"),
        key(VC_F7, 0x62, "F7"),
        key(VC_F8, 0x64, "F8"),
        key(VC_F9, 0x65, "F9"),
        key(VC_F10, 0x6D, "F10"),
        key(VC_F11, 0x67, "F11"),
        key(VC_F12, 0x6F, "F12"),
        key(VC_F13, 0x69, "F13"),
        key(VC_F14, 0x6B, "F14"),
        key(VC_F15, 0x71, "F15"),
        key(VC_F16, 0x6A, "F16"),
        key(VC_F17, 0x40, "F17"),
        key(VC_F18, 0x4F, "F18"),
        key(VC_F19, 0x50, "F19"),
        key(VC_F20, 0x5A, "F20"),
        key(VC_1, 0x12, "1"),
        key(VC_2, 0x13, "2"),
        key(VC_3, 0x14, "3"),
        key(VC_4, 0x15, "4"),
        key(VC_5, 0x17, "5"),
        key(VC_6, 0x16, "6"),
        key(VC_7, 0x1A, "7"),
        key(VC_8, 0x1C, "8"),
        key(VC_9, 0x19, "9"),
        key(VC_0, 0x1D, "0"),
        key(VC_A, 0x00, "A"),
        key(VC_B, 0x0B, "B"),
        key(VC_C, 0x08, "C"),
        key(VC_D, 0x02, "D"),
        key(VC_E, 0x0E, "E"),
        key(VC_F, 0x03, "F"),
        key(VC_G, 0x05, "G"),
        key(VC_H, 0x04, "H"),
        key(VC_I, 0x22, "I"),
        key(VC_J, 0x26, "J"),
        key(VC_K, 0x28, "K"),
        key(VC_L, 0x25, "L"),
        key(VC_M, 0x2E, "M"),
        key(VC_N, 0x2D, "N"),
        key(VC_O, 0x1F, "O"),
        key(VC_P, 0x23, "P"),
        key(VC_Q, 0x0C, "Q"),
        key(VC_R, 0x0F, "R"),
        key(VC_S, 0x01, "S"),
        key(VC_T, 0x11, "T"),
        key(VC_U, 0x20, "U"),
        key(VC_V, 0x09, "V"),
        key(VC_W, 0x0D, "W"),
        key(VC_X, 0x07, "X"),
        key(VC_Y, 0x10, "Y"),
        key(VC_Z, 0x06, "Z"),
    ]
}

fn windows_key_catalog() -> Vec<ShortcutKeySpec> {
    vec![
        key(VC_ENTER, 0x0D, "Enter"),
        key(VC_ESCAPE, 0x1B, "Esc"),
        key(VC_DELETE, 0x2E, "Delete"),
        key(VC_BACKSPACE, 0x08, "⌫"),
        key(VC_TAB, 0x09, "Tab"),
        key(VC_SPACE, 0x20, "Space"),
        key(VC_BACKQUOTE, 0xC0, "`"),
        key(VC_UP, 0x26, "↑"),
        key(VC_DOWN, 0x28, "↓"),
        key(VC_LEFT, 0x25, "←"),
        key(VC_RIGHT, 0x27, "→"),
        modifier(VC_CONTROL, 0x11, "Ctrl"),
        modifier(VC_ALT, 0x12, "Alt"),
        modifier(VC_SHIFT, 0x10, "Shift"),
        modifier(VC_META, 0x5B, "Win"),
        key(VC_COMMA, 0xBC, ","),
        key(VC_PERIOD, 0xBE, "."),
        key(VC_SLASH, 0xBF, "/"),
        key(VC_SEMICOLON, 0xBA, ";"),
        key(VC_QUOTE, 0xDE, "'"),
        key(VC_OPEN_BRACKET, 0xDB, "["),
        key(VC_CLOSE_BRACKET, 0xDD, "]"),
        key(VC_BACK_SLASH, 0xDC, "\\"),
        key(VC_EQUALS, 0xBB, "="),
        key(VC_MINUS, 0xBD, "-"),
        key(VC_F1, 0x70, "F1"),
        key(VC_F2, 0x71, "F2"),
        key(VC_F3, 0x72, "F3"),
        key(VC_F4, 0x73, "F4"),
        key(VC_F5, 0x74, "F5"),
        key(VC_F6, 0x75, "F6"),
        key(VC_F7, 0x76, "F7"),
        key(VC_F8, 0x77, "F8"),
        key(VC_F9, 0x78, "F9"),
        key(VC_F10, 0x79, "F10"),
        key(VC_F11, 0x7A, "F11"),
        key(VC_F12, 0x7B, "F12"),
        key(VC_F13, 0x7C, "F13"),
        key(VC_F14, 0x7D, "F14"),
        key(VC_F15, 0x7E, "F15"),
        key(VC_F16, 0x7F, "F16"),
        key(VC_F17, 0x80, "F17"),
        key(VC_F18, 0x81, "F18"),
        key(VC_F19, 0x82, "F19"),
        key(VC_F20, 0x83, "F20"),
        key(VC_1, 0x31, "1"),
        key(VC_2, 0x32, "2"),
        key(VC_3, 0x33, "3"),
        key(VC_4, 0x34, "4"),
        key(VC_5, 0x35, "5"),
        key(VC_6, 0x36, "6"),
        key(VC_7, 0x37, "7"),
        key(VC_8, 0x38, "8"),
        key(VC_9, 0x39, "9"),
        key(VC_0, 0x30, "0"),
        key(VC_A, 0x41, "A"),
        key(VC_B, 0x42, "B"),
        key(VC_C, 0x43, "C"),
        key(VC_D, 0x44, "D"),
        key(VC_E, 0x45, "E"),
        key(VC_F, 0x46, "F"),
        key(VC_G, 0x47, "G"),
        key(VC_H, 0x48, "H"),
        key(VC_I, 0x49, "I"),
        key(VC_J, 0x4A, "J"),
        key(VC_K, 0x4B, "K"),
        key(VC_L, 0x4C, "L"),
        key(VC_M, 0x4D, "M"),
        key(VC_N, 0x4E, "N"),
        key(VC_O, 0x4F, "O"),
        key(VC_P, 0x50, "P"),
        key(VC_Q, 0x51, "Q"),
        key(VC_R, 0x52, "R"),
        key(VC_S, 0x53, "S"),
        key(VC_T, 0x54, "T"),
        key(VC_U, 0x55, "U"),
        key(VC_V, 0x56, "V"),
        key(VC_W, 0x57, "W"),
        key(VC_X, 0x58, "X"),
        key(VC_Y, 0x59, "Y"),
        key(VC_Z, 0x5A, "Z"),
    ]
}

fn linux_key_catalog() -> Vec<ShortcutKeySpec> {
    vec![
        key(VC_ENTER, 108, "Enter"),
        key(VC_ESCAPE, 9, "Esc"),
        key(VC_DELETE, 107, "Delete"),
        key(VC_BACKSPACE, 22, "⌫"),
        key(VC_TAB, 23, "Tab"),
        key(VC_SPACE, 65, "Space"),
        key(VC_BACKQUOTE, 49, "`"),
        key(VC_UP, 98, "↑"),
        key(VC_DOWN, 104, "↓"),
        key(VC_LEFT, 100, "←"),
        key(VC_RIGHT, 102, "→"),
        modifier(VC_CONTROL, 37, "Ctrl"),
        modifier(VC_ALT, 64, "Alt"),
        modifier(VC_SHIFT, 50, "Shift"),
        modifier(VC_META, 117, "Super"),
        key(VC_COMMA, 59, ","),
        key(VC_PERIOD, 60, "."),
        key(VC_SLASH, 61, "/"),
        key(VC_SEMICOLON, 47, ";"),
        key(VC_QUOTE, 48, "'"),
        key(VC_OPEN_BRACKET, 34, "["),
        key(VC_CLOSE_BRACKET, 35, "]"),
        key(VC_BACK_SLASH, 51, "\\"),
        key(VC_EQUALS, 21, "="),
        key(VC_MINUS, 20, "-"),
        key(VC_F1, 67, "F1"),
        key(VC_F2, 68, "F2"),
        key(VC_F3, 69, "F3"),
        key(VC_F4, 70, "F4"),
        key(VC_F5, 71, "F5"),
        key(VC_F6, 72, "F6"),
        key(VC_F7, 73, "F7"),
        key(VC_F8, 74, "F8"),
        key(VC_F9, 75, "F9"),
        key(VC_F10, 76, "F10"),
        key(VC_F11, 95, "F11"),
        key(VC_F12, 96, "F12"),
        key(VC_F13, 191, "F13"),
        key(VC_F14, 192, "F14"),
        key(VC_F15, 193, "F15"),
        key(VC_F16, 194, "F16"),
        key(VC_F17, 195, "F17"),
        key(VC_F18, 196, "F18"),
        key(VC_F19, 197, "F19"),
        key(VC_F20, 198, "F20"),
        key(VC_1, 10, "1"),
        key(VC_2, 11, "2"),
        key(VC_3, 12, "3"),
        key(VC_4, 13, "4"),
        key(VC_5, 14, "5"),
        key(VC_6, 15, "6"),
        key(VC_7, 16, "7"),
        key(VC_8, 17, "8"),
        key(VC_9, 18, "9"),
        key(VC_0, 19, "0"),
        key(VC_A, 38, "A"),
        key(VC_B, 56, "B"),
        key(VC_C, 54, "C"),
        key(VC_D, 40, "D"),
        key(VC_E, 26, "E"),
        key(VC_F, 41, "F"),
        key(VC_G, 42, "G"),
        key(VC_H, 43, "H"),
        key(VC_I, 31, "I"),
        key(VC_J, 44, "J"),
        key(VC_K, 45, "K"),
        key(VC_L, 46, "L"),
        key(VC_M, 58, "M"),
        key(VC_N, 57, "N"),
        key(VC_O, 32, "O"),
        key(VC_P, 33, "P"),
        key(VC_Q, 24, "Q"),
        key(VC_R, 27, "R"),
        key(VC_S, 39, "S"),
        key(VC_T, 28, "T"),
        key(VC_U, 30, "U"),
        key(VC_V, 55, "V"),
        key(VC_W, 25, "W"),
        key(VC_X, 53, "X"),
        key(VC_Y, 29, "Y"),
        key(VC_Z, 52, "Z"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_catalogs_cover_all_81_keys_with_unique_codes_per_platform() {
        for platform in [
            ShortcutPlatform::Macos,
            ShortcutPlatform::Windows,
            ShortcutPlatform::Linux,
        ] {
            let catalog = key_catalog(platform);
            assert_eq!(catalog.len(), 81, "expected 81 keys for {platform:?}");
            let unique_codes: HashSet<i32> = catalog.iter().map(|k| k.code).collect();
            assert_eq!(unique_codes.len(), 81);
            let modifiers: Vec<_> = catalog.iter().filter(|k| k.is_modifier).collect();
            assert_eq!(modifiers.len(), 4);
        }
    }

    #[test]
    fn initializes_missing_properties_file_with_kotlin_macos_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            ShortcutKeysManager::for_user_dir_with_platform(dir.path(), ShortcutPlatform::Macos);
        let state = manager.current();

        assert_eq!(state.codes_for(ShortcutAction::Paste), vec![VC_META, VC_V]);
        assert_eq!(
            state.codes_for(ShortcutAction::ShowMain),
            vec![VC_SHIFT, VC_META, VC_COMMA]
        );
        assert_eq!(
            state.codes_for(ShortcutAction::ShowSearch),
            vec![VC_SHIFT, VC_META, VC_SPACE]
        );
        assert_eq!(
            state.codes_for(ShortcutAction::ShowPastePanel),
            vec![VC_SHIFT, VC_META, VC_C]
        );
        assert_eq!(state.codes_for(ShortcutAction::HideWindow), vec![VC_ESCAPE]);
        assert!(state.codes_for(ShortcutAction::PastePlainText).is_empty());
        assert!(state.reserved_conflict_actions.is_empty());

        let on_disk = fs::read_to_string(dir.path().join(SHORTCUT_KEYS_FILE_NAME)).unwrap();
        let parsed = parse_java_properties(&on_disk);
        assert_eq!(parsed.get("paste").map(String::as_str), Some("3675+47"));
        assert_eq!(
            parsed.get("show_search").map(String::as_str),
            Some("42+3675+57")
        );
        assert_eq!(
            parsed.get("show_paste_panel").map(String::as_str),
            Some("42+3675+46")
        );
    }

    #[test]
    fn loads_real_kotlin_properties_file_preserving_legacy_keys_and_backfilling_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SHORTCUT_KEYS_FILE_NAME);
        fs::write(
            &path,
            "#Sat Nov 14 21:53:40 GMT+08:00 2026\n\
             hide_window=1\n\
             paste=3675+47\n\
             paste_local_last=42+3675+38\n\
             paste_plain_text=42+3675+20\n\
             show_search=42+3675+57\n\
             switch_encrypt=42+3675+12\n\
             switch_monitor_pasteboard=42+3675+13\n",
        )
        .unwrap();

        let manager =
            ShortcutKeysManager::for_user_dir_with_platform(dir.path(), ShortcutPlatform::Macos);
        let state = manager.current();

        assert_eq!(
            state
                .keys_for(ShortcutAction::PastePlainText)
                .iter()
                .map(|k| k.name)
                .collect::<Vec<_>>(),
            vec!["⇧", "⌘", "T"]
        );
        assert_eq!(
            state
                .keys_for(ShortcutAction::PasteLocalLast)
                .iter()
                .map(|k| k.name)
                .collect::<Vec<_>>(),
            vec!["⇧", "⌘", "L"]
        );
        // Backfilled from Macos defaults because it was absent in the file:
        assert_eq!(
            state
                .keys_for(ShortcutAction::ShowMain)
                .iter()
                .map(|k| k.name)
                .collect::<Vec<_>>(),
            vec!["⇧", "⌘", ","]
        );

        let on_disk = parse_java_properties(&fs::read_to_string(&path).unwrap());
        assert_eq!(
            on_disk.get("switch_encrypt").map(String::as_str),
            Some("42+3675+12")
        );
        assert_eq!(
            on_disk.get("switch_monitor_pasteboard").map(String::as_str),
            Some("42+3675+13")
        );
        assert_eq!(
            on_disk.get("show_main").map(String::as_str),
            Some("42+3675+51")
        );
    }

    #[test]
    fn update_enforces_reserved_paste_and_duplicate_conflicts_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let manager =
            ShortcutKeysManager::for_user_dir_with_platform(dir.path(), ShortcutPlatform::Macos);
        let rx = manager.subscribe();

        // Reserved Cmd+V conflict (regardless of key order).
        let reserved = manager
            .update(ShortcutAction::PastePlainText, &[VC_V, VC_META])
            .unwrap();
        assert_eq!(reserved, ShortcutUpdateOutcome::ReservedForPaste);

        // Duplicate binding with ShowSearch (Shift+Cmd+Space).
        let duplicate = manager
            .update(ShortcutAction::ShowMain, &[VC_SPACE, VC_META, VC_SHIFT])
            .unwrap();
        assert_eq!(
            duplicate,
            ShortcutUpdateOutcome::AlreadyAssigned {
                conflicting_action: ShortcutAction::ShowSearch
            }
        );

        // Valid update normalizes order to Ctrl -> Alt -> Shift -> Cmd -> Key.
        let updated = manager
            .update(
                ShortcutAction::PastePlainText,
                &[VC_T, VC_META, VC_ALT, VC_CONTROL],
            )
            .unwrap();
        match updated {
            ShortcutUpdateOutcome::Updated { revision, state } => {
                assert_eq!(revision, 2);
                assert_eq!(
                    state.codes_for(ShortcutAction::PastePlainText),
                    vec![VC_CONTROL, VC_ALT, VC_META, VC_T]
                );
            }
            other => panic!("expected Updated, got {other:?}"),
        }
        assert_eq!(rx.borrow().0, 2);

        // Clearing an editable action succeeds and persists empty value.
        let cleared = manager.update(ShortcutAction::PastePlainText, &[]).unwrap();
        match cleared {
            ShortcutUpdateOutcome::Updated { revision, state } => {
                assert_eq!(revision, 3);
                assert!(state.codes_for(ShortcutAction::PastePlainText).is_empty());
            }
            other => panic!("expected Updated, got {other:?}"),
        }

        // Clearing reserved `paste` is a no-op (never wipes system paste shortcut).
        let paste_clear = manager.update(ShortcutAction::Paste, &[]).unwrap();
        match paste_clear {
            ShortcutUpdateOutcome::Updated { state, .. } => {
                assert_eq!(state.codes_for(ShortcutAction::Paste), vec![VC_META, VC_V]);
            }
            other => panic!("expected Updated, got {other:?}"),
        }

        // Re-opening from disk reads the exact persisted values.
        let reloaded =
            ShortcutKeysManager::for_user_dir_with_platform(dir.path(), ShortcutPlatform::Macos);
        assert!(
            reloaded
                .current()
                .codes_for(ShortcutAction::PastePlainText)
                .is_empty()
        );
    }

    #[test]
    fn flags_hand_edited_reserved_paste_collision_at_load_time() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(SHORTCUT_KEYS_FILE_NAME),
            "paste=3675+47\npaste_plain_text=47+3675\n",
        )
        .unwrap();

        let manager =
            ShortcutKeysManager::for_user_dir_with_platform(dir.path(), ShortcutPlatform::Macos);
        let state = manager.current();
        assert!(
            state
                .reserved_conflict_actions
                .contains(&ShortcutAction::PastePlainText)
        );
        assert!(
            !state
                .reserved_conflict_actions
                .contains(&ShortcutAction::Paste)
        );
    }
}
