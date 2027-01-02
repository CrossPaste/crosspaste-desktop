//! macOS `ServiceManagement` `SMAppService` integration for launching the main app bundle at login.
//!
//! Registers `SMAppService.mainApp` so macOS displays CrossPaste by its app bundle name and icon
//! under **System Settings > General > Login Items & Extensions > Open at Login** instead of
//! attributing a legacy `~/Library/LaunchAgents/*.plist` file to the signing certificate's
//! developer name under **App Background Activity**.

use std::io;
use std::path::Path;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::NSObject;
use objc2::{ClassType, extern_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSString, NSURL};

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    /// Objective-C binding to `ServiceManagement.framework`'s `SMAppService` (macOS 13+).
    #[unsafe(super(NSObject))]
    #[name = "SMAppService"]
    #[derive(Debug, PartialEq, Eq, Hash)]
    struct SMAppService;
);

/// Observed state of a macOS `SMAppService` login item (`SMAppServiceStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginItemStatus {
    /// Service is not registered (or was unregistered).
    NotRegistered,
    /// Service is registered and eligible to launch at login.
    Enabled,
    /// Service is registered, but the user revoked consent or must approve it in System Settings.
    RequiresApproval,
    /// Service could not be found (e.g. unbundled binary).
    NotFound,
}

impl LoginItemStatus {
    pub fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

fn parse_status(raw: isize) -> io::Result<LoginItemStatus> {
    match raw {
        0 => Ok(LoginItemStatus::NotRegistered),
        1 => Ok(LoginItemStatus::Enabled),
        2 => Ok(LoginItemStatus::RequiresApproval),
        3 => Ok(LoginItemStatus::NotFound),
        other => Err(io::Error::other(format!(
            "unexpected SMAppServiceStatus value: {other}"
        ))),
    }
}

fn main_app_service() -> Retained<SMAppService> {
    // SAFETY: `+[SMAppService mainAppService]` is a class property available on macOS 13+
    // (CrossPaste's deployment target is macOS 14.0+) returning a non-null `SMAppService`.
    unsafe { msg_send![SMAppService::class(), mainAppService] }
}

fn raw_status(service: &SMAppService) -> io::Result<LoginItemStatus> {
    // SAFETY: `-[SMAppService status]` takes no arguments and returns `SMAppServiceStatus`.
    let raw: isize = unsafe { msg_send![service, status] };
    parse_status(raw)
}

fn ns_error_to_io(action: &str, err: &NSError) -> io::Error {
    let domain = err.domain().to_string();
    let code = err.code();
    let desc = err.localizedDescription().to_string();
    io::Error::other(format!(
        "SMAppService.mainApp {action} failed (domain={domain}, code={code}): {desc}"
    ))
}

/// Returns `CFBundleIdentifier` of the running main bundle, if present and non-empty.
pub fn main_bundle_id() -> Option<String> {
    autoreleasepool(|_| {
        NSBundle::mainBundle()
            .bundleIdentifier()
            .map(|id| id.to_string())
            .filter(|id| !id.is_empty())
    })
}

/// Returns whether the current process is executing from a packaged `.app` bundle with a
/// non-empty `CFBundleIdentifier`.
pub fn is_running_from_app_bundle() -> bool {
    autoreleasepool(|_| {
        let bundle = NSBundle::mainBundle();
        let has_bundle_id = bundle
            .bundleIdentifier()
            .is_some_and(|id| !id.to_string().is_empty());
        if !has_bundle_id {
            return false;
        }
        bundle
            .bundleURL()
            .pathExtension()
            .is_some_and(|ext| ext.to_string().eq_ignore_ascii_case("app"))
    })
}

/// Queries the current `SMAppService.mainApp.status`.
pub fn query_main_app_status() -> io::Result<LoginItemStatus> {
    autoreleasepool(|_| {
        let service = main_app_service();
        raw_status(&service)
    })
}

/// Returns whether `SMAppService.mainApp` is currently enabled.
pub fn is_main_app_enabled() -> io::Result<bool> {
    query_main_app_status().map(LoginItemStatus::is_enabled)
}

/// Queries `+[SMAppService statusForLegacyURL:]` for a legacy `~/Library/LaunchAgents/*.plist`.
pub fn query_legacy_plist_status(plist_path: &Path) -> io::Result<LoginItemStatus> {
    let path_str = plist_path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "legacy LaunchAgent plist path is not valid UTF-8",
        )
    })?;
    autoreleasepool(|_| {
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        // SAFETY: `+[SMAppService statusForLegacyURL:]` takes a non-null `NSURL *` and returns
        // `SMAppServiceStatus`.
        let raw: isize = unsafe { msg_send![SMAppService::class(), statusForLegacyURL: &*url] };
        parse_status(raw)
    })
}

