//! Project-scoped discovery and admission for existing native transcripts.
use super::{open_session_admitted, project_by_id, session_start_unavailable, Project, Service};
use crate::{
    history,
    reply::{failure, ReplyKind, ServiceResult},
    session_catalog::SessionSummary,
};
use serde_json::{json, Value};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};
use tokio::sync::OwnedSemaphorePermit;

/// Find saved native transcripts for the selected project that the service has
/// not already registered. The default project is used if no ID is supplied.
/// Returns newest results up to the caller limit and the native discovery budget.
pub async fn list_saved_sessions(
    state: &Service,
    project_id: Option<&str>,
    limit: usize,
) -> ServiceResult<Vec<SessionSummary>> {
    if !(1..=history::saved::MAX_DISCOVERY_ENTRIES).contains(&limit) {
        return Err(failure(
            ReplyKind::InvalidInput,
            "saved session limit is outside the native discovery budget",
        ));
    }
    let project = history_project(state, project_id.unwrap_or(&state.default_project_id)).await?;
    let permit = reader_permit(state)?;
    let configured = state.config.session_dir.clone();
    let workspace = project.root;
    let mut sessions = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let root = crate::run_timing::session_root(&workspace, configured)?;
        history::workspace_saved_sessions(&root, &workspace)
    })
    .await
    .map_err(|_| failure(ReplyKind::Unavailable, "saved session discovery failed"))??;
    history_project(state, &project.id).await?;
    let registry = state.registry.read().await;
    sessions.retain(|session| {
        registry.get(&session.id).is_none() && registry.deletion(&session.id).is_none()
    });
    sessions.truncate(limit);
    Ok(sessions)
}

/// Ask the local native executable to validate and publish a user-selected
/// file. It returns the ID for `open_saved_session` to admit and restore.
/// The caller must have local filesystem authority over the specified path.
pub async fn import_saved_session(state: &Service, path: &Path) -> ServiceResult<String> {
    let mut args = vec![
        OsStr::new("session"),
        OsStr::new("import"),
        path.as_os_str(),
    ];
    if let Some(dir) = &state.config.session_dir {
        args.extend([OsStr::new("--session-dir"), dir.as_os_str()]);
    }
    let response = native_workspace_command(state, &args).await?;
    let id = response["sessionId"]
        .as_str()
        .filter(|id| uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == *id))
        .ok_or_else(|| {
            failure(
                ReplyKind::Unavailable,
                "native session import omitted its session ID",
            )
        })?;
    Ok(id.to_owned())
}

/// Update the local agent's native trust store for this workspace. Network
/// adapters must only use this with the authority of the local workspace owner.
pub async fn set_workspace_trust(state: &Service, value: Option<bool>) -> ServiceResult<()> {
    let decision = match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "clear",
    };
    let result =
        native_workspace_command(state, &[OsStr::new("trust"), OsStr::new(decision)]).await?;
    if result.get("trusted") != Some(&json!(value)) {
        return Err(failure(
            ReplyKind::Unavailable,
            "invalid native trust receipt",
        ));
    }
    Ok(())
}

async fn native_workspace_command(state: &Service, args: &[&OsStr]) -> ServiceResult<Value> {
    let project = history_project(state, &state.default_project_id).await?;
    let permit = reader_permit(state)?;
    let mut command = tokio::process::Command::new(&state.config.rpi_bin);
    command
        .current_dir(&project.root)
        .args(args)
        .stdin(std::process::Stdio::null());
    // Once spawned, let the native repository finish publishing or roll back,
    // even if its caller leaves the screen before the child returns.
    let output = tokio::spawn(async move {
        let _permit = permit;
        command.output().await
    })
    .await
    .map_err(|_| {
        failure(
            ReplyKind::Unavailable,
            "native workspace command worker stopped",
        )
    })?
    .map_err(|error| failure(ReplyKind::HostUnavailable, &error.to_string()))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(failure(ReplyKind::InvalidInput, error.trim()));
    }
    serde_json::from_slice(&output.stdout).map_err(|_| {
        failure(
            ReplyKind::Unavailable,
            "invalid native workspace command response",
        )
    })
}

/// Open a remembered or native saved session in the selected project. For a
/// newly discovered transcript, publication follows a successful exact-file
/// native restore under the ordinary session lifecycle lock.
pub async fn open_saved_session(
    state: &Service,
    id: String,
    project_id: Option<&str>,
) -> (ReplyKind, Value) {
    let project_id = project_id.unwrap_or(&state.default_project_id).to_owned();
    open_session_admitted(state, id, Some(project_id)).await
}

pub(super) async fn history_project(state: &Service, project_id: &str) -> ServiceResult<Project> {
    if state.is_closing() {
        return Err(session_start_unavailable());
    }
    let project = project_by_id(state, project_id).await?;
    if project.archived {
        return Err(failure(ReplyKind::NotFound, "project is not available"));
    }
    Ok(project)
}

pub(super) fn not_found() -> crate::reply::ServiceError {
    failure(ReplyKind::NotFound, "no saved session in this project")
}

fn reader_permit(state: &Service) -> ServiceResult<OwnedSemaphorePermit> {
    state
        .saved_session_workers
        .clone()
        .try_acquire_owned()
        .map_err(|_| failure(ReplyKind::Conflict, "saved session reader is busy"))
}

/// Resolve a UUID within the configured native root, then authorize it from its
/// recorded native cwd before passing the exact canonical file to the host.
pub(super) async fn resolve(
    state: &Service,
    project: &Project,
    id: &str,
) -> ServiceResult<(PathBuf, u64)> {
    if !uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id) {
        return Err(failure(
            ReplyKind::InvalidInput,
            "saved session ID must be a canonical UUID",
        ));
    }
    let permit = reader_permit(state)?;
    let configured = state.config.session_dir.clone();
    let workspace = project.root.clone();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let root = crate::run_timing::session_root(&workspace, configured)?;
        let root = match std::fs::canonicalize(root) {
            Ok(root) => root,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(not_found()),
            Err(error) => return Err(failure(ReplyKind::Unavailable, &error.to_string())),
        };
        let path =
            history::find_saved_session(&root, &id).map_err(|error| match error.as_str() {
                "unknown sessionId: no saved native session" => not_found(),
                "multiple saved files for sessionId" => failure(ReplyKind::Conflict, &error),
                _ => failure(ReplyKind::Unavailable, &error),
            })?;
        let path = std::fs::canonicalize(path)
            .map_err(|error| failure(ReplyKind::Unavailable, &error.to_string()))?;
        if !path.starts_with(&root) {
            return Err(failure(
                ReplyKind::AccessDenied,
                "saved session escaped native session root",
            ));
        }
        let session =
            history::saved_workspace_summary(&path, &id, &workspace)?.ok_or_else(not_found)?;
        Ok((
            path,
            u64::try_from(session.created_at_ms).unwrap_or_default(),
        ))
    })
    .await
    .map_err(|_| failure(ReplyKind::Unavailable, "saved session lookup failed"))?
}

#[cfg(test)]
mod tests;
