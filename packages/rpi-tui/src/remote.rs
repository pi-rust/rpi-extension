//! Client for the stock rpi-server TCP JSON-RPC listener.

use std::collections::HashMap;
use std::io;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{self, Instant};

// Bound outgoing requests independently from inbound JSON-RPC envelopes.
// Leave room for a full native RPC frame and its subscription metadata.
const MAX_REQUEST_FRAME: usize = 1024 * 1024;
const MAX_EVENT_FRAME: usize = 4 * 1024 * 1024 + 4096;
const EVENT_CAPACITY: usize = 64;
const COMMAND_CAPACITY: usize = 16;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const NATIVE_ID_PREFIX: &str = "rpi-tui-";

type Reply = Result<Value, String>;

pub(crate) struct RemoteSession {
    requests: Option<mpsc::Sender<Command>>,
    worker: Option<JoinHandle<Result<(), String>>>,
}

pub(crate) struct RemoteEvents(broadcast::Receiver<StreamItem>);

pub(crate) enum RemoteEvent {
    Native(Value),
    Lagged(u64),
}

#[derive(Clone)]
enum StreamItem {
    Event(Value),
    Lagged(u64),
    Closed(String),
}

impl RemoteEvents {
    /// Returns a gap for either server-side or local receiver lag.
    pub(crate) async fn recv(&mut self) -> Result<RemoteEvent, String> {
        match self.0.recv().await {
            Ok(StreamItem::Event(event)) => Ok(RemoteEvent::Native(event)),
            Ok(StreamItem::Lagged(skipped)) | Err(broadcast::error::RecvError::Lagged(skipped)) => {
                Ok(RemoteEvent::Lagged(skipped))
            }
            Ok(StreamItem::Closed(error)) => Err(error),
            Err(broadcast::error::RecvError::Closed) => {
                Err("remote RPC event stream closed".into())
            }
        }
    }
}

impl RemoteSession {
    /// Authenticates when given a token, starts one child, and subscribes before
    /// returning. Pass `None` for a listener with token authentication disabled.
    pub(crate) async fn connect(
        address: &str,
        token: Option<&str>,
    ) -> Result<(Self, RemoteEvents), String> {
        let (requests, inbox) = mpsc::channel(COMMAND_CAPACITY);
        let (events, receiver) = broadcast::channel(EVENT_CAPACITY);
        let (startup, ready) = oneshot::channel();
        let worker = tokio::spawn(run(
            address.to_owned(),
            token.map(str::to_owned),
            inbox,
            events,
            startup,
        ));
        ready
            .await
            .map_err(|_| "remote RPC worker closed during startup".to_owned())??;
        Ok((
            Self {
                requests: Some(requests),
                worker: Some(worker),
            },
            RemoteEvents(receiver),
        ))
    }

    /// Sends a native command and returns `response.data` after both the
    /// server forwarding acknowledgement and the matching native response.
    pub(crate) async fn command(&self, value: Value) -> Reply {
        if value["type"].as_str().is_none_or(str::is_empty) {
            return Err("remote RPC command needs a type".into());
        }
        let (reply, response) = oneshot::channel();
        self.requests
            .as_ref()
            .ok_or("remote RPC session is closed")?
            .try_send(Command { value, reply })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => "remote RPC command queue is full",
                mpsc::error::TrySendError::Closed(_) => "remote RPC session is closed",
            })?;
        response
            .await
            .map_err(|_| "remote RPC session is closed".to_owned())?
    }

    /// Stops and reaps the owned server child. Await before shutting down the
    /// Tokio runtime. Dropping the handle also requests cleanup from the worker.
    pub(crate) async fn stop(&mut self) -> Result<(), String> {
        self.requests.take();
        let Some(worker) = self.worker.as_mut() else {
            return Ok(());
        };
        let result = worker.await;
        self.worker.take();
        result.map_err(|_| "remote RPC worker stopped unexpectedly".to_owned())?
    }
}

struct Command {
    value: Value,
    reply: oneshot::Sender<Reply>,
}

