//! Main Window shell metrics, navigation router, locale-aware web URLs, and drag-drop
//! classification matching Kotlin Desktop 1:1.

use std::path::PathBuf;

use crosspaste_ui_core::layout_metrics as core_metrics;

use crate::layout_metrics::MonitorGeometry;

/// Exact 1:1 Main Window geometry constants matching Kotlin `DesktopAppSize.kt`,
/// `CrossPasteMainWindowContent.kt`, and `MainWindow.kt`.
pub struct MainWindowMetrics;

impl MainWindowMetrics {
    pub const DEFAULT_WIDTH: i32 = core_metrics::MAIN_WINDOW_DEFAULT_WIDTH as i32;
    pub const DEFAULT_HEIGHT: i32 = core_metrics::MAIN_WINDOW_DEFAULT_HEIGHT as i32;
    pub const SIDEBAR_WIDTH: i32 = core_metrics::MAIN_WINDOW_SIDEBAR_WIDTH as i32;
    pub const DIVIDER_WIDTH: i32 = core_metrics::MAIN_WINDOW_DIVIDER_WIDTH as i32;
    pub const CONTENT_WIDTH: i32 = core_metrics::MAIN_WINDOW_CONTENT_WIDTH as i32;
    pub const WINDOW_DECORATION_HEIGHT: i32 = core_metrics::MAIN_WINDOW_DECORATION_HEIGHT as i32;
    pub const CLAMP_MARGIN: i32 = core_metrics::MAIN_WINDOW_CLAMP_MARGIN as i32;
    pub const MIN_USABLE_HEIGHT_FOR_CLAMP: i32 =
        core_metrics::MAIN_WINDOW_MIN_USABLE_HEIGHT_FOR_CLAMP as i32;

    /// Clamps window height to `min(700, usable_height - 32)` when `usable_height >= 200`.
    /// Width stays fixed at `600` (the two-column layout does not reflow).
    pub fn clamped_logical_size(usable_height: i32) -> (i32, i32) {
        let size = core_metrics::main_window_clamped_logical_size(f64::from(usable_height));
        (size.width.round() as i32, size.height.round() as i32)
    }
}

/// Distinguishes local user opens from remote/system wakeups (such as `/sync/showPairingCode`
/// or incoming Pairing v3 acceptor sessions) so only local user gestures arm the Pairing v3
/// acceptance window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainWindowTrigger {
    User,
    System,
}

/// Routes rendered inside the `440 px` Main Window content pane, mirroring Kotlin `DesktopRoute.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MainWindowRoute {
    // Primary sidebar group
    Devices,
    PairingCode,
    Settings,
    Extension,

    // Secondary sidebar group
    ImportData,
    ExportData,
    ShortcutKeys,
    Share,
    About,
    ChangeLog,

    // Devices sub-pages
    LocalDeviceDetail,
    DeviceDetail,
    NearbyDeviceDetail,

    // Settings sub-pages
    AppearanceSettings,
    PasteboardSettings,
    SourceControl,
    NetworkSettings,
    StorageSettings,

    // Extension sub-pages
    McpSettings,
    OcrSettings,
    CliTool,
    Plugins,

    // Top bar utility routes
    NotificationCenter,
    Account,
}

impl MainWindowRoute {
    /// Fluent i18n key for the route title shown in `WindowDecoration`.
    pub const fn title_key(self) -> &'static str {
        match self {
            Self::Devices => "devices",
            Self::PairingCode => "pairing_code",
            Self::Settings => "settings",
            Self::Extension => "extension",
            Self::ImportData => "import",
            Self::ExportData => "export",
            Self::ShortcutKeys => "shortcut_keys",
            Self::Share => "share",
            Self::About => "about",
            Self::ChangeLog => "change_log",
            Self::LocalDeviceDetail => "current_device",
            Self::DeviceDetail => "device_detail",
            Self::NearbyDeviceDetail => "nearby_device_detail",
            Self::AppearanceSettings => "appearance_settings",
            Self::PasteboardSettings => "pasteboard_settings",
            Self::SourceControl => "source_control_settings",
            Self::NetworkSettings => "network_settings",
            Self::StorageSettings => "storage_settings",
            Self::McpSettings => "mcp_settings",
            Self::OcrSettings => "ocr_settings",
            Self::CliTool => "command_line",
            Self::Plugins => "plugins",
            Self::NotificationCenter => "notification_center",
            Self::Account => "account",
        }
    }

    /// Root sidebar destination highlighted for this route (mirrors Kotlin `getRootRouteName`).
    pub const fn sidebar_root(self) -> Self {
        match self {
            Self::LocalDeviceDetail | Self::DeviceDetail | Self::NearbyDeviceDetail => {
                Self::Devices
            }
            Self::AppearanceSettings
            | Self::PasteboardSettings
            | Self::SourceControl
            | Self::NetworkSettings
            | Self::StorageSettings => Self::Settings,
            Self::McpSettings | Self::OcrSettings | Self::CliTool | Self::Plugins => {
                Self::Extension
            }
            other => other,
        }
    }
}

