use crosspaste_ui_core as ui;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ChangelogEntry {
    pub version: String,
    pub date: String,
    pub body: Vec<String>,
}

impl From<ui::ChangelogEntry> for ChangelogEntry {
    fn from(e: ui::ChangelogEntry) -> Self {
        Self {
            version: e.version,
            date: e.date,
            body: e.body,
        }
    }
}

impl From<ChangelogEntry> for ui::ChangelogEntry {
    fn from(e: ChangelogEntry) -> Self {
        Self {
            version: e.version,
            date: e.date,
            body: e.body,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UpdateEndpoints {
    pub metadata_properties_url: String,
    pub version_api_url: String,
    pub releases_url: String,
    pub macos_appcast_url: String,
    pub windows_appcast_url: String,
    pub microsoft_store_uri: String,
}

impl From<ui::UpdateEndpoints> for UpdateEndpoints {
    fn from(e: ui::UpdateEndpoints) -> Self {
        Self {
            metadata_properties_url: e.metadata_properties_url,
            version_api_url: e.version_api_url,
            releases_url: e.releases_url,
            macos_appcast_url: e.macos_appcast_url,
            windows_appcast_url: e.windows_appcast_url,
            microsoft_store_uri: e.microsoft_store_uri,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UpdateCheckEvaluation {
    pub has_update: bool,
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub release_url: String,
}

impl From<ui::UpdateCheckEvaluation> for UpdateCheckEvaluation {
    fn from(e: ui::UpdateCheckEvaluation) -> Self {
        Self {
            has_update: e.has_update,
            current_version: e.current_version,
            latest_version: e.latest_version,
            latest_tag: e.latest_tag,
            release_url: e.release_url,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CliSymlinkState {
    Probing,
    BinaryMissing,
    ExternallyManaged,
    Translocated,
    Installed,
    NotInstalled,
    NeedsRepair,
    Conflict,
}

impl From<ui::CliSymlinkState> for CliSymlinkState {
    fn from(s: ui::CliSymlinkState) -> Self {
        match s {
            ui::CliSymlinkState::Probing => Self::Probing,
            ui::CliSymlinkState::BinaryMissing => Self::BinaryMissing,
            ui::CliSymlinkState::ExternallyManaged => Self::ExternallyManaged,
            ui::CliSymlinkState::Translocated => Self::Translocated,
            ui::CliSymlinkState::Installed => Self::Installed,
            ui::CliSymlinkState::NotInstalled => Self::NotInstalled,
            ui::CliSymlinkState::NeedsRepair => Self::NeedsRepair,
            ui::CliSymlinkState::Conflict => Self::Conflict,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CliInstallResult {
    Success,
    Cancelled,
    Failure,
}

impl From<ui::CliInstallResult> for CliInstallResult {
    fn from(r: ui::CliInstallResult) -> Self {
        match r {
            ui::CliInstallResult::Success => Self::Success,
            ui::CliInstallResult::Cancelled => Self::Cancelled,
            ui::CliInstallResult::Failure => Self::Failure,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShellAvailability {
    pub shell: String,
    pub resolved_path: Option<String>,
    pub available: bool,
}

impl From<ui::ShellAvailability> for ShellAvailability {
    fn from(s: ui::ShellAvailability) -> Self {
        Self {
            shell: s.shell,
            resolved_path: s.resolved_path,
            available: s.available,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CliToolStatus {
    pub state: CliSymlinkState,
    pub command_name: String,
    pub binary_path: Option<String>,
    pub link_path: String,
    pub shells: Vec<ShellAvailability>,
}

impl From<ui::CliToolStatus> for CliToolStatus {
    fn from(s: ui::CliToolStatus) -> Self {
        Self {
            state: s.state.into(),
            command_name: s.command_name,
            binary_path: s.binary_path,
            link_path: s.link_path,
            shells: s.shells.into_iter().map(Into::into).collect(),
        }
    }
}

#[uniffi::export]
pub fn load_changelog_entries_for_locale(locale: String) -> Vec<ChangelogEntry> {
    ui::load_changelog_entries(&locale)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn update_endpoints() -> UpdateEndpoints {
    ui::UpdateEndpoints::default().into()
}

#[uniffi::export]
pub fn evaluate_update_metadata_properties(
    current_version: String,
    body: String,
) -> Option<UpdateCheckEvaluation> {
    ui::parse_metadata_properties(&body)
        .map(|meta| ui::evaluate_release_metadata(&current_version, &meta).into())
}

#[uniffi::export]
pub fn evaluate_update_version_json(
    current_version: String,
    body: String,
) -> Option<UpdateCheckEvaluation> {
    ui::parse_desktop_version_json(&body)
        .map(|meta| ui::evaluate_release_metadata(&current_version, &meta).into())
}

#[uniffi::export]
pub fn inspect_cli_tool(probe_shells: bool) -> CliToolStatus {
    ui::inspect_cli_tool(probe_shells).into()
}

#[uniffi::export]
pub fn install_cli_tool() -> CliInstallResult {
    ui::install_cli_tool().into()
}

// MARK: - Changelog Inline & Structural Parsing

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiChangelogInlineSegment {
    Text { value: String },
    Bold { value: String },
    Link { url: String, display: String },
}

impl From<ui::ChangelogInlineSegment> for UiChangelogInlineSegment {
    fn from(segment: ui::ChangelogInlineSegment) -> Self {
        match segment {
            ui::ChangelogInlineSegment::Text { value } => Self::Text { value },
            ui::ChangelogInlineSegment::Bold { value } => Self::Bold { value },
            ui::ChangelogInlineSegment::Link { url, display } => Self::Link { url, display },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum UiChangelogLineKind {
    Blank,
    Heading { text: String },
    Bullet { text: String },
    Body { text: String },
}

impl From<ui::ChangelogLineKind> for UiChangelogLineKind {
    fn from(kind: ui::ChangelogLineKind) -> Self {
        match kind {
            ui::ChangelogLineKind::Blank => Self::Blank,
            ui::ChangelogLineKind::Heading { text } => Self::Heading { text },
            ui::ChangelogLineKind::Bullet { text } => Self::Bullet { text },
            ui::ChangelogLineKind::Body { text } => Self::Body { text },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UiChangelogEntrySelection {
    pub primary: Option<ChangelogEntry>,
    pub remaining: Vec<ChangelogEntry>,
}

impl From<ui::ChangelogEntrySelection> for UiChangelogEntrySelection {
    fn from(selection: ui::ChangelogEntrySelection) -> Self {
        Self {
            primary: selection.primary.map(Into::into),
            remaining: selection.remaining.into_iter().map(Into::into).collect(),
        }
    }
}

#[uniffi::export]
pub fn parse_changelog_inline(text: String) -> Vec<UiChangelogInlineSegment> {
    ui::parse_changelog_inline(&text)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn parse_changelog_line(line: String) -> UiChangelogLineKind {
    ui::parse_changelog_line(&line).into()
}

#[uniffi::export]
pub fn select_changelog_entries(
    entries: Vec<ChangelogEntry>,
    current_version: String,
) -> UiChangelogEntrySelection {
    let core_entries: Vec<ui::ChangelogEntry> = entries.into_iter().map(Into::into).collect();
    ui::select_changelog_entries(&core_entries, &current_version).into()
}
