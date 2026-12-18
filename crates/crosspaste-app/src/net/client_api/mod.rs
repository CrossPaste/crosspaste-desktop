//! Port of Kotlin `ClientApiResult` and its `request`/`safeApiCall` helpers. Kotlin's
//! `SuccessResult` becomes `Ok(T)`; every other result is a [`ClientApiError`].
//!
//! Kotlin classifies exceptions through the platform `ExceptionHandler`; here the reqwest error
//! says itself whether it was a timeout or a connection failure, and `PasteClient` reports
//! encryption failures itself.

pub mod pairing_v3;
pub mod pull;
pub mod push;
pub mod sync;

use crosspaste_core::exception::StandardErrorCode;
use crosspaste_core::net::fail::FailResponse;
use reqwest::StatusCode;
use serde::de::DeserializeOwned;

pub use crate::net::client_error::{ClientApiError, ClientApiResult};
use crate::net::paste_client::PasteResponse;

/// Kotlin `request(...) { response -> response.body<T>() }`.
pub(crate) fn request_json<T: DeserializeOwned>(
    sent: ClientApiResult<PasteResponse>,
) -> ClientApiResult<T> {
    let response = check_response(sent)?;
    serde_json::from_slice(&response.body).map_err(|e| {
        tracing::error!("request error: {}: {e}", response.url);
        ClientApiError::UnknownError
    })
}

/// Kotlin `request(...) { true }`: success only, the body is ignored.
pub(crate) fn request_unit(sent: ClientApiResult<PasteResponse>) -> ClientApiResult<()> {
    check_response(sent).map(drop)
}

/// Kotlin `request`'s status handling: a 200 response, else the peer's failure. A transport
/// failure is logged here, as Kotlin's `safeApiCall` does (`PasteClient` itself, like Kotlin's,
/// leaves that to the caller).
pub(crate) fn check_response(
    sent: ClientApiResult<PasteResponse>,
) -> ClientApiResult<PasteResponse> {
    let response = sent.inspect_err(|error| match error {
        ClientApiError::RequestTimeout => tracing::warn!("request timeout"),
        ClientApiError::Failure(_) => {}
        error => tracing::error!("request error: {error:?}"),
    })?;
    tracing::debug!("response status: {} {}", response.url, response.status);
    match response.status {
        StatusCode::OK => Ok(response),
        StatusCode::NOT_FOUND => Err(ClientApiError::Failure(FailResponse {
            error_code: StandardErrorCode::NOT_FOUND_API.code(),
            message: "Not found Api".into(),
        })),
        _ => {
            let fail_response: FailResponse =
                serde_json::from_slice(&response.body).map_err(|e| {
                    tracing::error!("request error: {}: {e}", response.url);
                    ClientApiError::UnknownError
                })?;
            tracing::error!("request error: {fail_response:?}");
            Err(ClientApiError::failure(fail_response))
        }
    }
}
