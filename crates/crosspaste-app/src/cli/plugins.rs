//! Local `/cli/plugins/*` handlers for listing, approving/enabling, disabling, and restarting
//! local `process` and `service` plugins from the CLI and headless daemon.

use std::collections::HashMap;
use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use crosspaste_plugin::{
    LocalPlugin, PluginEnableApproval, PluginProblem, ServiceLifecycleState,
    ServicePluginRuntimeState,
};
use serde::Deserialize;

use super::api::{
    CliMessageDto, CliPluginActionResultDto, CliPluginDto, CliPluginEnableRequest,
    CliPluginListDto, CliPluginProblemDto, CliServicePluginStateDto,
};
use super::routing::CliRouterState;

#[derive(Deserialize, Default)]
pub(super) struct PluginListQuery {
    reload: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginTargetResolution {
    Found(usize),
    NotFound,
    Ambiguous(Vec<String>),
}

/// Resolves a user-supplied plugin identifier (directory name or canonical manifest `id`) against
/// the discovered plugin list.
///
/// Exact matches on `directory_name` or canonical (non-`DuplicateId`) `id` take precedence over
/// case-insensitive fallback. When both match different plugins, returns [`Ambiguous`].
pub fn resolve_plugin_target(target: &str, plugins: &[LocalPlugin]) -> PluginTargetResolution {
    if target.trim().is_empty() {
        return PluginTargetResolution::NotFound;
    }

    let exact_dir = plugins.iter().position(|p| p.directory_name() == target);
    let exact_id = plugins.iter().position(|p| {
        !matches!(p.problem, Some(PluginProblem::DuplicateId(_)))
            && p.manifest.as_ref().is_some_and(|m| m.id == target)
    });

    match (exact_dir, exact_id) {
        (Some(d), Some(i)) if d == i => return PluginTargetResolution::Found(d),
        (Some(d), Some(i)) => {
            return PluginTargetResolution::Ambiguous(vec![
                plugin_candidate_label(&plugins[d]),
                plugin_candidate_label(&plugins[i]),
            ]);
        }
        (Some(d), None) => return PluginTargetResolution::Found(d),
        (None, Some(i)) => return PluginTargetResolution::Found(i),
        (None, None) => {}
    }

    let mut matches = Vec::new();
    for (idx, plugin) in plugins.iter().enumerate() {
        let dir_match = plugin.directory_name().eq_ignore_ascii_case(target);
        let id_match = !matches!(plugin.problem, Some(PluginProblem::DuplicateId(_)))
            && plugin
                .manifest
                .as_ref()
                .is_some_and(|m| m.id.eq_ignore_ascii_case(target));
        if dir_match || id_match {
            matches.push(idx);
        }
    }

    match matches.len() {
        0 => PluginTargetResolution::NotFound,
        1 => PluginTargetResolution::Found(matches[0]),
        _ => PluginTargetResolution::Ambiguous(
            matches
                .into_iter()
                .map(|idx| plugin_candidate_label(&plugins[idx]))
                .collect(),
        ),
    }
}

fn plugin_candidate_label(plugin: &LocalPlugin) -> String {
    let dir = plugin.directory_name();
    match &plugin.manifest {
        Some(manifest) => format!("{} ({})", manifest.id, dir),
        None => dir,
    }
}

fn msg(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(CliMessageDto {
            message: message.into(),
        }),
    )
        .into_response()
}

fn configured_language(state: &CliRouterState) -> String {
    state
        .config_manager
        .current()
        .general
        .language
        .unwrap_or_else(|| "en".to_owned())
}

pub fn service_lifecycle_wire_name(state: ServiceLifecycleState) -> &'static str {
    match state {
        ServiceLifecycleState::Stopped => "stopped",
        ServiceLifecycleState::Starting => "starting",
        ServiceLifecycleState::Running => "running",
        ServiceLifecycleState::Degraded => "degraded",
        ServiceLifecycleState::PermissionRequired => "permissionRequired",
        ServiceLifecycleState::Restarting => "restarting",
        ServiceLifecycleState::Crashed => "crashed",
    }
}