struct Pending {
    reply: oneshot::Sender<Reply>,
    deadline: Instant,
    acknowledged: bool,
    native: Option<Reply>,
}

async fn run(
    address: String,
    token: Option<String>,
    mut inbox: mpsc::Receiver<Command>,
    events: broadcast::Sender<StreamItem>,
    startup: oneshot::Sender<Result<(), String>>,
) -> Result<(), String> {
    let setup = async {
        let mut connection = Connection::connect(&address, token).await?;
        if startup.is_closed() {
            return Err("remote RPC startup cancelled".to_owned());
        }
        let result = connection.call("start_session", json!({})).await?;
        let id = result["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("remote RPC start_session omitted sessionId")?
            .to_owned();
        Ok((connection, id))
    };
    let (mut connection, session_id) = match setup.await {
        Ok(session) => session,
        Err(error) => {
            let _ = startup.send(Err(error));
            return Ok(());
        }
    };
    if startup.is_closed() {
        return connection.stop(&session_id).await;
    }
    let subscription = connection.subscribe(&session_id).await;
    let subscription_id = match subscription {
        Ok(subscription_id) => subscription_id,
        Err(error) => {
            let cleanup = connection.stop(&session_id).await;
            let _ = startup.send(Err(with_cleanup(error, cleanup)));
            return Ok(());
        }
    };
    let result = if startup.send(Ok(())).is_ok() {
        drive(
            &mut connection,
            &session_id,
            subscription_id,
            &mut inbox,
            &events,
        )
        .await
    } else {
        Ok(())
    };
    if let Err(error) = &result {
        let _ = events.send(StreamItem::Closed(error.clone()));
    }
    drop(inbox);
    let cleanup = connection.stop(&session_id).await;
    match result {
        Ok(()) => cleanup,
        Err(error) => Err(with_cleanup(error, cleanup)),
    }
}

fn with_cleanup(error: String, cleanup: Result<(), String>) -> String {
    match cleanup {
        Ok(()) => error,
        Err(cleanup) => format!("{error}. {cleanup}"),
    }
}

async fn drive(
    connection: &mut Connection,
    session_id: &str,
    subscription_id: u64,
    inbox: &mut mpsc::Receiver<Command>,
    events: &broadcast::Sender<StreamItem>,
) -> Result<(), String> {
    let mut pending: HashMap<u64, Pending> = HashMap::new();
    loop {
        pending.retain(|_, command| !command.reply.is_closed());
        let deadline = pending.values().map(|command| command.deadline).min();
        tokio::select! {
            request = inbox.recv() => {
                let Some(Command { mut value, reply }) = request else { return Ok(()) };
                if reply.is_closed() {
                    continue;
                }
                if pending.len() == COMMAND_CAPACITY {
                    let _ = reply.send(Err("too many remote RPC commands in flight".into()));
                    continue;
                }
                let timeout = if value["type"] == "reload_resources" {
                    crate::session::RELOAD_TIMEOUT
                } else {
                    COMMAND_TIMEOUT
                };
                let id = connection.next_id();
                value["id"] = json!(format!("{NATIVE_ID_PREFIX}{id}"));
                let mut params = json!({"sessionId": session_id});
                params["command"] = value;
                let frame = match encode(id, "send", params) {
                    Ok(frame) => frame,
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        continue;
                    }
                };
                if let Err(error) = connection.write(&frame).await {
                    let _ = reply.send(Err(error.clone()));
                    return Err(error);
                }
                pending.insert(id, Pending {
                    reply,
                    deadline: Instant::now() + timeout,
                    acknowledged: false,
                    native: None,
                });
            }
            frame = connection.read() => match frame? {
                Frame::Response { id, result } => {
                    update_pending(&mut pending, id, |command| {
                        match status(result, session_id, "sent") {
                            Ok(_) => command.acknowledged = true,
                            Err(error) => return Some(Err(error)),
                        }
                        command.native.take()
                    });
                }
                Frame::Event { subscription, mut event } if subscription == subscription_id => {
                    match event["type"].as_str() {
                        Some("response") => {
                            if let Some(id) = event["id"].as_str().and_then(native_request_id) {
                                update_pending(&mut pending, id, |command| {
                                    let result = match event["success"].as_bool() {
                                        Some(true) => Ok(event["data"].take()),
                                        Some(false) => Err(reported_error(&event["error"], "native RPC command failed")),
                                        None => Err("remote native RPC response omitted success".into()),
                                    };
                                    if command.acknowledged {
                                        Some(result)
                                    } else {
                                        command.native = Some(result);
                                        None
                                    }
                                });
                            }
                        }
                        Some("lagged") => {
                            // A native command response could have been lost in the gap.
                            let skipped = event["skipped"].as_u64().filter(|n| *n > 0)
                                .ok_or("invalid remote RPC lag notification")?;
                            for (_, command) in pending.drain() {
                                let _ = command.reply.send(Err("remote RPC event stream lagged".into()));
                            }
                            let _ = events.send(StreamItem::Lagged(skipped));
                        }
                        Some("session_end") => return Err("remote native RPC session ended".into()),
                        _ => { let _ = events.send(StreamItem::Event(event)); }
                    }
                }
                _ => {}
            },
            _ = wait_deadline(deadline) => {
                let now = Instant::now();
                for (_, request) in pending.extract_if(|_, request| request.deadline <= now) {
                    let _ = request.reply.send(Err("remote native RPC command timed out".into()));
                }
            }
        }
    }
}

