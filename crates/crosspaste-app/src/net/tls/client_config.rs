//! Client-side Protocol v4 TLS 1.3 / mTLS configuration and SPKI certificate verifiers.
//!
//! CrossPaste LAN peers authenticate using long-lived self-signed ECDSA P-256 certificates
//! without any shared CA or IP/hostname SAN coupling:
//! - [`PinnedSpkiServerVerifier`] verifies that the server certificate's SPKI SHA-256 matches the
//!   expected 32-byte pin and proves possession of the private key via TLS 1.3 `CertificateVerify`.
//! - [`RecordingSpkiServerVerifier`] accepts any structurally valid self-signed server certificate
//!   over TLS 1.3 and records its observed SPKI SHA-256 for discovery, bootstrap, or pairing
//!   channel binding.

use std::fmt;
use std::sync::{Arc, Mutex};

use crosspaste_crypto::tls_identity::extract_spki_sha256;
use crosspaste_crypto::{SpkiSha256, TlsIdentity};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error, OtherError, PeerIncompatible,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};

use crate::concurrency::lock;

/// Error attached to `CertificateError::Other` when the server's SPKI SHA-256 does not match the
/// pinned fingerprint for the target peer.
#[derive(Debug)]
pub(crate) struct SpkiPinMismatch;

impl fmt::Display for SpkiPinMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("server certificate SPKI SHA-256 does not match pinned peer fingerprint")
    }
}

impl std::error::Error for SpkiPinMismatch {}

/// Returns `true` if `error` (or any cause in its error chain, including custom payloads wrapped
/// in `std::io::Error`) was caused by [`PinnedSpkiServerVerifier`] rejecting a server certificate
/// whose SPKI SHA-256 did not match the pinned peer fingerprint.
pub(crate) fn is_tls_pin_mismatch(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = source {
        if is_pin_mismatch_node(err) {
            return true;
        }
        // `std::io::Error::source()` forwards to its inner error's `source()`, skipping the
        // inner custom error itself (where `tokio-rustls` stores `rustls::Error`, whose own
        // `source()` returns `None`). Inspect `get_ref()` explicitly.
        if let Some(io_err) = err.downcast_ref::<std::io::Error>()
            && let Some(inner) = io_err.get_ref()
            && is_tls_pin_mismatch(inner)
        {
            return true;
        }
        source = err.source();
    }
    false
}

fn is_pin_mismatch_node(err: &(dyn std::error::Error + 'static)) -> bool {
    if err.downcast_ref::<SpkiPinMismatch>().is_some() {
        return true;
    }
    matches!(
        err.downcast_ref::<Error>(),
        Some(Error::InvalidCertificate(CertificateError::Other(other)))
            if other.0.downcast_ref::<SpkiPinMismatch>().is_some()
    )
}

/// Server certificate verifier enforcing an exact 32-byte SPKI SHA-256 pin over TLS 1.3.
///
/// Deliberately ignores SAN hostnames/IPs and wall-clock certificate validity windows so LAN IP
/// churn and slight clock skew never break paired devices while still strictly binding the TLS
/// channel to the pinned peer public key.
pub struct PinnedSpkiServerVerifier {
    expected_spki: SpkiSha256,
    supported_algs: WebPkiSupportedAlgorithms,
}

impl PinnedSpkiServerVerifier {
    pub fn new(expected_spki: SpkiSha256, supported_algs: WebPkiSupportedAlgorithms) -> Self {
        Self {
            expected_spki,
            supported_algs,
        }
    }
}

impl fmt::Debug for PinnedSpkiServerVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedSpkiServerVerifier")
            .finish_non_exhaustive()
    }
}

impl ServerCertVerifier for PinnedSpkiServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let observed = extract_spki_sha256(end_entity.as_ref())
            .map_err(|_| Error::InvalidCertificate(CertificateError::BadEncoding))?;
        if observed != self.expected_spki {
            return Err(Error::InvalidCertificate(CertificateError::Other(
                OtherError(Arc::new(SpkiPinMismatch)),
            )));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::PeerIncompatible(PeerIncompatible::Tls12NotOffered))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

