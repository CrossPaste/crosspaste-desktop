//! Shared Fluent localization catalog and observable locale state for CrossPaste desktop shells.
//!
//! Uses a single embedded Fluent catalog tree under `crates/crosspaste-ui-core/i18n/<locale>/`
//! split into `common.ftl` and `desktop.ftl` for all 10 Kotlin desktop locales:
//! `de`, `en`, `es`, `fa`, `fr`, `ko`, `ja`, `pt`, `zh`, and `zh-Hant` (mapped from Kotlin's
//! legacy `zh_hant` config code).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource, FluentValue};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use unic_langid::LanguageIdentifier;

use crate::error::UiError;
use crate::relative_time::{RelativeTime, RelativeTimeUnit, compute_relative_time_bucket};
use crate::subscription::{dispatch_listener_blocking, wait_cancelled};

/// UI text and layout direction for a locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutDirection {
    LeftToRight,
    RightToLeft,
}

/// Static metadata for a supported UI locale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleInfo {
    /// Canonical BCP-47 locale identifier (e.g. `"en"`, `"zh"`, `"zh-Hant"`, `"fa"`).
    pub code: String,
    /// Legacy Kotlin `appConfig.json` language code (e.g. `"zh_hant"` for `"zh-Hant"`).
    pub legacy_code: String,
    /// Native display name of the language (from `current_language`).
    pub display_name: String,
    /// Text and UI layout direction for this locale.
    pub layout_direction: LayoutDirection,
}

/// Observable snapshot of the active locale and layout direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleSnapshot {
    /// Canonical BCP-47 locale identifier (e.g. `"en"`, `"zh-Hant"`, `"fa"`).
    pub locale: String,
    /// Legacy Kotlin `appConfig.json` language code.
    pub legacy_code: String,
    /// Native display name of the active language.
    pub display_name: String,
    /// Text and UI layout direction (`RightToLeft` for Persian `fa`).
    pub layout_direction: LayoutDirection,
    /// Monotonically increasing revision bumped on each locale change.
    pub revision: u64,
}

/// Named argument passed to a Fluent message lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextArg {
    pub name: String,
    pub value: String,
}

impl TextArg {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// Consumer callback receiving initial and subsequent locale snapshots.
pub trait LocaleListener: Send + Sync + 'static {
    fn on_locale_changed(&self, snapshot: LocaleSnapshot);
}

#[derive(Debug, Clone, Copy)]
struct LocaleSpec {
    code: &'static str,
    legacy_code: &'static str,
    display_name: &'static str,
    layout_direction: LayoutDirection,
    common_ftl: &'static str,
    desktop_ftl: &'static str,
}

/// All 10 supported desktop locales in Kotlin `SupportedLanguages.LANGUAGE_LIST` order.
const SUPPORTED_LOCALE_SPECS: &[LocaleSpec] = &[
    LocaleSpec {
        code: "de",
        legacy_code: "de",
        display_name: "Deutsch",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/de/common.ftl"),
        desktop_ftl: include_str!("../i18n/de/desktop.ftl"),
    },
    LocaleSpec {
        code: "en",
        legacy_code: "en",
        display_name: "English",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/en/common.ftl"),
        desktop_ftl: include_str!("../i18n/en/desktop.ftl"),
    },
    LocaleSpec {
        code: "es",
        legacy_code: "es",
        display_name: "Español",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/es/common.ftl"),
        desktop_ftl: include_str!("../i18n/es/desktop.ftl"),
    },
    LocaleSpec {
        code: "fa",
        legacy_code: "fa",
        display_name: "فارسی",
        layout_direction: LayoutDirection::RightToLeft,
        common_ftl: include_str!("../i18n/fa/common.ftl"),
        desktop_ftl: include_str!("../i18n/fa/desktop.ftl"),
    },
    LocaleSpec {
        code: "fr",
        legacy_code: "fr",
        display_name: "Français",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/fr/common.ftl"),
        desktop_ftl: include_str!("../i18n/fr/desktop.ftl"),
    },
    LocaleSpec {
        code: "ko",
        legacy_code: "ko",
        display_name: "한국어",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/ko/common.ftl"),
        desktop_ftl: include_str!("../i18n/ko/desktop.ftl"),
    },
    LocaleSpec {
        code: "ja",
        legacy_code: "ja",
        display_name: "日本語",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/ja/common.ftl"),
        desktop_ftl: include_str!("../i18n/ja/desktop.ftl"),
    },
    LocaleSpec {
        code: "pt",
        legacy_code: "pt",
        display_name: "Português",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/pt/common.ftl"),
        desktop_ftl: include_str!("../i18n/pt/desktop.ftl"),
    },
    LocaleSpec {
        code: "zh",
        legacy_code: "zh",
        display_name: "简体中文",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/zh/common.ftl"),
        desktop_ftl: include_str!("../i18n/zh/desktop.ftl"),
    },
    LocaleSpec {
        code: "zh-Hant",
        legacy_code: "zh_hant",
        display_name: "繁體中文",
        layout_direction: LayoutDirection::LeftToRight,
        common_ftl: include_str!("../i18n/zh-Hant/common.ftl"),
        desktop_ftl: include_str!("../i18n/zh-Hant/desktop.ftl"),
    },
];

