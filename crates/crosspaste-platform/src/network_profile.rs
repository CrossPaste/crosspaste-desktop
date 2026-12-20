//! Windows network profile and firewall discovery diagnostics.
//!
//! 1:1 port of Kotlin `WindowsNetworkApi.kt` and `NetworkProfileService.kt`'s `NetworkProfile` /
//! `WindowsNetworkSnapshot` types.

/// Windows firewall/network category for connected networks, matching Kotlin `NetworkProfile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkProfile {
    Public,
    Private,
    DomainAuthenticated,
    Unknown,
    NotApplicable,
}

impl NetworkProfile {
    /// Returns Kotlin enum `.name` used in persisted `networkBlockingDismissedFingerprint` values.
    #[must_use]
    pub const fn as_kotlin_name(self) -> &'static str {
        match self {
            Self::Public => "PUBLIC",
            Self::Private => "PRIVATE",
            Self::DomainAuthenticated => "DOMAIN_AUTHENTICATED",
            Self::Unknown => "UNKNOWN",
            Self::NotApplicable => "NOT_APPLICABLE",
        }
    }

    /// Relative restrictiveness rank matching Kotlin `WindowsNetworkApi.riskRank`.
    #[must_use]
    pub(crate) const fn risk_rank(self) -> u8 {
        match self {
            Self::Public => 3,
            Self::Private => 2,
            Self::DomainAuthenticated => 1,
            Self::Unknown | Self::NotApplicable => 0,
        }
    }

    /// Matching `NET_FW_PROFILE2_*` bitmask for firewall rule evaluation, or `None` when the
    /// profile does not map to a concrete Windows Firewall profile.
    #[must_use]
    pub const fn firewall_profile_bit(self) -> Option<i32> {
        match self {
            Self::DomainAuthenticated => Some(FW_PROFILE_DOMAIN),
            Self::Private => Some(FW_PROFILE_PRIVATE),
            Self::Public => Some(FW_PROFILE_PUBLIC),
            Self::Unknown | Self::NotApplicable => None,
        }
    }
}

/// Raw snapshot returned by the Windows COM network/firewall probe (`WindowsNetworkSnapshot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsNetworkSnapshot {
    pub profile: NetworkProfile,
    /// `None` means firewall rules could not be determined (COM unavailable, restricted account,
    /// enumeration failed, etc.). Callers must NOT treat `None` as blocked.
    pub m_dns_allowed: Option<bool>,
}

impl WindowsNetworkSnapshot {
    pub const NOT_APPLICABLE: Self = Self {
        profile: NetworkProfile::NotApplicable,
        m_dns_allowed: None,
    };

    pub const UNKNOWN: Self = Self {
        profile: NetworkProfile::Unknown,
        m_dns_allowed: None,
    };
}

/// Locale-independent group resource ID for the built-in Windows "Network Discovery" firewall
/// rule group (`WindowsNetworkApi.NETWORK_DISCOVERY_GROUPING`).
pub const NETWORK_DISCOVERY_GROUPING: &str = "@FirewallAPI.dll,-32752";

pub const FW_PROFILE_DOMAIN: i32 = 0x1;
pub const FW_PROFILE_PRIVATE: i32 = 0x2;
pub const FW_PROFILE_PUBLIC: i32 = 0x4;
pub const FW_PROFILE_ALL: i32 = 0x7FFF_FFFF;

pub const NET_FW_RULE_DIR_IN_VALUE: i32 = 1;
pub const NET_FW_ACTION_ALLOW_VALUE: i32 = 1;

/// Reduces an iterator of connected network profiles to the most restrictive one
/// (`PUBLIC` > `PRIVATE` > `DOMAIN_AUTHENTICATED` > `UNKNOWN`).
#[must_use]
pub fn reduce_most_restrictive_profile(
    profiles: impl IntoIterator<Item = NetworkProfile>,
) -> NetworkProfile {
    let mut best = NetworkProfile::Unknown;
    for current in profiles {
        if current.risk_rank() > best.risk_rank() {
            best = current;
        }
    }
    best
}

/// Pure predicate matching Kotlin `WindowsNetworkApi.ruleAllowsDiscovery`.
#[must_use]
pub fn firewall_rule_allows_discovery(
    enabled: bool,
    direction: i32,
    action: i32,
    profiles: i32,
    grouping: &str,
    profile_bit: i32,
) -> bool {
    if !enabled {
        return false;
    }
    if direction != NET_FW_RULE_DIR_IN_VALUE {
        return false;
    }
    if action != NET_FW_ACTION_ALLOW_VALUE {
        return false;
    }
    let matches_profile = profiles == FW_PROFILE_ALL || (profiles & profile_bit) != 0;
    if !matches_profile {
        return false;
    }
    grouping.eq_ignore_ascii_case(NETWORK_DISCOVERY_GROUPING)
}