fn native_request_id(id: &str) -> Option<u64> {
    id.strip_prefix(NATIVE_ID_PREFIX)?.parse().ok()
}

fn update_pending(
    pending: &mut HashMap<u64, Pending>,
    id: u64,
    update: impl FnOnce(&mut Pending) -> Option<Reply>,
) {
    if let Some(result) = pending.get_mut(&id).and_then(update) {
        if let Some(command) = pending.remove(&id) {
            let _ = command.reply.send(result);
        }
    }
}

async fn wait_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

struct Connection {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    partial: Vec<u8>,
    next_id: u64,
    write_failed: bool,
}

enum Frame {
    Response { id: u64, result: Reply },
    Event { subscription: u64, event: Value },
    Other,
}

impl Connection {
    async fn connect(address: &str, token: Option<String>) -> Result<Self, String> {
        let stream = time::timeout(CONTROL_TIMEOUT, TcpStream::connect(address))
            .await
            .map_err(|_| "remote RPC connection timed out".to_owned())?
            .map_err(|error| format!("remote RPC connection failed: {error}"))?;
        let (reader, writer) = stream.into_split();
        let mut connection = Self {
            reader: BufReader::new(reader),
            writer,
            partial: Vec::new(),
            next_id: 1,
            write_failed: false,
        };
        if let Some(token) = token {
            match connection
                .call("authenticate", json!({"token": token}))
                .await
            {
                Ok(result) if result["authenticated"] == true => {}
                _ => return Err("remote RPC authentication failed".into()),
            }
        }
        Ok(connection)
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn subscribe(&mut self, session_id: &str) -> Result<u64, String> {
        let result = self
            .call("subscribe", json!({"sessionId": session_id}))
            .await;
        status(result, session_id, "subscribed")?["subscriptionId"]
            .as_u64()
            .ok_or_else(|| "remote RPC subscribe omitted subscriptionId".into())
    }

    async fn stop(&mut self, session_id: &str) -> Result<(), String> {
        if self.write_failed {
            return Err("remote RPC connection failed before stop_session could be sent".into());
        }
        let result = self
            .call("stop_session", json!({"sessionId": session_id}))
            .await;
        status(result, session_id, "stopped")
            .map(|_| ())
            .map_err(|error| format!("remote RPC stop_session failed: {error}"))
    }

    async fn call(&mut self, method: &str, params: Value) -> Reply {
        let id = self.next_id();
        let frame = encode(id, method, params)?;
        self.write(&frame).await?;
        time::timeout(CONTROL_TIMEOUT, async {
            loop {
                if let Frame::Response {
                    id: response_id,
                    result,
                } = self.read().await?
                {
                    if response_id == id {
                        return result;
                    }
                }
            }
        })
        .await
        .map_err(|_| format!("remote RPC {method} response timed out"))?
    }

    async fn write(&mut self, frame: &[u8]) -> Result<(), String> {
        let result = match time::timeout(CONTROL_TIMEOUT, self.writer.write_all(frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(format!("remote RPC write failed: {error}")),
            Err(_) => Err("remote RPC write timed out".into()),
        };
        self.write_failed = result.is_err();
        result
    }

    async fn read(&mut self) -> Result<Frame, String> {
        // Keep consumed bytes across cancellation by the command/select loop.
        loop {
            let available = self
                .reader
                .fill_buf()
                .await
                .map_err(|error| format!("remote RPC read failed: {error}"))?;
            if available.is_empty() {
                return Err(if self.partial.is_empty() {
                    "remote RPC connection closed".into()
                } else {
                    "remote RPC connection closed mid-frame".into()
                });
            }
            let newline = available.iter().position(|&byte| byte == b'\n');
            let count = newline.map_or(available.len(), |index| index + 1);
            if count > MAX_EVENT_FRAME - self.partial.len() {
                return Err("remote RPC frame exceeds the size limit".into());
            }
            self.partial.extend_from_slice(&available[..count]);
            self.reader.consume(count);
            if newline.is_some() {
                let parsed = serde_json::from_slice(&self.partial);
                self.partial.clear();
                return decode(parsed.map_err(|_| "invalid remote RPC JSON frame".to_owned())?);
            }
        }
    }
}

fn status(result: Reply, session: &str, expected: &str) -> Reply {
    let result = result?;
    if result["sessionId"] == session && result["status"] == expected {
        Ok(result)
    } else {
        Err(format!("invalid remote RPC {expected} acknowledgement"))
    }
}

fn decode(mut value: Value) -> Result<Frame, String> {
    if value["jsonrpc"] != "2.0" {
        return Err("invalid remote RPC protocol version".into());
    }
    if value["method"] == "event" {
        let subscription = value["params"]["subscriptionId"]
            .as_u64()
            .ok_or("remote RPC event omitted subscriptionId")?;
        let event = value["params"]["event"].take();
        if event["type"].as_str().is_none() {
            return Err("remote RPC event omitted its native type".into());
        }
        return Ok(Frame::Event {
            subscription,
            event,
        });
    }
    let Some(id) = value["id"].as_u64() else {
        return Ok(Frame::Other);
    };
    let has_error = value.get("error").is_some();
    let result = match (value.get_mut("result"), has_error) {
        (Some(result), false) => Ok(result.take()),
        (None, true) => Err(reported_error(
            &value["error"]["message"],
            "remote RPC request failed",
        )),
        _ => Err("invalid remote RPC response".into()),
    };
    Ok(Frame::Response { id, result })
}

fn reported_error(value: &Value, fallback: &str) -> String {
    value
        .as_str()
        .filter(|text| !text.is_empty())
        .unwrap_or(fallback)
        .chars()
        .filter(|character| !character.is_control())
        .take(512)
        .collect()
}

fn encode(id: u64, method: &str, params: Value) -> Result<Vec<u8>, String> {
    let mut frame = BoundedFrame(Vec::new());
    let mut request = json!({"jsonrpc": "2.0", "id": id, "method": method});
    request["params"] = params;
    serde_json::to_writer(&mut frame, &request)
        .map_err(|_| "remote RPC command frame exceeds the size limit".to_owned())?;
    frame.0.push(b'\n');
    Ok(frame.0)
}

struct BoundedFrame(Vec<u8>);

impl io::Write for BoundedFrame {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_REQUEST_FRAME - 1 - self.0.len() {
            return Err(io::Error::other("frame exceeds limit"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
