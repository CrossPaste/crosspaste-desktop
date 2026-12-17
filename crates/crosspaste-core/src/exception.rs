//! Port of Kotlin `StandardErrorCode` and `ErrorType` (`shared/.../exception`): the error codes
//! carried by `FailResponse.errorCode` on the wire.

/// Kotlin `ErrorType`; the server picks the HTTP status from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorType {
    ExternalError,
    InternalError,
    UserError,
}

macro_rules! standard_error_codes {
    ($($name:ident = $code:literal, $error_type:ident;)*) => {
        /// Kotlin `StandardErrorCode`. Variant names are the Kotlin entry names.
        #[allow(non_camel_case_types)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum StandardErrorCode {
            $($name,)*
        }

        impl StandardErrorCode {
            pub const ALL: &[StandardErrorCode] = &[$(StandardErrorCode::$name,)*];

            /// The numeric code sent as `FailResponse.errorCode`.
            pub fn code(self) -> i32 {
                match self {
                    $(StandardErrorCode::$name => $code,)*
                }
            }

            /// The Kotlin entry name, also the default `FailResponse.message`.
            pub fn name(self) -> &'static str {
                match self {
                    $(StandardErrorCode::$name => stringify!($name),)*
                }
            }

            pub fn error_type(self) -> ErrorType {
                match self {
                    $(StandardErrorCode::$name => ErrorType::$error_type,)*
                }
            }

            /// Kotlin `standardErrorCodeMap[code]`.
            pub fn from_code(code: i32) -> Option<Self> {
                match code {
                    $($code => Some(StandardErrorCode::$name),)*
                    _ => None,
                }
            }
        }
    };
}