pub const DEFAULT_LOCALE: &str = "en";

/// Immutable, thread-safe Fluent catalog that compiles each locale's Fluent resources lazily on
/// first use so startup only retains the active language (and `en` fallback) in memory instead of
/// parsing all 10 language ASTs upfront.
pub struct I18nCatalog {
    bundles: Vec<OnceLock<FluentBundle<FluentResource>>>,
    locales: Vec<LocaleInfo>,
}

static GLOBAL_CATALOG: OnceLock<I18nCatalog> = OnceLock::new();

impl I18nCatalog {
    /// Returns the process-wide embedded Fluent catalog.
    pub fn global() -> &'static Self {
        GLOBAL_CATALOG.get_or_init(Self::load_embedded)
    }

    fn load_embedded() -> Self {
        let mut bundles = Vec::with_capacity(SUPPORTED_LOCALE_SPECS.len());
        let mut locales = Vec::with_capacity(SUPPORTED_LOCALE_SPECS.len());

        for spec in SUPPORTED_LOCALE_SPECS {
            bundles.push(OnceLock::new());
            locales.push(LocaleInfo {
                code: spec.code.to_owned(),
                legacy_code: spec.legacy_code.to_owned(),
                display_name: spec.display_name.to_owned(),
                layout_direction: spec.layout_direction,
            });
        }

        Self { bundles, locales }
    }

    fn compile_bundle(spec: &LocaleSpec) -> FluentBundle<FluentResource> {
        let langid: LanguageIdentifier = spec
            .code
            .parse()
            .expect("built-in locale code must be a valid BCP-47 identifier");
        let mut bundle = FluentBundle::new_concurrent(vec![langid]);
        // Disable invisible bidi isolation markers (U+2068/U+2069) so native menus,
        // labels, and plain-text formatting match Kotlin output cleanly.
        bundle.set_use_isolating(false);

        let common = FluentResource::try_new(spec.common_ftl.to_owned())
            .unwrap_or_else(|(_, errs)| panic!("invalid common.ftl for {}: {errs:?}", spec.code));
        bundle
            .add_resource(common)
            .unwrap_or_else(|errs| panic!("failed to add common.ftl for {}: {errs:?}", spec.code));

        let desktop = FluentResource::try_new(spec.desktop_ftl.to_owned())
            .unwrap_or_else(|(_, errs)| panic!("invalid desktop.ftl for {}: {errs:?}", spec.code));
        bundle
            .add_resource(desktop)
            .unwrap_or_else(|errs| panic!("failed to add desktop.ftl for {}: {errs:?}", spec.code));

        bundle
    }

    fn bundle_for(&self, canonical_locale: &str) -> Option<&FluentBundle<FluentResource>> {
        let index = SUPPORTED_LOCALE_SPECS
            .iter()
            .position(|spec| spec.code == canonical_locale)?;
        Some(
            self.bundles[index]
                .get_or_init(|| Self::compile_bundle(&SUPPORTED_LOCALE_SPECS[index])),
        )
    }

    #[cfg(test)]
    fn loaded_bundle_count(&self) -> usize {
        self.bundles
            .iter()
            .filter(|slot| slot.get().is_some())
            .count()
    }

    /// Lists all 10 supported locales in Kotlin's `SupportedLanguages.LANGUAGE_LIST` order.
    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.locales.clone()
    }

    /// Returns metadata for a canonical or legacy locale code, if supported.
    pub fn locale_info(&self, locale: &str) -> Option<LocaleInfo> {
        let canonical = resolve_supported_locale(locale)?;
        self.locales
            .iter()
            .find(|info| info.code == canonical)
            .cloned()
    }

    /// Formats `key` in `locale`, falling back to English (`en`), and finally to `"[<key>]"`
    /// (matching Kotlin `DesktopGlobalCopywriter.getText`).
    pub fn translate(&self, locale: &str, key: &str, args: &[TextArg]) -> String {
        let canonical = resolve_supported_locale(locale).unwrap_or(DEFAULT_LOCALE);
        if let Some(bundle) = self.bundle_for(canonical)
            && let Some(text) = format_in_bundle(bundle, key, args)
        {
            return text;
        }
        if canonical != DEFAULT_LOCALE
            && let Some(en_bundle) = self.bundle_for(DEFAULT_LOCALE)
            && let Some(text) = format_in_bundle(en_bundle, key, args)
        {
            return text;
        }
        format!("[{key}]")
    }

    /// Formats `key` in `locale` using ordered positional arguments (for Kotlin-persisted
    /// notifications whose `messageArgs` are stored as an ordered array).
    pub fn translate_positional(
        &self,
        locale: &str,
        key: &str,
        positional_args: &[String],
    ) -> String {
        if positional_args.is_empty() {
            return self.translate(locale, key, &[]);
        }
        let canonical = resolve_supported_locale(locale).unwrap_or(DEFAULT_LOCALE);
        if let Some(bundle) = self.bundle_for(canonical)
            && let Some(text) = format_positional_in_bundle(bundle, key, positional_args)
        {
            return text;
        }
        if canonical != DEFAULT_LOCALE
            && let Some(en_bundle) = self.bundle_for(DEFAULT_LOCALE)
            && let Some(text) = format_positional_in_bundle(en_bundle, key, positional_args)
        {
            return text;
        }
        format!("[{key}]")
    }

    /// Formats a relative-time timestamp in `locale` using Kotlin `DateUtils.getRelativeTime`
    /// thresholds and the Fluent catalog's `just_now` / `relative_*_ago` messages.
    pub fn format_relative_time(
        &self,
        locale: &str,
        timestamp_ms: i64,
        now_ms: i64,
    ) -> RelativeTime {
        let (unit, value) = compute_relative_time_bucket(timestamp_ms, now_ms);
        let label = match (unit, value) {
            (RelativeTimeUnit::Now, _) => self.translate(locale, "relative_now", &[]),
            (RelativeTimeUnit::SecondsAgo, Some(n)) => self.translate(
                locale,
                "relative_seconds_ago",
                &[TextArg::new("count", n.to_string())],
            ),
            (RelativeTimeUnit::MinutesAgo, Some(n)) => self.translate(
                locale,
                "relative_minutes_ago",
                &[TextArg::new("count", n.to_string())],
            ),
            (RelativeTimeUnit::HoursAgo, Some(n)) => self.translate(
                locale,
                "relative_hours_ago",
                &[TextArg::new("count", n.to_string())],
            ),
            (RelativeTimeUnit::DaysAgo, Some(n)) => self.translate(
                locale,
                "relative_days_ago",
                &[TextArg::new("count", n.to_string())],
            ),
            (RelativeTimeUnit::WeeksAgo, Some(n)) => self.translate(
                locale,
                "relative_weeks_ago",
                &[TextArg::new("count", n.to_string())],
            ),
            (RelativeTimeUnit::MonthsAgo, Some(n)) => self.translate(
                locale,
                "relative_months_ago",
                &[TextArg::new("count", n.to_string())],
            ),
            (RelativeTimeUnit::YearsAgo, Some(n)) => self.translate(
                locale,
                "relative_years_ago",
                &[TextArg::new("count", n.to_string())],
            ),
            (_, None) => self.translate(locale, "relative_now", &[]),
        };
        RelativeTime { value, unit, label }
    }
}

