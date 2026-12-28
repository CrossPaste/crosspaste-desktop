//! Shortcuts, Extensions (Proxy, MCP, OCR, CLI Tool, Plugins),
//! Notification Center, ChangeLog, About, and Share pages for the GTK4 Main Window.

use std::cell::RefCell;
use std::rc::Rc;

use crosspaste_ui_core::{
    CROSSMOUSE_PLUGIN_ID, CliSymlinkState, CrossMousePromoKind, NotificationMessageType,
    OfficialPluginAction, OfficialPluginInstallPhase, OfficialPluginViewModel,
    PluginEnableApproval, PluginItemViewModel, SavedNotificationViewModel, SettingsPatch,
    SettingsSnapshot, ShortcutAction, ShortcutKeyViewModel, normalize_proxy_type,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::color::format_css_u32;
use crate::controllers::launch::format_trigger_command;
use crate::controllers::session::DisplayServer;
use crate::icons::CrossPasteIcon;
use crate::platform::wayland_shortcuts::WaylandShortcutBackend;
use crate::stores::plugins_store::{
    CliToolPresentation, McpExtensionConfig, format_plugin_metadata_line,
};
use crate::stores::settings_store::{
    ProxySettingsHelper, add_ocr_language, move_ocr_language, remove_ocr_language,
};
use crate::stores::shortcuts_store::{
    SHORTCUT_PASTE_ACTIONS, SHORTCUT_QUICK_ACTIONS, SHORTCUT_WINDOW_ACTIONS,
    is_valid_shortcut_combination,
};
use crate::ui::animated_logo::build_animated_crosspaste_logo;
use crate::ui::icons::icon_image;
use crate::ui::main_window::router::{CrossPasteWebUrl, MainWindowRoute};
use crate::ui::main_window::transfer_pages::build_inline_alert_card;
use crate::ui::main_window::widgets::{
    DIVIDER_INSET_NORMAL, SettingCounterHandle, SettingRowOptions, animated_segmented_control,
    apply_inline_css, icon_badge, keycap_row, keycap_row_with_error, row_divider, section_header,
    setting_counter_control, setting_list_item, setting_list_item_with_options,
    setting_section_card, wrap_centered_modal_card,
};
use crate::ui::main_window::{ActiveAppModal, MainWindowController};
use crate::ui::search::paste_card::sanitize_for_gtk_label;
use crosspaste_ui_core::{
    ChangelogInlineSegment, ChangelogLineKind, parse_changelog_inline, parse_changelog_line,
    select_changelog_entries,
};

mod account;
mod extensions;
mod info;
mod notifications;
mod plugins;
mod shortcuts;

pub use account::{
    ActiveAccountSignInModal, build_account_page, build_account_removed_notice_modal,
    build_account_sign_in_modal,
};
pub use extensions::{
    ActiveMcpPageHandle, build_cli_tool_page, build_extension_overview_page,
    build_mcp_settings_page, build_ocr_settings_page,
};
pub use info::{
    SHARE_COPY_BEFORE_OPEN_DELAY_MS, SharePlatform, build_about_page, build_changelog_page,
    build_share_page,
};
pub use notifications::{
    ActiveNotificationCenterHandle, build_clear_notifications_modal, build_notification_center_page,
};
pub use plugins::{
    build_crossmouse_devices_banner, build_crossmouse_promo_modal,
    build_enable_plugin_consent_modal, build_plugins_page, build_uninstall_official_plugin_modal,
};
pub use shortcuts::{
    ActiveSetShortcutModal, build_set_shortcut_modal, build_shortcuts_page,
    build_wayland_cli_shortcut_modal, capture_shortcut_keys, gdk_key_to_catalog_label,
};
