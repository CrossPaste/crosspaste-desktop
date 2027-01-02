//! Port of Kotlin `com.crosspaste.plugin.PluginCompatibility`.

use std::cmp::Ordering;
use std::collections::HashSet;

use crosspaste_core::platform::Platform;

use super::executor::{CommandExecutableKind, classify_command_executable_with_options};
use super::manifest::{
    MAX_SHUTDOWN_TIMEOUT_MS, MAX_STARTUP_TIMEOUT_MS, MIN_SHUTDOWN_TIMEOUT_MS,
    MIN_STARTUP_TIMEOUT_MS, PluginManifest, PluginOutput, capability,
};
pub use super::manifest::{RUNTIME_PROCESS, RUNTIME_SERVICE};

/// What the running app offers to plugins; the same values drive install, listing, and the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginEnvironment {
    pub platform: Platform,
    pub app_version: String,
    pub runtimes: HashSet<String>,
}

impl PluginEnvironment {
    pub fn desktop_default(platform: Platform, app_version: impl Into<String>) -> Self {
        Self {
            platform,
            app_version: app_version.into(),
            runtimes: HashSet::from([RUNTIME_PROCESS.to_owned(), RUNTIME_SERVICE.to_owned()]),
        }
    }
}

/// Why a plugin cannot run here. Rendered by the UI, so each variant carries its own detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginProblem {
    InvalidManifest(String),
    DuplicateId(String),
    UnsupportedPlatform(String),
    UnsupportedArch(String),
    AppTooOld(String),
    UnsupportedRuntime(String),
    UnsupportedOutput(String),
    UnsupportedCapability(String),
}

/// Manifest key for a [`Platform`]; `None` for platforms that never run plugins.
pub fn plugin_platform_key(platform: &Platform) -> Option<&'static str> {
    if platform.is_macos() {
        Some("macos")
    } else if platform.is_windows() {
        Some("windows")
    } else if platform.is_linux() {
        Some("linux")
    } else if platform.is_iphone() || platform.is_ipad() {
        Some("ios")
    } else if platform.is_android() {
        Some("android")
    } else {
        None
    }
}

/// Maps raw `os.arch`-style values (`aarch64`, `amd64`, `x86_64`) onto the manifest's `arm64` / `x64`.
pub fn normalize_plugin_arch(arch: &str) -> String {
    match arch.to_ascii_lowercase().as_str() {
        "aarch64" | "arm64" => "arm64".to_owned(),
        "amd64" | "x86_64" | "x64" => "x64".to_owned(),
        lower => lower.to_owned(),
    }
}

/// The single compatibility check shared by listing, install, and the menu.
/// Returns `None` when `manifest` can run in `environment`.
pub fn check_plugin_compatibility(
    manifest: &PluginManifest,
    environment: &PluginEnvironment,
) -> Option<PluginProblem> {
    check_plugin_compatibility_for_source(manifest, environment, false)
}

