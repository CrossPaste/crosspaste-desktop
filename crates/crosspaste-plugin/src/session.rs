//! In-memory ephemeral session registry authenticating `runtime: "service"` plugins against
//! `/plugin/v1/*`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use crosspaste_crypto::pairing::key_schedule::constant_time_equals;
use tokio::sync::watch;

/// Authenticated session metadata resolved from an active `X-CrossPaste-Plugin-Token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSession {
    pub plugin_id: String,
    pub plugin_version: String,
    pub run_id: String,
    pub capabilities: HashSet<String>,
    pub data_dir: PathBuf,
}

impl PluginSession {
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }
}

/// Maps ephemeral 256-bit hex tokens to active [`PluginSession`] records.
///
/// Tokens are issued only to running service plugin processes via `stdin` bootstrap and are
/// revoked immediately when the process stops, crashes, or restarts.
pub struct PluginSessionRegistry {
    sessions: Mutex<HashMap<String, PluginSession>>,
    revocation_tx: watch::Sender<u64>,
}

impl Default for PluginSessionRegistry {
    fn default() -> Self {
        let (revocation_tx, _) = watch::channel(0u64);
        Self {
            sessions: Mutex::new(HashMap::new()),
            revocation_tx,
        }
    }
}

impl PluginSessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn issue_session(&self, session: PluginSession) -> String {
        let token = generate_session_token();
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        sessions.insert(token.clone(), session);
        token
    }

    /// Authenticates `provided_token` using constant-time equality across every active session
    /// so response timing never leaks token prefixes.
    pub fn authenticate(&self, provided_token: &str) -> Option<PluginSession> {
        let provided = provided_token.as_bytes();
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut matched: Option<PluginSession> = None;
        for (stored_token, session) in sessions.iter() {
            if constant_time_equals(stored_token.as_bytes(), provided) {
                matched = Some(session.clone());
            }
        }
        matched
    }

    pub fn revoke_token(&self, token: &str) {
        let removed = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            sessions.remove(token).is_some()
        };
        if removed {
            self.notify_revocation();
        }
    }

    pub fn revoke_plugin(&self, plugin_id: &str) {
        let removed = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let before = sessions.len();
            sessions.retain(|_, session| session.plugin_id != plugin_id);
            sessions.len() != before
        };
        if removed {
            self.notify_revocation();
        }
    }

    pub fn clear(&self) {
        let removed = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let was_non_empty = !sessions.is_empty();
            sessions.clear();
            was_non_empty
        };
        if removed {
            self.notify_revocation();
        }
    }

    pub fn is_run_active(&self, run_id: &str) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .any(|session| session.run_id == run_id)
    }

    pub fn subscribe_revocations(&self) -> watch::Receiver<u64> {
        self.revocation_tx.subscribe()
    }

    fn notify_revocation(&self) {
        self.revocation_tx.send_modify(|rev| {
            *rev = rev.wrapping_add(1);
        });
    }

    pub fn active_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

fn generate_session_token() -> String {
    let bytes = crosspaste_crypto::random_bytes(32);
    let mut out = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_session(plugin_id: &str, run_id: &str) -> PluginSession {
        PluginSession {
            plugin_id: plugin_id.to_owned(),
            plugin_version: "1.0.0".to_owned(),
            run_id: run_id.to_owned(),
            capabilities: HashSet::from(["devices.read".to_owned()]),
            data_dir: PathBuf::from("/tmp/plugin-data/demo"),
        }
    }

    #[test]
    fn issues_authenticates_and_revokes_tokens() {
        let registry = PluginSessionRegistry::new();
        let token_a = registry.issue_session(sample_session("com.example.a", "run-1"));
        let token_b = registry.issue_session(sample_session("com.example.b", "run-2"));

        assert_eq!(token_a.len(), 64);
        assert_ne!(token_a, token_b);
        assert_eq!(registry.active_count(), 2);

        let authed = registry.authenticate(&token_a).unwrap();
        assert_eq!(authed.plugin_id, "com.example.a");
        assert!(authed.has_capability("devices.read"));
        assert!(!authed.has_capability("peer.psk"));

        assert!(registry.authenticate("wrong").is_none());
        assert!(registry.authenticate(&token_a[..63]).is_none());

        registry.revoke_token(&token_a);
        assert!(registry.authenticate(&token_a).is_none());
        assert!(registry.authenticate(&token_b).is_some());
        assert_eq!(registry.active_count(), 1);

        registry.revoke_plugin("com.example.b");
        assert!(registry.authenticate(&token_b).is_none());
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn clear_revokes_all_active_sessions() {
        let registry = PluginSessionRegistry::new();
        let t1 = registry.issue_session(sample_session("com.example.a", "1"));
        let t2 = registry.issue_session(sample_session("com.example.a", "2"));
        registry.clear();
        assert_eq!(registry.active_count(), 0);
        assert!(registry.authenticate(&t1).is_none());
        assert!(registry.authenticate(&t2).is_none());
    }
}
