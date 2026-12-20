//! Unified pre-read clipboard capture decision engine, conflict rules, and password-manager hints.
//!
//! Port of Kotlin `ClipboardCapturePolicy.kt`, `ClipboardConflictRule.kt`, and
//! `PasswordManagerHints.kt`, shared by macOS, Windows, and Linux pasteboard services.
//!
//! Evaluation order is invariant across platforms:
//! 1. **Conflict rules** (all lock-free format checks): immediately drop self-origin writes, or
//!    pick up an authoritative capture action (`source_override` + [`ClipboardSyncPolicy`]).
//! 2. **Source resolution & exclusion**: resolves
//!    `source_override.or_else(explicit_source).or_else(fallback_source)` and checks
//!    `source_exclusion` **before** [`PasswordManagerHints`] DWORD reads so excluded Windows apps
//!    never have `OpenClipboard` called for `CanIncludeInClipboardHistory`.
//! 3. **Password-manager hints**: drop concealed/transient secrets on all platforms.
//! 4. **Conflict notifiers** (e.g. Universal Clipboard notice) and [`PasteSourceContext`] assembly.

use std::collections::HashSet;
use std::future::Future;

use crosspaste_platform::pasteboard::{ActiveApp, PasteboardChange, RemoteSource};

pub use crosspaste_platform::pasteboard::markers::{
    APPLE_UNIVERSAL_CLIPBOARD_TYPE, APPLE_XCODE_SYNC_TYPE, LINUX_CROSSPASTE_ORIGIN_MIME,
    LINUX_PASSWORD_MANAGER_HINT, MACOS_CONCEALED_TYPES, MACOS_CROSSPASTE_TYPE,
    MACOS_PASTEBOARD_SOURCE_TYPE, RUSTDESK_OWNER_FORMAT, WINDOWS_CAN_INCLUDE_IN_HISTORY,
    WINDOWS_CLIPBOARD_VIEWER_IGNORE, WINDOWS_CROSSPASTE_FORMAT, WINDOWS_EXCLUDE_FROM_MONITORING,
};

use super::PasteSourceContext;

pub const CROSSPASTE_ORIGIN_ID: &str = "crosspaste_origin";
pub const RUSTDESK_ID: &str = "rustdesk";
pub const APPLE_UNIVERSAL_CLIPBOARD_ID: &str = "apple_universal_clipboard";
pub const APPLE_XCODE_SYNC_ID: &str = "apple_xcode_sync";
pub const RUSTDESK_SOURCE: &str = "RustDesk";

/// Platform-independent metadata probed lock-free from the system clipboard before reading its
/// payload (Kotlin `ClipboardMetadata`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardMetadata {
    /// Raw clipboard format/type identifiers (macOS UTI types, Linux MIME types / X11 `TARGETS`,
    /// or Windows lock-free available registered format names).
    pub types: HashSet<String>,
    /// Legacy/direct self-origin flag set by platform adapters or test fakes.
    pub from_crosspaste: bool,
    /// Legacy/direct Apple remote clipboard source set by platform adapters or test fakes.
    pub remote: RemoteSource,
    /// Legacy/direct lock-free concealed hint set by platform adapters or test fakes.
    pub concealed: bool,
}

impl Default for ClipboardMetadata {
    fn default() -> Self {
        Self {
            types: HashSet::new(),
            from_crosspaste: false,
            remote: RemoteSource::Local,
            concealed: false,
        }
    }
}

impl ClipboardMetadata {
    pub fn from_change(change: &PasteboardChange) -> Self {
        Self {
            types: change.types.iter().cloned().collect(),
            from_crosspaste: change.from_crosspaste,
            remote: change.remote,
            concealed: change.concealed,
        }
    }

    pub fn from_types<I, S>(types: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            types: types.into_iter().map(Into::into).collect(),
            from_crosspaste: false,
            remote: RemoteSource::Local,
            concealed: false,
        }
    }

    pub fn has_format(&self, name: &str) -> bool {
        self.types.contains(name)
    }

    pub fn has_any_format(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.has_format(name))
    }

    /// Returns `true` when the clipboard advertises a platform explicit-source metadata marker
    /// (for example macOS `org.nspasteboard.source`) that can resolve the writing application
    /// without querying the frontmost window.
    pub fn has_explicit_source_hint(&self) -> bool {
        self.has_format(MACOS_PASTEBOARD_SOURCE_TYPE)
    }
}

