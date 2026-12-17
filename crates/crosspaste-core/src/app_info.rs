use serde::{Deserialize, Serialize};

use crate::codec::base64_bytes_opt;

pub const APP_NAME: &str = "CrossPaste";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub app_instance_id: String,
    pub app_version: String,
    pub app_revision: String,
    pub user_name: String,
    /// Absent on peers that predate pairing v3.
    #[serde(default)]
    pub pairing_version: Option<i32>,
    /// Highest sync transport protocol version supported by this peer (e.g. `4` for TLS/mTLS).
    /// Absent on v3 and earlier peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_transport_version: Option<i32>,
    /// Optional 32-byte SHA-256 fingerprint of this peer's TLS certificate SPKI (Base64 on the
    /// wire), attached to QR pairing payloads so clients can pin the certificate on first contact.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "base64_bytes_opt"
    )]
    pub tls_cert_spki_sha256: Option<Vec<u8>>,
}

impl AppInfo {
    pub fn display_version(&self) -> String {
        if self.app_revision == "Unknown" {
            self.app_version.clone()
        } else {
            format!("{} ({})", self.app_version, self.app_revision)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    #[test]
    fn optional_tls_fields_are_omitted_when_none_and_round_trip_when_present() {
        let legacy = AppInfo {
            app_instance_id: "app-1".into(),
            app_version: "3.0.0".into(),
            app_revision: "Unknown".into(),
            user_name: "alice".into(),
            pairing_version: Some(3),
            max_transport_version: None,
            tls_cert_spki_sha256: None,
        };
        let legacy_json = serde_json::to_string(&legacy).unwrap();
        assert!(!legacy_json.contains("maxTransportVersion"));
        assert!(!legacy_json.contains("tlsCertSpkiSha256"));
        assert_eq!(
            serde_json::from_str::<AppInfo>(&legacy_json).unwrap(),
            legacy
        );

        let spki = vec![0xAB; 32];
        let v4 = AppInfo {
            max_transport_version: Some(4),
            tls_cert_spki_sha256: Some(spki.clone()),
            ..legacy.clone()
        };
        let v4_json = serde_json::to_string(&v4).unwrap();
        let value: serde_json::Value = serde_json::from_str(&v4_json).unwrap();
        assert_eq!(value["maxTransportVersion"], 4);
        assert_eq!(value["tlsCertSpkiSha256"], codec::base64_encode(&spki));
        assert_eq!(serde_json::from_str::<AppInfo>(&v4_json).unwrap(), v4);
    }

    #[test]
    fn deserializes_explicit_nulls_and_ignores_unknown_fields() {
        let json = r#"{
            "appInstanceId": "app-2",
            "appVersion": "3.0.0",
            "appRevision": "123",
            "userName": "bob",
            "pairingVersion": 3,
            "maxTransportVersion": null,
            "tlsCertSpkiSha256": null,
            "futureCapability": true
        }"#;
        let parsed: AppInfo = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.max_transport_version, None);
        assert_eq!(parsed.tls_cert_spki_sha256, None);

        let bad_base64 = r#"{
            "appInstanceId": "app-2",
            "appVersion": "3.0.0",
            "appRevision": "123",
            "userName": "bob",
            "pairingVersion": 3,
            "tlsCertSpkiSha256": "not valid base64!"
        }"#;
        assert!(serde_json::from_str::<AppInfo>(bad_base64).is_err());
    }
}
