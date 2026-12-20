//! Port of Kotlin `PasteTaskExtraInfo` and its implementations, as `SqlTaskDao` stores them in
//! `PasteTaskEntity.extraInfo` (`SharedJsonUtils.JSON`: polymorphic over the sealed interface
//! with a `type` discriminator, defaults encoded, unknown keys ignored). Field order is wire
//! order: the constructor properties, then the ones declared in the class body. Kotlin `Set`
//! fields are `Vec`s (see "Sets are `Vec`s" in `docs/rewrite/divergences/data-and-storage.md`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PasteTaskExtraInfo {
    #[serde(rename = "base")]
    Base(BaseExtraInfo),
    #[serde(rename = "sync")]
    Sync(SyncExtraInfo),
    #[serde(rename = "pull")]
    Pull(PullExtraInfo),
    #[serde(rename = "switchLanguage")]
    SwitchLanguage(SwitchLanguageInfo),
    #[serde(rename = "delayedDelete")]
    DelayedDelete(DelayedDeleteExtraInfo),
}

impl PasteTaskExtraInfo {
    /// The JSON `SqlTaskDao` stores.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("task extra info serializes")
    }

    pub fn from_json(json: &str) -> serde_json::Result<Self> {
        serde_json::from_str(json)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionHistory {
    pub start_time: i64,
    pub end_time: i64,
    pub status: i32,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseExtraInfo {
    #[serde(default)]
    pub execution_histories: Vec<ExecutionHistory>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncExtraInfo {
    pub app_instance_id: String,
    #[serde(default)]
    pub target_app_instance_ids: Option<Vec<String>>,
    /// Devices that already hold the paste; a relay never forwards to them.
    #[serde(default)]
    pub seen_app_instance_ids: Vec<String>,
    #[serde(default)]
    pub execution_histories: Vec<ExecutionHistory>,
    #[serde(default)]
    pub sync_fails: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullExtraInfo {
    pub id: i64,
    /// Carried to the relay scheduled once the files have landed.
    #[serde(default)]
    pub seen_app_instance_ids: Vec<String>,
    /// Whether the landed paste also replaces the system clipboard. Absent in tasks stored by
    /// older versions, which always wrote it.
    #[serde(default = "default_true")]
    pub write_pasteboard: bool,
    #[serde(default)]
    pub history_pull: bool,
    #[serde(default)]
    pub execution_histories: Vec<ExecutionHistory>,
    #[serde(default)]
    pub pull_chunks: Vec<i32>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchLanguageInfo {
    pub language: String,
    #[serde(default)]
    pub execution_histories: Vec<ExecutionHistory>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelayedDeleteExtraInfo {
    pub execute_after: i64,
    #[serde(default)]
    pub execution_histories: Vec<ExecutionHistory>,
}

impl DelayedDeleteExtraInfo {
    pub fn new(execute_after: i64) -> Self {
        Self {
            execute_after,
            execution_histories: Vec::new(),
        }
    }
}