/// Outbound sync policy for a clipboard item captured on this device (Kotlin `ClipboardSyncPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardSyncPolicy {
    /// Normal local copy: push live to all paired peers.
    SyncAll,
    /// Apple Universal Clipboard or Xcode Device Sync: keep local (`remote = false`) and push
    /// live only to non-Apple paired peers so we do not loop back through Apple's channel.
    SkipApplePlatforms,
    /// OS-agnostic external sync channel (e.g. RustDesk): keep in local history and suppress
    /// live outbound sync (`remote = true`, empty target set).
    LocalOnly,
}

impl ClipboardSyncPolicy {
    pub fn to_paste_source_context(
        self,
        source: Option<String>,
        non_apple_sync_targets: impl FnOnce() -> HashSet<String>,
    ) -> PasteSourceContext {
        match self {
            Self::SyncAll => PasteSourceContext {
                source,
                remote: false,
                target_app_instance_ids: None,
                drag_and_drop: false,
            },
            Self::SkipApplePlatforms => PasteSourceContext {
                source,
                remote: false,
                target_app_instance_ids: Some(non_apple_sync_targets()),
                drag_and_drop: false,
            },
            Self::LocalOnly => PasteSourceContext {
                source,
                remote: true,
                target_app_instance_ids: Some(HashSet::new()),
                drag_and_drop: false,
            },
        }
    }
}

/// Action taken when a conflict rule matches a clipboard change (Kotlin `ClipboardConflictAction`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardConflictAction {
    /// Drop immediately before resolving source or reading clipboard contents.
    Ignore { reason: String },
    /// Proceed to source resolution, exclusion check, and capture under `sync_policy`.
    Capture {
        source_override: Option<String>,
        sync_policy: ClipboardSyncPolicy,
    },
}

/// Declarative rule that classifies a clipboard write from its [`ClipboardMetadata`] before any
/// payload is read (Kotlin `FormatConflictRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatConflictRule {
    pub id: String,
    pub marker_formats: Vec<String>,
    pub action: ClipboardConflictAction,
}

impl FormatConflictRule {
    pub fn new(
        id: impl Into<String>,
        marker_formats: &[&str],
        action: ClipboardConflictAction,
    ) -> Self {
        Self {
            id: id.into(),
            marker_formats: marker_formats.iter().map(|s| (*s).to_owned()).collect(),
            action,
        }
    }

    pub fn match_metadata(&self, metadata: &ClipboardMetadata) -> Option<ClipboardConflictAction> {
        if self
            .marker_formats
            .iter()
            .any(|name| metadata.has_format(name))
        {
            Some(self.action.clone())
        } else {
            None
        }
    }
}

/// Built-in conflict rules in Kotlin's exact evaluation order:
/// 1. Self-origin markers (`com.crosspaste`, `application/x-crosspaste-origin`, `CrossPaste`)
/// 2. RustDesk (`dyn.com.rustdesk.owner` -> source `"RustDesk"`, `LocalOnly`)
/// 3. Apple Universal Clipboard (`com.apple.is-remote-clipboard` -> `SkipApplePlatforms`)
/// 4. Apple Xcode Sync (`com.apple.coredevice.dtpasteboardd.sync` -> `SkipApplePlatforms`)
pub fn default_conflict_rules() -> Vec<FormatConflictRule> {
    vec![
        FormatConflictRule::new(
            CROSSPASTE_ORIGIN_ID,
            &[
                MACOS_CROSSPASTE_TYPE,
                LINUX_CROSSPASTE_ORIGIN_MIME,
                WINDOWS_CROSSPASTE_FORMAT,
            ],
            ClipboardConflictAction::Ignore {
                reason: CROSSPASTE_ORIGIN_ID.to_owned(),
            },
        ),
        FormatConflictRule::new(
            RUSTDESK_ID,
            &[RUSTDESK_OWNER_FORMAT],
            ClipboardConflictAction::Capture {
                source_override: Some(RUSTDESK_SOURCE.to_owned()),
                sync_policy: ClipboardSyncPolicy::LocalOnly,
            },
        ),
        FormatConflictRule::new(
            APPLE_UNIVERSAL_CLIPBOARD_ID,
            &[APPLE_UNIVERSAL_CLIPBOARD_TYPE],
            ClipboardConflictAction::Capture {
                source_override: None,
                sync_policy: ClipboardSyncPolicy::SkipApplePlatforms,
            },
        ),
        FormatConflictRule::new(
            APPLE_XCODE_SYNC_ID,
            &[APPLE_XCODE_SYNC_TYPE],
            ClipboardConflictAction::Capture {
                source_override: None,
                sync_policy: ClipboardSyncPolicy::SkipApplePlatforms,
            },
        ),
    ]
}