/// Registers `SMAppService.mainApp` to launch at login, returning the resulting OS status
/// (including `RequiresApproval` when macOS requires user consent in System Settings).
pub fn enable_main_app() -> io::Result<LoginItemStatus> {
    autoreleasepool(|_| {
        let service = main_app_service();
        let current = raw_status(&service)?;
        if current == LoginItemStatus::Enabled {
            return Ok(LoginItemStatus::Enabled);
        }
        // SAFETY: `-[SMAppService registerAndReturnError:]` follows the standard Cocoa
        // `BOOL ...Error:(NSError **)` error-out convention.
        let result: Result<(), Retained<NSError>> =
            unsafe { msg_send![&*service, registerAndReturnError: _] };
        match result {
            Ok(()) => raw_status(&service),
            Err(err) => {
                if let Ok(after @ (LoginItemStatus::Enabled | LoginItemStatus::RequiresApproval)) =
                    raw_status(&service)
                {
                    return Ok(after);
                }
                Err(ns_error_to_io("register", &err))
            }
        }
    })
}

/// Unregisters `SMAppService.mainApp` so the app will no longer launch at login.
pub fn disable_main_app() -> io::Result<LoginItemStatus> {
    autoreleasepool(|_| {
        let service = main_app_service();
        let current = raw_status(&service)?;
        if matches!(
            current,
            LoginItemStatus::NotRegistered | LoginItemStatus::NotFound
        ) {
            return Ok(current);
        }
        // SAFETY: `-[SMAppService unregisterAndReturnError:]` follows the standard Cocoa
        // `BOOL ...Error:(NSError **)` error-out convention.
        let result: Result<(), Retained<NSError>> =
            unsafe { msg_send![&*service, unregisterAndReturnError: _] };
        match result {
            Ok(()) => raw_status(&service),
            Err(err) => {
                if let Ok(after @ (LoginItemStatus::NotRegistered | LoginItemStatus::NotFound)) =
                    raw_status(&service)
                {
                    return Ok(after);
                }
                Err(ns_error_to_io("unregister", &err))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_status_maps_all_known_values() {
        assert_eq!(parse_status(0).unwrap(), LoginItemStatus::NotRegistered);
        assert_eq!(parse_status(1).unwrap(), LoginItemStatus::Enabled);
        assert_eq!(parse_status(2).unwrap(), LoginItemStatus::RequiresApproval);
        assert_eq!(parse_status(3).unwrap(), LoginItemStatus::NotFound);
        assert!(parse_status(99).is_err());
    }

    #[test]
    fn unbundled_test_runner_is_not_app_bundle() {
        assert!(!is_running_from_app_bundle());
    }

    #[test]
    fn status_query_does_not_panic_from_test_binary() {
        let status = query_main_app_status().expect("SMAppService.mainApp.status should succeed");
        assert!(matches!(
            status,
            LoginItemStatus::NotRegistered
                | LoginItemStatus::Enabled
                | LoginItemStatus::RequiresApproval
                | LoginItemStatus::NotFound
        ));
    }
}
