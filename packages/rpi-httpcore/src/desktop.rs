//! Browser-facing, read-only HTTP adapter for a Work-owned private listener.
use crate::{
    security::{self, Security},
    transport::authorized_stream,
};
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    middleware::from_fn_with_state,
    response::{IntoResponse, Response},
    routing::{any, get},
    Json, Router,
};
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};
use std::{future::Future, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch, time::timeout};

const CONTROL: &str = "x-rpi-node-control";
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(30);

type ServerError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone)]
pub struct DesktopUpstream {
    address: SocketAddr,
    token: HeaderValue,
    client: reqwest::Client,
}

impl DesktopUpstream {
    pub fn new(origin: &str, token: &str) -> Result<Self, ServerError> {
        let address = origin
            .strip_prefix("http://")
            .filter(|authority| !authority.contains('%'))
            .and_then(|authority| authority.parse::<SocketAddr>().ok())
            .filter(|address| address.ip().is_loopback() && address.port() != 0)
            .ok_or("RPI_WEB_DESKTOP_ORIGIN must be http:// followed by a loopback IP and port")?;
        if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("RPI_WEB_DESKTOP_TOKEN must contain exactly 64 hex characters".into());
        }
        let mut token = HeaderValue::from_str(token)?;
        token.set_sensitive(true);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            address,
            token,
            client,
        })
    }
}

#[derive(Clone)]
struct Attachment {
    upstream: DesktopUpstream,
    security: Arc<Security>,
    shutdown: watch::Receiver<bool>,
}

/// Own the browser listener and its connections. Work owns the upstream runtime.
pub async fn serve_until(
    requested: SocketAddr,
    hosts: Option<Vec<String>>,
    password_digest: Option<[u8; 32]>,
    upstream: DesktopUpstream,
    frontend: Router,
    on_listen: impl FnOnce(SocketAddr) -> std::io::Result<()>,
    stop: impl Future<Output = ()>,
) -> Result<(), ServerError> {
    if password_digest.is_none() && !requested.ip().is_loopback() {
        return Err("desktop Web requires a password digest for a non-loopback bind".into());
    }
    let listener = TcpListener::bind(requested).await?;
    let address = listener.local_addr()?;
    let mut hosts = hosts.unwrap_or_default();
    hosts.extend([
        format!("127.0.0.1:{}", address.port()),
        format!("localhost:{}", address.port()),
        format!("[::1]:{}", address.port()),
    ]);
    if !address.ip().is_unspecified() {
        hosts.push(address.to_string());
    }
    let security = Arc::new(Security::desktop(hosts, password_digest));
    let (shutdown, receiver) = watch::channel(false);
    let state = Attachment {
        upstream,
        security: security.clone(),
        shutdown: receiver.clone(),
    };
    let router = Router::new()
        .route("/api/v1/{*path}", any(read))
        .route(
            "/api/v1/auth",
            get(auth_status).post(auth_login).delete(auth_logout),
        )
        .route(
            "/api/v1/health",
            get(|| async { Json(json!({"ok": true, "service": "rpi-web"})) }),
        )
        .with_state(state)
        .merge(frontend)
        .layer(from_fn_with_state(security, security::guard));
    on_listen(address)?;
    let serving = std::future::IntoFuture::into_future(
        axum::serve(listener, router).with_graceful_shutdown(stopping(receiver)),
    );
    tokio::pin!(serving);
    tokio::select! {
        result = &mut serving => result?,
        _ = stop => {
            shutdown.send_replace(true);
            if let Ok(result) = timeout(Duration::from_secs(2), serving).await {
                result?;
            }
        }
    }
    Ok(())
}

async fn stopping(mut shutdown: watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stopping| *stopping).await;
}

async fn auth_status(State(state): State<Attachment>, headers: HeaderMap) -> impl IntoResponse {
    security::status_for(&state.security, &headers).await
}

async fn auth_login(
    State(state): State<Attachment>,
    headers: HeaderMap,
    Json(request): Json<security::LoginRequest>,
) -> Response {
    security::login_for(&state.security, &headers, request).await
}

async fn auth_logout(State(state): State<Attachment>, headers: HeaderMap) -> Response {
    security::logout_for(&state.security, &headers).await
}

#[derive(PartialEq, Eq)]
enum ReadRoute {
    Json,
    Capabilities,
    Observer,
    Events,
}

fn read_route(uri: &Uri) -> Option<ReadRoute> {
    let path = uri.path().strip_prefix("/api/v1/")?;
    match path {
        "capabilities" => return Some(ReadRoute::Capabilities),
        "projects" | "sessions" => return Some(ReadRoute::Json),
        _ => {}
    }
    let mut segments = path.strip_prefix("sessions/")?.split('/');
    let id = segments.next()?;
    // Work session IDs are opaque URL-safe identifiers. Reject encoded separators
    // and dot segments before either URL parsing or upstream path extraction.
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    let route = match segments.next() {
        Some("events") => ReadRoute::Events,
        Some("snapshot" | "message-summaries" | "message-window") => ReadRoute::Observer,
        None => ReadRoute::Json,
        _ => return None,
    };
    segments.next().is_none().then_some(route)
}

