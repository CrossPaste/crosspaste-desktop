//! Transport-level wire objects (WebSocket envelope, HTTP error body, mDNS TXT records, the
//! sync info header).

pub mod fail;
pub mod qr_code;
pub mod qr_uri;
pub mod sync_info_header;
pub mod txt_record;
pub mod uri_path;
pub mod url_validity;
pub mod ws;
