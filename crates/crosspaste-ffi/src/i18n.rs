use std::sync::Arc;

use crosspaste_ui_core as ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LayoutDirection {
    LeftToRight,
    RightToLeft,
}

impl From<ui::LayoutDirection> for LayoutDirection {
    fn from(direction: ui::LayoutDirection) -> Self {
        match direction {
            ui::LayoutDirection::LeftToRight => Self::LeftToRight,
            ui::LayoutDirection::RightToLeft => Self::RightToLeft,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LocaleInfo {
    pub code: String,
    pub legacy_code: String,
    pub display_name: String,
    pub layout_direction: LayoutDirection,
}

impl From<ui::LocaleInfo> for LocaleInfo {
    fn from(info: ui::LocaleInfo) -> Self {
        Self {
            code: info.code,
            legacy_code: info.legacy_code,
            display_name: info.display_name,
            layout_direction: info.layout_direction.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LocaleSnapshot {
    pub locale: String,
    pub legacy_code: String,
    pub display_name: String,
    pub layout_direction: LayoutDirection,
    pub revision: u64,
}

impl From<ui::LocaleSnapshot> for LocaleSnapshot {
    fn from(snapshot: ui::LocaleSnapshot) -> Self {
        Self {
            locale: snapshot.locale,
            legacy_code: snapshot.legacy_code,
            display_name: snapshot.display_name,
            layout_direction: snapshot.layout_direction.into(),
            revision: snapshot.revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TextArg {
    pub name: String,
    pub value: String,
}

impl From<TextArg> for ui::TextArg {
    fn from(arg: TextArg) -> Self {
        Self {
            name: arg.name,
            value: arg.value,
        }
    }
}

#[uniffi::export(with_foreign)]
pub trait LocaleListener: Send + Sync {
    fn on_locale_changed(&self, snapshot: LocaleSnapshot);
}

pub(crate) struct LocaleListenerBridge {
    pub(crate) foreign: Arc<dyn LocaleListener>,
}

impl ui::LocaleListener for LocaleListenerBridge {
    fn on_locale_changed(&self, snapshot: ui::LocaleSnapshot) {
        self.foreign.on_locale_changed(snapshot.into());
    }
}

#[derive(uniffi::Object)]
pub struct LocaleSubscriptionHandle {
    pub(crate) inner: ui::LocaleSubscriptionHandle,
}

#[uniffi::export]
impl LocaleSubscriptionHandle {
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

#[uniffi::export]
pub fn supported_locales() -> Vec<LocaleInfo> {
    ui::supported_locales()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn translate_for_locale(locale: String, key: String, args: Vec<TextArg>) -> String {
    let core_args: Vec<ui::TextArg> = args.into_iter().map(Into::into).collect();
    ui::translate_for_locale(&locale, &key, &core_args)
}
