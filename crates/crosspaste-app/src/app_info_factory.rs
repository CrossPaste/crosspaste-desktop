//! Port of Kotlin `DesktopAppInfoFactory`: this device's `AppInfo`.

use crosspaste_core::app_info::AppInfo;

use crate::paths;

/// Kotlin `SyncApi.PAIRING_VERSION`. Kotlin falls back to 2 when its OpenSSL backend is
/// missing; the Rust SPAKE2 provider is always available.
pub const PAIRING_VERSION: i32 = 3;

pub fn create_app_info(app_instance_id: String) -> AppInfo {
    AppInfo {
        app_instance_id,
        app_version: version(),
        app_revision: "Unknown".into(),
        user_name: user_name(),
        pairing_version: Some(PAIRING_VERSION),
        // Kept `None` until the server listener accepts TLS and serves the bootstrap flow.
        max_transport_version: None,
        tls_cert_spki_sha256: None,
    }
}

/// Kotlin `getUserName`: the name of `user.home`, which is empty for a home such as `/`.
fn user_name() -> String {
    paths::home_dir_name().unwrap_or_else(|e| {
        tracing::warn!("no user name from the home directory ({e}); using an empty one");
        String::new()
    })
}

/// Kotlin appends `-dev` in the `DEVELOPMENT` environment; debug builds are that environment.
fn version() -> String {
    let version = env!("CARGO_PKG_VERSION");
    if cfg!(debug_assertions) {
        format!("{version}-dev")
    } else {
        version.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_app_info_advertises_pairing_v3_without_premature_v4_transport() {
        let info = create_app_info("instance-1".into());
        assert_eq!(info.app_instance_id, "instance-1");
        assert_eq!(info.pairing_version, Some(PAIRING_VERSION));
        assert_eq!(info.max_transport_version, None);
        assert_eq!(info.tls_cert_spki_sha256, None);
    }
}
