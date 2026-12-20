//! Ports of Kotlin `net/plugin/*`: the encryption of sync request and response bodies. The
//! client half lives in `PasteClient`.

pub mod encrypted_http_body;
pub mod server_encryption;