fn format_positional_in_bundle(
    bundle: &FluentBundle<FluentResource>,
    key: &str,
    positional_args: &[String],
) -> Option<String> {
    let message = bundle.get_message(key)?;
    let pattern = message.value()?;
    let mut var_names: Vec<&str> = Vec::new();
    for element in &pattern.elements {
        if let fluent_syntax::ast::PatternElement::Placeable { expression } = element {
            collect_variable_names(expression, &mut var_names);
        }
    }
    let mut fluent_args = FluentArgs::with_capacity(positional_args.len());
    for (idx, value) in positional_args.iter().enumerate() {
        if let Some(name) = var_names.get(idx) {
            fluent_args.set(*name, FluentValue::from(value.as_str()));
        }
    }
    let mut errors = Vec::new();
    let formatted = bundle.format_pattern(pattern, Some(&fluent_args), &mut errors);
    if !errors.is_empty() {
        tracing::warn!(key, ?errors, "Fluent positional formatting errors");
    }
    Some(formatted.into_owned())
}

fn collect_variable_names<'a>(
    expr: &'a fluent_syntax::ast::Expression<&'a str>,
    out: &mut Vec<&'a str>,
) {
    use fluent_syntax::ast::{Expression, InlineExpression};
    match expr {
        Expression::Select { selector, variants } => {
            if let InlineExpression::VariableReference { id } = selector
                && !out.contains(&id.name)
            {
                out.push(id.name);
            }
            for variant in variants {
                for el in &variant.value.elements {
                    if let fluent_syntax::ast::PatternElement::Placeable { expression } = el {
                        collect_variable_names(expression, out);
                    }
                }
            }
        }
        Expression::Inline(InlineExpression::VariableReference { id }) => {
            if !out.contains(&id.name) {
                out.push(id.name);
            }
        }
        Expression::Inline(InlineExpression::Placeable { expression }) => {
            collect_variable_names(expression, out);
        }
        _ => {}
    }
}

