use serde::{Deserialize, Serialize};

/// Peer platform. `name` is a wire value compared across versions; never rename it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Platform {
    pub name: String,
    pub arch: String,
    pub bit_mode: i32,
    pub version: String,
}

impl Platform {
    pub const WINDOWS: &'static str = "Windows";
    pub const MACOS: &'static str = "Macos";
    pub const LINUX: &'static str = "Linux";
    pub const IPHONE: &'static str = "iPhone";
    pub const IPAD: &'static str = "iPad";
    pub const ANDROID: &'static str = "Android";
    pub const HARMONY: &'static str = "HarmonyOS";
    pub const CHROME_EXTENSION: &'static str = "ChromeExtension";
    pub const UNKNOWN_OS: &'static str = "Unknown";

    /// Xcode 27.2's iPhone Duo device profile modelIdentifier, reported in `arch` on iOS.
    pub const IPHONE_DUO_MODEL: &'static str = "iPhone19,4";

    /// UI name; only macOS differs from the wire value.
    pub fn display_name(&self) -> &str {
        if self.is_macos() { "macOS" } else { &self.name }
    }

    pub fn is_windows(&self) -> bool {
        self.name == Self::WINDOWS
    }

    pub fn is_macos(&self) -> bool {
        self.name == Self::MACOS
    }

    pub fn is_linux(&self) -> bool {
        self.name == Self::LINUX
    }

    pub fn is_desktop(&self) -> bool {
        self.is_windows() || self.is_macos() || self.is_linux()
    }

    pub fn is_iphone(&self) -> bool {
        self.name == Self::IPHONE
    }

    pub fn is_iphone_duo(&self) -> bool {
        self.is_iphone() && self.arch == Self::IPHONE_DUO_MODEL
    }

    pub fn is_ipad(&self) -> bool {
        self.name == Self::IPAD
    }

    pub fn is_apple(&self) -> bool {
        self.is_macos() || self.is_iphone() || self.is_ipad()
    }

    pub fn is_android(&self) -> bool {
        self.name == Self::ANDROID
    }

    pub fn is_harmony(&self) -> bool {
        self.name == Self::HARMONY
    }

    pub fn is_extension(&self) -> bool {
        self.name == Self::CHROME_EXTENSION
    }

    pub fn is_64bit(&self) -> bool {
        self.bit_mode == 64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_iphone_duo_matches_only_iphone19_4() {
        let duo = Platform {
            name: Platform::IPHONE.into(),
            arch: Platform::IPHONE_DUO_MODEL.into(),
            bit_mode: 64,
            version: "27.2".into(),
        };
        assert!(duo.is_iphone());
        assert!(duo.is_iphone_duo());
        assert!(duo.is_apple());

        let other_iphone = Platform {
            name: Platform::IPHONE.into(),
            arch: "iPhone19,3".into(),
            bit_mode: 64,
            version: "27.2".into(),
        };
        assert!(other_iphone.is_iphone());
        assert!(!other_iphone.is_iphone_duo());

        let ipad_with_same_arch = Platform {
            name: Platform::IPAD.into(),
            arch: Platform::IPHONE_DUO_MODEL.into(),
            bit_mode: 64,
            version: "27.2".into(),
        };
        assert!(!ipad_with_same_arch.is_iphone_duo());
    }
}