/// Internal compatibility check that allows macOS app-bundled plugins under
/// `<Bundle>.app/Contents/Resources/plugins/<plugin>` to declare bundle-internal `..` helper
/// executables (strictly validated against `<Bundle>.app/Contents` by
/// [`super::executor::validate_plugin_command_boundary`]).
pub(crate) fn check_plugin_compatibility_for_source(
    manifest: &PluginManifest,
    environment: &PluginEnvironment,
    allow_bundle_parent_traversal: bool,
) -> Option<PluginProblem> {
    if let Some(problem) = validate_manifest(manifest) {
        return Some(problem);
    }
    if !environment.runtimes.contains(&manifest.runtime) {
        return Some(PluginProblem::UnsupportedRuntime(manifest.runtime.clone()));
    }
    if manifest.is_service()
        && let Some(unsupported) = manifest
            .capabilities
            .iter()
            .find(|cap| !capability::ALL.contains(&cap.as_str()))
    {
        return Some(PluginProblem::UnsupportedCapability(unsupported.clone()));
    }
    let platform_key = plugin_platform_key(&environment.platform);
    let Some(platform_key) = platform_key else {
        return Some(PluginProblem::UnsupportedPlatform(
            environment.platform.display_name().to_owned(),
        ));
    };
    let Some(platform) = manifest.platforms.get(platform_key) else {
        return Some(PluginProblem::UnsupportedPlatform(
            environment.platform.display_name().to_owned(),
        ));
    };
    let arch = normalize_plugin_arch(&environment.platform.arch);
    if let Some(declared_arches) = &platform.arch
        && !declared_arches
            .iter()
            .any(|candidate| normalize_plugin_arch(candidate) == arch)
    {
        return Some(PluginProblem::UnsupportedArch(arch));
    }
    let Some(arg0) = platform.command.first() else {
        return Some(PluginProblem::InvalidManifest(format!(
            "platforms.{platform_key}.command is empty"
        )));
    };
    match classify_command_executable_with_options(arg0, allow_bundle_parent_traversal) {
        Ok(CommandExecutableKind::AbsoluteUnix) if platform_key == "windows" => {
            return Some(PluginProblem::InvalidManifest(format!(
                "platforms.{platform_key}.command has invalid executable: POSIX absolute path on Windows"
            )));
        }
        Ok(CommandExecutableKind::AbsoluteWindows) if platform_key != "windows" => {
            return Some(PluginProblem::InvalidManifest(format!(
                "platforms.{platform_key}.command has invalid executable: Windows drive path on {platform_key}"
            )));
        }
        Ok(_) => {}
        Err(reason) => {
            return Some(PluginProblem::InvalidManifest(format!(
                "platforms.{platform_key}.command: {reason}"
            )));
        }
    }
    if platform.command[1..].iter().any(|arg| arg.contains('\0')) {
        return Some(PluginProblem::InvalidManifest(format!(
            "platforms.{platform_key}.command contains NUL byte"
        )));
    }
    if let Some(min_app_version) = &manifest.min_app_version
        && let Some(problem) = check_min_app_version(min_app_version, &environment.app_version)
    {
        return Some(problem);
    }
    if manifest.is_process() && PluginOutput::from_wire_name(&manifest.output).is_none() {
        return Some(PluginProblem::UnsupportedOutput(manifest.output.clone()));
    }
    None
}

