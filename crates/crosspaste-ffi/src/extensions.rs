use crosspaste_ui_core as ui;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiValidatedManualProxy {
    pub host: String,
    pub port: String,
    pub port_num: u16,
}

impl From<ui::ValidatedManualProxy> for UiValidatedManualProxy {
    fn from(v: ui::ValidatedManualProxy) -> Self {
        Self {
            host: v.host,
            port: v.port,
            port_num: v.port_num,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiMainWindowDropDecision {
    None,
    SelectImportArchive { path: String },
    RejectImportDrop,
    ConsumePaste,
}

impl From<ui::MainWindowDropDecision> for UiMainWindowDropDecision {
    fn from(d: ui::MainWindowDropDecision) -> Self {
        match d {
            ui::MainWindowDropDecision::None => Self::None,
            ui::MainWindowDropDecision::SelectImportArchive { path } => {
                Self::SelectImportArchive { path }
            }
            ui::MainWindowDropDecision::RejectImportDrop => Self::RejectImportDrop,
            ui::MainWindowDropDecision::ConsumePaste => Self::ConsumePaste,
        }
    }
}

#[uniffi::export]
pub fn mcp_resolve_port(raw_port: u16) -> u16 {
    ui::mcp_resolve_port(raw_port)
}

#[uniffi::export]
pub fn mcp_endpoint_url(port: u16) -> String {
    ui::mcp_endpoint_url(port)
}

#[uniffi::export]
pub fn mcp_claude_command(port: u16) -> String {
    ui::mcp_claude_command(port)
}

#[uniffi::export]
pub fn mcp_parse_valid_port(raw: String) -> Option<u16> {
    ui::mcp_parse_valid_port(&raw)
}

#[uniffi::export]
pub fn normalize_proxy_type(raw: String) -> String {
    ui::normalize_proxy_type(&raw).to_owned()
}

#[uniffi::export]
pub fn validate_manual_proxy(raw_host: String, raw_port: String) -> Option<UiValidatedManualProxy> {
    ui::validate_manual_proxy(&raw_host, &raw_port).map(Into::into)
}

#[uniffi::export]
pub fn build_manual_proxy_url(
    proxy_type: String,
    raw_host: String,
    raw_port: String,
) -> Option<String> {
    ui::build_manual_proxy_url(&proxy_type, &raw_host, &raw_port)
}

#[uniffi::export]
pub fn encode_system_font_uri(family_name: String) -> String {
    ui::encode_system_font_uri(&family_name)
}

#[uniffi::export]
pub fn resolve_font_family_name(raw: String) -> Option<String> {
    ui::resolve_font_family_name(&raw)
}

#[uniffi::export]
pub fn font_display_name(raw: String, default_label: String) -> String {
    ui::font_display_name(&raw, &default_label)
}

#[uniffi::export]
pub fn is_supported_import_archive_path(path: String) -> bool {
    ui::is_supported_import_archive_path(&path)
}

#[uniffi::export]
pub fn normalize_external_url(raw_url: String) -> Option<String> {
    ui::normalize_external_url(&raw_url)
}

#[uniffi::export]
pub fn decide_main_window_drop(
    has_non_file_content: bool,
    file_paths: Vec<String>,
    single_file_is_regular: bool,
    on_import_page: bool,
    allow_import_outside_import_page: bool,
) -> UiMainWindowDropDecision {
    ui::decide_main_window_drop(
        has_non_file_content,
        &file_paths,
        single_file_is_regular,
        on_import_page,
        allow_import_outside_import_page,
    )
    .into()
}
