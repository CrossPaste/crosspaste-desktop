//! Transport-level client API error and result types shared between `PasteClient`,
//! `client_api`, and higher-level sync services without coupling transport to high-level APIs.

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::fail::FailResponse;

pub type ClientApiResult<T> = Result<T, ClientApiError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientApiError {
    /// Kotlin `FailureResult`: the peer answered with an error code.
    Failure(FailResponse),
    ConnectionRefused,
    RequestTimeout,
    /// No key to encrypt for the peer: it is not (or no longer) trusted.
    EncryptFail,
    /// The peer's response does not decrypt: the two devices' keys have diverged.
    DecryptFail,
    /// The server's TLS certificate SPKI SHA-256 did not match the pinned peer fingerprint.
    TlsPinMismatch,
    UnknownError,
}

impl ClientApiError {
    pub fn with_code(code: StandardErrorCode, message: impl Into<String>) -> Self {
        Self::Failure(FailResponse {
            error_code: code.code(),
            message: message.into(),
        })
    }

    /// Kotlin `createFailureResult(failResponse)`: a code Kotlin does not know becomes
    /// `UNKNOWN_ERROR`.
    pub(crate) fn failure(fail_response: FailResponse) -> Self {
        let error_code = StandardErrorCode::from_code(fail_response.error_code)
            .unwrap_or(StandardErrorCode::UNKNOWN_ERROR)
            .code();
        Self::Failure(FailResponse {
            error_code,
            message: fail_response.message,
        })
    }

    /// The error code the peer answered with, if it answered at all.
    pub fn error_code(&self) -> Option<i32> {
        match self {
            Self::Failure(fail_response) => Some(fail_response.error_code),
            _ => None,
        }
    }
}

/// Kotlin `safeApiCall`'s exception mapping. Logged at debug only: a probe such as telnet
/// expects failures, and the request helpers log the outcome themselves.
pub(crate) fn classify(error: reqwest::Error) -> ClientApiError {
    tracing::debug!("request failed: {}", error_chain(&error));
    if crate::net::tls::client_config::is_tls_pin_mismatch(&error) {
        ClientApiError::TlsPinMismatch
    } else if error.is_timeout() {
        ClientApiError::RequestTimeout
    } else if error.is_connect() {
        ClientApiError::ConnectionRefused
    } else {
        ClientApiError::UnknownError
    }
}

/// The error and its causes: reqwest's own message hides why a request failed.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}