pub fn problem_to_dto(problem: &PluginProblem) -> CliPluginProblemDto {
    match problem {
        PluginProblem::InvalidManifest(reason) => CliPluginProblemDto {
            code: "invalid_manifest".to_owned(),
            detail: reason.clone(),
            message: format!("Invalid manifest: {reason}"),
        },
        PluginProblem::DuplicateId(id) => CliPluginProblemDto {
            code: "duplicate_id".to_owned(),
            detail: id.clone(),
            message: format!("Another plugin already uses the id {id}"),
        },
        PluginProblem::UnsupportedPlatform(platform) => CliPluginProblemDto {
            code: "unsupported_platform".to_owned(),
            detail: platform.clone(),
            message: format!("Not available on {platform}"),
        },
        PluginProblem::UnsupportedArch(arch) => CliPluginProblemDto {
            code: "unsupported_arch".to_owned(),
            detail: arch.clone(),
            message: format!("Not available for {arch} processors"),
        },
        PluginProblem::AppTooOld(version) => CliPluginProblemDto {
            code: "app_too_old".to_owned(),
            detail: version.clone(),
            message: format!("Requires CrossPaste {version} or later"),
        },
        PluginProblem::UnsupportedRuntime(runtime) => CliPluginProblemDto {
            code: "unsupported_runtime".to_owned(),
            detail: runtime.clone(),
            message: format!("Unsupported runtime: {runtime}"),
        },
        PluginProblem::UnsupportedOutput(output) => CliPluginProblemDto {
            code: "unsupported_output".to_owned(),
            detail: output.clone(),
            message: format!("Unsupported output: {output}"),
        },
        PluginProblem::UnsupportedCapability(cap) => CliPluginProblemDto {
            code: "unsupported_capability".to_owned(),
            detail: cap.clone(),
            message: format!("Unsupported capability: {cap}"),
        },
    }
}

pub fn to_plugin_dto(
    plugin: &LocalPlugin,
    service_state: Option<&ServicePluginRuntimeState>,
    language: &str,
) -> CliPluginDto {
    let directory_name = plugin.directory_name();
    let directory_path = plugin.directory.to_string_lossy().into_owned();
    let is_duplicate = matches!(plugin.problem, Some(PluginProblem::DuplicateId(_)));
    let enabled = !is_duplicate && plugin.enabled;
    let runnable = plugin.is_runnable();
    let toggleable =
        !is_duplicate && plugin.manifest.is_some() && (plugin.problem.is_none() || plugin.enabled);
    let problem = plugin.problem.as_ref().map(problem_to_dto);

    let (
        id,
        version,
        name,
        runtime,
        headless,
        paste_types,
        hosts,
        capabilities,
        output,
        actions,
        service,
    ) = match &plugin.manifest {
        Some(manifest) => {
            let output = (!manifest.output.is_empty()).then(|| manifest.output.clone());
            let actions = if manifest.is_process() {
                manifest.actions.iter().map(|a| a.id.clone()).collect()
            } else {
                Vec::new()
            };
            let service = if manifest.is_service() {
                let lifecycle = service_state
                    .map(|s| s.state)
                    .unwrap_or(ServiceLifecycleState::Stopped);
                Some(CliServicePluginStateDto {
                    state: service_lifecycle_wire_name(lifecycle).to_owned(),
                    status_message: service_state.and_then(|s| s.status_message.clone()),
                    permission_hint: service_state.and_then(|s| s.permission_hint.clone()),
                    has_settings_ui: service_state.is_some_and(|s| s.has_settings_ui),
                    restart_count: service_state.map_or(0, |s| s.restart_count),
                    can_restart: runnable,
                    recent_stderr: service_state
                        .map(|s| s.recent_stderr.clone())
                        .unwrap_or_default(),
                })
            } else {
                None
            };
            (
                Some(manifest.id.clone()),
                Some(manifest.version.clone()),
                manifest.display_name(language).to_owned(),
                manifest.runtime.clone(),
                manifest.headless,
                manifest.paste_types.clone(),
                manifest.hosts.clone(),
                manifest.capabilities.clone(),
                output,
                actions,
                service,
            )
        }
        None => (
            None,
            None,
            directory_name.clone(),
            String::new(),
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
            Vec::new(),
            None,
        ),
    };

    CliPluginDto {
        directory_name,
        directory_path,
        id,
        version,
        name,
        runtime,
        enabled,
        runnable,
        toggleable,
        headless,
        paste_types,
        hosts,
        capabilities,
        output,
        actions,
        missing_requirements: plugin.missing_requirements.clone(),
        problem,
        service,
    }
}