/// One entry in the Main Window navigation back-stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainWindowRouteEntry {
    pub route: MainWindowRoute,
    pub parameter: Option<String>,
}

/// Navigation stack state for the Main Window content pane (mirrors Kotlin `NavigationManager`).
#[derive(Debug, Clone)]
pub struct MainWindowRouter {
    stack: Vec<MainWindowRouteEntry>,
}

impl Default for MainWindowRouter {
    fn default() -> Self {
        Self::new(MainWindowRoute::Devices)
    }
}

impl MainWindowRouter {
    pub fn new(initial: MainWindowRoute) -> Self {
        Self {
            stack: vec![MainWindowRouteEntry {
                route: initial,
                parameter: None,
            }],
        }
    }

    pub fn current(&self) -> &MainWindowRouteEntry {
        self.stack
            .last()
            .expect("MainWindowRouter stack is never empty")
    }

    pub fn current_route(&self) -> MainWindowRoute {
        self.current().route
    }

    pub fn current_parameter(&self) -> Option<&str> {
        self.current().parameter.as_deref()
    }

    pub fn can_navigate_back(&self) -> bool {
        self.stack.len() > 1
    }

    /// Sidebar destination highlighted for the active stack. Matches Kotlin `MainMenuView.kt`:
    /// when `NotificationCenter` or `Account` is on top of the stack, keep highlighting the
    /// previous route's sidebar root.
    pub fn highlighted_sidebar_root(&self) -> MainWindowRoute {
        if matches!(
            self.current_route(),
            MainWindowRoute::NotificationCenter | MainWindowRoute::Account
        ) && self.stack.len() >= 2
        {
            self.stack[self.stack.len() - 2].route.sidebar_root()
        } else {
            self.current_route().sidebar_root()
        }
    }

    /// Pushes a sub-route onto the back stack if it differs from the current top entry.
    /// Returns `true` when the active entry changed.
    pub fn navigate(&mut self, route: MainWindowRoute, parameter: Option<String>) -> bool {
        let next = MainWindowRouteEntry { route, parameter };
        if self.current() == &next {
            return false;
        }
        self.stack.push(next);
        true
    }

    /// Replaces the entire back stack with a single root entry.
    /// Returns `true` when the active entry changed.
    pub fn navigate_and_clear_stack(
        &mut self,
        route: MainWindowRoute,
        parameter: Option<String>,
    ) -> bool {
        let next = MainWindowRouteEntry { route, parameter };
        if self.stack.len() == 1 && self.stack[0] == next {
            return false;
        }
        self.stack.clear();
        self.stack.push(next);
        true
    }

    /// Pops the top route if possible. Returns `true` if navigation moved back.
    pub fn navigate_back(&mut self) -> bool {
        if self.stack.len() <= 1 {
            return false;
        }
        self.stack.pop();
        true
    }
}

/// Locale-aware CrossPaste website URL builder matching Kotlin `CrossPasteWebService.kt`.
pub struct CrossPasteWebUrl;

impl CrossPasteWebUrl {
    pub const HOME_URL: &'static str = core_metrics::CROSSPASTE_HOME_URL;
    pub const GITHUB_URL: &'static str = "https://github.com/CrossPaste";
    pub const TWITTER_URL: &'static str = "https://x.com/CrossPaste";
    pub const ISSUE_TRACKER_URL: &'static str =
        "https://github.com/CrossPaste/crosspaste-desktop/issues";
    pub const SUPPORT_EMAIL: &'static str = "support@crosspaste.com";

