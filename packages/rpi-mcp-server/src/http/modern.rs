//! Stateless Streamable HTTP. A native worker, if needed, belongs to this POST.
use super::*;
use crate::protocol::modern::{self, VERSION, VERSION_KEY};
use base64::{engine::general_purpose::STANDARD, Engine};

pub(super) fn applies(headers: &HeaderMap, frames: &[Value]) -> bool {
    headers.contains_key("mcp-method")
        || header(headers, "mcp-protocol-version") == Some(VERSION)
        || frames
            .iter()
            .any(|f| modern::is_modern(f["method"].as_str().unwrap_or_default(), &f["params"]))
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn name_matches(headers: &HeaderMap, expected: &Value) -> bool {
    let (Some(header), Some(name)) = (single(headers, "mcp-name"), expected.as_str()) else {
        return false;
    };
    match header
        .strip_prefix("=?base64?")
        .and_then(|s| s.strip_suffix("?="))
    {
        Some(encoded) => STANDARD
            .decode(encoded)
            .is_ok_and(|bytes| bytes == name.as_bytes()),
        None => header == name,
    }
}

pub(super) fn fault(id: &Value, code: i64, message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})),
    )
        .into_response()
}

pub(super) async fn post(state: &AppState, headers: &HeaderMap, frame: Value) -> Response {
    let id = &frame["id"];
    let Some(method) = frame["method"]
        .as_str()
        .filter(|_| frame["jsonrpc"] == "2.0")
    else {
        return fault(id, -32600, "expected one JSON-RPC request");
    };
    let params = &frame["params"];
    let version = params["_meta"][VERSION_KEY].as_str();
    if version.is_none() && frame.get("id").is_some() {
        return fault(id, -32602, "missing protocolVersion in params._meta");
    }
    let named = match method {
        "tools/call" | "prompts/get" => name_matches(headers, &params["name"]),
        "resources/read" => name_matches(headers, &params["uri"]),
        _ => !headers.contains_key("mcp-name"),
    };
    if single(headers, "mcp-protocol-version") != Some(version.unwrap_or(VERSION))
        || single(headers, "mcp-method") != Some(method)
        || !named
    {
        return fault(id, -32020, "MCP header mismatch");
    }
    if frame.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    if let Some(reply) = modern::preflight(id, method, params) {
        let status = match reply["error"]["code"].as_i64() {
            Some(-32601) => StatusCode::NOT_FOUND,
            Some(_) => StatusCode::BAD_REQUEST,
            None => StatusCode::OK,
        };
        return (status, axum::Json(reply)).into_response();
    }
    // Reuse the session cap and shutdown registry. Never route via a client
    // session ID or expose the private worker ID in the HTTP response.
    let session = match state.create().await {
        Ok(session) => session,
        Err(error) => return error.into_response(),
    };
    let worker = Worker {
        state,
        session: &session,
    };
    let (tx, mut rx) = broadcast::channel(1);
    let deadline = Instant::now() + REQUEST_DEADLINE;
    let mut stop = session.stop.subscribe();
    let result = async {
        forward_frames(
            session.inbound.clone(),
            vec![frame],
            ReplySink::Json(tx),
            deadline,
            stop.clone(),
        )
        .await?;
        recv_outbound(&mut rx, deadline, &mut stop).await
    }
    .await;
    session.shutdown().await;
    drop(worker);
    match result {
        Ok(reply) => axum::Json(reply).into_response(),
        Err(error) => error.into_response(),
    }
}

struct Worker<'a> {
    state: &'a AppState,
    session: &'a HttpSession,
}
impl Drop for Worker<'_> {
    fn drop(&mut self) {
        // A client may disconnect while the handler is awaiting a native reply.
        self.session.stop.send_replace(true);
        self.state
            .sessions
            .lock()
            .expect("sessions")
            .remove(&self.session.id);
    }
}