/// Queries the active Windows network profile and Network Discovery firewall rules.
///
/// On non-Windows platforms this always returns [`WindowsNetworkSnapshot::NOT_APPLICABLE`].
#[must_use]
pub fn query_windows_network_snapshot() -> WindowsNetworkSnapshot {
    #[cfg(windows)]
    {
        crate::windows::network_profile::query()
    }
    #[cfg(not(windows))]
    {
        WindowsNetworkSnapshot::NOT_APPLICABLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduce_profile_prefers_most_restrictive() {
        assert_eq!(reduce_most_restrictive_profile([]), NetworkProfile::Unknown);
        assert_eq!(
            reduce_most_restrictive_profile([
                NetworkProfile::DomainAuthenticated,
                NetworkProfile::Private,
            ]),
            NetworkProfile::Private
        );
        assert_eq!(
            reduce_most_restrictive_profile([
                NetworkProfile::Private,
                NetworkProfile::Public,
                NetworkProfile::DomainAuthenticated,
            ]),
            NetworkProfile::Public
        );
        assert_eq!(
            reduce_most_restrictive_profile([
                NetworkProfile::Unknown,
                NetworkProfile::DomainAuthenticated,
            ]),
            NetworkProfile::DomainAuthenticated
        );
    }

    #[test]
    fn firewall_rule_predicate_matches_kotlin_rules() {
        assert!(firewall_rule_allows_discovery(
            true,
            NET_FW_RULE_DIR_IN_VALUE,
            NET_FW_ACTION_ALLOW_VALUE,
            FW_PROFILE_PRIVATE,
            NETWORK_DISCOVERY_GROUPING,
            FW_PROFILE_PRIVATE,
        ));
        assert!(firewall_rule_allows_discovery(
            true,
            NET_FW_RULE_DIR_IN_VALUE,
            NET_FW_ACTION_ALLOW_VALUE,
            FW_PROFILE_ALL,
            "@firewallapi.dll,-32752",
            FW_PROFILE_PUBLIC,
        ));
        // Disabled rule must not match.
        assert!(!firewall_rule_allows_discovery(
            false,
            NET_FW_RULE_DIR_IN_VALUE,
            NET_FW_ACTION_ALLOW_VALUE,
            FW_PROFILE_ALL,
            NETWORK_DISCOVERY_GROUPING,
            FW_PROFILE_PUBLIC,
        ));
        // Outbound rule (dir=2) must not match.
        assert!(!firewall_rule_allows_discovery(
            true,
            2,
            NET_FW_ACTION_ALLOW_VALUE,
            FW_PROFILE_ALL,
            NETWORK_DISCOVERY_GROUPING,
            FW_PROFILE_PUBLIC,
        ));
        // Block rule (action=0) must not match.
        assert!(!firewall_rule_allows_discovery(
            true,
            NET_FW_RULE_DIR_IN_VALUE,
            0,
            FW_PROFILE_ALL,
            NETWORK_DISCOVERY_GROUPING,
            FW_PROFILE_PUBLIC,
        ));
        // Profile mismatch must not match.
        assert!(!firewall_rule_allows_discovery(
            true,
            NET_FW_RULE_DIR_IN_VALUE,
            NET_FW_ACTION_ALLOW_VALUE,
            FW_PROFILE_PRIVATE | FW_PROFILE_DOMAIN,
            NETWORK_DISCOVERY_GROUPING,
            FW_PROFILE_PUBLIC,
        ));
        // Separate built-in mDNS-In-UDP rule (different grouping) must not match.
        assert!(!firewall_rule_allows_discovery(
            true,
            NET_FW_RULE_DIR_IN_VALUE,
            NET_FW_ACTION_ALLOW_VALUE,
            FW_PROFILE_ALL,
            "@FirewallAPI.dll,-37302",
            FW_PROFILE_PUBLIC,
        ));
    }

    #[test]
    fn kotlin_profile_names_match_wire_format() {
        assert_eq!(NetworkProfile::Public.as_kotlin_name(), "PUBLIC");
        assert_eq!(NetworkProfile::Private.as_kotlin_name(), "PRIVATE");
        assert_eq!(
            NetworkProfile::DomainAuthenticated.as_kotlin_name(),
            "DOMAIN_AUTHENTICATED"
        );
        assert_eq!(NetworkProfile::Unknown.as_kotlin_name(), "UNKNOWN");
        assert_eq!(
            NetworkProfile::NotApplicable.as_kotlin_name(),
            "NOT_APPLICABLE"
        );
    }
}