standard_error_codes! {
    UNKNOWN_ERROR = 0, InternalError;
    BOOTSTRAP_ERROR = 1, InternalError;
    INVALID_PARAMETER = 2, UserError;
    NOT_FOUND_API = 3, UserError;

    CANT_CREATE_DIR = 100, InternalError;
    CANT_CREATE_FILE = 101, InternalError;
    OUT_RANGE_CHUNK_INDEX = 102, InternalError;

    NOT_FOUND_APP_INSTANCE_ID = 1000, ExternalError;
    TOKEN_INVALID = 1001, ExternalError;
    NOT_FOUND_SOURCE = 1002, ExternalError;
    NOT_FOUND_ICON = 1003, ExternalError;
    CLEAN_PASTE_TASK_FAIL = 1004, ExternalError;
    DELETE_TASK_FAIL = 1005, ExternalError;
    HTML_2_IMAGE_TASK_FAIL = 1006, ExternalError;
    PULL_FILE_TASK_FAIL = 1007, ExternalError;
    PULL_FILE_CHUNK_TASK_FAIL = 1008, ExternalError;
    PULL_ICON_TASK_FAIL = 1009, ExternalError;
    NOT_FOUND_FILES_INDEX = 1010, ExternalError;
    NOT_MATCH_APP_INSTANCE_ID = 1011, ExternalError;
    CLEAN_TASK_FAIL = 1012, ExternalError;
    SWITCH_LANGUAGE_TASK_FAIL = 1013, ExternalError;
    OPEN_GRAPH_TASK_FAIL = 1014, ExternalError;

    SIGN_INVALID = 2000, ExternalError;
    EXCHANGE_FAIL = 2001, ExternalError;
    EXCHANGE_TIMEOUT = 2002, ExternalError;
    UNTRUSTED_IDENTITY = 2003, ExternalError;
    TRUST_FAIL = 2005, ExternalError;
    TRUST_TIMEOUT = 2006, ExternalError;
    ENCRYPT_FAIL = 2007, InternalError;
    DECRYPT_FAIL = 2008, ExternalError;
    TLS_BOOTSTRAP_REQUIRED = 2009, ExternalError;

    SYNC_PASTE_ERROR = 3000, ExternalError;
    SYNC_PASTE_NOT_FOUND_RESOURCE = 3001, ExternalError;
    SYNC_PASTE_NOT_FOUND_DATA = 3002, ExternalError;
    SYNC_PASTE_REJECTED_BY_PEER = 3003, ExternalError;

    REMOTE_SHOW_PAIRING_CODE_DISABLED = 3100, UserError;
    REMOTE_SHOW_PAIRING_CODE_LOCKED = 3101, UserError;

    // Pairing v3 wire errors. Proof-stage failures all surface as PAIRING_PROOF_INVALID.
    PAIRING_DISABLED = 3200, ExternalError;
    PAIRING_VERSION_UNSUPPORTED = 3201, ExternalError;
    PAIRING_CIPHERSUITE_UNSUPPORTED = 3202, ExternalError;
    PAIRING_CAPACITY_EXCEEDED = 3203, ExternalError;
    PAIRING_RATE_LIMITED = 3204, ExternalError;
    PAIRING_SESSION_NOT_FOUND = 3205, ExternalError;
    PAIRING_SESSION_EXPIRED = 3206, ExternalError;
    PAIRING_SESSION_CONSUMED = 3207, ExternalError;
    PAIRING_PIN_EXPIRED = 3208, ExternalError;
    PAIRING_PROOF_INVALID = 3209, ExternalError;
    PAIRING_TRANSCRIPT_MISMATCH = 3210, ExternalError;
    PAIRING_IDENTITY_INVALID = 3211, ExternalError;
    PAIRING_INVALID_STATE = 3212, ExternalError;
    PAIRING_REJECTED = 3213, ExternalError;
    PAIRING_CANCELLED = 3214, ExternalError;

    SYNC_NOT_ALLOW_RECEIVE_BY_USER = 4000, UserError;
    SYNC_NOT_ALLOW_SEND_BY_USER = 4001, UserError;
    CANT_GET_SYNC_ADDRESS = 4002, UserError;
    SYNC_NOT_ALLOW_RECEIVE_BY_APP = 4003, InternalError;
    SYNC_NOT_ALLOW_SEND_BY_APP = 4004, InternalError;

    EXPORT_FAIL = 5000, InternalError;
    IMPORT_FAIL = 5001, InternalError;

    CLI_FORBIDDEN = 6000, ExternalError;
    CLI_NOT_FOUND = 6001, ExternalError;
    CLI_INVALID_REQUEST = 6002, ExternalError;

    NOT_FOUND_PUSH_SESSION = 7000, ExternalError;
    PUSH_SESSION_REJECTED = 7001, ExternalError;
    PUSH_NOT_FILE_TYPE = 7002, ExternalError;
    PUSH_PREPARE_FAIL = 7003, ExternalError;
    PUSH_CHUNK_UPLOAD_FAIL = 7004, ExternalError;
    PUSH_COMPLETE_FAIL = 7005, ExternalError;
    PUSH_CHUNK_COUNT_MISMATCH = 7006, ExternalError;
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn codes_are_unique_and_round_trip() {
        let codes: HashSet<i32> = StandardErrorCode::ALL.iter().map(|c| c.code()).collect();
        assert_eq!(codes.len(), StandardErrorCode::ALL.len());
        for &code in StandardErrorCode::ALL {
            assert_eq!(StandardErrorCode::from_code(code.code()), Some(code));
        }
        assert_eq!(StandardErrorCode::from_code(2004), None);
    }

    #[test]
    fn names_and_types_match_kotlin() {
        let code = StandardErrorCode::PAIRING_PIN_EXPIRED;
        assert_eq!(
            (code.code(), code.name(), code.error_type()),
            (3208, "PAIRING_PIN_EXPIRED", ErrorType::ExternalError)
        );
        assert_eq!(
            StandardErrorCode::NOT_FOUND_API.error_type(),
            ErrorType::UserError
        );
        let bootstrap = StandardErrorCode::TLS_BOOTSTRAP_REQUIRED;
        assert_eq!(
            (bootstrap.code(), bootstrap.name(), bootstrap.error_type()),
            (2009, "TLS_BOOTSTRAP_REQUIRED", ErrorType::ExternalError)
        );
        assert_eq!(StandardErrorCode::from_code(2009), Some(bootstrap));
    }
}
