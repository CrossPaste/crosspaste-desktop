//! Builds the TLS 1.3 `rustls::ServerConfig` for [`crate::net::server::PasteServer`].

use std::sync::Arc;

use crosspaste_crypto::TlsIdentity;
use rustls::ServerConfig;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

use super::verifier::OptionalSelfSignedClientCertVerifier;

/// Constructs a TLS 1.3-only `ServerConfig` backed by this device's long-lived [`TlsIdentity`]
/// and [`OptionalSelfSignedClientCertVerifier`].
pub fn build_server_config(tls_identity: &TlsIdentity) -> Result<Arc<ServerConfig>, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(OptionalSelfSignedClientCertVerifier::new(
        provider.signature_verification_algorithms,
    ));
    let cert_chain = vec![CertificateDer::from(
        tls_identity.certificate_der().to_vec(),
    )];
    let private_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        tls_identity.private_key_pkcs8_der().to_vec(),
    ));

    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(cert_chain, private_key)?;
    // HTTP/1.1 is required so both standard REST routes and RFC 6455 WebSocket upgrades work
    // identically over TLS.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}
