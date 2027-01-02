//! Port of Kotlin `com.crosspaste.plugin.ProcessPluginRunner` and `CliPasteDetailDto` stdin shape.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crosspaste_core::paste::{PasteData, PasteItem, PasteType, create, reader, type_ids};
use crosspaste_storage::paste::SqlPasteTagDao;
use crosspaste_storage::paste::files::get_file_paths;
use crosspaste_storage::path::UserDataPathProvider;
use serde::Serialize;

use super::compatibility::PluginEnvironment;
use super::executor::{PluginProcessResult, ProcessPluginExecutor};
use super::manifest::PluginOutput;
use super::repository::LocalPlugin;

/// Application-provided sink for applying plugin output back to local history and the clipboard.
pub trait PluginPasteSink: Send + Sync + 'static {
    /// Persists a locally generated paste item (invoked on a blocking worker thread).
    /// Returns `Ok(None)` when the item is rejected by size limits.
    fn create_local_paste(
        &self,
        app_instance_id: &str,
        paste_item: PasteItem,
        source: &str,
    ) -> Result<Option<i64>, String>;

    /// Writes a newly created paste item to the OS clipboard.
    /// Returns `false` if clipboard access is unavailable or writing fails.
    fn write_clipboard(
        &self,
        paste_id: i64,
        paste_item: PasteItem,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>>;
}

pub const APP_SOURCE_NAME: &str = "CrossPaste";
const MAX_ERROR_DETAIL_CHARS: usize = 300;

/// Wire-compatible JSON payload piped to a plugin's stdin (mirrors Kotlin `CliPasteDetailDto`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginPasteInputDto {
    pub id: i64,
    pub type_name: String,
    pub source: Option<String>,
    pub size: i64,
    pub tagged: bool,
    pub create_time: i64,
    pub remote: bool,
    pub hash: String,
    pub content: Option<String>,
    pub raw_content: Option<String>,
    pub file_paths: Vec<String>,
}

/// Builds the stdin JSON DTO for `paste_data` with `rawContent` included (matching Kotlin
/// `PasteData.toDetailDto(..., includeRaw = true, ...)`).
pub fn build_paste_input_dto(
    paste_data: &PasteData,
    tagged: bool,
    user_data_path_provider: &UserDataPathProvider,
) -> PluginPasteInputDto {
    let type_name = PasteType::from_code(paste_data.paste_type).name.to_owned();
    let content = paste_data
        .paste_appear_item
        .as_ref()
        .map(reader::get_summary);
    let raw_content = paste_data.paste_appear_item.as_ref().map(reader::get_raw);
    let file_paths = match paste_data.paste_appear_item.as_ref() {
        Some(item @ (PasteItem::Files(_) | PasteItem::Images(_))) => {
            get_file_paths(item, user_data_path_provider)
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect()
        }
        _ => Vec::new(),
    };
    PluginPasteInputDto {
        id: paste_data.id,
        type_name,
        source: paste_data.source.clone(),
        size: paste_data.size,
        tagged,
        create_time: paste_data.create_time,
        remote: paste_data.remote,
        hash: paste_data.hash.clone(),
        content,
        raw_content,
        file_paths,
    }
}

/// Contextual runtime values provided by the UI host when launching a plugin.
#[derive(Debug, Clone)]
pub struct PluginRunContext {
    /// Kotlin copywriter language code (e.g., `"en"`, `"zh"`, `"zh_hant"`).
    pub language: String,
    /// Optional path to the bundled CLI executable exposed via `CROSSPASTE_CLI`.
    pub cli_binary_path: Option<String>,
}

/// Specific reason a plugin invocation failed (used by `crosspaste-ui-core` to format localized
/// error notifications matching Kotlin `ProcessPluginRunner`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginFailureKind {
    TimedOut,
    OutputTooLarge,
    NoOutput,
    CopyFailed,
    InvalidUrl(String),
    Message(String),
}

