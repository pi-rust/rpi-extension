use super::protocol_configuration_dispatch_tests::{poll, transport};
use super::*;
use rpi_extcore::host::HostSession;
use std::time::Duration;

struct TestRoot(PathBuf);

impl TestRoot {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("acp-shutdown-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn session(directory: Option<PathBuf>) -> Arc<Session> {
    let (host, _) = HostSession::test_connection(tokio::io::sink(), 64);
    match directory {
        Some(directory) => Session::attach_new_for_test(host, directory).await.unwrap(),
        None => Session::attach_for_test(host).await.unwrap(),
    }
}

#[tokio::test]
async fn dispatcher_retires_unused_sessions_without_removing_conversation_history() {
    let root = TestRoot::new();
    let mut sessions = HashMap::new();
    let mut directories = Vec::new();
    for case in [
        "unused",
        "missing",
        "prompted",
        "restored",
        "external",
        "unreadable",
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        let directory = root.0.join(&id);
        let session = session((case != "restored").then(|| directory.clone())).await;
        if case == "prompted" {
            session.preserve_transcript();
        }
        if case != "missing" {
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join("marker.txt"), case).unwrap();
            if case != "unreadable" {
                let project = directory.join("project");
                std::fs::create_dir(&project).unwrap();
                let header =
                    json!({"kind":"header", "version":4, "id":id, "createdAt":0, "cwd":project});
                let mut contents = format!("{header}\n");
                if case == "external" {
                    contents.push_str("{\"kind\":\"record\",\"type\":\"operation_started\"}\n");
                }
                std::fs::write(
                    project.join(format!("1970-01-01T00-00-00-000Z_{id}.jsonl")),
                    contents,
                )
                .unwrap();
            }
        }
        sessions.insert(id, session);
        directories.push((case, directory));
    }

    let (_client, writer, mut requests) = transport();
    let (stop_tx, stop) = watch::channel(false);
    stop_tx.send_replace(true);
    let exit = tokio::time::timeout(
        Duration::from_secs(8),
        run_connection_with_sessions(
            stop,
            || poll(&mut requests),
            None,
            writer,
            Err("unused session list root".into()),
            Arc::new(Mutex::new(sessions)),
        ),
    )
    .await
    .unwrap();
    assert_eq!(exit, 0);
    for (case, directory) in directories {
        if matches!(case, "prompted" | "restored" | "external" | "unreadable") {
            assert_eq!(
                std::fs::read_to_string(directory.join("marker.txt")).unwrap(),
                case
            );
        } else {
            assert!(!directory.exists(), "{case} session left on disk");
        }
    }
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn termination_waits_for_dispatcher_and_preserves_exit_code() {
    let (sender, mut receiver) = watch::channel(false);
    let (waiting, ready) = oneshot::channel();
    let server = async move {
        waiting.send(()).unwrap();
        receiver.wait_for(|stopping| *stopping).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        7
    };
    let terminate = async { ready.await.unwrap() };
    assert_eq!(drain_on_termination(&sender, server, terminate).await, 7);
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn termination_bounds_dispatcher_drain() {
    let (sender, mut receiver) = watch::channel(false);
    let server = async move {
        receiver.wait_for(|stopping| *stopping).await.unwrap();
        std::future::pending::<i32>().await
    };
    let started = tokio::time::Instant::now();
    assert_eq!(drain_on_termination(&sender, server, async {}).await, 2);
    assert!(*sender.borrow());
    assert_eq!(started.elapsed(), Duration::from_secs(5));
}