fn build_plugin_list_dto(
    state: &CliRouterState,
    plugins: &[LocalPlugin],
    service_states: &HashMap<PathBuf, ServicePluginRuntimeState>,
) -> CliPluginListDto {
    let language = configured_language(state);
    let items = plugins
        .iter()
        .map(|plugin| to_plugin_dto(plugin, service_states.get(&plugin.directory), &language))
        .collect();
    CliPluginListDto {
        plugins_directory: state
            .plugin_repository
            .plugins_directory()
            .to_string_lossy()
            .into_owned(),
        plugins: items,
    }
}

fn resolve_or_error<'a>(
    target: &str,
    plugins: &'a [LocalPlugin],
) -> Result<&'a LocalPlugin, Response> {
    if target.trim().is_empty() {
        return Err(msg(
            StatusCode::BAD_REQUEST,
            "Plugin id or directory name must not be blank.",
        ));
    }
    match resolve_plugin_target(target, plugins) {
        PluginTargetResolution::Found(idx) => Ok(&plugins[idx]),
        PluginTargetResolution::NotFound => Err(msg(
            StatusCode::NOT_FOUND,
            format!(
                "Plugin '{target}' not found. Run 'crosspaste plugins list' to see installed plugins."
            ),
        )),
        PluginTargetResolution::Ambiguous(candidates) => Err(msg(
            StatusCode::CONFLICT,
            format!(
                "Plugin '{target}' is ambiguous; matches: {}.",
                candidates.join(", ")
            ),
        )),
    }
}

pub(super) async fn handle_plugin_list(
    State(state): State<CliRouterState>,
    Query(query): Query<PluginListQuery>,
) -> Response {
    let should_reload = query.reload.as_deref() != Some("false");
    let plugins = if should_reload {
        state.plugin_repository.reload().await
    } else {
        state.plugin_repository.current_plugins()
    };
    let service_states = state.plugin_supervisor.current_states();
    Json(build_plugin_list_dto(&state, &plugins, &service_states)).into_response()
}