/// Outcome of running a process plugin on a paste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginExecutionOutcome {
    /// No-op (e.g., plugin has no manifest, no command for current platform, or unknown output).
    Ignored,
    /// Execution was cancelled because the host is shutting down.
    Cancelled,
    /// `replaceClipboard`: created a local history item and wrote it to the system clipboard.
    ReplacedClipboard { plugin_name: String, paste_id: i64 },
    /// `newPaste`: created a local history item without overwriting the clipboard.
    CreatedPaste { plugin_name: String, paste_id: i64 },
    /// `notification`: display a persistent info notification (`duration = None`).
    ShowNotification {
        plugin_name: String,
        message: String,
    },
    /// `openUrl`: open the returned URL in the default browser.
    OpenUrl { plugin_name: String, url: String },
    /// Plugin failed to start, timed out, exited non-zero, truncated, produced no output, or
    /// failed while applying output.
    Failed {
        plugin_name: String,
        kind: PluginFailureKind,
    },
}

/// Runs a process plugin on a paste: the paste goes to stdin in `CliPasteDetailDto` JSON shape
/// (with `rawContent`), and stdout is applied according to `manifest.output`.
pub struct ProcessPluginRunner {
    app_instance_id: String,
    environment: PluginEnvironment,
    executor: ProcessPluginExecutor,
    paste_sink: Arc<dyn PluginPasteSink>,
    paste_tag_dao: Arc<SqlPasteTagDao>,
    user_data_path_provider: Arc<UserDataPathProvider>,
}

impl ProcessPluginRunner {
    pub fn new(
        app_instance_id: String,
        environment: PluginEnvironment,
        executor: ProcessPluginExecutor,
        paste_sink: Arc<dyn PluginPasteSink>,
        paste_tag_dao: Arc<SqlPasteTagDao>,
        user_data_path_provider: Arc<UserDataPathProvider>,
    ) -> Self {
        Self {
            app_instance_id,
            environment,
            executor,
            paste_sink,
            paste_tag_dao,
            user_data_path_provider,
        }
    }

    pub async fn run(
        &self,
        plugin: &LocalPlugin,
        paste_data: &PasteData,
        action: Option<&str>,
        context: &PluginRunContext,
    ) -> PluginExecutionOutcome {
        self.run_cancellable(plugin, paste_data, action, context, None)
            .await
    }

    pub async fn run_cancellable(
        &self,
        plugin: &LocalPlugin,
        paste_data: &PasteData,
        action: Option<&str>,
        context: &PluginRunContext,
        cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> PluginExecutionOutcome {
        if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            return PluginExecutionOutcome::Cancelled;
        }
        let Some(manifest) = &plugin.manifest else {
            return PluginExecutionOutcome::Ignored;
        };
        if !manifest.is_process() {
            return PluginExecutionOutcome::Ignored;
        }
        let Some(platform) = plugin.platform(&self.environment) else {
            return PluginExecutionOutcome::Ignored;
        };
        if platform.command.is_empty() {
            return PluginExecutionOutcome::Ignored;
        }
        let Some(output) = PluginOutput::from_wire_name(&manifest.output) else {
            return PluginExecutionOutcome::Ignored;
        };
        let plugin_name = manifest.display_name(&context.language).to_owned();

        let paste_id = paste_data.id;
        let tag_dao = self.paste_tag_dao.clone();
        let tagged = tokio::task::spawn_blocking(move || tag_dao.get_paste_tags(paste_id))
            .await
            .ok()
            .and_then(Result::ok)
            .is_some_and(|tags| !tags.is_empty());

        let dto = build_paste_input_dto(paste_data, tagged, &self.user_data_path_provider);
        let input_json = match serde_json::to_string(&dto) {
            Ok(json) => json,
            Err(error) => {
                return PluginExecutionOutcome::Failed {
                    plugin_name,
                    kind: PluginFailureKind::Message(error.to_string()),
                };
            }
        };

        let result = match self
            .executor
            .execute_cancellable(
                &plugin.directory,
                plugin.source,
                &platform.command,
                &input_json,
                &context.language,
                context.cli_binary_path.as_deref(),
                action,
                cancel_rx,
            )
            .await
        {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!(plugin_id = %manifest.id, %error, "Plugin failed to start");
                return PluginExecutionOutcome::Failed {
                    plugin_name,
                    kind: PluginFailureKind::Message(error.to_string()),
                };
            }
        };

