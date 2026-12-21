use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

/// File or directory metadata tree (`FileInfoTree`), polymorphic on `type`.
///
/// Map order is part of the wire format, hence [`IndexMap`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum FileInfoTree {
    #[serde(rename = "dir")]
    Dir {
        tree: IndexMap<String, FileInfoTree>,
        size: i64,
        hash: String,
    },
    #[serde(rename = "file")]
    File { size: i64, hash: String },
}

impl FileInfoTree {
    pub fn size(&self) -> i64 {
        match self {
            FileInfoTree::Dir { size, .. } | FileInfoTree::File { size, .. } => *size,
        }
    }

    pub fn hash(&self) -> &str {
        match self {
            FileInfoTree::Dir { hash, .. } | FileInfoTree::File { hash, .. } => hash,
        }
    }

    pub fn is_file(&self) -> bool {
        matches!(self, FileInfoTree::File { .. })
    }

    /// Number of files (leaves) in this tree.
    pub fn count(&self) -> i64 {
        match self {
            FileInfoTree::File { .. } => 1,
            FileInfoTree::Dir { tree, .. } => tree
                .values()
                .map(FileInfoTree::count)
                .fold(0i64, i64::saturating_add),
        }
    }

    /// Children sorted by name, as `DirFileInfoTree.iterator()` yields them.
    pub fn sorted_children(&self) -> Vec<(&String, &FileInfoTree)> {
        match self {
            FileInfoTree::File { .. } => Vec::new(),
            FileInfoTree::Dir { tree, .. } => {
                let mut children: Vec<_> = tree.iter().collect();
                children.sort_by(|a, b| crate::text::cmp_utf16(a.0, b.0));
                children
            }
        }
    }
}