/// Result of evaluating a clipboard change against [`ClipboardCapturePolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardCaptureDecision {
    /// Do not read or persist the clipboard contents.
    Ignore { reason: String },
    /// Proceed to read the clipboard and consume it with `source_context`.
    Capture {
        source_context: PasteSourceContext,
        /// The resolved OS application (when resolved via explicit source or active app rather
        /// than a `source_override`), used for background source-icon caching.
        active_app: Option<ActiveApp>,
        matched_rule_id: Option<String>,
    },
}

/// Evaluates [`ClipboardMetadata`] against the ordered conflict rules, source resolution,
/// source exclusion, password-manager hints, and conflict notifier hooks.
pub struct ClipboardCapturePolicy {
    conflict_rules: Vec<FormatConflictRule>,
}

impl Default for ClipboardCapturePolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardCapturePolicy {
    pub fn new() -> Self {
        Self {
            conflict_rules: default_conflict_rules(),
        }
    }

    pub fn with_rules(conflict_rules: Vec<FormatConflictRule>) -> Self {
        Self { conflict_rules }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate<
        IsExcluded,
        ResolveExplicit,
        ExplicitFut,
        ResolveFallback,
        FallbackFut,
        ReadDword,
        DwordFut,
        NonAppleTargets,
        OnConflictMatched,
    >(
        &self,
        metadata: &ClipboardMetadata,
        is_excluded: IsExcluded,
        resolve_explicit_source: ResolveExplicit,
        resolve_fallback_source: ResolveFallback,
        read_dword: ReadDword,
        non_apple_sync_targets: NonAppleTargets,
        mut on_conflict_matched: OnConflictMatched,
    ) -> ClipboardCaptureDecision
    where
        IsExcluded: FnOnce(Option<&str>) -> bool,
        ResolveExplicit: FnOnce() -> ExplicitFut,
        ExplicitFut: Future<Output = Option<ActiveApp>>,
        ResolveFallback: FnOnce() -> FallbackFut,
        FallbackFut: Future<Output = Option<ActiveApp>>,
        ReadDword: FnOnce(&'static str) -> DwordFut,
        DwordFut: Future<Output = Option<u32>>,
        NonAppleTargets: FnOnce() -> HashSet<String>,
        OnConflictMatched: FnMut(&str),
    {
        // 1. Lock-free conflict rules (self-origin first, then stricter external-sync rules).
        if metadata.from_crosspaste {
            return ClipboardCaptureDecision::Ignore {
                reason: CROSSPASTE_ORIGIN_ID.to_owned(),
            };
        }

        let mut matched_rule_id: Option<String> = None;
        let mut source_override: Option<String> = None;
        let mut sync_policy = ClipboardSyncPolicy::SyncAll;

        for rule in &self.conflict_rules {
            let Some(action) = rule.match_metadata(metadata) else {
                continue;
            };
            match action {
                ClipboardConflictAction::Ignore { reason } => {
                    return ClipboardCaptureDecision::Ignore { reason };
                }
                ClipboardConflictAction::Capture {
                    source_override: rule_source,
                    sync_policy: rule_policy,
                } => {
                    matched_rule_id = Some(rule.id.clone());
                    source_override = rule_source;
                    sync_policy = rule_policy;
                    break;
                }
            }
        }

        // Preserve compatibility with platform adapters or test fakes that set `RemoteSource`
        // directly without populating `types`.
        if matched_rule_id.is_none() {
            match metadata.remote {
                RemoteSource::UniversalClipboard => {
                    matched_rule_id = Some(APPLE_UNIVERSAL_CLIPBOARD_ID.to_owned());
                    sync_policy = ClipboardSyncPolicy::SkipApplePlatforms;
                }
                RemoteSource::DeviceSync => {
                    matched_rule_id = Some(APPLE_XCODE_SYNC_ID.to_owned());
                    sync_policy = ClipboardSyncPolicy::SkipApplePlatforms;
                }
                RemoteSource::Local => {}
            }
        }

        // 2. Source resolution & exclusion (runs before Windows DWORD probes so excluded apps
        //    never trigger `OpenClipboard`).
        let (source, active_app) = if let Some(override_name) = source_override {
            (Some(override_name), None)
        } else if let Some(explicit) = resolve_explicit_source().await {
            (Some(explicit.name.clone()), Some(explicit))
        } else if let Some(fallback) = resolve_fallback_source().await {
            (Some(fallback.name.clone()), Some(fallback))
        } else {
            (None, None)
        };

        if is_excluded(source.as_deref()) {
            return ClipboardCaptureDecision::Ignore {
                reason: format!("excluded_source:{}", source.as_deref().unwrap_or("")),
            };
        }

        // 3. Password-manager hints (concealed/transient secrets across all platforms).
        if is_concealed(metadata, read_dword).await {
            return ClipboardCaptureDecision::Ignore {
                reason: "concealed".to_owned(),
            };
        }

        // 4. Conflict notifiers (Universal Clipboard) fire only after all ignore gates pass.
        if let Some(rule_id) = matched_rule_id.as_deref() {
            on_conflict_matched(rule_id);
        }

        ClipboardCaptureDecision::Capture {
            source_context: sync_policy.to_paste_source_context(source, non_apple_sync_targets),
            active_app,
            matched_rule_id,
        }
    }
}

/// Checks password-manager concealment markers across macOS, Linux, and Windows (Kotlin
/// `PasswordManagerHints.isConcealed`).
async fn is_concealed<ReadDword, DwordFut>(
    metadata: &ClipboardMetadata,
    read_dword: ReadDword,
) -> bool
where
    ReadDword: FnOnce(&'static str) -> DwordFut,
    DwordFut: Future<Output = Option<u32>>,
{
    if metadata.concealed
        || metadata.has_any_format(&MACOS_CONCEALED_TYPES)
        || metadata.has_format(LINUX_PASSWORD_MANAGER_HINT)
        || metadata.has_format(WINDOWS_EXCLUDE_FROM_MONITORING)
        || metadata.has_format(WINDOWS_CLIPBOARD_VIEWER_IGNORE)
    {
        return true;
    }
    if metadata.has_format(WINDOWS_CAN_INCLUDE_IN_HISTORY) {
        // Fail safe: if the DWORD cannot be read right now (clipboard held by another process),
        // treat as 0 (concealed) so a secret is never recorded by accident.
        if read_dword(WINDOWS_CAN_INCLUDE_IN_HISTORY)
            .await
            .unwrap_or(0)
            == 0
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::paste::source_exclusion::DesktopSourceExclusionService;

    fn app(name: &str) -> ActiveApp {
        ActiveApp {
            bundle_id: format!("com.example.{}", name.to_ascii_lowercase()),
            name: name.to_owned(),
        }
    }

    #[tokio::test]
    async fn ignores_crosspaste_self_origin_markers_before_resolving_source() {
        let policy = ClipboardCapturePolicy::new();
        let source_calls = AtomicUsize::new(0);
        let dword_reads = AtomicUsize::new(0);

        for marker in [
            MACOS_CROSSPASTE_TYPE,
            LINUX_CROSSPASTE_ORIGIN_MIME,
            WINDOWS_CROSSPASTE_FORMAT,
        ] {
            let metadata = ClipboardMetadata::from_types(["public.utf8-plain-text", marker]);
            let decision = policy
                .evaluate(
                    &metadata,
                    |_| false,
                    || async {
                        source_calls.fetch_add(1, Ordering::Relaxed);
                        Some(app("Explicit"))
                    },
                    || async {
                        source_calls.fetch_add(1, Ordering::Relaxed);
                        Some(app("Fallback"))
                    },
                    |_| async {
                        dword_reads.fetch_add(1, Ordering::Relaxed);
                        Some(1)
                    },
                    HashSet::new,
                    |_| {},
                )
                .await;
            assert_eq!(
                decision,
                ClipboardCaptureDecision::Ignore {
                    reason: CROSSPASTE_ORIGIN_ID.to_owned(),
                }
            );
        }
        assert_eq!(source_calls.load(Ordering::Relaxed), 0);
        assert_eq!(dword_reads.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn attributes_rustdesk_and_marks_local_only_without_fallback_or_dword_reads() {
        let exclusions = DesktopSourceExclusionService::new(r#"["Bitwarden"]"#, "[]");
        let policy = ClipboardCapturePolicy::new();
        let fallback_calls = AtomicUsize::new(0);
        let dword_reads = AtomicUsize::new(0);

        let metadata =
            ClipboardMetadata::from_types(["public.utf8-plain-text", RUSTDESK_OWNER_FORMAT]);
        let decision = policy
            .evaluate(
                &metadata,
                |src| exclusions.is_excluded(src),
                || async {
                    fallback_calls.fetch_add(1, Ordering::Relaxed);
                    Some(app("Explicit"))
                },
                || async {
                    fallback_calls.fetch_add(1, Ordering::Relaxed);
                    Some(app("Bitwarden"))
                },
                |_| async {
                    dword_reads.fetch_add(1, Ordering::Relaxed);
                    Some(1)
                },
                || HashSet::from(["win-peer".to_owned()]),
                |_| {},
            )
            .await;

        assert_eq!(
            decision,
            ClipboardCaptureDecision::Capture {
                source_context: PasteSourceContext {
                    source: Some(RUSTDESK_SOURCE.to_owned()),
                    remote: true,
                    target_app_instance_ids: Some(HashSet::new()),
                    drag_and_drop: false,
                },
                active_app: None,
                matched_rule_id: Some(RUSTDESK_ID.to_owned()),
            }
        );
        assert_eq!(fallback_calls.load(Ordering::Relaxed), 0);
        assert_eq!(dword_reads.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn honors_source_exclusion_and_pattern_rules_for_background_rustdesk_writes() {
        let policy = ClipboardCapturePolicy::new();
        let metadata = ClipboardMetadata::from_types([RUSTDESK_OWNER_FORMAT]);

        let exact_exclusions = DesktopSourceExclusionService::new(r#"["RustDesk"]"#, "[]");
        let exact = policy
            .evaluate(
                &metadata,
                |src| exact_exclusions.is_excluded(src),
                || async { None },
                || async { Some(app("Ghostty")) },
                |_| async { Some(1) },
                HashSet::new,
                |_| {},
            )
            .await;
        assert!(matches!(exact, ClipboardCaptureDecision::Ignore { .. }));

        let pattern_exclusions = DesktopSourceExclusionService::new("[]", r#"["rust"]"#);
        let pattern = policy
            .evaluate(
                &metadata,
                |src| pattern_exclusions.is_excluded(src),
                || async { None },
                || async { Some(app("Notepad")) },
                |_| async { Some(1) },
                HashSet::new,
                |_| {},
            )
            .await;
        assert!(matches!(pattern, ClipboardCaptureDecision::Ignore { .. }));
    }

    #[tokio::test]
    async fn apple_universal_clipboard_notifies_and_skips_apple_peers_while_xcode_only_skips() {
        let policy = ClipboardCapturePolicy::new();
        let mut universal_notifications = 0usize;

        let universal_meta = ClipboardMetadata::from_types([APPLE_UNIVERSAL_CLIPBOARD_TYPE]);
        let universal = policy
            .evaluate(
                &universal_meta,
                |_| false,
                || async { None },
                || async { Some(app("Notes")) },
                |_| async { Some(1) },
                || HashSet::from(["win".to_owned(), "linux".to_owned()]),
                |rule_id| {
                    if rule_id == APPLE_UNIVERSAL_CLIPBOARD_ID {
                        universal_notifications += 1;
                    }
                },
            )
            .await;

        assert_eq!(
            universal,
            ClipboardCaptureDecision::Capture {
                source_context: PasteSourceContext {
                    source: Some("Notes".to_owned()),
                    remote: false,
                    target_app_instance_ids: Some(HashSet::from([
                        "win".to_owned(),
                        "linux".to_owned(),
                    ])),
                    drag_and_drop: false,
                },
                active_app: Some(app("Notes")),
                matched_rule_id: Some(APPLE_UNIVERSAL_CLIPBOARD_ID.to_owned()),
            }
        );
        assert_eq!(universal_notifications, 1);

        let xcode_meta = ClipboardMetadata::from_types([APPLE_XCODE_SYNC_TYPE]);
        let xcode = policy
            .evaluate(
                &xcode_meta,
                |_| false,
                || async { None },
                || async { Some(app("Xcode")) },
                |_| async { Some(1) },
                || HashSet::from(["win".to_owned(), "linux".to_owned()]),
                |rule_id| {
                    if rule_id == APPLE_UNIVERSAL_CLIPBOARD_ID {
                        universal_notifications += 1;
                    }
                },
            )
            .await;

        assert_eq!(
            xcode,
            ClipboardCaptureDecision::Capture {
                source_context: PasteSourceContext {
                    source: Some("Xcode".to_owned()),
                    remote: false,
                    target_app_instance_ids: Some(HashSet::from([
                        "win".to_owned(),
                        "linux".to_owned(),
                    ])),
                    drag_and_drop: false,
                },
                active_app: Some(app("Xcode")),
                matched_rule_id: Some(APPLE_XCODE_SYNC_ID.to_owned()),
            }
        );
        assert_eq!(universal_notifications, 1);
    }

    #[tokio::test]
    async fn does_not_invoke_conflict_notifier_when_content_is_excluded_or_concealed() {
        let policy = ClipboardCapturePolicy::new();
        let exclusions = DesktopSourceExclusionService::new(r#"["Notes"]"#, "[]");
        let mut notifications = 0usize;

        let excluded_meta = ClipboardMetadata::from_types([APPLE_UNIVERSAL_CLIPBOARD_TYPE]);
        let excluded = policy
            .evaluate(
                &excluded_meta,
                |src| exclusions.is_excluded(src),
                || async { None },
                || async { Some(app("Notes")) },
                |_| async { Some(1) },
                HashSet::new,
                |rule_id| {
                    if rule_id == APPLE_UNIVERSAL_CLIPBOARD_ID {
                        notifications += 1;
                    }
                },
            )
            .await;
        assert!(matches!(excluded, ClipboardCaptureDecision::Ignore { .. }));

        let concealed_meta = ClipboardMetadata::from_types([
            APPLE_UNIVERSAL_CLIPBOARD_TYPE,
            "org.nspasteboard.ConcealedType",
        ]);
        let concealed = policy
            .evaluate(
                &concealed_meta,
                |src| exclusions.is_excluded(src),
                || async { None },
                || async { Some(app("Safari")) },
                |_| async { Some(1) },
                HashSet::new,
                |rule_id| {
                    if rule_id == APPLE_UNIVERSAL_CLIPBOARD_ID {
                        notifications += 1;
                    }
                },
            )
            .await;
        assert_eq!(
            concealed,
            ClipboardCaptureDecision::Ignore {
                reason: "concealed".to_owned(),
            }
        );
        assert_eq!(notifications, 0);
    }

    #[tokio::test]
    async fn prefers_explicit_source_and_avoids_windows_dword_read_for_excluded_source() {
        let exclusions = DesktopSourceExclusionService::new(r#"["Bitwarden"]"#, "[]");
        let policy = ClipboardCapturePolicy::new();
        let fallback_calls = AtomicUsize::new(0);

        let explicit_meta = ClipboardMetadata::from_types(["public.utf8-plain-text"]);
        let explicit = policy
            .evaluate(
                &explicit_meta,
                |src| exclusions.is_excluded(src),
                || async { Some(app("Calculator")) },
                || async {
                    fallback_calls.fetch_add(1, Ordering::Relaxed);
                    Some(app("Ghostty"))
                },
                |_| async { Some(1) },
                HashSet::new,
                |_| {},
            )
            .await;
        assert_eq!(
            explicit,
            ClipboardCaptureDecision::Capture {
                source_context: PasteSourceContext {
                    source: Some("Calculator".to_owned()),
                    remote: false,
                    target_app_instance_ids: None,
                    drag_and_drop: false,
                },
                active_app: Some(app("Calculator")),
                matched_rule_id: None,
            }
        );
        assert_eq!(fallback_calls.load(Ordering::Relaxed), 0);

        let dword_reads = AtomicUsize::new(0);
        let windows_meta = ClipboardMetadata::from_types([WINDOWS_CAN_INCLUDE_IN_HISTORY]);
        let excluded = policy
            .evaluate(
                &windows_meta,
                |src| exclusions.is_excluded(src),
                || async { None },
                || async { Some(app("Bitwarden")) },
                |_| async {
                    dword_reads.fetch_add(1, Ordering::Relaxed);
                    Some(0)
                },
                HashSet::new,
                |_| {},
            )
            .await;
        assert!(matches!(excluded, ClipboardCaptureDecision::Ignore { .. }));
        assert_eq!(dword_reads.load(Ordering::Relaxed), 0);

        // Non-excluded source with CanIncludeInClipboardHistory == 0 is concealed.
        let concealed = policy
            .evaluate(
                &windows_meta,
                |src| exclusions.is_excluded(src),
                || async { None },
                || async { Some(app("Notepad")) },
                |_| async {
                    dword_reads.fetch_add(1, Ordering::Relaxed);
                    Some(0)
                },
                HashSet::new,
                |_| {},
            )
            .await;
        assert_eq!(
            concealed,
            ClipboardCaptureDecision::Ignore {
                reason: "concealed".to_owned(),
            }
        );
        assert_eq!(dword_reads.load(Ordering::Relaxed), 1);

        // Non-excluded source with CanIncludeInClipboardHistory == 1 is allowed.
        let allowed = policy
            .evaluate(
                &windows_meta,
                |src| exclusions.is_excluded(src),
                || async { None },
                || async { Some(app("Notepad")) },
                |_| async { Some(1) },
                HashSet::new,
                |_| {},
            )
            .await;
        assert!(matches!(allowed, ClipboardCaptureDecision::Capture { .. }));
    }

    #[tokio::test]
    async fn supports_custom_conflict_rules_without_modifying_policy() {
        let mut rules = default_conflict_rules();
        rules.push(FormatConflictRule::new(
            "deskflow",
            &["com.deskflow.owner"],
            ClipboardConflictAction::Capture {
                source_override: Some("Deskflow".to_owned()),
                sync_policy: ClipboardSyncPolicy::LocalOnly,
            },
        ));
        let policy = ClipboardCapturePolicy::with_rules(rules);
        let mut custom_notified = 0usize;

        let metadata = ClipboardMetadata::from_types(["com.deskflow.owner"]);
        let decision = policy
            .evaluate(
                &metadata,
                |_| false,
                || async { None },
                || async { Some(app("Terminal")) },
                |_| async { Some(1) },
                || HashSet::from(["win".to_owned()]),
                |rule_id| {
                    if rule_id == "deskflow" {
                        custom_notified += 1;
                    }
                },
            )
            .await;

        assert_eq!(
            decision,
            ClipboardCaptureDecision::Capture {
                source_context: PasteSourceContext {
                    source: Some("Deskflow".to_owned()),
                    remote: true,
                    target_app_instance_ids: Some(HashSet::new()),
                    drag_and_drop: false,
                },
                active_app: None,
                matched_rule_id: Some("deskflow".to_owned()),
            }
        );
        assert_eq!(custom_notified, 1);
    }
}
