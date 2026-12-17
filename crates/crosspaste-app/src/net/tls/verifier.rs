//! Server-side client certificate verifier for CrossPaste Protocol v4 mTLS.
//!
//! CrossPaste devices authenticate via pinned self-signed ECDSA P-256 certificates rather than a
//! shared CA hierarchy. This verifier requests client authentication on every TLS 1.3 handshake,
//! accepts either an anonymous client (for public discovery/pairing routes) or any structurally
//! valid self-signed certificate whose `CertificateVerify` handshake signature proves possession
//! of the corresponding private key, and delegates peer pin authorization to HTTP/WS middleware.

use std::fmt;

use crosspaste_crypto::tls_identity::extract_spki_sha256;
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls13_signature};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, Error, PeerIncompatible,
    SignatureScheme,
};
use rustls_pki_types::{CertificateDer, UnixTime};

/// Optional client certificate verifier for TLS 1.3 SPKI-pinned mTLS.
pub struct OptionalSelfSignedClientCertVerifier {
    supported_algs: WebPkiSupportedAlgorithms,
}

impl OptionalSelfSignedClientCertVerifier {
    pub fn new(supported_algs: WebPkiSupportedAlgorithms) -> Self {
        Self { supported_algs }
    }
}

impl fmt::Debug for OptionalSelfSignedClientCertVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OptionalSelfSignedClientCertVerifier")
            .finish_non_exhaustive()
    }
}

impl ClientCertVerifier for OptionalSelfSignedClientCertVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        // Leave empty so clients do not filter out their self-signed device certificate.
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        // Reject malformed X.509 certificates whose SPKI cannot be extracted.
        extract_spki_sha256(end_entity.as_ref())
            .map_err(|_| Error::InvalidCertificate(CertificateError::BadEncoding))?;
        Ok(ClientCertVerified::assertion())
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