/// Unpinned TLS 1.3 server certificate verifier that validates certificate structure and handshake
/// key possession while recording the observed server SPKI SHA-256.
///
/// Used for public discovery (`/sync/telnet`, `/sync/syncInfo`, `/sync/showPairingCode`) as well
/// as single-connection bootstrap and pairing handshakes that bind the recorded SPKI in a
/// higher-layer MAC/transcript.
pub struct RecordingSpkiServerVerifier {
    observed_spki: Mutex<Option<SpkiSha256>>,
    supported_algs: WebPkiSupportedAlgorithms,
}

impl RecordingSpkiServerVerifier {
    pub fn new(supported_algs: WebPkiSupportedAlgorithms) -> Self {
        Self {
            observed_spki: Mutex::new(None),
            supported_algs,
        }
    }

    /// Returns the SPKI SHA-256 observed during the most recent TLS handshake on this verifier.
    pub fn observed_spki(&self) -> Option<SpkiSha256> {
        *lock(&self.observed_spki)
    }
}

impl fmt::Debug for RecordingSpkiServerVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordingSpkiServerVerifier")
            .finish_non_exhaustive()
    }
}

impl ServerCertVerifier for RecordingSpkiServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let observed = extract_spki_sha256(end_entity.as_ref())
            .map_err(|_| Error::InvalidCertificate(CertificateError::BadEncoding))?;
        *lock(&self.observed_spki) = Some(observed);
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(Error::PeerIncompatible(PeerIncompatible::Tls12NotOffered))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.supported_algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.supported_algs.supported_schemes()
    }
}

fn finish_client_config(
    provider: Arc<rustls::crypto::CryptoProvider>,
    verifier: Arc<dyn ServerCertVerifier>,
    client_identity: Option<&TlsIdentity>,
) -> Result<ClientConfig, Error> {
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let mut config = match client_identity {
        Some(identity) => builder.with_client_auth_cert(
            vec![CertificateDer::from(identity.certificate_der().to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                identity.private_key_pkcs8_der().to_vec(),
            )),
        )?,
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Builds a TLS 1.3-only `ClientConfig` pinned to `expected_server_spki` and presenting this
/// device's long-lived [`TlsIdentity`] for mTLS client authentication.
pub fn build_pinned_client_config(
    expected_server_spki: SpkiSha256,
    client_identity: &TlsIdentity,
) -> Result<ClientConfig, Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(PinnedSpkiServerVerifier::new(
        expected_server_spki,
        provider.signature_verification_algorithms,
    ));
    finish_client_config(provider, verifier, Some(client_identity))
}

/// Builds a TLS 1.3-only unpinned `ClientConfig` backed by a [`RecordingSpkiServerVerifier`],
/// optionally presenting `client_identity` for mTLS.
pub fn build_unpinned_client_config(
    client_identity: Option<&TlsIdentity>,
) -> Result<(ClientConfig, Arc<RecordingSpkiServerVerifier>), Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = Arc::new(RecordingSpkiServerVerifier::new(
        provider.signature_verification_algorithms,
    ));
    let config = finish_client_config(provider, verifier.clone(), client_identity)?;
    Ok((config, verifier))
}

/// Converts a LAN IP literal or hostname into a `rustls` [`ServerName`].
///
/// Server verification relies solely on SPKI pinning rather than SNI/SAN matching, so any host
/// string that cannot parse as an IP or DNS name falls back to a fixed synthetic DNS name.
pub fn tls_server_name(host: &str) -> ServerName<'static> {
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    ServerName::try_from(unbracketed.to_owned())
        .unwrap_or_else(|_| ServerName::try_from("crosspaste.local").expect("valid DNS name"))
}