fn validate_manifest(manifest: &PluginManifest) -> Option<PluginProblem> {
    if !is_valid_plugin_id(&manifest.id) {
        return Some(PluginProblem::InvalidManifest(format!(
            "invalid id: {}",
            manifest.id
        )));
    }
    if parse_lenient_semver(&manifest.version).is_none() {
        return Some(PluginProblem::InvalidManifest(format!(
            "invalid version: {}",
            manifest.version
        )));
    }
    if let Some(min_app_version) = &manifest.min_app_version
        && parse_lenient_semver(min_app_version).is_none()
    {
        return Some(PluginProblem::InvalidManifest(format!(
            "invalid minAppVersion: {min_app_version}"
        )));
    }
    if manifest.is_process() {
        if manifest.supported_paste_types().is_empty() {
            return Some(PluginProblem::InvalidManifest(
                "no supported pasteTypes".to_owned(),
            ));
        }
        if !manifest.capabilities.is_empty() {
            return Some(PluginProblem::InvalidManifest(
                "capabilities are only supported for service plugins".to_owned(),
            ));
        }
        if manifest.service.is_some() {
            return Some(PluginProblem::InvalidManifest(
                "service configuration is only supported for service plugins".to_owned(),
            ));
        }
    } else if manifest.is_service() {
        let mut seen_caps = HashSet::new();
        for cap in &manifest.capabilities {
            if cap.trim().is_empty() {
                return Some(PluginProblem::InvalidManifest(
                    "blank capability".to_owned(),
                ));
            }
            if !seen_caps.insert(cap.as_str()) {
                return Some(PluginProblem::InvalidManifest(format!(
                    "duplicate capability: {cap}"
                )));
            }
        }
        if let Some(service) = &manifest.service {
            if !(MIN_STARTUP_TIMEOUT_MS..=MAX_STARTUP_TIMEOUT_MS)
                .contains(&service.startup_timeout_ms)
            {
                return Some(PluginProblem::InvalidManifest(format!(
                    "service.startupTimeoutMs must be within {MIN_STARTUP_TIMEOUT_MS}..={MAX_STARTUP_TIMEOUT_MS}"
                )));
            }
            if !(MIN_SHUTDOWN_TIMEOUT_MS..=MAX_SHUTDOWN_TIMEOUT_MS)
                .contains(&service.shutdown_timeout_ms)
            {
                return Some(PluginProblem::InvalidManifest(format!(
                    "service.shutdownTimeoutMs must be within {MIN_SHUTDOWN_TIMEOUT_MS}..={MAX_SHUTDOWN_TIMEOUT_MS}"
                )));
            }
        }
    }
    if manifest.actions.iter().any(|a| a.id.trim().is_empty()) {
        return Some(PluginProblem::InvalidManifest("blank action id".to_owned()));
    }
    if let Some(invalid_action_id) = manifest
        .actions
        .iter()
        .find(|a| !is_valid_plugin_id(&a.id))
        .map(|a| a.id.as_str())
    {
        return Some(PluginProblem::InvalidManifest(format!(
            "invalid action id: {invalid_action_id}"
        )));
    }
    let unique_action_ids: HashSet<&str> = manifest.actions.iter().map(|a| a.id.as_str()).collect();
    if unique_action_ids.len() != manifest.actions.len() {
        return Some(PluginProblem::InvalidManifest(
            "duplicate action id".to_owned(),
        ));
    }
    if manifest.actions.iter().any(|a| a.name.is_empty()) {
        return Some(PluginProblem::InvalidManifest(
            "action without name".to_owned(),
        ));
    }
    if manifest
        .actions
        .iter()
        .any(|a| a.name.values().any(|v| v.trim().is_empty()))
    {
        return Some(PluginProblem::InvalidManifest(
            "blank action name".to_owned(),
        ));
    }
    None
}

/// Checks `min_app_version` against the host `app_version`, returning [`PluginProblem::AppTooOld`]
/// when both parse and the current app version (ignoring pre-release suffixes like `-dev`) is older.
pub fn check_min_app_version(min_app_version: &str, app_version: &str) -> Option<PluginProblem> {
    let required = parse_lenient_semver(min_app_version);
    let current = parse_lenient_semver(app_version).map(LenientSemVer::without_suffixes);
    if let (Some(required), Some(current)) = (required, current)
        && current < required
    {
        return Some(PluginProblem::AppTooOld(min_app_version.to_owned()));
    }
    None
}

/// Compares two plugin SemVer strings using lenient SemVer semantics.
/// Returns `None` if either version fails to parse.
pub fn compare_plugin_versions(left: &str, right: &str) -> Option<Ordering> {
    let a = parse_lenient_semver(left)?;
    let b = parse_lenient_semver(right)?;
    Some(a.cmp(&b))
}

/// Returns `true` when both versions parse and `candidate` is strictly newer than `installed`.
pub fn is_newer_plugin_version(candidate: &str, installed: &str) -> bool {
    compare_plugin_versions(candidate, installed) == Some(Ordering::Greater)
}