    /// Maps `zh` -> `/`, `ja` -> `/ja/`, `es` -> `/es/`, and all other locales to `/en/`.
    pub fn web_url(locale_code: &str, path: &str) -> String {
        core_metrics::crosspaste_web_url(locale_code, path)
    }

    pub fn tutorial_url(locale_code: &str) -> String {
        core_metrics::crosspaste_tutorial_url(locale_code)
    }

    pub fn faq_url(locale_code: &str) -> String {
        core_metrics::crosspaste_faq_url(locale_code)
    }

    pub fn download_url(locale_code: &str) -> String {
        core_metrics::crosspaste_download_url(locale_code)
    }

    pub fn cloud_subscription_url(locale_code: &str) -> Option<String> {
        core_metrics::crosspaste_cloud_subscription_url(locale_code)
    }

    pub fn support_mailto_url() -> String {
        format!("mailto:{}", Self::SUPPORT_EMAIL)
    }
}

/// Classified action for files dropped onto the Main Window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MainWindowDropAction {
    ImportSingle(PathBuf),
    RejectImport,
    SyncFiles(Vec<PathBuf>),
}

/// Classifies dropped file paths:
/// - On the Import page, only a single `.data` archive is accepted; multi-file or non-`.data`
///   drops are rejected rather than synced to clipboard history.
/// - On other pages, a single `.data` archive routes to import, while all other drops sync all
///   dropped file paths.
pub fn classify_dropped_paths(
    paths: Vec<PathBuf>,
    on_import_route: bool,
) -> Option<MainWindowDropAction> {
    let raw_paths: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    match crosspaste_ui_core::decide_main_window_drop(
        false,
        &raw_paths,
        true,
        on_import_route,
        true,
    ) {
        crosspaste_ui_core::MainWindowDropDecision::None => None,
        crosspaste_ui_core::MainWindowDropDecision::SelectImportArchive { .. } => paths
            .into_iter()
            .next()
            .map(MainWindowDropAction::ImportSingle),
        crosspaste_ui_core::MainWindowDropDecision::RejectImportDrop => {
            Some(MainWindowDropAction::RejectImport)
        }
        crosspaste_ui_core::MainWindowDropDecision::ConsumePaste => {
            Some(MainWindowDropAction::SyncFiles(paths))
        }
    }
}

