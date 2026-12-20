//! Port of Kotlin `db/task`: the task rows (`SqlTaskDao`, with its single-implementation
//! `TaskDao` interface), their extra infos, and the task types and states.

mod extra_info;
mod task_builder;
mod task_dao;

pub use extra_info::{
    BaseExtraInfo, DelayedDeleteExtraInfo, ExecutionHistory, PasteTaskExtraInfo, PullExtraInfo,
    SwitchLanguageInfo, SyncExtraInfo,
};
pub(crate) use task_builder::TaskBuilder;
pub use task_dao::SqlTaskDao;

/// Kotlin `TaskType`.
pub mod task_type {
    pub const UNKNOWN_TASK: i32 = -1;
    pub const SYNC_PASTE_TASK: i32 = 0;
    pub const DELETE_PASTE_TASK: i32 = 1;
    pub const PULL_FILE_TASK: i32 = 2;
    pub const CLEAN_PASTE_TASK: i32 = 3;
    /// No longer used; the code stays reserved.
    pub const HTML_TO_IMAGE_TASK: i32 = 4;
    pub const PULL_ICON_TASK: i32 = 5;
    /// No longer used; the code stays reserved.
    pub const RTF_TO_IMAGE_TASK: i32 = 6;
    pub const CLEAN_TASK_TASK: i32 = 7;
    pub const SWITCH_LANGUAGE_TASK: i32 = 8;
    pub const OPEN_GRAPH_TASK: i32 = 9;
    pub const DELAYED_DELETE_PASTE_TASK: i32 = 10;
}

/// Kotlin `TaskStatus`.
pub mod task_status {
    pub const PREPARING: i32 = 0;
    pub const EXECUTING: i32 = 1;
    pub const SUCCESS: i32 = 2;
    pub const FAILURE: i32 = 3;
}

/// Kotlin `PasteTask`: a `PasteTaskEntity` row. `extra_info` is the stored JSON, decoded by
/// the executor of the task's type.
#[derive(Debug, Clone, PartialEq)]
pub struct PasteTask {
    pub task_id: i64,
    pub paste_data_id: Option<i64>,
    pub task_type: i32,
    pub status: i32,
    pub create_time: i64,
    pub modify_time: i64,
    pub extra_info: String,
}
