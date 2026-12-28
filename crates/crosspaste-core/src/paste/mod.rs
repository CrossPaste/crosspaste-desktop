//! Paste model: item types, paste data, file trees, tags.

pub mod color_parser;
pub mod create;
pub mod file_info_tree;
pub mod file_transfer_limits;
pub mod item;
pub mod native_formats;
pub mod paste_data;
pub mod reader;
pub mod search_content;
pub mod stored;
pub mod tag;

pub use file_info_tree::FileInfoTree;
pub use item::{
    ColorPasteItem, ExtraInfo, FilesPasteItem, HtmlPasteItem, ImagesPasteItem, PasteItem,
    RtfPasteItem, TextPasteItem, UrlPasteItem,
};
pub use paste_data::{PasteCollection, PasteCoordinate, PasteData, SameUuidConflictAction};
pub use tag::PasteTag;

/// Paste type: the wire `type` code, a display priority and a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PasteType {
    pub code: i32,
    pub priority: i32,
    pub name: &'static str,
}

impl PasteType {
    pub const INVALID: PasteType = PasteType {
        code: -1,
        priority: -1,
        name: "invalid",
    };
    pub const TEXT: PasteType = PasteType {
        code: 0,
        priority: 0,
        name: "text",
    };
    pub const URL: PasteType = PasteType {
        code: 1,
        priority: 1,
        name: "link",
    };
    pub const HTML: PasteType = PasteType {
        code: 2,
        priority: 4,
        name: "html",
    };
    pub const FILE: PasteType = PasteType {
        code: 3,
        priority: 6,
        name: "file",
    };
    pub const IMAGE: PasteType = PasteType {
        code: 4,
        priority: 2,
        name: "image",
    };
    pub const RTF: PasteType = PasteType {
        code: 5,
        priority: 3,
        name: "rtf",
    };
    pub const COLOR: PasteType = PasteType {
        code: 6,
        priority: 5,
        name: "color",
    };

    pub const ALL: [PasteType; 7] = [
        Self::TEXT,
        Self::URL,
        Self::HTML,
        Self::FILE,
        Self::IMAGE,
        Self::RTF,
        Self::COLOR,
    ];

    pub const ALL_TYPES_KEY: &'static str = "all_types";

    pub fn from_code(code: i32) -> PasteType {
        Self::ALL
            .into_iter()
            .find(|t| t.code == code)
            .unwrap_or(Self::INVALID)
    }

    pub fn is_invalid(&self) -> bool {
        *self == Self::INVALID
    }
}

/// Lifecycle of a stored paste (`PasteState`).
pub mod paste_state {
    pub const DELETED: i32 = -1;
    pub const LOADING: i32 = 0;
    pub const LOADED: i32 = 1;
}

/// Well-known keys inside a paste item's `extraInfo` (`PasteItemProperties`).
pub mod properties {
    pub const BACKGROUND: &str = "background";
    pub const MARKETING_PATH: &str = "marketingPath";
    /// User-edited display name of the item.
    pub const NAME: &str = "name";
    /// Title of a URL item.
    pub const TITLE: &str = "title";
    /// Forces received files into the remote download directory.
    pub const SYNC_TO_DOWNLOAD: &str = "syncToDownload";
    /// Preserved allowlisted native Office/WPS/iWork clipboard formats (base64-encoded array).
    pub const NATIVE_FORMATS: &str = "nativeFormats";
    /// Monotonic local edit revision stamped on in-place content edits so cross-channel
    /// `pasteUuid` deduplication distinguishes newer edited re-sends from stale deliveries.
    pub const CONTENT_REVISION: &str = "contentRevision";
    /// Indicates an image paste currently renders an inline cloud thumbnail preview while the
    /// full-resolution original image(s) remain in R2.
    pub const CLOUD_ORIGINAL_PENDING: &str = "cloudOriginalPending";
    /// Total original image count while showing a single inline cloud thumbnail preview.
    pub const CLOUD_ORIGINAL_COUNT: &str = "cloudOriginalCount";
}

/// Canonical desktop paste representation identifiers shared across clipboard capture,
/// MCP tools, and process plugins.
pub mod type_ids {
    pub const UNICODE_STRING: &str = "Unicode String";
    pub const HTML_ID: &str = "text/html";
    pub const RTF_ID: &str = "text/rtf";
    pub const URL: &str = "application/x-java-url";
    pub const FILE_LIST_ID: &str = "application/x-java-file-list";
}

/// Ported from Kotlin `PasteTypeTest`.
#[cfg(test)]
mod tests {
    use super::PasteType;

    #[test]
    fn from_code_resolves_every_persisted_code() {
        // Codes are persisted and sent over the wire; the mapping itself is the contract.
        let expected = [
            (0, PasteType::TEXT),
            (1, PasteType::URL),
            (2, PasteType::HTML),
            (3, PasteType::FILE),
            (4, PasteType::IMAGE),
            (5, PasteType::RTF),
            (6, PasteType::COLOR),
        ];
        for (code, paste_type) in expected {
            assert_eq!(PasteType::from_code(code), paste_type, "code {code}");
        }
        assert_eq!(PasteType::ALL.len(), expected.len());
    }

    #[test]
    fn from_code_falls_back_to_invalid() {
        assert!(PasteType::from_code(999).is_invalid());
        assert!(PasteType::from_code(-2).is_invalid());
    }

    #[test]
    fn priorities_are_unique() {
        let mut priorities: Vec<i32> = PasteType::ALL.iter().map(|t| t.priority).collect();
        priorities.sort();
        priorities.dedup();
        assert_eq!(priorities.len(), PasteType::ALL.len());
    }
}
