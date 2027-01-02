//! Generic passwords in the macOS login keychain, the same items the Kotlin app reads and
//! writes through `MacosKeychainHelper` (`SecItemCopyMatching` / `SecItemAdd`).

use std::io;

use core_foundation::data::CFData;
use security_framework::base::Error;
use security_framework::item::{ItemAddOptions, ItemAddValue, ItemClass};
use security_framework::passwords;

/// `errSecItemNotFound`.
const ITEM_NOT_FOUND: i32 = -25300;
/// `errSecDuplicateItem`.
const DUPLICATE_ITEM: i32 = -25299;

/// `Ok(None)` only when no such item exists. Any other failure, such as the user denying
/// access, is an error: callers must not treat it as "no password" and replace the item.
pub fn get_password(service: &str, account: &str) -> io::Result<Option<String>> {
    match passwords::get_generic_password(service, account) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "keychain password is not UTF-8")
        }),
        Err(e) if e.code() == ITEM_NOT_FOUND => Ok(None),
        Err(e) => Err(keychain_error("read", service, e)),
    }
}

/// Adds the item; `Ok(false)` when it already exists, which is left unchanged. Kotlin's
/// `setPassword` overwrites an existing item instead; never overwriting lets concurrent
/// creators converge on whichever key was stored first.
pub fn add_password(service: &str, account: &str, password: &str) -> io::Result<bool> {
    let mut options = ItemAddOptions::new(ItemAddValue::Data {
        class: ItemClass::generic_password(),
        data: CFData::from_buffer(password.as_bytes()),
    });
    options.set_service(service).set_account_name(account);
    match options.add() {
        Ok(()) => Ok(true),
        Err(e) if e.code() == DUPLICATE_ITEM => Ok(false),
        Err(e) => Err(keychain_error("write", service, e)),
    }
}

fn keychain_error(action: &str, service: &str, e: Error) -> io::Error {
    tracing::warn!(action, service, error = %e, "macOS keychain operation failed");
    io::Error::other(format!("failed to {action} keychain item {service}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Touches the real login keychain (may prompt), so run it by hand:
    /// `cargo test -p crosspaste-platform -- --ignored`.
    #[test]
    #[ignore]
    fn real_keychain_round_trip() {
        let service = format!("crosspaste-TEST-{}", std::process::id());
        let account = "crosspaste-test";
        assert_eq!(get_password(&service, account).unwrap(), None);
        assert!(add_password(&service, account, "first").unwrap());
        assert!(!add_password(&service, account, "second").unwrap());
        let read = get_password(&service, account).unwrap();
        passwords::delete_generic_password(&service, account).unwrap();
        assert_eq!(read.as_deref(), Some("first"));
    }
}