fn format_in_bundle(
    bundle: &FluentBundle<FluentResource>,
    key: &str,
    args: &[TextArg],
) -> Option<String> {
    let message = bundle.get_message(key)?;
    let pattern = message.value()?;
    let mut errors = Vec::new();
    let formatted = if args.is_empty() {
        bundle.format_pattern(pattern, None, &mut errors)
    } else {
        let mut fluent_args = FluentArgs::with_capacity(args.len());
        for arg in args {
            fluent_args.set(arg.name.as_str(), FluentValue::from(arg.value.as_str()));
        }
        bundle.format_pattern(pattern, Some(&fluent_args), &mut errors)
    };
    if !errors.is_empty() {
        tracing::warn!(key, ?errors, "Fluent formatting errors");
    }
    Some(formatted.into_owned())
}

/// Resolves a BCP-47 tag, regional tag, or Kotlin legacy code (`zh_hant`) to one of the 10
/// canonical locale codes.
///
/// Matches Kotlin `DesktopLocaleUtils.detectChineseVariant`:
/// - `zh_hant`, `zh-Hant`, `zh-TW`, `zh-HK`, `zh-MO`, `*_TRADITIONAL`, `*_TRAD` → `"zh-Hant"`
/// - `zh`, `zh-CN`, `zh-SG`, `zh-Hans`, `*_SIMPLIFIED`, `*_SIMP` → `"zh"`
pub fn resolve_supported_locale(input: &str) -> Option<&'static str> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Fast exact match against canonical and legacy codes.
    for spec in SUPPORTED_LOCALE_SPECS {
        if trimmed.eq_ignore_ascii_case(spec.code) || trimmed.eq_ignore_ascii_case(spec.legacy_code)
        {
            return Some(spec.code);
        }
    }

    // Normalize separators (`zh_TW` -> `zh-tw`) and inspect subtags.
    let normalized = trimmed.replace('_', "-");
    let parts: Vec<&str> = normalized.split('-').filter(|p| !p.is_empty()).collect();
    let primary = parts.first()?.to_ascii_lowercase();

    if primary == "zh" {
        for subtag in parts.iter().skip(1) {
            if subtag.eq_ignore_ascii_case("hant")
                || subtag.eq_ignore_ascii_case("tw")
                || subtag.eq_ignore_ascii_case("hk")
                || subtag.eq_ignore_ascii_case("mo")
                || subtag.eq_ignore_ascii_case("traditional")
                || subtag.eq_ignore_ascii_case("trad")
            {
                return Some("zh-Hant");
            }
            if subtag.eq_ignore_ascii_case("hans")
                || subtag.eq_ignore_ascii_case("cn")
                || subtag.eq_ignore_ascii_case("sg")
                || subtag.eq_ignore_ascii_case("simplified")
                || subtag.eq_ignore_ascii_case("simp")
            {
                return Some("zh");
            }
        }
        return Some("zh");
    }

    for spec in SUPPORTED_LOCALE_SPECS {
        if primary == spec.code {
            return Some(spec.code);
        }
    }
    None
}

