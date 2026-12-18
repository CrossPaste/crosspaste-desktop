use std::sync::Arc;

use crosspaste_ui_core as ui;

// MARK: - Global Shortcuts

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ShortcutAction {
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

impl From<ui::ShortcutAction> for ShortcutAction {
    fn from(action: ui::ShortcutAction) -> Self {
        match action {
            ui::ShortcutAction::Paste => Self::Paste,
            ui::ShortcutAction::PastePlainText => Self::PastePlainText,
            ui::ShortcutAction::PastePrimaryType => Self::PastePrimaryType,
            ui::ShortcutAction::PasteLocalLast => Self::PasteLocalLast,
            ui::ShortcutAction::PasteRemoteLast => Self::PasteRemoteLast,
            ui::ShortcutAction::ShowMain => Self::ShowMain,
            ui::ShortcutAction::ShowSearch => Self::ShowSearch,
            ui::ShortcutAction::ShowPastePanel => Self::ShowPastePanel,
            ui::ShortcutAction::HideWindow => Self::HideWindow,
            ui::ShortcutAction::TogglePasteboardMonitoring => Self::TogglePasteboardMonitoring,
            ui::ShortcutAction::ToggleEncrypt => Self::ToggleEncrypt,
        }
    }
}

impl From<ShortcutAction> for ui::ShortcutAction {
    fn from(action: ShortcutAction) -> Self {
        match action {
            ShortcutAction::Paste => Self::Paste,
            ShortcutAction::PastePlainText => Self::PastePlainText,
            ShortcutAction::PastePrimaryType => Self::PastePrimaryType,
            ShortcutAction::PasteLocalLast => Self::PasteLocalLast,
            ShortcutAction::PasteRemoteLast => Self::PasteRemoteLast,
            ShortcutAction::ShowMain => Self::ShowMain,
            ShortcutAction::ShowSearch => Self::ShowSearch,
            ShortcutAction::ShowPastePanel => Self::ShowPastePanel,
            ShortcutAction::HideWindow => Self::HideWindow,
            ShortcutAction::TogglePasteboardMonitoring => Self::TogglePasteboardMonitoring,
            ShortcutAction::ToggleEncrypt => Self::ToggleEncrypt,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShortcutPasteKind {
    PlainText,
    PrimaryType,
    LocalLast,
    RemoteLast,
}

impl From<ShortcutPasteKind> for ui::ShortcutPasteKind {
    fn from(kind: ShortcutPasteKind) -> Self {
        match kind {
            ShortcutPasteKind::PlainText => Self::PlainText,
            ShortcutPasteKind::PrimaryType => Self::PrimaryType,
            ShortcutPasteKind::LocalLast => Self::LocalLast,
            ShortcutPasteKind::RemoteLast => Self::RemoteLast,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShortcutKeyViewModel {
    pub code: i32,
    pub raw_code: u32,
    pub label: String,
    pub is_modifier: bool,
}

impl From<ui::ShortcutKeyViewModel> for ShortcutKeyViewModel {
    fn from(key: ui::ShortcutKeyViewModel) -> Self {
        Self {
            code: key.code,
            raw_code: key.raw_code,
            label: key.label,
            is_modifier: key.is_modifier,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShortcutBindingViewModel {
    pub action: ShortcutAction,
    pub keys: Vec<ShortcutKeyViewModel>,
    pub has_reserved_paste_conflict: bool,
}

impl From<ui::ShortcutBindingViewModel> for ShortcutBindingViewModel {
    fn from(binding: ui::ShortcutBindingViewModel) -> Self {
        Self {
            action: binding.action.into(),
            keys: binding.keys.into_iter().map(Into::into).collect(),
            has_reserved_paste_conflict: binding.has_reserved_paste_conflict,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShortcutsSnapshot {
    pub revision: u64,
    pub bindings: Vec<ShortcutBindingViewModel>,
}

impl From<ui::ShortcutsSnapshot> for ShortcutsSnapshot {
    fn from(snapshot: ui::ShortcutsSnapshot) -> Self {
        Self {
            revision: snapshot.revision,
            bindings: snapshot.bindings.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShortcutUpdateResult {
    Updated { snapshot: ShortcutsSnapshot },
    ReservedForPaste,
    AlreadyAssigned { conflicting_action: ShortcutAction },
}

impl From<ui::ShortcutUpdateResult> for ShortcutUpdateResult {
    fn from(result: ui::ShortcutUpdateResult) -> Self {
        match result {
            ui::ShortcutUpdateResult::Updated { snapshot } => Self::Updated {
                snapshot: snapshot.into(),
            },
            ui::ShortcutUpdateResult::ReservedForPaste => Self::ReservedForPaste,
            ui::ShortcutUpdateResult::AlreadyAssigned { conflicting_action } => {
                Self::AlreadyAssigned {
                    conflicting_action: conflicting_action.into(),
                }
            }
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait ShortcutsListener: Send + Sync {
    fn on_snapshot(&self, snapshot: ShortcutsSnapshot);
}

pub(crate) struct ShortcutsListenerBridge {
    pub(crate) foreign: Arc<dyn ShortcutsListener>,
}

impl ui::ShortcutsListener for ShortcutsListenerBridge {
    fn on_snapshot(&self, snapshot: ui::ShortcutsSnapshot) {
        self.foreign.on_snapshot(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct ShortcutsSubscriptionHandle {
    pub(crate) inner: ui::ShortcutsSubscriptionHandle,
}

#[uniffi::export]
impl ShortcutsSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }
}

#[uniffi::export]
pub fn shortcut_key_catalog() -> Vec<ShortcutKeyViewModel> {
    ui::current_platform_key_catalog()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn default_shortcuts_snapshot() -> ShortcutsSnapshot {
    ui::default_shortcuts_snapshot().into()
}