pub(super) async fn handle_plugin_enable(
    State(state): State<CliRouterState>,
    Path(target): Path<String>,
    Json(request): Json<CliPluginEnableRequest>,
) -> Response {
    let plugins = state.plugin_repository.reload().await;
    let plugin = match resolve_or_error(&target, &plugins) {
        Ok(plugin) => plugin,
        Err(resp) => return resp,
    };

    if let Some(PluginProblem::DuplicateId(dup_id)) = &plugin.problem {
        return msg(
            StatusCode::CONFLICT,
            format!(
                "Plugin '{}' has a duplicate id ('{dup_id}') and cannot be enabled until the duplicate directory is removed.",
                plugin.directory_name()
            ),
        );
    }

    let Some(manifest) = &plugin.manifest else {
        let reason = plugin
            .problem
            .as_ref()
            .map(|p| problem_to_dto(p).message)
            .unwrap_or_else(|| "missing or invalid manifest".to_owned());
        return msg(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Cannot enable '{}': {reason}.", plugin.directory_name()),
        );
    };

    if let Some(problem) = &plugin.problem {
        return msg(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "Cannot enable '{}': {}.",
                manifest.id,
                problem_to_dto(problem).message
            ),
        );
    }

    let approval = PluginEnableApproval {
        id: request.id,
        version: request.version,
        runtime: request.runtime,
        paste_types: request.paste_types,
        hosts: request.hosts,
        capabilities: request.capabilities,
    };
    if !approval.matches(manifest) {
        return msg(
            StatusCode::CONFLICT,
            format!(
                "Plugin '{}' manifest changed since it was reviewed (id, version, runtime, pasteTypes, hosts, or capabilities differ); run 'crosspaste plugins enable {}' again to review the current manifest.",
                manifest.id,
                plugin.directory_name()
            ),
        );
    }

    let language = configured_language(&state);
    if plugin.enabled {
        let service_states = state.plugin_supervisor.current_states();
        let dto = to_plugin_dto(plugin, service_states.get(&plugin.directory), &language);
        let message = format!(
            "Plugin '{}' ({}) is already enabled.",
            dto.name, manifest.id
        );
        return Json(CliPluginActionResultDto {
            plugin: dto,
            message,
        })
        .into_response();
    }

    let directory = plugin.directory.clone();
    let expected_id = manifest.id.clone();
    let expected_version = manifest.version.clone();
    let updated = state
        .plugin_repository
        .set_enabled(&directory, true, Some(&approval))
        .await;

    let Some(after) = updated.iter().find(|p| p.directory == directory) else {
        return msg(
            StatusCode::NOT_FOUND,
            format!("Plugin '{target}' is no longer installed."),
        );
    };
    if !after.enabled {
        if after.manifest.as_ref().is_none_or(|m| !approval.matches(m)) {
            return msg(
                StatusCode::CONFLICT,
                format!(
                    "Plugin '{}' manifest changed before approval could be applied; review and try again.",
                    after.directory_name()
                ),
            );
        }
        if let Some(problem) = &after.problem {
            return msg(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "Cannot enable '{}': {}.",
                    expected_id,
                    problem_to_dto(problem).message
                ),
            );
        }
        return msg(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to persist enable state for plugin '{expected_id}'."),
        );
    }

    let service_states = state.plugin_supervisor.current_states();
    let dto = to_plugin_dto(after, service_states.get(&directory), &language);
    let message = format!(
        "Enabled '{}' ({expected_id} v{expected_version}).",
        dto.name
    );
    Json(CliPluginActionResultDto {
        plugin: dto,
        message,
    })
    .into_response()
}

pub(super) async fn handle_plugin_disable(
    State(state): State<CliRouterState>,
    Path(target): Path<String>,
) -> Response {
    let plugins = state.plugin_repository.reload().await;
    let plugin = match resolve_or_error(&target, &plugins) {
        Ok(plugin) => plugin,
        Err(resp) => return resp,
    };

    if let Some(PluginProblem::DuplicateId(dup_id)) = &plugin.problem {
        return msg(
            StatusCode::CONFLICT,
            format!(
                "Plugin '{}' has a duplicate id ('{dup_id}') and cannot be disabled until the duplicate directory is removed.",
                plugin.directory_name()
            ),
        );
    }

    let Some(manifest) = &plugin.manifest else {
        let reason = plugin
            .problem
            .as_ref()
            .map(|p| problem_to_dto(p).message)
            .unwrap_or_else(|| "missing or invalid manifest".to_owned());
        return msg(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Cannot disable '{}': {reason}.", plugin.directory_name()),
        );
    };

    let language = configured_language(&state);
    if !plugin.enabled {
        let service_states = state.plugin_supervisor.current_states();
        let dto = to_plugin_dto(plugin, service_states.get(&plugin.directory), &language);
        let message = format!(
            "Plugin '{}' ({}) is already disabled.",
            dto.name, manifest.id
        );
        return Json(CliPluginActionResultDto {
            plugin: dto,
            message,
        })
        .into_response();
    }

    let directory = plugin.directory.clone();
    let plugin_id = manifest.id.clone();
    let updated = state
        .plugin_repository
        .set_enabled(&directory, false, None)
        .await;

    let Some(after) = updated.iter().find(|p| p.directory == directory) else {
        return msg(
            StatusCode::NOT_FOUND,
            format!("Plugin '{target}' is no longer installed."),
        );
    };
    if after.enabled {
        return msg(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Failed to persist disable state for plugin '{plugin_id}'."),
        );
    }

    let service_states = state.plugin_supervisor.current_states();
    let dto = to_plugin_dto(after, service_states.get(&directory), &language);
    let message = format!("Disabled '{}' ({plugin_id}).", dto.name);
    Json(CliPluginActionResultDto {
        plugin: dto,
        message,
    })
    .into_response()
}

