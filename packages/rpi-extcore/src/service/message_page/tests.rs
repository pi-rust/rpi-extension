use super::*;
use crate::{host::HostSession, service::BackendConfig};
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::test]
async fn native_cursor_pages_keep_the_host_and_branch_boundary() {
    let root = tempfile::tempdir().unwrap();
    let service = Service::new(BackendConfig {
        project: root.path().to_owned(),
        registry: root.path().join("registry.json"),
        ..BackendConfig::default()
    })
    .unwrap();
    let (writer, peer) = tokio::io::duplex(4096);
    let (host, reply) = HostSession::test_connection_with_ready(
        writer,
        16,
        json!({"type":"ready", "supportedCommands":["get_messages"]}),
    );
    service
        .sessions
        .write()
        .await
        .insert("session".into(), host);
    let peer = tokio::spawn(async move {
        let mut lines = BufReader::new(peer).lines();
        for (before, data) in [
            (
                None,
                json!({"beforeId":null, "leafId":"c", "total":3, "firstId":"b", "lastId":"c", "hasMore":true,
                "messages":[{"entryId":"b","role":"assistant"},{"entryId":"c","role":"user"}]}),
            ),
            (
                Some("b"),
                json!({"beforeId":"b", "leafId":"c", "total":3, "firstId":"a", "lastId":"a", "hasMore":false,
                "messages":[{"entryId":"a","role":"user"}]}),
            ),
            (
                Some("b"),
                json!({"beforeId":"b", "leafId":"d", "total":4, "firstId":"a", "lastId":"a", "hasMore":false,
                "messages":[{"entryId":"a","role":"user"}]}),
            ),
        ] {
            let request: Value =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(request["type"], "get_messages");
            assert_eq!(request["limit"], 2);
            assert_eq!(request.get("beforeId").and_then(Value::as_str), before);
            reply.send(json!({"type":"response", "id":request["id"], "command":"get_messages", "success":true, "data":data})).unwrap();
        }
        lines
    });
    let newest = message_page(
        &service,
        "session",
        MessagePageQuery {
            limit: 2,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(newest.page.has_more);
    let query = MessagePageQuery {
        limit: 2,
        before_id: newest.page.first_id,
        expected_epoch: Some(newest.event_epoch),
        expected_anchor: Some(newest.page.anchor),
    };
    let older = message_page(&service, "session", query.clone())
        .await
        .unwrap();
    assert_eq!(older.page.messages[0]["entryId"], "a");
    assert!(!older.page.has_more);
    assert_eq!(
        message_page(&service, "session", query.clone())
            .await
            .unwrap_err()
            .0,
        ReplyKind::Conflict
    );
    let unexpected = MessagePageQuery {
        expected_epoch: Some(Uuid::new_v4()),
        ..query
    };
    assert_eq!(
        message_page(&service, "session", unexpected)
            .await
            .unwrap_err()
            .0,
        ReplyKind::Conflict
    );
    drop(peer.await.unwrap());
    service.shutdown().await;
}