/// Computes the usable logical height of `monitor`, intersecting with the X11 `_NET_WORKAREA`
/// rectangle (in X11 device pixels) when available so non-resizable windows never exceed the
/// monitor's workarea behind panels/taskbars.
pub fn effective_usable_logical_height(
    monitor: MonitorGeometry,
    x11_workarea_device: Option<(i32, i32, i32, i32)>,
) -> i32 {
    let scale = monitor.scale_factor.max(1);
    if let Some((wx, wy, ww, wh)) = x11_workarea_device
        && ww > 0
        && wh > 0
    {
        let (mx, my, mw, mh) = monitor.device_rect();
        let left = mx.max(wx);
        let top = my.max(wy);
        let right = mx.saturating_add(mw).min(wx.saturating_add(ww));
        let bottom = my.saturating_add(mh).min(wy.saturating_add(wh));
        if right > left && bottom > top {
            return (bottom - top) / scale;
        }
    }
    monitor.height
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_window_metrics_clamp_height_while_keeping_600_width() {
        assert_eq!(MainWindowMetrics::clamped_logical_size(1080), (600, 700));
        assert_eq!(MainWindowMetrics::clamped_logical_size(700), (600, 668));
        assert_eq!(MainWindowMetrics::clamped_logical_size(500), (600, 468));
        assert_eq!(MainWindowMetrics::clamped_logical_size(210), (600, 200));
        assert_eq!(MainWindowMetrics::clamped_logical_size(150), (600, 700));
        assert_eq!(
            MainWindowMetrics::SIDEBAR_WIDTH
                + MainWindowMetrics::DIVIDER_WIDTH
                + MainWindowMetrics::CONTENT_WIDTH,
            600
        );
    }

    #[test]
    fn router_preserves_sidebar_root_for_subpages_and_notification_center() {
        let mut router = MainWindowRouter::new(MainWindowRoute::Devices);
        assert!(!router.can_navigate_back());
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Devices);

        assert!(router.navigate(MainWindowRoute::DeviceDetail, Some("dev-1".into())));
        assert!(router.can_navigate_back());
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Devices);

        assert!(router.navigate(MainWindowRoute::NotificationCenter, None));
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Devices);

        assert!(router.navigate_back());
        assert_eq!(router.current_route(), MainWindowRoute::DeviceDetail);

        assert!(router.navigate_and_clear_stack(MainWindowRoute::Settings, None));
        assert!(!router.can_navigate_back());
        assert!(router.navigate(MainWindowRoute::SourceControl, None));
        assert_eq!(router.highlighted_sidebar_root(), MainWindowRoute::Settings);

        assert!(router.navigate_and_clear_stack(MainWindowRoute::Extension, None));
        assert!(router.navigate(MainWindowRoute::Plugins, None));
        assert_eq!(
            router.highlighted_sidebar_root(),
            MainWindowRoute::Extension
        );
    }

    #[test]
    fn locale_aware_crosspaste_urls_match_kotlin() {
        assert_eq!(
            CrossPasteWebUrl::tutorial_url("zh"),
            "https://crosspaste.com/tutorial/pasteboard"
        );
        assert_eq!(
            CrossPasteWebUrl::faq_url("ja"),
            "https://crosspaste.com/ja/FAQ"
        );
        assert_eq!(
            CrossPasteWebUrl::download_url("es"),
            "https://crosspaste.com/es/download"
        );
        assert_eq!(CrossPasteWebUrl::cloud_subscription_url("zh"), None);
        assert_eq!(CrossPasteWebUrl::cloud_subscription_url("en"), None);
        assert_eq!(
            CrossPasteWebUrl::web_url("en", ""),
            "https://crosspaste.com/en/"
        );
        assert_eq!(
            CrossPasteWebUrl::web_url("fr", "FAQ"),
            "https://crosspaste.com/en/FAQ"
        );
    }

    #[test]
    fn classify_dropped_paths_handles_import_rejection_and_multifile_sync() {
        assert_eq!(classify_dropped_paths(vec![], false), None);

        let single_data = vec![PathBuf::from("/tmp/backup.data")];
        assert_eq!(
            classify_dropped_paths(single_data.clone(), false),
            Some(MainWindowDropAction::ImportSingle(PathBuf::from(
                "/tmp/backup.data"
            )))
        );
        assert_eq!(
            classify_dropped_paths(single_data, true),
            Some(MainWindowDropAction::ImportSingle(PathBuf::from(
                "/tmp/backup.data"
            )))
        );

        let two_files = vec![PathBuf::from("/tmp/a.txt"), PathBuf::from("/tmp/b.png")];
        assert_eq!(
            classify_dropped_paths(two_files.clone(), false),
            Some(MainWindowDropAction::SyncFiles(two_files.clone()))
        );
        // On ImportData page, dropping multiple files or non-.data files must reject rather than sync.
        assert_eq!(
            classify_dropped_paths(two_files, true),
            Some(MainWindowDropAction::RejectImport)
        );
        let two_archives = vec![PathBuf::from("/tmp/1.data"), PathBuf::from("/tmp/2.data")];
        assert_eq!(
            classify_dropped_paths(two_archives, true),
            Some(MainWindowDropAction::RejectImport)
        );
        let single_txt = vec![PathBuf::from("/tmp/notes.txt")];
        assert_eq!(
            classify_dropped_paths(single_txt, true),
            Some(MainWindowDropAction::RejectImport)
        );
    }

    #[test]
    fn effective_usable_logical_height_respects_x11_workarea_and_hidpi() {
        let mon = MonitorGeometry {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            scale_factor: 1,
        };
        // Openbox 1280x640 workarea leaves 640 usable height -> clamped to 608 (<= 640).
        let usable = effective_usable_logical_height(mon, Some((0, 0, 1280, 640)));
        assert_eq!(usable, 640);
        assert_eq!(MainWindowMetrics::clamped_logical_size(usable), (600, 608));

        // HiDPI 2x monitor (2560x1600 device, 1280x800 logical) with 120px device panel -> 740 logical.
        let hidpi = MonitorGeometry {
            x: 0,
            y: 0,
            width: 1280,
            height: 800,
            scale_factor: 2,
        };
        assert_eq!(
            effective_usable_logical_height(hidpi, Some((0, 0, 2560, 1480))),
            740
        );
        assert_eq!(effective_usable_logical_height(mon, None), 720);
    }
}
