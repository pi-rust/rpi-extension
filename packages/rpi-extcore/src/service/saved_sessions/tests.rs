use super::*;
use crate::service::{open_session, BackendConfig};
use serde_json::json;
use std::{fs, path::Path};

fn save(root: &Path, directory_for: &Path, recorded: &Path, created_at: i64) -> (String, PathBuf) {
    let cwd = directory_for.to_str().unwrap().trim_start_matches(r"\\?\");
    let cwd = cwd.strip_prefix(['/', '\\']).unwrap_or(cwd);
    let directory = root.join(format!("--{}--", cwd.replace(['/', '\\', ':'], "-")));
    fs::create_dir_all(&directory).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let path = directory.join(format!("fixture_{id}.jsonl"));
    fs::write(
        &path,
        format!(
            "{}\n",
            json!({
                "kind":"header", "version":4, "id":id, "cwd":recorded, "createdAt":created_at
            })
        ),
    )
    .unwrap();
    (id, path)
}

#[tokio::test]
async fn discovery_and_direct_open_are_project_scoped() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let project = root.join("a-b");
    let other = root.join("a/b");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&other).unwrap();
    let sessions = root.join("sessions");
    let service = Service::new(BackendConfig {
        project: project.clone(),
        projects: vec![other.clone()],
        registry: root.join("registry.json"),
        session_dir: Some(PathBuf::from("../sessions")),
        rpi_bin: root.join("never-start"),
        ..BackendConfig::default()
    })
    .unwrap();
    // The two cwd strings encode to the same native folder name.
    let (older, _) = save(&sessions, &project, &project, 1);
    let (newer, _) = save(&sessions, &project, &project, 2);
    let (foreign, _) = save(&sessions, &other, &other, 3);
    let ids = list_saved_sessions(&service, None, 2)
        .await
        .unwrap()
        .into_iter()
        .map(|session| session.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, [newer, older]);
    assert_eq!(
        open_saved_session(&service, foreign, None).await.0,
        ReplyKind::NotFound
    );
    assert_eq!(
        open_saved_session(&service, "../outside".into(), None)
            .await
            .0,
        ReplyKind::InvalidInput
    );
    assert_eq!(
        open_session(&service, ids[0].clone()).await.0,
        ReplyKind::NotFound
    );
    assert!(service.registry.read().await.entries().is_empty());
    service.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn exact_native_restore_registers_once_and_checks_identity() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let sessions = root.join("sessions");
    let (id, path) = save(&sessions, &root, &root, 1234);
    let (other, _) = save(&sessions, &root, &root, 5678);
    let bin = root.join("native-fixture");
    // Capture native argv and return the session id selected by --session. A
    // second transcript is deliberately opened with the wrong native identity.
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$@" > "$0.args"
while [ "$#" -gt 0 ]; do
    case "$1" in
        --session) path="$2"; shift ;;
    esac
    shift
done
[ -f "$path" ] || exit 2
printf '%s\n' '{{"type":"ready","protocol":"rpi","supportedCommands":["get_state","stop"]}}'
while IFS= read -r line; do
    request_id=$(printf '%s\n' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
    case "$line" in
        *'"type":"get_state"'*) printf '{{"type":"response","id":"%s","command":"get_state","success":true,"data":{{"sessionId":"{id}"}}}}\n' "$request_id" ;;
        *'"type":"stop"'*) printf '{{"type":"response","id":"%s","command":"stop","success":true}}\n' "$request_id"; exit 0 ;;
    esac
done
"#
    );
    fs::write(&bin, script).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let service = Service::new(BackendConfig {
        project: root.clone(),
        registry: root.join("registry.json"),
        session_dir: Some(sessions.clone()),
        rpi_bin: bin,
        ..BackendConfig::default()
    })
    .unwrap();
    let (kind, body) = open_saved_session(&service, id.clone(), None).await;
    assert_eq!(kind, ReplyKind::Success, "{body}");
    assert_eq!(body["createdAt"], 1234);
    let args = fs::read_to_string(root.join("native-fixture.args")).unwrap();
    assert!(args
        .lines()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|args| args == ["--session", path.to_str().unwrap()]));
    let host = service.live_session(&id).await.unwrap();
    assert_eq!(
        open_saved_session(&service, id.clone(), None).await.0,
        ReplyKind::Success
    );
    assert!(std::sync::Arc::ptr_eq(
        &host,
        &service.live_session(&id).await.unwrap()
    ));
    assert_eq!(
        list_saved_sessions(&service, None, 50).await.unwrap()[0].id,
        other
    );
    let (kind, _) = open_saved_session(&service, other.clone(), None).await;
    assert_eq!(kind, ReplyKind::HostUnavailable);
    assert!(service.registry.read().await.get(&other).is_none());
    assert!(service.live_session(&other).await.is_none());
    service.shutdown().await;
}

#[tokio::test]
async fn exact_file_restore_checks_the_owner_root_identity_and_workspace_without_discovery() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let sessions = root.join("sessions");
    let workspace = root.join("project");
    let foreign = root.join("foreign");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&foreign).unwrap();
    let (id, file) = save(&sessions, &workspace, &workspace, 42);
    let (foreign_id, foreign_file) = save(&sessions, &workspace, &foreign, 43);
    let outside = root.join("outside.jsonl");
    fs::copy(&file, &outside).unwrap();
    for i in 0..257 {
        fs::create_dir(sessions.join(format!("neighbor-{i}"))).unwrap();
    }
    let service = Service::new(BackendConfig {
        project: workspace.clone(),
        session_dir: Some(sessions),
        registry: root.join("registry.json"),
        ..BackendConfig::default()
    })
    .unwrap();
    let project = Project::new(&workspace).unwrap();
    assert_eq!(
        resolve_path(&service, &project, &id, Some(file.clone()))
            .await
            .unwrap(),
        (file.clone(), 42)
    );
    assert_eq!(
        resolve_path(&service, &project, &id, Some(outside))
            .await
            .unwrap_err()
            .0,
        ReplyKind::AccessDenied
    );
    assert!(resolve_path(&service, &project, &foreign_id, Some(file))
        .await
        .is_err());
    assert_eq!(
        resolve_path(&service, &project, &foreign_id, Some(foreign_file))
            .await
            .unwrap_err()
            .0,
        ReplyKind::NotFound
    );
    service.shutdown().await;
}