        self.handle_process_result(&manifest.id, plugin_name, output, result)
            .await
    }

    async fn handle_process_result(
        &self,
        plugin_id: &str,
        plugin_name: String,
        output: PluginOutput,
        result: PluginProcessResult,
    ) -> PluginExecutionOutcome {
        if result.cancelled {
            tracing::info!(plugin_id, "Plugin cancelled during shutdown");
            return PluginExecutionOutcome::Cancelled;
        }
        if !result.stderr.trim().is_empty() {
            tracing::debug!(
                plugin_id,
                stderr_bytes = result.stderr.len(),
                "Plugin wrote to stderr"
            );
        }
        match result.exit_code {
            None => {
                tracing::warn!(plugin_id, "Plugin timed out");
                PluginExecutionOutcome::Failed {
                    plugin_name,
                    kind: PluginFailureKind::TimedOut,
                }
            }
            Some(0) => {
                if result.stdout_truncated {
                    tracing::warn!(plugin_id, "Plugin output exceeded the size limit");
                    return PluginExecutionOutcome::Failed {
                        plugin_name,
                        kind: PluginFailureKind::OutputTooLarge,
                    };
                }
                let text = result.stdout.trim_end_matches('\n').to_owned();
                self.apply_output(plugin_name, output, text).await
            }
            Some(code) => {
                tracing::warn!(plugin_id, exit_code = code, "Plugin exited non-zero");
                let trimmed = result.stderr.trim();
                let detail = if trimmed.is_empty() {
                    format!("exit {code}")
                } else {
                    take_last_chars(trimmed, MAX_ERROR_DETAIL_CHARS)
                };
                PluginExecutionOutcome::Failed {
                    plugin_name,
                    kind: PluginFailureKind::Message(detail),
                }
            }
        }
    }

    async fn apply_output(
        &self,
        plugin_name: String,
        output: PluginOutput,
        text: String,
    ) -> PluginExecutionOutcome {
        if text.is_empty() {
            return PluginExecutionOutcome::Failed {
                plugin_name,
                kind: PluginFailureKind::NoOutput,
            };
        }

        match output {
            PluginOutput::ReplaceClipboard => {
                let paste_item = text_paste_item(text);
                let paste_id = match self.create_local_paste(paste_item.clone()).await {
                    Ok(Some(id)) => id,
                    Ok(None) => {
                        return PluginExecutionOutcome::Failed {
                            plugin_name,
                            kind: PluginFailureKind::OutputTooLarge,
                        };
                    }
                    Err(error) => {
                        return PluginExecutionOutcome::Failed {
                            plugin_name,
                            kind: PluginFailureKind::Message(error),
                        };
                    }
                };
                if self.paste_sink.write_clipboard(paste_id, paste_item).await {
                    PluginExecutionOutcome::ReplacedClipboard {
                        plugin_name,
                        paste_id,
                    }
                } else {
                    PluginExecutionOutcome::Failed {
                        plugin_name,
                        kind: PluginFailureKind::CopyFailed,
                    }
                }
            }
            PluginOutput::NewPaste => match self.create_local_paste(text_paste_item(text)).await {
                Ok(Some(paste_id)) => PluginExecutionOutcome::CreatedPaste {
                    plugin_name,
                    paste_id,
                },
                Ok(None) => PluginExecutionOutcome::Failed {
                    plugin_name,
                    kind: PluginFailureKind::OutputTooLarge,
                },
                Err(error) => PluginExecutionOutcome::Failed {
                    plugin_name,
                    kind: PluginFailureKind::Message(error),
                },
            },
            PluginOutput::Notification => PluginExecutionOutcome::ShowNotification {
                plugin_name,
                message: text,
            },
            PluginOutput::OpenUrl => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return PluginExecutionOutcome::Failed {
                        plugin_name,
                        kind: PluginFailureKind::NoOutput,
                    };
                }
                match validate_open_url(trimmed) {
                    Some(url) => PluginExecutionOutcome::OpenUrl { plugin_name, url },
                    None => PluginExecutionOutcome::Failed {
                        plugin_name,
                        kind: PluginFailureKind::InvalidUrl(sanitize_error_preview(
                            trimmed,
                            MAX_ERROR_DETAIL_CHARS,
                        )),
                    },
                }
            }
        }
    }

    async fn create_local_paste(&self, paste_item: PasteItem) -> Result<Option<i64>, String> {
        let paste_sink = self.paste_sink.clone();
        let app_instance_id = self.app_instance_id.clone();
        tokio::task::spawn_blocking(move || {
            paste_sink.create_local_paste(&app_instance_id, paste_item, APP_SOURCE_NAME)
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

/// Validates a URL returned by an `openUrl` plugin so only strictly well-formed `http://` and
/// `https://` URLs with a valid non-empty host (and no control characters, embedded whitespace,
/// backslashes, or abnormal authorities) ever cross the `crosspaste-plugin` boundary.
pub fn validate_open_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    crosspaste_core::net::url_validity::is_valid_http_url(trimmed).then(|| trimmed.to_owned())
}

fn text_paste_item(text: String) -> PasteItem {
    PasteItem::Text(create::text(
        vec![type_ids::UNICODE_STRING.to_owned()],
        text,
        None,
    ))
}

fn take_last_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        text.to_owned()
    } else {
        text.chars().skip(total - max_chars).collect()
    }
}

