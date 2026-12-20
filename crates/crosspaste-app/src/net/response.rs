//! Port of the server half of Kotlin `ResponseUtils`: caller identity and the success and
//! failure responses every route sends.

use axum::Json;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use crosspaste_core::exception::{ErrorType, StandardErrorCode};
use crosspaste_core::net::fail::FailResponse;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::protocol::HEADER_APP_INSTANCE_ID;

/// Kotlin `successResponse(call)`: 200 with an empty body.
pub fn success_response() -> Response {
    StatusCode::OK.into_response()
}

/// Kotlin `successResponse(call, message)`: 200 with the JSON body.
pub fn success_json<T: Serialize>(message: T) -> Response {
    Json(message).into_response()
}

/// Kotlin `failResponse(call, errorCode)`: the status follows the error type, the message
/// defaults to the code name.
pub fn fail_response(code: StandardErrorCode) -> Response {
    let status = match code.error_type() {
        ErrorType::ExternalError => StatusCode::BAD_REQUEST,
        ErrorType::InternalError => StatusCode::INTERNAL_SERVER_ERROR,
        ErrorType::UserError => StatusCode::UNPROCESSABLE_ENTITY,
    };
    fail_response_with(status, code, code.name())
}

/// Kotlin `failResponse(call, errorCode, message, statusOverride)`.
pub fn fail_response_with(status: StatusCode, code: StandardErrorCode, message: &str) -> Response {
    let body = FailResponse {
        error_code: code.code(),
        message: message.into(),
    };
    (status, Json(body)).into_response()
}

/// Kotlin `getAppInstanceId`: the caller's `appInstanceId` header. A request without it is
/// refused with `NOT_FOUND_APP_INSTANCE_ID`.
pub struct AppInstanceId(pub String);

impl<S: Sync> FromRequestParts<S> for AppInstanceId {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Response> {
        parts
            .headers
            .get(HEADER_APP_INSTANCE_ID)
            .and_then(|value| value.to_str().ok())
            .map(|value| Self(value.to_owned()))
            .ok_or_else(|| fail_response(StandardErrorCode::NOT_FOUND_APP_INSTANCE_ID))
    }
}

/// Kotlin `call.receive<T>()` with JSON content negotiation: `None` when the body is not
/// `application/json` or does not decode. Unknown keys are ignored, as Kotlin's JSON is
/// configured.
pub fn receive_json<T: DeserializeOwned>(headers: &HeaderMap, body: &[u8]) -> Option<T> {
    if !has_content_type(headers, "application/json") {
        tracing::warn!("rejected a request body that is not application/json");
        return None;
    }
    serde_json::from_slice(body)
        .inspect_err(|e| tracing::warn!("rejected a malformed request body: {e}"))
        .ok()
}

/// Ktor `contentType().match(...)`: whether the `Content-Type` is `essence`, whatever its
/// parameters.
pub fn has_content_type(headers: &HeaderMap, essence: &str) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case(essence))
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;
    use axum::http::HeaderValue;

    use super::*;

    async fn parts(response: Response) -> (StatusCode, FailResponse) {
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn fail_status_follows_the_error_type() {
        let cases = [
            (
                StandardErrorCode::PAIRING_PIN_EXPIRED,
                StatusCode::BAD_REQUEST,
            ),
            (
                StandardErrorCode::UNKNOWN_ERROR,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                StandardErrorCode::NOT_FOUND_API,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ];
        for (code, status) in cases {
            let body = FailResponse {
                error_code: code.code(),
                message: code.name().into(),
            };
            assert_eq!(parts(fail_response(code)).await, (status, body));
        }
    }

    fn content_type(value: &'static str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(value));
        headers
    }

    #[test]
    fn receive_json_requires_a_json_content_type() {
        let body = br#"{"errorCode":1}"#;
        let decoded = |headers: &HeaderMap| receive_json::<FailResponse>(headers, body);
        assert!(decoded(&content_type("application/json")).is_some());
        assert!(decoded(&content_type("Application/JSON; charset=UTF-8")).is_some());
        assert!(decoded(&content_type("text/plain")).is_none());
        assert!(decoded(&HeaderMap::new()).is_none());
        assert!(receive_json::<FailResponse>(&content_type("application/json"), b"{").is_none());
    }
}