/// Detects the best supported locale from the OS preferred language list (e.g. macOS
/// `NSLocale.preferredLanguages`, Windows `GetUserDefaultLocaleName`, Linux `LC_ALL`/`LANG`),
/// falling back to [`DEFAULT_LOCALE`] (`"en"`) when none match.
pub fn detect_system_locale() -> &'static str {
    detect_supported_locale_from_iter(sys_locale::get_locales())
}

fn detect_supported_locale_from_iter<I, S>(locales: I) -> &'static str
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for tag in locales {
        if let Some(code) = resolve_supported_locale(tag.as_ref()) {
            return code;
        }
    }
    DEFAULT_LOCALE
}

/// Resolves the startup locale: prefers an explicit configured language from `appConfig.json`,
/// otherwise inspects the OS preferred languages, falling back to `"en"`.
pub fn resolve_initial_locale(configured: Option<&str>) -> &'static str {
    if let Some(raw) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        return resolve_supported_locale(raw).unwrap_or(DEFAULT_LOCALE);
    }
    detect_system_locale()
}

/// Translates `key` in `locale` (or English fallback) using the global embedded catalog.
/// Safe to call even before `AppHost` finishes starting.
pub fn translate_for_locale(locale: &str, key: &str, args: &[TextArg]) -> String {
    I18nCatalog::global().translate(locale, key, args)
}

/// Lists all 10 supported locales from the global embedded catalog.
pub fn supported_locales() -> Vec<LocaleInfo> {
    I18nCatalog::global().supported_locales()
}

