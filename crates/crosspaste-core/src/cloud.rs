//! Shared CrossPaste Cloud sync domain types (`CloudTargetScope`).
//!
//! Wire format matches `crosspaste-mobile` `CloudTargetScope` and
//! `cloud-envelope-vectors.json` byte for byte.

use indexmap::IndexSet;
use serde::{Deserialize, Serialize};

use crate::platform::Platform;

/// Delivery recipient filter stored in `CloudOutboxEntity.targetScope` and embedded inside the
/// encrypted `CloudItemPayloadV1` manifest.
///
/// Uses [`IndexSet`] to preserve wire element order (matching Kotlin `LinkedHashSet`) while
/// providing order-independent set equality.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CloudTargetScope {
    #[default]
    #[serde(rename = "all")]
    All,
    #[serde(rename = "include_devices")]
    IncludeDevices {
        #[serde(rename = "appInstanceIds")]
        app_instance_ids: IndexSet<String>,
    },
    #[serde(rename = "exclude_platforms")]
    ExcludePlatforms {
        #[serde(rename = "platforms")]
        platforms: IndexSet<String>,
        #[serde(
            rename = "includeDeviceIds",
            default,
            skip_serializing_if = "IndexSet::is_empty"
        )]
        include_device_ids: IndexSet<String>,
    },
}

impl CloudTargetScope {
    pub fn include_devices<I, S>(app_instance_ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::IncludeDevices {
            app_instance_ids: app_instance_ids.into_iter().map(Into::into).collect(),
        }
    }

    pub fn exclude_platforms<I, S>(platforms: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::ExcludePlatforms {
            platforms: platforms.into_iter().map(Into::into).collect(),
            include_device_ids: IndexSet::new(),
        }
    }

    pub fn matches(&self, app_instance_id: &str, platform: &Platform) -> bool {
        self.matches_platform_name(app_instance_id, &platform.name)
    }

    pub fn matches_platform_name(&self, app_instance_id: &str, platform_name: &str) -> bool {
        match self {
            Self::All => true,
            Self::IncludeDevices { app_instance_ids } => app_instance_ids.contains(app_instance_id),
            Self::ExcludePlatforms {
                platforms,
                include_device_ids,
            } => {
                if include_device_ids.contains(app_instance_id) {
                    return true;
                }
                if platforms.is_empty() {
                    return true;
                }
                let candidate = Platform::normalize_token(platform_name);
                !platforms
                    .iter()
                    .any(|excluded| Platform::normalize_token(excluded) == candidate)
            }
        }
    }

    /// Merges this delivery scope with `other` by exact set union so repeated outbox enqueues or
    /// `PATCH /manifest` expansions for `(accountId, pasteUuid)` expand recipients without
    /// unintentionally dropping platform exclusions:
    /// - [`Self::All`] absorbs any other scope.
    /// - [`Self::IncludeDevices`] merges by device ID union.
    /// - [`Self::ExcludePlatforms`] merges by normalized platform intersection and explicit device
    ///   union (`(¬P1 ∪ I1) ∪ (¬P2 ∪ I2) = ¬(P1 ∩ P2) ∪ (I1 ∪ I2)`).
    /// - Heterogeneous combinations ([`Self::ExcludePlatforms`] + [`Self::IncludeDevices`]) keep
    ///   the platform exclusion intact while unioning the explicitly targeted devices into
    ///   `include_device_ids` (`(¬P ∪ I) ∪ D = ¬P ∪ (I ∪ D)`).
    pub fn merge(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::All, _) | (_, Self::All) => Self::All,
            (
                Self::IncludeDevices {
                    app_instance_ids: lhs,
                },
                Self::IncludeDevices {
                    app_instance_ids: rhs,
                },
            ) => Self::IncludeDevices {
                app_instance_ids: union_sets(lhs, rhs),
            },
            (
                Self::ExcludePlatforms {
                    platforms,
                    include_device_ids,
                },
                Self::IncludeDevices { app_instance_ids },
            )
            | (
                Self::IncludeDevices { app_instance_ids },
                Self::ExcludePlatforms {
                    platforms,
                    include_device_ids,
                },
            ) => {
                if platforms.is_empty() {
                    Self::All
                } else {
                    Self::ExcludePlatforms {
                        platforms: platforms.clone(),
                        include_device_ids: union_sets(include_device_ids, app_instance_ids),
                    }
                }
            }
            (
                Self::ExcludePlatforms {
                    platforms: lhs_platforms,
                    include_device_ids: lhs_ids,
                },
                Self::ExcludePlatforms {
                    platforms: rhs_platforms,
                    include_device_ids: rhs_ids,
                },
            ) => {
                let rhs_normalized: IndexSet<String> = rhs_platforms
                    .iter()
                    .map(|p| Platform::normalize_token(p))
                    .collect();
                let intersection: IndexSet<String> = lhs_platforms
                    .iter()
                    .filter(|p| rhs_normalized.contains(&Platform::normalize_token(p)))
                    .cloned()
                    .collect();
                if intersection.is_empty() {
                    Self::All
                } else {
                    Self::ExcludePlatforms {
                        platforms: intersection,
                        include_device_ids: union_sets(lhs_ids, rhs_ids),
                    }
                }
            }
        }
    }

    pub fn encode_to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn decode_from_json(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }
}

