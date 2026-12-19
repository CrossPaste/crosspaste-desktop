use crosspaste_ui_core as ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UiSharePlatform {
    X,
    Weibo,
    Facebook,
    Reddit,
    LinkedIn,
    Telegram,
    Mail,
    Clipboard,
}

impl From<UiSharePlatform> for ui::SharePlatform {
    fn from(p: UiSharePlatform) -> Self {
        match p {
            UiSharePlatform::X => Self::X,
            UiSharePlatform::Weibo => Self::Weibo,
            UiSharePlatform::Facebook => Self::Facebook,
            UiSharePlatform::Reddit => Self::Reddit,
            UiSharePlatform::LinkedIn => Self::LinkedIn,
            UiSharePlatform::Telegram => Self::Telegram,
            UiSharePlatform::Mail => Self::Mail,
            UiSharePlatform::Clipboard => Self::Clipboard,
        }
    }
}

impl From<ui::SharePlatform> for UiSharePlatform {
    fn from(p: ui::SharePlatform) -> Self {
        match p {
            ui::SharePlatform::X => Self::X,
            ui::SharePlatform::Weibo => Self::Weibo,
            ui::SharePlatform::Facebook => Self::Facebook,
            ui::SharePlatform::Reddit => Self::Reddit,
            ui::SharePlatform::LinkedIn => Self::LinkedIn,
            ui::SharePlatform::Telegram => Self::Telegram,
            ui::SharePlatform::Mail => Self::Mail,
            ui::SharePlatform::Clipboard => Self::Clipboard,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiSharePlatformSpec {
    pub platform: UiSharePlatform,
    pub name: String,
    pub badge_background_argb: u32,
    pub icon_tint_argb: Option<u32>,
    pub copies_before_opening: bool,
    pub opens_external_target: bool,
}

impl From<ui::SharePlatformSpec> for UiSharePlatformSpec {
    fn from(s: ui::SharePlatformSpec) -> Self {
        Self {
            platform: s.platform.into(),
            name: s.name,
            badge_background_argb: s.badge_background_argb,
            icon_tint_argb: s.icon_tint_argb,
            copies_before_opening: s.copies_before_opening,
            opens_external_target: s.opens_external_target,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiSharePayload {
    pub title: String,
    pub content: String,
    pub share_url: String,
    pub share_text: String,
}

impl From<ui::SharePayload> for UiSharePayload {
    fn from(p: ui::SharePayload) -> Self {
        Self {
            title: p.title,
            content: p.content,
            share_url: p.share_url,
            share_text: p.share_text,
        }
    }
}

impl From<UiSharePayload> for ui::SharePayload {
    fn from(p: UiSharePayload) -> Self {
        Self {
            title: p.title,
            content: p.content,
            share_url: p.share_url,
            share_text: p.share_text,
        }
    }
}

#[uniffi::export]
pub fn encode_rfc3986_query_value(value: String) -> String {
    ui::encode_rfc3986_query_value(&value)
}

#[uniffi::export]
pub fn all_share_platform_specs() -> Vec<UiSharePlatformSpec> {
    ui::all_share_platform_specs()
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn share_platform_spec(platform: UiSharePlatform) -> UiSharePlatformSpec {
    ui::share_platform_spec(platform.into()).into()
}

#[uniffi::export]
pub fn build_share_payload(locale_code: String, title: String, content: String) -> UiSharePayload {
    ui::build_share_payload(&locale_code, &title, &content).into()
}

#[uniffi::export]
pub fn build_share_url(platform: UiSharePlatform, payload: UiSharePayload) -> Option<String> {
    let core_payload: ui::SharePayload = payload.into();
    ui::build_share_url(platform.into(), &core_payload)
}
