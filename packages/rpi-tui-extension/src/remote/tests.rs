use super::*;
use tokio::net::TcpListener;

const SESSION: &str = "session-1";
const SUBSCRIPTION: u64 = 17;
const TEST_TIMEOUT: Duration = Duration::from_secs(3);

struct Peer {
    lines: tokio::io::Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
}

impl Peer {
    async fn accept(listener: TcpListener) -> Self {
        let (stream, _) = listener.accept().await.unwrap();
        let (reader, writer) = stream.into_split();
        Self {
            lines: BufReader::new(reader).lines(),
            writer,
        }
    }

    async fn request(&mut self, method: &str) -> Value {
        let line = time::timeout(TEST_TIMEOUT, self.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], method);
        assert_eq!(request["jsonrpc"], "2.0");
        request
    }

    async fn reply(&mut self, request: &Value, result: Value) {
        self.write(&json!({"jsonrpc":"2.0", "id":request["id"], "result":result}))
            .await;
    }

    async fn write(&mut self, message: &Value) {
        let mut frame = serde_json::to_vec(message).unwrap();
        frame.push(b'\n');
        self.writer.write_all(&frame).await.unwrap();
    }

    fn notification(sub: u64, event: Value) -> Value {
        json!({"jsonrpc":"2.0", "method":"event", "params":{
            "subscriptionId": sub, "event": event
        }})
    }

    async fn event(&mut self, sub: u64, event: Value) {
        self.write(&Self::notification(sub, event)).await;
    }

    async fn start(&mut self) {
        let start = self.request("start_session").await;
        self.reply(&start, json!({"sessionId":SESSION})).await;
    }

    async fn subscribe(&mut self) {
        let subscribe = self.request("subscribe").await;
        assert_eq!(subscribe["params"]["sessionId"], SESSION);
        self.reply(
            &subscribe,
            json!({
                "sessionId":SESSION, "subscriptionId":SUBSCRIPTION, "status":"subscribed"
            }),
        )
        .await;
    }

    async fn stop(&mut self) {
        let stop = self.request("stop_session").await;
        assert_eq!(stop["params"]["sessionId"], SESSION);
        self.reply(&stop, json!({"sessionId":SESSION, "status":"stopped"}))
            .await;
    }
}

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    (listener, address)
}

#[tokio::test]
async fn authenticates_routes_events_and_correlates_both_reply_layers() {
    let (listener, address) = listener().await;
    let peer = tokio::spawn(async move {
        let mut peer = Peer::accept(listener).await;
        let auth = peer.request("authenticate").await;
        assert_eq!(auth["params"]["token"], "fixture-token");
        peer.reply(&auth, json!({"authenticated":true})).await;
        peer.start().await;
        peer.subscribe().await;
        peer.event(SUBSCRIPTION + 1, json!({"type":"wrong_subscription"}))
            .await;
        let start = Peer::notification(SUBSCRIPTION, json!({"type":"agent_start"}));
        let start = serde_json::to_vec(&start).unwrap();
        peer.writer.write_all(&start[..7]).await.unwrap();
        let first = peer.request("send").await;
        let second = peer.request("send").await;
        peer.writer.write_all(&start[7..]).await.unwrap();
        peer.writer.write_all(b"\n").await.unwrap();
        for (request, native_before_ack) in [(&second, true), (&first, false)] {
            assert_eq!(request["params"]["sessionId"], SESSION);
            let command = &request["params"]["command"];
            let native = json!({"type":"response", "id":command["id"],
                "success":true, "data":command["type"]});
            let sent = json!({"sessionId":SESSION, "status":"sent"});
            if native_before_ack {
                peer.event(SUBSCRIPTION, native).await;
                peer.reply(request, sent).await;
            } else {
                peer.reply(request, sent).await;
                peer.event(SUBSCRIPTION, native).await;
            }
        }
        peer.event(SUBSCRIPTION, json!({"type":"lagged", "skipped":3}))
            .await;
        peer.stop().await;
    });
    let (mut session, mut events) = RemoteSession::connect(&address, Some("fixture-token"))
        .await
        .unwrap();
    let (state, models, start) = time::timeout(TEST_TIMEOUT, async {
        tokio::join!(
            session.command(json!({"type":"get_state", "id":"replaced"})),
            session.command(json!({"type":"get_available_models"})),
            events.recv(),
        )
    })
    .await
    .unwrap();
    assert_eq!(state.unwrap(), "get_state");
    assert_eq!(models.unwrap(), "get_available_models");
    assert!(matches!(start.unwrap(), RemoteEvent::Native(event) if event["type"] == "agent_start"));
    assert!(matches!(
        time::timeout(TEST_TIMEOUT, events.recv())
            .await
            .unwrap()
            .unwrap(),
        RemoteEvent::Lagged(3)
    ));
    session.stop().await.unwrap();
    peer.await.unwrap();
}