async fn read(State(state): State<Attachment>, request: Request) -> Response {
    let Some(route) = read_route(request.uri()) else {
        return api_error(StatusCode::NOT_FOUND, "unknown desktop attachment endpoint");
    };
    if request.method() != Method::GET {
        return (
            [(header::ALLOW, "GET")],
            api_error(
                StatusCode::METHOD_NOT_ALLOWED,
                "desktop attachment supports GET",
            ),
        )
            .into_response();
    }
    let events = route == ReadRoute::Events;
    let uri = request.uri();
    let path = uri.path();
    let address = state.upstream.address;
    let mut target = match route {
        ReadRoute::Observer => {
            let (session_path, resource) = path.rsplit_once('/').expect("session observer path");
            format!("http://{address}{session_path}/observer/{resource}")
        }
        _ => format!("http://{address}{path}"),
    };
    if let Some(query) = uri.query() {
        target.push('?');
        target.push_str(query);
    }
    let mut upstream = state
        .upstream
        .client
        .get(target)
        .header(header::HOST, address.to_string())
        .header(CONTROL, state.upstream.token.clone())
        .header(
            header::ACCEPT,
            if events {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .header(header::ACCEPT_ENCODING, "identity");
    if events {
        if let Some(id) = request.headers().get("last-event-id") {
            upstream = upstream.header("last-event-id", id.clone());
        }
    } else {
        upstream = upstream.timeout(UPSTREAM_TIMEOUT);
    }
    let response = tokio::select! {
        biased;
        _ = stopping(state.shutdown.clone()) => {
            return api_error(StatusCode::SERVICE_UNAVAILABLE, "desktop attachment is stopping");
        }
        response = timeout(UPSTREAM_TIMEOUT, upstream.send()) => response,
    };
    let Ok(Ok(upstream)) = response else {
        return upstream_error();
    };
    let status = upstream.status();
    if status.is_redirection() {
        return upstream_error();
    }
    let sse = events && status.is_success();
    if sse
        && !upstream
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value
                    .split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
            })
    {
        return upstream_error();
    }
    let body = stream::try_unfold(upstream, |mut upstream| async {
        upstream
            .chunk()
            .await
            .map(|chunk| chunk.map(|chunk| (chunk, upstream)))
    })
    .take_until(stopping(state.shutdown));
    let body = match crate::transport::lease_from_request(&request) {
        Some(lease) => Body::from_stream(authorized_stream(
            body,
            state.security.access_state(),
            lease.clone(),
        )),
        None => Body::from_stream(body),
    };
    if route == ReadRoute::Capabilities && status.is_success() {
        return capabilities(body).await;
    }
    (
        status,
        [
            (
                header::CONTENT_TYPE,
                if sse {
                    "text/event-stream"
                } else {
                    "application/json"
                },
            ),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        body,
    )
        .into_response()
}

async fn capabilities(body: Body) -> Response {
    let Some(Value::Object(mut caps)) = to_bytes(body, 256 * 1024)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    else {
        return upstream_error();
    };
    let mut commands = vec!["get_messages"];
    let upstream = caps.get("supportedCommands").and_then(Value::as_array);
    for command in ["get_message_summaries", "get_message_window"] {
        if upstream.is_some_and(|items| items.iter().any(|item| item.as_str() == Some(command))) {
            commands.push(command);
        }
    }
    caps.insert("supportedCommands".into(), json!(commands));
    caps.insert("supportedActions".into(), json!(["projects"]));
    caps.insert("desktopAttached".into(), json!(true));
    caps.insert("parityComplete".into(), json!(false));
    caps.remove("sessionIdleTimeoutSeconds");
    caps.remove("sessionPush");
    caps.remove("sessionWebSocket");
    ([(header::CACHE_CONTROL, "private, no-store")], Json(caps)).into_response()
}

fn upstream_error() -> Response {
    api_error(
        StatusCode::BAD_GATEWAY,
        "Work desktop control API unavailable",
    )
}

fn api_error(status: StatusCode, message: &'static str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"error": message})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use sha2::{Digest, Sha256};
    use std::convert::Infallible;
    use tokio::sync::{mpsc, oneshot};

    #[test]
    fn requires_an_exact_http_loopback_endpoint_and_hex_token() {
        let token = "aB".repeat(32);
        for origin in ["http://127.0.0.1:8080", "http://[::1]:8080"] {
            assert!(DesktopUpstream::new(origin, &token).is_ok());
        }
        for origin in [
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "http://localhost:8080",
            "https://127.0.0.1:8080",
            "http://192.0.2.1:8080",
            "http://[::]:8080",
            "http://127.0.0.1:8080/",
            "http://127.0.0.1:8080?x=y",
            "http://127.0.0.1:8080#f",
            "http://user@127.0.0.1:8080",
        ] {
            assert!(DesktopUpstream::new(origin, &token).is_err(), "{origin}");
        }
        for token in ["0".repeat(63), "0".repeat(65), "z".repeat(64)] {
            assert!(DesktopUpstream::new("http://127.0.0.1:80", &token).is_err());
        }
    }

    #[tokio::test]
    async fn attachment_filters_requests_and_ends_live_streams_on_logout_and_shutdown() {
        const FRAME: &str =
            ": keepalive\r\nid: 42\r\nevent: message_update\r\ndata: {\"text\":\"你好\"}\r\n\r\n";
        let work = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", work.local_addr().unwrap());
        let token = "aB".repeat(32);
        let upstream = DesktopUpstream::new(&origin, &token).unwrap();
        let (requests, mut observed) = mpsc::unbounded_channel();
        let (streams, mut active_streams) = mpsc::unbounded_channel();
        let fixture = Router::new().fallback(move |request: Request| {
            let requests = requests.clone();
            let streams = streams.clone();
            let token = token.clone();
            async move {
                assert_eq!(request.method(), Method::GET);
                assert_eq!(request.headers()[CONTROL], token);
                for forbidden in [
                    "cookie",
                    "authorization",
                    "origin",
                    "forwarded",
                    "x-rpi-web",
                ] {
                    assert!(!request.headers().contains_key(forbidden), "{forbidden}");
                }
                let path = request.uri().path_and_query().unwrap().as_str();
                requests.send(path.to_owned()).unwrap();
                match request.uri().path() {
                    "/api/v1/capabilities" => Json(json!({
                        "protocol": "rpi", "parityComplete": true,
                        "sessionPush": true, "sessionWebSocket": true,
                        "supportedActions": ["projects", "clone", "files"],
                        "supportedCommands": ["get_messages", "prompt", "get_message_window"]
                    }))
                    .into_response(),
                    "/api/v1/sessions/id/events" => {
                        assert_eq!(request.headers()["last-event-id"], "41");
                        let (closed, observed_close) = oneshot::channel();
                        streams.send(observed_close).unwrap();
                        let stream = stream::once(async {
                            Ok::<_, Infallible>(Bytes::from_static(FRAME.as_bytes()))
                        })
                        .chain(stream::once(async move {
                            let _closed = closed;
                            std::future::pending().await
                        }));
                        (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            Body::from_stream(stream),
                        )
                            .into_response()
                    }
                    "/api/v1/sessions/redirect" => (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/api/v1/secrets")],
                    )
                        .into_response(),
                    _ => (
                        [
                            (header::SET_COOKIE, "upstream=private"),
                            (
                                header::HeaderName::from_static("x-upstream-private"),
                                "private",
                            ),
                        ],
                        Json(json!({"ok": true})),
                    )
                        .into_response(),
                }
            }
        });
        let work = tokio::spawn(async { axum::serve(work, fixture).await.unwrap() });
        let (ready, listening) = oneshot::channel();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve_until(
            "127.0.0.1:0".parse().unwrap(),
            Some(vec!["browser.test".into(), "other.test".into()]),
            Some(Sha256::digest(b"fixture password").into()),
            upstream,
            Router::new().route("/", get(|| async { "bundled frontend" })),
            |address| {
                ready.send(address).unwrap();
                Ok(())
            },
            async {
                let _ = stopped.await;
            },
        ));
        let browser = format!("http://{}", listening.await.unwrap());
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let send = |method, path: &str| {
            client
                .request(method, format!("{browser}{path}"))
                .header(header::HOST, "browser.test")
        };
        assert_eq!(
            send(Method::GET, "/")
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "bundled frontend"
        );
        assert_eq!(
            client
                .get(format!("{browser}/"))
                .header(header::HOST, "untrusted.test")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .get(format!("{browser}/"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            send(Method::GET, "/api/v1/projects")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(Method::POST, "/api/v1/auth")
                .header("x-rpi-web", "1")
                .header(header::ORIGIN, "http://other.test")
                .json(&json!({"password": "fixture password"}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert!(observed.try_recv().is_err());
        let login = || async {
            let response = send(Method::POST, "/api/v1/auth")
                .header("x-rpi-web", "1")
                .header(header::ORIGIN, "http://browser.test")
                .json(&json!({"password": "fixture password"}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
            assert!(cookie.starts_with("rpi_web_desktop_session="));
            cookie.split(';').next().unwrap().to_owned()
        };
        let cookie = login().await;
        for (method, path, status) in [
            (
                Method::POST,
                "/api/v1/sessions",
                StatusCode::METHOD_NOT_ALLOWED,
            ),
            (
                Method::HEAD,
                "/api/v1/projects",
                StatusCode::METHOD_NOT_ALLOWED,
            ),
            (
                Method::GET,
                "/api/v1/sessions/id/commands",
                StatusCode::NOT_FOUND,
            ),
            (
                Method::GET,
                "/api/v1/sessions/id%2Fsnapshot",
                StatusCode::NOT_FOUND,
            ),
            (
                Method::GET,
                "/api/v1/projects/id/file",
                StatusCode::NOT_FOUND,
            ),
        ] {
            let response = send(method, path)
                .header(header::COOKIE, &cookie)
                .header("x-rpi-web", "1")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{path}");
        }
        assert!(observed.try_recv().is_err());
        let caps = send(Method::GET, "/api/v1/capabilities")
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(caps["desktopAttached"], true);
        assert!(caps.get("sessionPush").is_none());
        assert!(caps.get("sessionWebSocket").is_none());
        assert_eq!(caps["supportedActions"], json!(["projects"]));
        assert_eq!(
            caps["supportedCommands"],
            json!(["get_messages", "get_message_window"])
        );
        assert_eq!(caps["parityComplete"], false);
        assert_eq!(observed.recv().await.unwrap(), "/api/v1/capabilities");
        for (path, forwarded) in [
            ("/api/v1/projects", "/api/v1/projects"),
            (
                "/api/v1/sessions?projectId=p",
                "/api/v1/sessions?projectId=p",
            ),
            ("/api/v1/sessions/id", "/api/v1/sessions/id"),
            (
                "/api/v1/sessions/id/snapshot?limit=40",
                "/api/v1/sessions/id/observer/snapshot?limit=40",
            ),
            (
                "/api/v1/sessions/id/message-summaries?role=user",
                "/api/v1/sessions/id/observer/message-summaries?role=user",
            ),
            (
                "/api/v1/sessions/id/message-window?beforeId=a%2Fb",
                "/api/v1/sessions/id/observer/message-window?beforeId=a%2Fb",
            ),
        ] {
            let response = send(Method::GET, path)
                .header(header::COOKIE, &cookie)
                .header(CONTROL, "browser-supplied")
                .header(header::AUTHORIZATION, "private")
                .header(header::ORIGIN, "http://browser.test")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            assert!(!response.headers().contains_key(header::SET_COOKIE));
            assert!(!response.headers().contains_key("x-upstream-private"));
            assert_eq!(response.json::<Value>().await.unwrap(), json!({"ok":true}));
            assert_eq!(observed.recv().await.unwrap(), forwarded);
        }
        let redirect = send(Method::GET, "/api/v1/sessions/redirect")
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(redirect.status(), StatusCode::BAD_GATEWAY);
        assert!(!redirect.headers().contains_key(header::LOCATION));
        assert_eq!(observed.recv().await.unwrap(), "/api/v1/sessions/redirect");
        assert!(observed.try_recv().is_err());

        let events = |cookie: String| async {
            let response = send(Method::GET, "/api/v1/sessions/id/events?after=40")
                .header(header::COOKIE, cookie)
                .header("last-event-id", "41")
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "text/event-stream"
            );
            response
        };
        for stopping in [false, true] {
            let mut response = events(if stopping {
                login().await
            } else {
                cookie.clone()
            })
            .await;
            assert_eq!(
                observed.recv().await.unwrap(),
                "/api/v1/sessions/id/events?after=40"
            );
            let upstream_closed = active_streams.recv().await.unwrap();
            let mut bytes = Vec::new();
            while bytes.len() < FRAME.len() {
                bytes.extend(response.chunk().await.unwrap().unwrap());
            }
            assert_eq!(bytes, FRAME.as_bytes());
            if stopping {
                stop.send(()).unwrap();
                assert_closed(&mut response, upstream_closed).await;
                timeout(Duration::from_secs(3), task)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                break;
            }
            let logout = send(Method::DELETE, "/api/v1/auth")
                .header("x-rpi-web", "1")
                .header(header::COOKIE, &cookie)
                .send()
                .await
                .unwrap();
            assert_eq!(logout.status(), StatusCode::OK);
            assert_closed(&mut response, upstream_closed).await;
        }
        assert!(!work.is_finished());
        work.abort();
    }

    async fn assert_closed(
        response: &mut reqwest::Response,
        upstream_closed: oneshot::Receiver<()>,
    ) {
        assert!(timeout(Duration::from_secs(2), response.chunk())
            .await
            .unwrap()
            .unwrap()
            .is_none());
        assert!(timeout(Duration::from_secs(2), upstream_closed)
            .await
            .unwrap()
            .is_err());
    }
}