/// Handle controlling a live locale subscription.
///
/// Dropping or calling [`Self::cancel`] immediately stops delivery and releases the listener.
pub struct LocaleSubscriptionHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
    task: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl LocaleSubscriptionHandle {
    /// Cancels this subscription and stops further locale notifications. Safe to call more than once.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.cancel_tx.send_replace(true);
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            task.abort();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Drop for LocaleSubscriptionHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Observable active-locale state owned by [`crate::AppHost`].
pub struct LocalizationService {
    catalog: &'static I18nCatalog,
    runtime: Handle,
    active_locale: RwLock<LocaleSnapshot>,
    tx: watch::Sender<LocaleSnapshot>,
    host_cancel_tx: watch::Sender<bool>,
    next_revision: AtomicU64,
}

impl LocalizationService {
    pub fn new(initial_locale: Option<&str>, runtime: Handle) -> Self {
        let catalog = I18nCatalog::global();
        let canonical = resolve_initial_locale(initial_locale);
        let info = catalog
            .locale_info(canonical)
            .expect("default locale must exist in catalog");
        let snapshot = LocaleSnapshot {
            locale: info.code,
            legacy_code: info.legacy_code,
            display_name: info.display_name,
            layout_direction: info.layout_direction,
            revision: 1,
        };
        let (tx, _rx) = watch::channel(snapshot.clone());
        let (host_cancel_tx, _host_cancel_rx) = watch::channel(false);
        Self {
            catalog,
            runtime,
            active_locale: RwLock::new(snapshot),
            tx,
            host_cancel_tx,
            next_revision: AtomicU64::new(2),
        }
    }

    pub fn shutdown(&self) {
        let _ = self.host_cancel_tx.send_replace(true);
    }

    pub fn current_locale(&self) -> LocaleSnapshot {
        self.active_locale
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn subscribe_watch(&self) -> watch::Receiver<LocaleSnapshot> {
        self.tx.subscribe()
    }

    pub fn supported_locales(&self) -> Vec<LocaleInfo> {
        self.catalog.supported_locales()
    }

    /// Switches the active locale and notifies all subscribers.
    /// Returns [`UiError::InvalidInput`] if `locale` is not one of the 10 supported locales.
    pub fn set_locale(&self, locale: &str) -> Result<LocaleSnapshot, UiError> {
        let info = self
            .catalog
            .locale_info(locale)
            .ok_or_else(|| UiError::InvalidInput(format!("unsupported locale: {locale}")))?;
        let mut guard = self
            .active_locale
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.locale == info.code {
            return Ok(guard.clone());
        }
        let revision = self.next_revision.fetch_add(1, Ordering::Relaxed);
        let next = LocaleSnapshot {
            locale: info.code,
            legacy_code: info.legacy_code,
            display_name: info.display_name,
            layout_direction: info.layout_direction,
            revision,
        };
        *guard = next.clone();
        drop(guard);
        let _ = self.tx.send(next.clone());
        Ok(next)
    }

    /// Subscribes to active-locale changes. Delivers the current snapshot immediately, then
    /// coalesced updates whenever [`Self::set_locale`] changes the active locale.
    pub fn subscribe(&self, listener: Arc<dyn LocaleListener>) -> LocaleSubscriptionHandle {
        let mut rx = self.tx.subscribe();
        let mut host_cancel_rx = self.host_cancel_tx.subscribe();
        let initial = self.current_locale();
        let cancelled = Arc::new(AtomicBool::new(false));
        let task_cancelled = cancelled.clone();
        let (cancel_tx, mut cancel_rx) = watch::channel(false);

        let task = self.runtime.spawn(async move {
            if !dispatch_listener_blocking(
                &listener,
                &task_cancelled,
                &mut cancel_rx,
                &mut host_cancel_rx,
                move |l| l.on_locale_changed(initial),
            )
            .await
            {
                return;
            }
            loop {
                let snapshot = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    _ = wait_cancelled(&mut host_cancel_rx) => {
                        task_cancelled.store(true, Ordering::SeqCst);
                        break;
                    }
                    changed = rx.changed() => {
                        if changed.is_err() || task_cancelled.load(Ordering::SeqCst) {
                            break;
                        }
                        rx.borrow_and_update().clone()
                    }
                };
                if !dispatch_listener_blocking(
                    &listener,
                    &task_cancelled,
                    &mut cancel_rx,
                    &mut host_cancel_rx,
                    move |l| l.on_locale_changed(snapshot),
                )
                .await
                {
                    break;
                }
            }
        });

        LocaleSubscriptionHandle {
            cancelled,
            cancel_tx,
            task: std::sync::Mutex::new(Some(task)),
        }
    }

    pub fn translate(&self, key: &str, args: &[TextArg]) -> String {
        let locale = self.current_locale().locale;
        self.catalog.translate(&locale, key, args)
    }

    pub fn format_relative_time(&self, timestamp_ms: i64, now_ms: i64) -> RelativeTime {
        let locale = self.current_locale().locale;
        self.catalog
            .format_relative_time(&locale, timestamp_ms, now_ms)
    }

    pub fn format_relative_times_now(&self, timestamps_ms: &[i64]) -> Vec<RelativeTime> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
            .unwrap_or(0);
        let locale = self.current_locale().locale;
        timestamps_ms
            .iter()
            .map(|&ts| self.catalog.format_relative_time(&locale, ts, now_ms))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};
    use fluent_syntax::parser::parse;

    use super::*;

    fn collect_messages(ftl: &str, label: &str) -> BTreeMap<String, BTreeSet<String>> {
        let resource = parse(ftl).unwrap_or_else(|(_, errs)| {
            panic!("Fluent syntax errors in {label}: {errs:?}");
        });
        let mut out = BTreeMap::new();
        for entry in resource.body {
            if let Entry::Message(msg) = entry {
                let id = msg.id.name.to_owned();
                let value = msg
                    .value
                    .unwrap_or_else(|| panic!("{label}: message `{id}` has no value"));
                let mut vars = BTreeSet::new();
                collect_pattern_vars(&value, &mut vars);
                let prev = out.insert(id.clone(), vars);
                assert!(prev.is_none(), "{label}: duplicate message id `{id}`");
            }
        }
        out
    }

    fn collect_pattern_vars(pattern: &Pattern<&str>, vars: &mut BTreeSet<String>) {
        for elem in &pattern.elements {
            if let PatternElement::Placeable { expression } = elem {
                collect_expr_vars(expression, vars);
            }
        }
    }

    fn collect_expr_vars(expr: &Expression<&str>, vars: &mut BTreeSet<String>) {
        match expr {
            Expression::Select { selector, variants } => {
                collect_inline_vars(selector, vars);
                for variant in variants {
                    collect_pattern_vars(&variant.value, vars);
                }
            }
            Expression::Inline(inline) => collect_inline_vars(inline, vars),
        }
    }

    fn collect_inline_vars(inline: &InlineExpression<&str>, vars: &mut BTreeSet<String>) {
        if let InlineExpression::VariableReference { id } = inline {
            vars.insert(id.name.to_owned());
        }
    }

    #[test]
    fn all_ten_locales_have_identical_keys_no_duplicates_and_matching_args() {
        let mut per_locale: BTreeMap<&str, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
        for spec in SUPPORTED_LOCALE_SPECS {
            let common = collect_messages(spec.common_ftl, &format!("{}/common.ftl", spec.code));
            let desktop = collect_messages(spec.desktop_ftl, &format!("{}/desktop.ftl", spec.code));
            for k in common.keys() {
                assert!(
                    !desktop.contains_key(k),
                    "{}: key `{k}` defined in both common.ftl and desktop.ftl",
                    spec.code
                );
            }
            let mut combined = common;
            combined.extend(desktop);
            assert!(
                !combined.is_empty(),
                "{}: catalog should not be empty",
                spec.code
            );
            per_locale.insert(spec.code, combined);
        }

        let en = per_locale.get("en").expect("en catalog");
        assert_eq!(en.len(), 537, "expected all 537 desktop Fluent keys");

        let catalog = I18nCatalog::global();
        for (code, messages) in &per_locale {
            let en_keys: BTreeSet<&String> = en.keys().collect();
            let loc_keys: BTreeSet<&String> = messages.keys().collect();
            assert_eq!(
                loc_keys, en_keys,
                "locale `{code}` key set diverges from `en`"
            );

            for (key, en_vars) in en {
                let loc_vars = &messages[key];
                assert_eq!(
                    loc_vars, en_vars,
                    "locale `{code}` key `{key}` variable set {loc_vars:?} != en {en_vars:?}"
                );
                let args: Vec<TextArg> = en_vars
                    .iter()
                    .map(|name| TextArg::new(name.as_str(), "42"))
                    .collect();
                let rendered = catalog.translate(code, key, &args);
                assert!(
                    !rendered.trim().is_empty(),
                    "locale `{code}` key `{key}` rendered empty"
                );
                assert!(
                    !rendered.starts_with('['),
                    "locale `{code}` key `{key}` fell back to missing key marker: {rendered}"
                );
            }
        }
    }

    #[test]
    fn resolves_legacy_and_regional_locale_codes() {
        assert_eq!(resolve_supported_locale("en"), Some("en"));
        assert_eq!(resolve_supported_locale("en-US"), Some("en"));
        assert_eq!(resolve_supported_locale("zh"), Some("zh"));
        assert_eq!(resolve_supported_locale("zh-CN"), Some("zh"));
        assert_eq!(resolve_supported_locale("zh_CN"), Some("zh"));
        assert_eq!(resolve_supported_locale("zh-Hans"), Some("zh"));
        assert_eq!(resolve_supported_locale("zh_hant"), Some("zh-Hant"));
        assert_eq!(resolve_supported_locale("zh-Hant"), Some("zh-Hant"));
        assert_eq!(resolve_supported_locale("zh-TW"), Some("zh-Hant"));
        assert_eq!(resolve_supported_locale("zh_HK"), Some("zh-Hant"));
        assert_eq!(resolve_supported_locale("fa-IR"), Some("fa"));
        assert_eq!(resolve_supported_locale("xx"), None);
    }

    #[test]
    fn persian_uses_rtl_and_fallback_matches_kotlin() {
        let catalog = I18nCatalog::global();
        let fa = catalog.locale_info("fa").expect("fa info");
        assert_eq!(fa.layout_direction, LayoutDirection::RightToLeft);
        let en = catalog.locale_info("en").expect("en info");
        assert_eq!(en.layout_direction, LayoutDirection::LeftToRight);

        assert_eq!(catalog.translate("zh", "current_language", &[]), "简体中文");
        assert_eq!(
            catalog.translate("zh_hant", "current_language", &[]),
            "繁體中文"
        );
        assert_eq!(
            catalog.translate("en", "nonexistent_test_key", &[]),
            "[nonexistent_test_key]"
        );
        assert_eq!(
            catalog.translate(
                "en",
                "import_result_partial",
                &[TextArg::new("imported", "3"), TextArg::new("total", "5")],
            ),
            "Imported 3 of 5 items"
        );
        assert_eq!(
            catalog.translate("en", "importing_progress", &[TextArg::new("percent", "75")],),
            "Importing… 75%"
        );
    }

    #[test]
    fn localized_relative_time_formats_per_locale() {
        let catalog = I18nCatalog::global();
        let now = 2_000_000_000_000_i64;
        assert_eq!(
            catalog.format_relative_time("en", now - 15_000, now).label,
            "15 seconds ago"
        );
        assert_eq!(
            catalog.format_relative_time("zh", now - 15_000, now).label,
            "15 秒前"
        );
        assert_eq!(
            catalog
                .format_relative_time("zh-Hant", now - 2_000, now)
                .label,
            "剛剛"
        );
    }

    #[test]
    fn localization_service_notifies_subscribers_and_respects_cancel() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let service = LocalizationService::new(Some("zh_hant"), rt.handle().clone());
        assert_eq!(service.current_locale().locale, "zh-Hant");
        assert_eq!(service.current_locale().legacy_code, "zh_hant");

        let received = Arc::new(std::sync::Mutex::new(Vec::<LocaleSnapshot>::new()));
        struct RecordingListener(Arc<std::sync::Mutex<Vec<LocaleSnapshot>>>);
        impl LocaleListener for RecordingListener {
            fn on_locale_changed(&self, snapshot: LocaleSnapshot) {
                self.0.lock().unwrap().push(snapshot);
            }
        }

        let handle = service.subscribe(Arc::new(RecordingListener(received.clone())));
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        });
        assert_eq!(received.lock().unwrap().len(), 1);
        assert_eq!(received.lock().unwrap()[0].locale, "zh-Hant");

        let updated = service.set_locale("fa").expect("switch to fa");
        assert_eq!(updated.locale, "fa");
        assert_eq!(updated.layout_direction, LayoutDirection::RightToLeft);
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        });
        {
            let snaps = received.lock().unwrap();
            assert_eq!(snaps.len(), 2);
            assert_eq!(snaps[1].locale, "fa");
            assert_eq!(snaps[1].layout_direction, LayoutDirection::RightToLeft);
        }

        handle.cancel();
        assert!(handle.is_cancelled());
        service.set_locale("en").expect("switch to en");
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        });
        assert_eq!(received.lock().unwrap().len(), 2);
    }

    #[test]
    fn initial_locale_prefers_explicit_config_then_system_list_then_english() {
        assert_eq!(resolve_initial_locale(Some("en")), "en");
        assert_eq!(resolve_initial_locale(Some("zh_hant")), "zh-Hant");
        assert_eq!(resolve_initial_locale(Some("unsupported")), "en");
        assert_eq!(
            detect_supported_locale_from_iter(["xx-YY", "zh-TW", "fr-FR"]),
            "zh-Hant"
        );
        assert_eq!(detect_supported_locale_from_iter(["fr-CA", "en-US"]), "fr");
        assert_eq!(detect_supported_locale_from_iter(["xx-YY"]), "en");
    }

    #[test]
    fn catalog_compiles_bundles_lazily_and_matches_static_display_names() {
        let catalog = I18nCatalog::load_embedded();
        assert_eq!(catalog.loaded_bundle_count(), 0);
        assert_eq!(
            catalog.supported_locales().len(),
            SUPPORTED_LOCALE_SPECS.len()
        );
        assert_eq!(
            catalog.loaded_bundle_count(),
            0,
            "listing supported locales must not parse Fluent ASTs"
        );

        assert_eq!(catalog.translate("zh", "current_language", &[]), "简体中文");
        assert_eq!(
            catalog.loaded_bundle_count(),
            1,
            "translating a key present in zh must only load zh"
        );

        for spec in SUPPORTED_LOCALE_SPECS {
            let bundle = catalog
                .bundle_for(spec.code)
                .expect("every spec must compile");
            let from_ftl = format_in_bundle(bundle, "current_language", &[])
                .expect("every locale must define current_language");
            assert_eq!(
                spec.display_name, from_ftl,
                "static display_name for {} drifted from current_language in FTL",
                spec.code
            );
        }
    }
}