#[tokio::test]
async fn stops_child_when_startup_is_cancelled_after_start_request() {
    let (listener, address) = listener().await;
    let startup = tokio::spawn(async move { RemoteSession::connect(&address, None).await });
    let mut peer = Peer::accept(listener).await;
    let start = peer.request("start_session").await;
    startup.abort();
    assert!(startup.await.is_err());
    peer.reply(&start, json!({"sessionId":SESSION})).await;
    peer.stop().await;
}

#[tokio::test]
async fn stops_child_after_subscribe_error() {
    let (listener, address) = listener().await;
    let peer = tokio::spawn(async move {
        let mut peer = Peer::accept(listener).await;
        peer.start().await;
        let subscribe = peer.request("subscribe").await;
        peer.write(&json!({"jsonrpc":"2.0", "id":subscribe["id"], "error":{
            "code":-32000, "message":"subscription rejected"
        }}))
        .await;
        peer.stop().await;
    });
    assert!(
        matches!(RemoteSession::connect(&address, None).await, Err(error) if error == "subscription rejected")
    );
    peer.await.unwrap();
}

#[tokio::test]
async fn rejected_authentication_closes_without_starting_a_child() {
    let (listener, address) = listener().await;
    let peer = tokio::spawn(async move {
        let mut peer = Peer::accept(listener).await;
        let auth = peer.request("authenticate").await;
        peer.write(&json!({"jsonrpc":"2.0", "id":auth["id"], "error":{
            "code":-32001, "message":"invalid token fixture-token"
        }}))
        .await;
        assert!(time::timeout(TEST_TIMEOUT, peer.lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .is_none());
    });
    assert!(
        matches!(RemoteSession::connect(&address, Some("fixture-token")).await,
        Err(error) if error == "remote RPC authentication failed")
    );
    peer.await.unwrap();
}

#[tokio::test]
async fn forwards_native_failure_and_stops_child_on_drop() {
    let (listener, address) = listener().await;
    let peer = tokio::spawn(async move {
        let mut peer = Peer::accept(listener).await;
        peer.start().await;
        peer.subscribe().await;
        let send = peer.request("send").await;
        peer.reply(&send, json!({"sessionId":SESSION, "status":"sent"}))
            .await;
        peer.event(
            SUBSCRIPTION,
            json!({"type":"response", "id":send["params"]["command"]["id"],
            "success":false, "error":"native rejection"}),
        )
        .await;
        peer.stop().await;
    });
    let (session, _events) = RemoteSession::connect(&address, None).await.unwrap();
    let result = session.command(json!({"type":"set_model"})).await;
    assert!(matches!(result, Err(error) if error == "native rejection"));
    drop(session);
    peer.await.unwrap();
}

#[tokio::test]
async fn enforces_frame_limit_in_both_directions() {
    let (listener, address) = listener().await;
    let (send, receive) = oneshot::channel();
    let peer = tokio::spawn(async move {
        let mut peer = Peer::accept(listener).await;
        peer.start().await;
        peer.subscribe().await;
        receive.await.unwrap();
        peer.writer
            .write_all(&vec![b' '; MAX_EVENT_FRAME + 1])
            .await
            .unwrap();
        let stop = peer.request("stop_session").await;
        assert_eq!(stop["params"]["sessionId"], SESSION);
    });
    let (mut session, mut events) = RemoteSession::connect(&address, None).await.unwrap();
    let oversized = session
        .command(json!({"type":"prompt", "message":"a".repeat(MAX_REQUEST_FRAME)}))
        .await;
    assert!(matches!(oversized, Err(error) if error.contains("size limit")));
    send.send(()).unwrap();
    assert!(
        matches!(time::timeout(TEST_TIMEOUT, events.recv()).await.unwrap(), Err(error) if error.contains("size limit"))
    );
    assert!(session.stop().await.unwrap_err().contains("size limit"));
    peer.await.unwrap();
}