pub(super) async fn handle_plugin_restart(
    State(state): State<CliRouterState>,
    Path(target): Path<String>,
) -> Response {
    let plugins = state.plugin_repository.reload().await;
    let plugin = match resolve_or_error(&target, &plugins) {
        Ok(plugin) => plugin,
        Err(resp) => return resp,
    };

    if let Some(PluginProblem::DuplicateId(dup_id)) = &plugin.problem {
        return msg(
            StatusCode::CONFLICT,
            format!(
                "Plugin '{}' has a duplicate id ('{dup_id}') and cannot be restarted until the duplicate directory is removed.",
                plugin.directory_name()
            ),
        );
    }

    let Some(manifest) = &plugin.manifest else {
        let reason = plugin
            .problem
            .as_ref()
            .map(|p| problem_to_dto(p).message)
            .unwrap_or_else(|| "missing or invalid manifest".to_owned());
        return msg(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Cannot restart '{}': {reason}.", plugin.directory_name()),
        );
    };

    if !manifest.is_service() {
        return msg(
            StatusCode::BAD_REQUEST,
            format!(
                "Plugin '{}' uses runtime '{}'; only service plugins can be restarted.",
                manifest.id, manifest.runtime
            ),
        );
    }

    if let Some(problem) = &plugin.problem {
        return msg(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "Cannot restart '{}': {}.",
                manifest.id,
                problem_to_dto(problem).message
            ),
        );
    }

    if !plugin.enabled {
        return msg(
            StatusCode::CONFLICT,
            format!(
                "Plugin '{}' is disabled; enable it first with 'crosspaste plugins enable {}'.",
                manifest.id,
                plugin.directory_name()
            ),
        );
    }

    if !plugin.missing_requirements.is_empty() {
        return msg(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "Cannot restart '{}': missing required executable(s): {}.",
                manifest.id,
                plugin.missing_requirements.join(", ")
            ),
        );
    }

    let directory = plugin.directory.clone();
    let plugin_id = manifest.id.clone();
    if let Err(err) = state.plugin_supervisor.restart(&directory).await {
        let status =
            if err.contains("supervisor is not running") || err.contains("supervisor stopped") {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::CONFLICT
            };
        return msg(
            status,
            format!("Failed to restart plugin '{plugin_id}': {err}."),
        );
    }

    let latest_plugins = state.plugin_repository.current_plugins();
    let after = latest_plugins
        .iter()
        .find(|p| p.directory == directory)
        .unwrap_or(plugin);
    let service_states = state.plugin_supervisor.current_states();
    let language = configured_language(&state);
    let dto = to_plugin_dto(after, service_states.get(&directory), &language);
    let message = format!("Restarted '{}' ({plugin_id}).", dto.name);
    Json(CliPluginActionResultDto {
        plugin: dto,
        message,
    })
    .into_response()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crosspaste_plugin::{PluginManifest, PluginPlatform, RUNTIME_PROCESS, RUNTIME_SERVICE};
    use indexmap::IndexMap;

    use super::*;

    fn make_local_plugin(
        dir_name: &str,
        id: Option<&str>,
        runtime: &str,
        problem: Option<PluginProblem>,
        enabled: bool,
    ) -> LocalPlugin {
        let manifest = id.map(|id| PluginManifest {
            id: id.to_owned(),
            version: "1.0.0".to_owned(),
            min_app_version: None,
            name: IndexMap::from([("en".to_owned(), dir_name.to_owned())]),
            paste_types: if runtime == RUNTIME_PROCESS {
                vec!["text".to_owned()]
            } else {
                Vec::new()
            },
            runtime: runtime.to_owned(),
            headless: runtime == RUNTIME_SERVICE,
            hosts: Vec::new(),
            capabilities: Vec::new(),
            service: None,
            platforms: HashMap::from([(
                "macos".to_owned(),
                PluginPlatform {
                    arch: None,
                    command: vec!["/bin/sh".to_owned(), "run.sh".to_owned()],
                    requires: Vec::new(),
                },
            )]),
            output: if runtime == RUNTIME_PROCESS {
                "replaceClipboard".to_owned()
            } else {
                String::new()
            },
            actions: Vec::new(),
        });
        LocalPlugin {
            directory: PathBuf::from("/tmp/plugins").join(dir_name),
            source: crosspaste_plugin::PluginSource::UserInstalled,
            manifest,
            problem,
            missing_requirements: Vec::new(),
            enabled,
        }
    }

    #[test]
    fn resolve_plugin_target_matches_directory_and_canonical_id_and_handles_duplicates() {
        let plugins = vec![
            make_local_plugin(
                "crosspaste-mouse",
                Some("com.crosspaste.mouse"),
                RUNTIME_SERVICE,
                None,
                true,
            ),
            make_local_plugin(
                "crosspaste-mouse-copy",
                Some("com.crosspaste.mouse"),
                RUNTIME_SERVICE,
                Some(PluginProblem::DuplicateId("com.crosspaste.mouse".into())),
                true,
            ),
            make_local_plugin(
                "broken-dir",
                None,
                RUNTIME_PROCESS,
                Some(PluginProblem::InvalidManifest("missing".into())),
                false,
            ),
        ];

        assert_eq!(
            resolve_plugin_target("crosspaste-mouse", &plugins),
            PluginTargetResolution::Found(0)
        );
        assert_eq!(
            resolve_plugin_target("com.crosspaste.mouse", &plugins),
            PluginTargetResolution::Found(0)
        );
        assert_eq!(
            resolve_plugin_target("COM.CROSSPASTE.MOUSE", &plugins),
            PluginTargetResolution::Found(0)
        );
        assert_eq!(
            resolve_plugin_target("crosspaste-mouse-copy", &plugins),
            PluginTargetResolution::Found(1)
        );
        assert_eq!(
            resolve_plugin_target("broken-dir", &plugins),
            PluginTargetResolution::Found(2)
        );
        assert_eq!(
            resolve_plugin_target("missing", &plugins),
            PluginTargetResolution::NotFound
        );
        assert_eq!(
            resolve_plugin_target("   ", &plugins),
            PluginTargetResolution::NotFound
        );
    }

    #[test]
    fn resolve_plugin_target_detects_ambiguous_dir_vs_id_collision() {
        let plugins = vec![
            make_local_plugin(
                "alpha",
                Some("com.example.beta"),
                RUNTIME_PROCESS,
                None,
                false,
            ),
            make_local_plugin(
                "com.example.beta",
                Some("com.example.gamma"),
                RUNTIME_PROCESS,
                None,
                false,
            ),
        ];

        match resolve_plugin_target("com.example.beta", &plugins) {
            PluginTargetResolution::Ambiguous(candidates) => assert_eq!(candidates.len(), 2),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn to_plugin_dto_hides_enabled_and_toggleable_for_duplicate_id() {
        let dup = make_local_plugin(
            "mouse-copy",
            Some("com.crosspaste.mouse"),
            RUNTIME_SERVICE,
            Some(PluginProblem::DuplicateId("com.crosspaste.mouse".into())),
            true,
        );
        let dto = to_plugin_dto(&dup, None, "en");
        assert!(!dto.enabled);
        assert!(!dto.toggleable);
        assert!(!dto.runnable);
        assert_eq!(
            dto.problem.as_ref().map(|p| p.code.as_str()),
            Some("duplicate_id")
        );
        assert_eq!(
            dto.service
                .as_ref()
                .map(|s| (s.state.as_str(), s.can_restart)),
            Some(("stopped", false))
        );
    }
}