fn union_sets(lhs: &IndexSet<String>, rhs: &IndexSet<String>) -> IndexSet<String> {
    let mut merged = IndexSet::with_capacity(lhs.len() + rhs.len());
    merged.extend(lhs.iter().cloned());
    merged.extend(rhs.iter().cloned());
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_json_matches_cloud_envelope_vectors_exactly() {
        assert_eq!(
            CloudTargetScope::All.encode_to_json().unwrap(),
            r#"{"type":"all"}"#
        );

        let include = CloudTargetScope::include_devices(["mac-office-01", "android-pixel-02"]);
        let include_json = include.encode_to_json().unwrap();
        assert_eq!(
            include_json,
            r#"{"type":"include_devices","appInstanceIds":["mac-office-01","android-pixel-02"]}"#
        );
        assert_eq!(
            CloudTargetScope::decode_from_json(&include_json).unwrap(),
            include
        );

        let exclude = CloudTargetScope::exclude_platforms(["macos", "ios"]);
        let exclude_json = exclude.encode_to_json().unwrap();
        assert_eq!(
            exclude_json,
            r#"{"type":"exclude_platforms","platforms":["macos","ios"]}"#
        );
        assert_eq!(
            CloudTargetScope::decode_from_json(&exclude_json).unwrap(),
            exclude
        );
    }

    #[test]
    fn matches_normalizes_platform_tokens_and_respects_include_override() {
        let scope = CloudTargetScope::ExcludePlatforms {
            platforms: IndexSet::from(["macos".to_owned(), "ios".to_owned()]),
            include_device_ids: IndexSet::from(["mac-override".to_owned()]),
        };

        assert!(!scope.matches("mac-1", &Platform::named(Platform::MACOS)));
        assert!(!scope.matches("iphone-1", &Platform::named(Platform::IPHONE)));
        assert!(scope.matches("ipad-1", &Platform::named(Platform::IPAD)));
        assert!(scope.matches("android-1", &Platform::named(Platform::ANDROID)));
        assert!(scope.matches("mac-override", &Platform::named(Platform::MACOS)));
    }

    #[test]
    fn merge_computes_exact_set_union_across_all_variants() {
        let inc_a = CloudTargetScope::include_devices(["dev-a"]);
        let inc_b = CloudTargetScope::include_devices(["dev-b"]);
        assert_eq!(
            inc_a.merge(&inc_b),
            CloudTargetScope::include_devices(["dev-a", "dev-b"])
        );

        let ex_apple = CloudTargetScope::exclude_platforms(["macos", "ios"]);
        let ex_mac_win = CloudTargetScope::exclude_platforms(["Macos", "windows"]);
        assert_eq!(
            ex_apple.merge(&ex_mac_win),
            CloudTargetScope::exclude_platforms(["macos"])
        );

        // Disjoint exclusions cover every platform -> All.
        let ex_android = CloudTargetScope::exclude_platforms(["android"]);
        assert_eq!(ex_apple.merge(&ex_android), CloudTargetScope::All);

        // Heterogeneous merge preserves exclusion and adds explicit override.
        let merged = ex_apple.merge(&inc_a);
        assert_eq!(
            merged,
            CloudTargetScope::ExcludePlatforms {
                platforms: IndexSet::from(["macos".to_owned(), "ios".to_owned()]),
                include_device_ids: IndexSet::from(["dev-a".to_owned()]),
            }
        );
        assert!(merged.matches("dev-a", &Platform::named(Platform::MACOS)));
        assert!(!merged.matches("dev-other", &Platform::named(Platform::MACOS)));
        assert!(merged.matches("dev-other", &Platform::named(Platform::LINUX)));

        assert_eq!(CloudTargetScope::All.merge(&inc_a), CloudTargetScope::All);
        assert_eq!(inc_a.merge(&CloudTargetScope::All), CloudTargetScope::All);
    }

    #[test]
    fn extension_platform_aliases_match_and_merge_consistently() {
        let exclude_ext = CloudTargetScope::ExcludePlatforms {
            platforms: IndexSet::from(["extension".to_owned()]),
            include_device_ids: IndexSet::from(["ext-override".to_owned()]),
        };

        assert!(!exclude_ext.matches("ext-1", &Platform::named(Platform::CHROME_EXTENSION)));
        assert!(!exclude_ext.matches_platform_name("ext-1", "extension"));
        assert!(!exclude_ext.matches_platform_name("ext-1", "chrome_extension"));
        assert!(exclude_ext.matches("ext-override", &Platform::named(Platform::CHROME_EXTENSION)));
        assert!(exclude_ext.matches("mac-1", &Platform::named(Platform::MACOS)));

        let exclude_legacy = CloudTargetScope::exclude_platforms(["chrome_extension", "macos"]);
        assert_eq!(
            exclude_ext.merge(&exclude_legacy),
            CloudTargetScope::ExcludePlatforms {
                platforms: IndexSet::from(["extension".to_owned()]),
                include_device_ids: IndexSet::from(["ext-override".to_owned()]),
            }
        );

        let exclude_apple = CloudTargetScope::exclude_platforms(["macos", "ios", "ipados"]);
        assert!(exclude_apple.matches_platform_name("ext-1", "extension"));
    }
}
