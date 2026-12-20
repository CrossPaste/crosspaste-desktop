//! Windows COM implementation of network profile and firewall discovery diagnostics.
//!
//! 1:1 port of Kotlin `WindowsNetworkApi.kt` using `INetworkListManager` (Vista+) and
//! `INetFwPolicy2` (Windows 7+).

use windows::Win32::Foundation::S_FALSE;
use windows::Win32::NetworkManagement::WindowsFirewall::{INetFwPolicy2, INetFwRule, NetFwPolicy2};
use windows::Win32::Networking::NetworkListManager::{
    INetwork, INetworkListManager, NLM_ENUM_NETWORK_CONNECTED,
    NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED, NLM_NETWORK_CATEGORY_PRIVATE,
    NLM_NETWORK_CATEGORY_PUBLIC, NetworkListManager,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, IDispatch};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

use crate::network_profile::{
    NetworkProfile, WindowsNetworkSnapshot, firewall_rule_allows_discovery,
    reduce_most_restrictive_profile,
};
use crate::windows::com::ComGuard;

const BATCH_SIZE: usize = 32;

/// Queries the connected Windows network profile and whether the built-in "Network Discovery"
/// inbound firewall rule group is enabled for that profile.
///
/// Never panics or returns an error: any COM, profile, or firewall failure is logged and absorbed
/// into [`NetworkProfile::Unknown`] / `None` so callers never show false-positive warnings in
/// restricted environments.
pub(crate) fn query() -> WindowsNetworkSnapshot {
    let Some(_com) = ComGuard::init(COINIT_MULTITHREADED) else {
        tracing::warn!(
            "CoInitializeEx(COINIT_MULTITHREADED) failed during Windows network diagnosis"
        );
        return WindowsNetworkSnapshot::UNKNOWN;
    };

    let profile = query_profile();
    let m_dns_allowed = query_mdns_allowed(profile);
    WindowsNetworkSnapshot {
        profile,
        m_dns_allowed,
    }
}

fn query_profile() -> NetworkProfile {
    // SAFETY: COM is initialized on this thread by `ComGuard` above; all returned COM interfaces
    // are owned smart pointers released automatically on drop.
    unsafe {
        let nlm: INetworkListManager = match CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)
        {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "CoCreateInstance(NetworkListManager) failed");
                return NetworkProfile::Unknown;
            }
        };

        let enum_networks = match nlm.GetNetworks(NLM_ENUM_NETWORK_CONNECTED) {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "INetworkListManager::GetNetworks failed");
                return NetworkProfile::Unknown;
            }
        };

        let mut profiles = Vec::new();
        loop {
            let mut slot: [Option<INetwork>; 1] = [None];
            let mut fetched: u32 = 0;
            if enum_networks.Next(&mut slot, Some(&mut fetched)).is_err() || fetched != 1 {
                break;
            }
            let Some(network) = slot[0].take() else {
                break;
            };
            match network.GetCategory() {
                Ok(cat) => {
                    let mapped = if cat == NLM_NETWORK_CATEGORY_PUBLIC {
                        NetworkProfile::Public
                    } else if cat == NLM_NETWORK_CATEGORY_PRIVATE {
                        NetworkProfile::Private
                    } else if cat == NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED {
                        NetworkProfile::DomainAuthenticated
                    } else {
                        NetworkProfile::Unknown
                    };
                    profiles.push(mapped);
                }
                Err(err) => {
                    tracing::debug!(error = %err, "INetwork::GetCategory failed");
                }
            }
        }

        reduce_most_restrictive_profile(profiles)
    }
}

/// Returns:
/// - `Some(true)` — successfully enumerated firewall rules and found an allowing Network Discovery rule.
/// - `Some(false)` — successfully enumerated firewall rules and found no allowing rule.
/// - `None` — could not enumerate (`NetFwPolicy2` unavailable, restricted account, COM failure).
fn query_mdns_allowed(profile: NetworkProfile) -> Option<bool> {
    let profile_bit = profile.firewall_profile_bit()?;

    // SAFETY: COM is initialized on this thread by `ComGuard`; `VARIANT` implements `Drop` via
    // `VariantClear` so all batch elements are released even on early return.
    unsafe {
        let policy: INetFwPolicy2 = match CoCreateInstance(&NetFwPolicy2, None, CLSCTX_ALL) {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "CoCreateInstance(NetFwPolicy2) failed");
                return None;
            }
        };

        let rules = match policy.Rules() {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "INetFwPolicy2::Rules failed");
                return None;
            }
        };

        let raw_enum = match rules._NewEnum() {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "INetFwRules::_NewEnum failed");
                return None;
            }
        };

        let enum_variant: IEnumVARIANT = match raw_enum.cast() {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!(error = %err, "QueryInterface(IEnumVARIANT) failed");
                return None;
            }
        };

        scan_for_allowing_rule(&enum_variant, profile_bit)
    }
}

unsafe fn scan_for_allowing_rule(enum_variant: &IEnumVARIANT, profile_bit: i32) -> Option<bool> {
    loop {
        let mut batch: [VARIANT; BATCH_SIZE] = std::array::from_fn(|_| VARIANT::default());
        let mut fetched: u32 = 0;
        // SAFETY: `batch` holds initialized empty `VARIANT`s; `Next` writes `fetched` elements
        // (<= BATCH_SIZE) and returns `S_OK`, `S_FALSE`, or an error `HRESULT`.
        let hr = unsafe { enum_variant.Next(&mut batch, &mut fetched) };
        if hr.is_err() {
            tracing::warn!(hresult = ?hr, "IEnumVARIANT::Next failed while enumerating firewall rules");
            return None;
        }

        let count = (fetched as usize).min(BATCH_SIZE);
        if count == 0 {
            break;
        }

        for variant in &batch[..count] {
            let Ok(dispatch) = IDispatch::try_from(variant) else {
                continue;
            };
            let Ok(rule) = dispatch.cast::<INetFwRule>() else {
                continue;
            };
            if unsafe { rule_allows_discovery(&rule, profile_bit) } {
                return Some(true);
            }
        }

        if hr == S_FALSE || count < BATCH_SIZE {
            break;
        }
    }

    Some(false)
}

unsafe fn rule_allows_discovery(rule: &INetFwRule, profile_bit: i32) -> bool {
    // SAFETY: `rule` is a valid `INetFwRule` interface pointer obtained via `cast`.
    unsafe {
        let Ok(enabled) = rule.Enabled() else {
            return false;
        };
        if !enabled.as_bool() {
            return false;
        }

        let Ok(direction) = rule.Direction() else {
            return false;
        };
        let Ok(action) = rule.Action() else {
            return false;
        };
        let Ok(profiles) = rule.Profiles() else {
            return false;
        };
        let Ok(grouping) = rule.Grouping() else {
            return false;
        };

        firewall_rule_allows_discovery(
            enabled.as_bool(),
            direction.0,
            action.0,
            profiles,
            &String::from_utf16_lossy(&grouping),
            profile_bit,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_com_network_probe_runs_without_panicking() {
        let snapshot = query();
        assert_ne!(snapshot.profile, NetworkProfile::NotApplicable);
    }
}