/// Matches Kotlin `Regex("[A-Za-z0-9][A-Za-z0-9._-]*")` and additionally rejects `".."` so
/// per-plugin directories such as `plugin-data/<id>` can never traverse out of their root.
pub fn is_valid_plugin_id(id: &str) -> bool {
    if id.contains("..") {
        return false;
    }
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Lenient SemVer matching Kotlin `io.github.z4kn4fein.semver.toVersionOrNull(strict = false)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LenientSemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre_release: Option<Vec<String>>,
}

impl LenientSemVer {
    fn without_suffixes(mut self) -> Self {
        self.pre_release = None;
        self
    }
}

impl PartialOrd for LenientSemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LenientSemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre_release, &other.pre_release) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_pre_release(a, b),
            })
    }
}

fn compare_pre_release(a: &[String], b: &[String]) -> Ordering {
    for (left, right) in a.iter().zip(b.iter()) {
        let ord = match (left.parse::<u64>(), right.parse::<u64>()) {
            (Ok(l), Ok(r)) => l.cmp(&r),
            (Ok(_), Err(_)) => Ordering::Less,
            (Err(_), Ok(_)) => Ordering::Greater,
            (Err(_), Err(_)) => left.cmp(right),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

pub(crate) fn parse_lenient_semver(input: &str) -> Option<LenientSemVer> {
    if input.is_empty() {
        return None;
    }
    let (without_build, build) = match input.split_once('+') {
        Some((head, tail)) => (head, Some(tail)),
        None => (input, None),
    };
    if let Some(build) = build
        && (build.is_empty()
            || build.split('.').any(|part| {
                part.is_empty() || !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            }))
    {
        return None;
    }

    let (core, pre_release) = match without_build.split_once('-') {
        Some((head, tail)) => (head, Some(tail)),
        None => (without_build, None),
    };
    let core_parts: Vec<&str> = core.split('.').collect();
    if core_parts.is_empty() || core_parts.len() > 3 {
        return None;
    }
    let mut nums = [0u64; 3];
    for (idx, part) in core_parts.iter().enumerate() {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        nums[idx] = part.parse::<u64>().ok()?;
    }

    let parsed_pre = if let Some(pre) = pre_release {
        if pre.is_empty() {
            return None;
        }
        let parts: Vec<String> = pre.split('.').map(str::to_owned).collect();
        if parts.iter().any(|part| {
            part.is_empty() || !part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        }) {
            return None;
        }
        Some(parts)
    } else {
        None
    };

    Some(LenientSemVer {
        major: nums[0],
        minor: nums[1],
        patch: nums[2],
        pre_release: parsed_pre,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use crosspaste_core::paste::PasteType;
    use crosspaste_core::platform::Platform;
    use indexmap::IndexMap;

    use super::*;
    use crate::manifest::{PluginAction, PluginManifest, PluginPlatform};

    const MANIFEST_JSON: &str = r#"{
      "id": "com.example.translate",
      "version": "1.2.0",
      "minAppVersion": "2.3.0",
      "name": { "en": "Translate", "zh": "翻译" },
      "pasteTypes": ["text", "html", "files", "future-type"],
      "runtime": "process",
      "headless": false,
      "hosts": ["api.example.com"],
      "platforms": {
        "macos":   { "arch": ["arm64", "x64"], "command": ["/bin/sh", "run.sh"], "requires": ["curl"] },
        "linux":   { "command": ["/bin/sh", "run.sh"], "requires": ["curl"] },
        "windows": { "arch": ["x64"], "command": ["powershell", "-NoProfile", "-File", "run.ps1"] }
      },
      "output": "replaceClipboard",
      "someFutureField": 1
    }"#;

    fn sample_manifest() -> PluginManifest {
        serde_json::from_str(MANIFEST_JSON).unwrap()
    }

    fn env(name: &str, arch: &str, app_version: &str) -> PluginEnvironment {
        PluginEnvironment {
            platform: Platform {
                name: name.to_owned(),
                arch: arch.to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            app_version: app_version.to_owned(),
            runtimes: HashSet::from([RUNTIME_PROCESS.to_owned()]),
        }
    }

    #[test]
    fn parses_documented_manifest_and_ignores_unknown_fields_and_paste_types() {
        let manifest = sample_manifest();
        assert_eq!(manifest.id, "com.example.translate");
        assert_eq!(
            manifest.platforms["macos"].command,
            vec!["/bin/sh", "run.sh"]
        );
        assert_eq!(manifest.hosts, vec!["api.example.com"]);
        assert_eq!(
            manifest.supported_paste_types(),
            HashSet::from([PasteType::TEXT, PasteType::HTML, PasteType::FILE])
        );
    }

    #[test]
    fn display_name_falls_back_from_exact_to_base_language_to_english() {
        let manifest = sample_manifest();
        assert_eq!(manifest.display_name("zh"), "翻译");
        assert_eq!(manifest.display_name("zh_hant"), "翻译");
        assert_eq!(manifest.display_name("zh-CN"), "翻译");

        let mut bcp = manifest.clone();
        bcp.name = IndexMap::from([
            ("zh-Hans".to_owned(), "简体".to_owned()),
            ("en".to_owned(), "English".to_owned()),
        ]);
        assert_eq!(bcp.display_name("zh_Hans"), "简体");
        assert_eq!(manifest.display_name("ja"), "Translate");

        let mut empty = manifest;
        empty.id = "x".to_owned();
        empty.name = IndexMap::new();
        assert_eq!(empty.display_name("en"), "x");
    }

    #[test]
    fn actions_parse_in_order_and_names_fall_back_like_plugin_name() {
        let json = MANIFEST_JSON.replace(
            "\"output\":",
            r#""actions": [
                { "id": "en", "name": { "en": "English" } },
                { "id": "zh-CN", "name": { "zh": "简体中文" } }
            ],
            "output":"#,
        );
        let with_actions: PluginManifest = serde_json::from_str(&json).unwrap();
        let ids: Vec<&str> = with_actions.actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["en", "zh-CN"]);
        assert_eq!(with_actions.actions[1].display_name("zh_hant"), "简体中文");
        assert_eq!(with_actions.actions[1].display_name("ja"), "简体中文");
        assert_eq!(with_actions.actions[0].display_name("zh"), "English");
        assert_eq!(
            check_plugin_compatibility(&with_actions, &env(Platform::MACOS, "aarch64", "2.3.0")),
            None
        );
        assert!(sample_manifest().actions.is_empty());
    }

    #[test]
    fn compatible_on_every_declared_platform_with_raw_arch_values() {
        let manifest = sample_manifest();
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::MACOS, "aarch64", "2.3.0")),
            None
        );
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::MACOS, "x86_64", "2.3.0")),
            None
        );
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::LINUX, "aarch64", "2.3.0")),
            None
        );
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::WINDOWS, "amd64", "2.3.0")),
            None
        );
    }

    #[test]
    fn undeclared_platform_and_arch_are_rejected() {
        let manifest = sample_manifest();
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::WINDOWS, "aarch64", "2.3.0")),
            Some(PluginProblem::UnsupportedArch("arm64".to_owned()))
        );
        let mut no_linux = manifest.clone();
        no_linux.platforms.remove("linux");
        assert_eq!(
            check_plugin_compatibility(&no_linux, &env(Platform::LINUX, "aarch64", "2.3.0")),
            Some(PluginProblem::UnsupportedPlatform("Linux".to_owned()))
        );
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::IPHONE, "aarch64", "2.3.0")),
            Some(PluginProblem::UnsupportedPlatform("iPhone".to_owned()))
        );
    }

    #[test]
    fn min_app_version_ignores_running_prerelease_suffix() {
        let manifest = sample_manifest();
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::MACOS, "aarch64", "2.2.2")),
            Some(PluginProblem::AppTooOld("2.3.0".to_owned()))
        );
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::MACOS, "aarch64", "2.3.0-beta")),
            None
        );
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::MACOS, "aarch64", "2.10.0")),
            None
        );
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::MACOS, "aarch64", "dev")),
            None
        );
    }

    #[test]
    fn unsupported_runtime_and_output_are_reported() {
        let mut js = sample_manifest();
        js.runtime = "js".to_owned();
        assert_eq!(
            check_plugin_compatibility(&js, &env(Platform::MACOS, "aarch64", "2.3.0")),
            Some(PluginProblem::UnsupportedRuntime("js".to_owned()))
        );

        let mut speak = sample_manifest();
        speak.output = "speak".to_owned();
        assert_eq!(
            check_plugin_compatibility(&speak, &env(Platform::MACOS, "aarch64", "2.3.0")),
            Some(PluginProblem::UnsupportedOutput("speak".to_owned()))
        );
    }

    #[test]
    fn invalid_manifests_are_rejected_before_platform_checks() {
        let base = sample_manifest();
        let make = |f: fn(&mut PluginManifest)| {
            let mut m = base.clone();
            f(&mut m);
            m
        };
        let invalid = vec![
            make(|m| m.id = "../escape".to_owned()),
            make(|m| m.version = "latest".to_owned()),
            make(|m| m.paste_types = vec!["video".to_owned()]),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec![],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec!["".to_owned()],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec!["   ".to_owned()],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec!["../escape/evil.sh".to_owned()],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec!["bin/../../evil.sh".to_owned()],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec![r"\\attacker\share\evil.exe".to_owned()],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec![r"C:\Windows\System32\cmd.exe".to_owned()],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.platforms = HashMap::from([(
                    "macos".to_owned(),
                    PluginPlatform {
                        command: vec![".".to_owned()],
                        ..Default::default()
                    },
                )]);
            }),
            make(|m| {
                m.actions = vec![PluginAction {
                    id: " ".to_owned(),
                    name: IndexMap::from([("en".to_owned(), "Blank".to_owned())]),
                }];
            }),
            make(|m| {
                m.actions = vec![PluginAction {
                    id: "invalid id".to_owned(),
                    name: IndexMap::from([("en".to_owned(), "Valid".to_owned())]),
                }];
            }),
            make(|m| {
                m.actions = vec![
                    PluginAction {
                        id: "en".to_owned(),
                        name: IndexMap::from([("en".to_owned(), "A".to_owned())]),
                    },
                    PluginAction {
                        id: "en".to_owned(),
                        name: IndexMap::from([("en".to_owned(), "B".to_owned())]),
                    },
                ];
            }),
            make(|m| {
                m.actions = vec![PluginAction {
                    id: "en".to_owned(),
                    name: IndexMap::new(),
                }];
            }),
            make(|m| {
                m.actions = vec![PluginAction {
                    id: "en".to_owned(),
                    name: IndexMap::from([("en".to_owned(), "".to_owned())]),
                }];
            }),
            make(|m| {
                m.actions = vec![PluginAction {
                    id: "en".to_owned(),
                    name: IndexMap::from([("en".to_owned(), "   ".to_owned())]),
                }];
            }),
        ];
        let environment = env(Platform::MACOS, "aarch64", "2.3.0");
        for item in invalid {
            let problem = check_plugin_compatibility(&item, &environment);
            assert!(
                matches!(problem, Some(PluginProblem::InvalidManifest(_))),
                "{item:?} -> {problem:?}"
            );
        }
    }

    #[test]
    fn invalid_action_id_is_named_in_problem() {
        let mut manifest = sample_manifest();
        manifest.actions = vec![
            PluginAction {
                id: "en".to_owned(),
                name: IndexMap::from([("en".to_owned(), "A".to_owned())]),
            },
            PluginAction {
                id: "bad id".to_owned(),
                name: IndexMap::from([("en".to_owned(), "B".to_owned())]),
            },
        ];
        assert_eq!(
            check_plugin_compatibility(&manifest, &env(Platform::MACOS, "aarch64", "2.3.0")),
            Some(PluginProblem::InvalidManifest(
                "invalid action id: bad id".to_owned()
            ))
        );
    }

    #[test]
    fn arch_normalization_matches_kotlin() {
        assert_eq!(normalize_plugin_arch("aarch64"), "arm64");
        assert_eq!(normalize_plugin_arch("amd64"), "x64");
        assert_eq!(normalize_plugin_arch("X86_64"), "x64");
        assert_eq!(normalize_plugin_arch("riscv64"), "riscv64");
    }

    fn service_env(name: &str, arch: &str, app_version: &str) -> PluginEnvironment {
        PluginEnvironment::desktop_default(
            Platform {
                name: name.to_owned(),
                arch: arch.to_owned(),
                bit_mode: 64,
                version: "15".to_owned(),
            },
            app_version,
        )
    }

    #[test]
    fn service_manifest_allows_omitted_paste_types_and_output_and_validates_capabilities() {
        let json = r#"{
          "id": "com.crosspaste.mouse",
          "version": "1.0.0",
          "minAppVersion": "3.0.0",
          "name": { "en": "CrossPaste Mouse" },
          "runtime": "service",
          "capabilities": ["devices.read", "peer.psk", "clipboard.sync", "account.read"],
          "hosts": ["lan"],
          "service": {
            "startupTimeoutMs": 5000,
            "shutdownTimeoutMs": 3000,
            "restartPolicy": "onFailure"
          },
          "platforms": {
            "macos": { "arch": ["arm64", "x64"], "command": ["./bin/crosspaste-mouse"] }
          }
        }"#;
        let manifest: PluginManifest = serde_json::from_str(json).unwrap();
        assert!(manifest.is_service());
        assert!(manifest.paste_types.is_empty());
        assert!(manifest.output.is_empty());
        assert_eq!(
            check_plugin_compatibility(
                &manifest,
                &service_env(Platform::MACOS, "aarch64", "3.0.0")
            ),
            None
        );

        let mut bad_cap = manifest.clone();
        bad_cap.capabilities = vec!["devices.read".into(), "admin.root".into()];
        assert_eq!(
            check_plugin_compatibility(&bad_cap, &service_env(Platform::MACOS, "aarch64", "3.0.0")),
            Some(PluginProblem::UnsupportedCapability(
                "admin.root".to_owned()
            ))
        );

        let mut dup_cap = manifest.clone();
        dup_cap.capabilities = vec!["devices.read".into(), "devices.read".into()];
        assert!(matches!(
            check_plugin_compatibility(&dup_cap, &service_env(Platform::MACOS, "aarch64", "3.0.0")),
            Some(PluginProblem::InvalidManifest(_))
        ));

        let mut bad_timeout = manifest.clone();
        bad_timeout.service.as_mut().unwrap().startup_timeout_ms = 10;
        assert!(matches!(
            check_plugin_compatibility(
                &bad_timeout,
                &service_env(Platform::MACOS, "aarch64", "3.0.0")
            ),
            Some(PluginProblem::InvalidManifest(_))
        ));

        let mut traversal = manifest;
        traversal.id = "com..escape".into();
        assert!(matches!(
            check_plugin_compatibility(
                &traversal,
                &service_env(Platform::MACOS, "aarch64", "3.0.0")
            ),
            Some(PluginProblem::InvalidManifest(_))
        ));
    }

    #[test]
    fn process_manifest_rejects_service_only_fields() {
        let mut with_caps = sample_manifest();
        with_caps.capabilities = vec!["devices.read".into()];
        assert!(matches!(
            check_plugin_compatibility(
                &with_caps,
                &service_env(Platform::MACOS, "aarch64", "2.3.0")
            ),
            Some(PluginProblem::InvalidManifest(_))
        ));

        let mut with_service = sample_manifest();
        with_service.service = Some(Default::default());
        assert!(matches!(
            check_plugin_compatibility(
                &with_service,
                &service_env(Platform::MACOS, "aarch64", "2.3.0")
            ),
            Some(PluginProblem::InvalidManifest(_))
        ));
    }
}