fn sanitize_error_preview(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_input_dto_matches_kotlin_cli_json_shape() {
        let dir = tempfile::tempdir().unwrap();
        let provider = UserDataPathProvider::new(dir.path().to_path_buf());
        let html_item = PasteItem::Html(create::html(
            vec!["text/html".into()],
            "<p>Hello <b>World</b></p>".into(),
            None,
        ));
        let paste = PasteData {
            id: 7,
            app_instance_id: "app".into(),
            paste_appear_item: Some(html_item.clone()),
            paste_type: PasteType::HTML.code,
            size: html_item.size(),
            hash: html_item.hash().to_owned(),
            create_time: 1234,
            ..PasteData::default()
        };
        let dto = build_paste_input_dto(&paste, true, &provider);
        let json = serde_json::to_string(&dto).unwrap();
        assert!(json.contains("\"id\":7"), "{json}");
        assert!(json.contains("\"typeName\":\"html\""), "{json}");
        assert!(json.contains("\"tagged\":true"), "{json}");
        assert!(json.contains("\"content\":\"Hello World\""), "{json}");
        assert!(
            json.contains("\"rawContent\":\"<p>Hello <b>World</b></p>\""),
            "{json}"
        );
        assert!(json.contains("\"filePaths\":[]"), "{json}");
    }

    #[cfg(unix)]
    mod unix_tests {
        use std::collections::{HashMap, HashSet};
        use std::path::PathBuf;

        use crosspaste_core::app_info::AppInfo;
        use crosspaste_core::paste::{PasteCollection, paste_state};
        use crosspaste_core::platform::Platform;
        use crosspaste_storage::Database;
        use crosspaste_storage::paste::SqlPasteDao;
        use indexmap::IndexMap;

        use super::*;
        use crate::compatibility::RUNTIME_PROCESS;
        use crate::manifest::{PluginManifest, PluginPlatform};

        struct TestPasteSink {
            paste_dao: Arc<SqlPasteDao>,
            max_non_file_bytes: i64,
        }

        impl PluginPasteSink for TestPasteSink {
            fn create_local_paste(
                &self,
                app_instance_id: &str,
                paste_item: PasteItem,
                source: &str,
            ) -> Result<Option<i64>, String> {
                if paste_item.size() > self.max_non_file_bytes {
                    return Ok(None);
                }
                let paste = PasteData {
                    app_instance_id: app_instance_id.to_owned(),
                    paste_appear_item: Some(paste_item.clone()),
                    paste_collection: PasteCollection::default(),
                    paste_type: paste_item.paste_type().code,
                    source: Some(source.to_owned()),
                    size: paste_item.size(),
                    hash: paste_item.hash().to_owned(),
                    paste_state: paste_state::LOADED,
                    create_time: 0,
                    ..PasteData::default()
                };
                self.paste_dao
                    .create_paste_data(&paste, Some(paste_state::LOADED))
                    .map(Some)
                    .map_err(|error| error.to_string())
            }

            fn write_clipboard(
                &self,
                _paste_id: i64,
                _paste_item: PasteItem,
            ) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
                Box::pin(async { false })
            }
        }

        fn test_paste_data() -> PasteData {
            let item = PasteItem::Text(create::text(
                vec![type_ids::UNICODE_STRING.to_owned()],
                "hello".to_owned(),
                None,
            ));
            PasteData {
                id: 7,
                app_instance_id: "app".to_owned(),
                paste_appear_item: Some(item.clone()),
                paste_collection: PasteCollection::default(),
                paste_type: PasteType::TEXT.code,
                source: None,
                size: item.size(),
                hash: item.hash().to_owned(),
                paste_state: paste_state::LOADED,
                create_time: 0,
                ..PasteData::default()
            }
        }

        fn test_plugin(dir: PathBuf, command: Vec<String>, output: &str) -> LocalPlugin {
            LocalPlugin {
                directory: dir,
                source: crate::repository::PluginSource::UserInstalled,
                manifest: Some(PluginManifest {
                    id: "com.example.upper".to_owned(),
                    version: "1.0.0".to_owned(),
                    min_app_version: None,
                    name: IndexMap::from([("en".to_owned(), "Upper".to_owned())]),
                    paste_types: vec!["text".to_owned()],
                    runtime: RUNTIME_PROCESS.to_owned(),
                    headless: false,
                    hosts: Vec::new(),
                    capabilities: Vec::new(),
                    service: None,
                    platforms: HashMap::from([(
                        "macos".to_owned(),
                        PluginPlatform {
                            arch: None,
                            command,
                            requires: Vec::new(),
                        },
                    )]),
                    output: output.to_owned(),
                    actions: Vec::new(),
                }),
                problem: None,
                missing_requirements: Vec::new(),
                enabled: true,
            }
        }

        fn setup_runner_with_limit(
            storage_root: PathBuf,
            max_non_file_bytes: i64,
        ) -> (ProcessPluginRunner, Arc<SqlPasteDao>) {
            let database = Arc::new(Database::open_in_memory().unwrap());
            let provider = Arc::new(UserDataPathProvider::new(storage_root));
            let app_info = AppInfo {
                app_instance_id: "app".to_owned(),
                app_version: "3.0.0".to_owned(),
                app_revision: "rev".to_owned(),
                user_name: "user".to_owned(),
                pairing_version: None,
                max_transport_version: None,
                tls_cert_spki_sha256: None,
            };
            let paste_dao = Arc::new(SqlPasteDao::new(
                app_info,
                database.clone(),
                provider.clone(),
            ));
            let tag_dao = Arc::new(SqlPasteTagDao::new(database));
            let sink = Arc::new(TestPasteSink {
                paste_dao: paste_dao.clone(),
                max_non_file_bytes,
            });
            let env = PluginEnvironment {
                platform: Platform {
                    name: Platform::MACOS.to_owned(),
                    arch: "aarch64".to_owned(),
                    bit_mode: 64,
                    version: "15".to_owned(),
                },
                app_version: "3.0.0".to_owned(),
                runtimes: HashSet::from([RUNTIME_PROCESS.to_owned()]),
            };
            let runner = ProcessPluginRunner::new(
                "app".to_owned(),
                env,
                ProcessPluginExecutor::default(),
                sink,
                tag_dao,
                provider,
            );
            (runner, paste_dao)
        }

        fn setup_runner(storage_root: PathBuf) -> (ProcessPluginRunner, Arc<SqlPasteDao>) {
            setup_runner_with_limit(storage_root, 1 << 20)
        }

        #[tokio::test]
        async fn new_paste_records_history_entry_attributed_to_crosspaste() {
            let dir = tempfile::tempdir().unwrap();
            let (runner, dao) = setup_runner(dir.path().to_path_buf());
            let plugin = test_plugin(
                dir.path().to_path_buf(),
                vec!["/bin/sh".into(), "-c".into(), "printf 'HELLO\\n\\n'".into()],
                "newPaste",
            );
            let context = PluginRunContext {
                language: "en".to_owned(),
                cli_binary_path: None,
            };
            let outcome = runner
                .run(&plugin, &test_paste_data(), None, &context)
                .await;
            let PluginExecutionOutcome::CreatedPaste {
                plugin_name,
                paste_id,
            } = outcome
            else {
                panic!("unexpected outcome: {outcome:?}");
            };
            assert_eq!(plugin_name, "Upper");
            let saved = dao.get_loaded_paste_data(paste_id).unwrap().unwrap();
            assert_eq!(saved.source.as_deref(), Some(APP_SOURCE_NAME));
            assert_eq!(
                saved.paste_appear_item.as_ref().map(reader::get_summary),
                Some("HELLO".to_owned())
            );
        }

        #[tokio::test]
        async fn oversized_output_discarded_by_release_pipeline_reports_failure() {
            let dir = tempfile::tempdir().unwrap();
            let (runner, dao) = setup_runner_with_limit(dir.path().to_path_buf(), 8);
            let context = PluginRunContext {
                language: "en".to_owned(),
                cli_binary_path: None,
            };
            for output in ["newPaste", "replaceClipboard"] {
                let plugin = test_plugin(
                    dir.path().to_path_buf(),
                    vec![
                        "/bin/sh".into(),
                        "-c".into(),
                        "printf 'this output is definitely larger than eight bytes'".into(),
                    ],
                    output,
                );
                let outcome = runner
                    .run(&plugin, &test_paste_data(), None, &context)
                    .await;
                assert_eq!(
                    outcome,
                    PluginExecutionOutcome::Failed {
                        plugin_name: "Upper".to_owned(),
                        kind: PluginFailureKind::OutputTooLarge,
                    },
                    "output={output}"
                );
            }
            assert!(dao.get_loaded_paste_data(1).unwrap().is_none());
            assert!(dao.get_loaded_paste_data(2).unwrap().is_none());
        }

        #[tokio::test]
        async fn non_zero_exit_and_empty_output_report_failure() {
            let dir = tempfile::tempdir().unwrap();
            let (runner, _) = setup_runner(dir.path().to_path_buf());
            let context = PluginRunContext {
                language: "en".to_owned(),
                cli_binary_path: None,
            };

            let failing = test_plugin(
                dir.path().to_path_buf(),
                vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "echo boom >&2; exit 2".into(),
                ],
                "newPaste",
            );
            assert_eq!(
                runner
                    .run(&failing, &test_paste_data(), None, &context)
                    .await,
                PluginExecutionOutcome::Failed {
                    plugin_name: "Upper".to_owned(),
                    kind: PluginFailureKind::Message("boom".to_owned()),
                }
            );

            let empty = test_plugin(
                dir.path().to_path_buf(),
                vec!["/bin/sh".into(), "-c".into(), "printf '\\n'".into()],
                "newPaste",
            );
            assert_eq!(
                runner.run(&empty, &test_paste_data(), None, &context).await,
                PluginExecutionOutcome::Failed {
                    plugin_name: "Upper".to_owned(),
                    kind: PluginFailureKind::NoOutput,
                }
            );
        }

        #[tokio::test]
        async fn notification_and_open_url_outputs_return_structured_outcomes() {
            let dir = tempfile::tempdir().unwrap();
            let (runner, _) = setup_runner(dir.path().to_path_buf());
            let context = PluginRunContext {
                language: "en".to_owned(),
                cli_binary_path: None,
            };

            let notif = test_plugin(
                dir.path().to_path_buf(),
                vec!["/bin/sh".into(), "-c".into(), "printf 'done\\n'".into()],
                "notification",
            );
            assert_eq!(
                runner.run(&notif, &test_paste_data(), None, &context).await,
                PluginExecutionOutcome::ShowNotification {
                    plugin_name: "Upper".to_owned(),
                    message: "done".to_owned(),
                }
            );

            let open = test_plugin(
                dir.path().to_path_buf(),
                vec![
                    "/bin/sh".into(),
                    "-c".into(),
                    "printf ' https://crosspaste.com \\n'".into(),
                ],
                "openUrl",
            );
            assert_eq!(
                runner.run(&open, &test_paste_data(), None, &context).await,
                PluginExecutionOutcome::OpenUrl {
                    plugin_name: "Upper".to_owned(),
                    url: "https://crosspaste.com".to_owned(),
                }
            );
        }

        #[tokio::test]
        async fn process_runner_ignores_service_plugins() {
            let dir = tempfile::tempdir().unwrap();
            let (runner, _) = setup_runner(dir.path().to_path_buf());
            let context = PluginRunContext {
                language: "en".to_owned(),
                cli_binary_path: None,
            };
            let mut plugin = test_plugin(
                dir.path().to_path_buf(),
                vec!["/bin/sh".into(), "-c".into(), "echo should-not-run".into()],
                "",
            );
            plugin.manifest.as_mut().unwrap().runtime = crate::manifest::RUNTIME_SERVICE.to_owned();
            assert_eq!(
                runner
                    .run(&plugin, &test_paste_data(), None, &context)
                    .await,
                PluginExecutionOutcome::Ignored
            );
        }

        #[tokio::test]
        async fn open_url_rejects_disallowed_schemes_controls_and_abnormal_paths() {
            let dir = tempfile::tempdir().unwrap();
            let (runner, _) = setup_runner(dir.path().to_path_buf());
            let context = PluginRunContext {
                language: "en".to_owned(),
                cli_binary_path: None,
            };

            // Whitespace-only output is treated as `NoOutput`, not an empty `OpenUrl`.
            let blank = test_plugin(
                dir.path().to_path_buf(),
                vec!["/bin/sh".into(), "-c".into(), "printf '   \\t\\n'".into()],
                "openUrl",
            );
            assert_eq!(
                runner.run(&blank, &test_paste_data(), None, &context).await,
                PluginExecutionOutcome::Failed {
                    plugin_name: "Upper".to_owned(),
                    kind: PluginFailureKind::NoOutput,
                }
            );

            for bad_script in [
                "printf 'file:///etc/passwd\\n'",
                "printf 'javascript:alert(1)\\n'",
                "printf 'smb://attacker/share/payload\\n'",
                "printf 'ftp://example.com/pub\\n'",
                "printf 'mailto:user@example.com\\n'",
                "printf 'crosspaste.com\\n'",
                "printf '../notes.txt\\n'",
                "printf 'https:///etc/passwd\\n'",
                "printf 'http://../etc/passwd\\n'",
                "printf 'https://example.com/a b\\n'",
                "printf 'https://example.com/\\nfoo\\n'",
                "printf 'https://example.com/a\\000b\\n'",
                "printf 'https://example.com\\\\..\\\\secret\\n'",
            ] {
                let plugin = test_plugin(
                    dir.path().to_path_buf(),
                    vec!["/bin/sh".into(), "-c".into(), bad_script.into()],
                    "openUrl",
                );
                let outcome = runner
                    .run(&plugin, &test_paste_data(), None, &context)
                    .await;
                assert!(
                    matches!(
                        outcome,
                        PluginExecutionOutcome::Failed {
                            kind: PluginFailureKind::InvalidUrl(_),
                            ..
                        }
                    ),
                    "script={bad_script}, outcome={outcome:?}"
                );
            }
        }
    }

    #[test]
    fn validate_open_url_enforces_strict_http_and_https_contract() {
        assert_eq!(
            validate_open_url("  https://crosspaste.com/docs?q=a%20b#top \n").as_deref(),
            Some("https://crosspaste.com/docs?q=a%20b#top")
        );
        assert_eq!(
            validate_open_url("http://127.0.0.1:8080/health").as_deref(),
            Some("http://127.0.0.1:8080/health")
        );
        for bad in [
            "",
            "   ",
            "crosspaste.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>",
            "smb://host/share",
            "https:///etc/passwd",
            "http://",
            "https://../etc/passwd",
            "https://example.com/\nfoo",
            "https://example.com/a\x00b",
            "https://example.com/a b",
            "https://example.com\\..\\x",
            "../notes.txt",
        ] {
            assert_eq!(validate_open_url(bad), None, "input={bad:?}");
        }
    }
}
