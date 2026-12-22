//! Hardware and platform identity queries backed by native OS APIs.

/// Reads the macOS `IOPlatformUUID` via IOKit (`IOPlatformExpertDevice`), matching Kotlin
/// `MacosApi`.
///
/// Always returns `None` on non-macOS platforms, or when the property is unavailable.
#[must_use]
pub fn read_io_platform_uuid() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        crate::macos::iokit::read_io_platform_uuid()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn reads_non_empty_io_platform_uuid() {
        let uuid = read_io_platform_uuid().expect("macOS IOPlatformUUID should be present");
        assert!(
            uuid.len() >= 32,
            "unexpected IOPlatformUUID format: {uuid:?}"
        );
    }
}
