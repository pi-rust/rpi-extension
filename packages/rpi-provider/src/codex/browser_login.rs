//! Short-lived listener for the registered Codex loopback redirect.
use super::{auth, automatic_interaction, block_on_oauth, cancelled, login_credential, State};
use serde_json::Value;
use std::{
    io,
    net::{Ipv4Addr, TcpListener},
    sync::{mpsc, Arc},
    thread,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_util::sync::CancellationToken;

const CALLBACK_PORT: u16 = 1455;
const REQUEST_LIMIT: u64 = 8 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct BrowserLogin {
    state: String,
    url: String,
    login: auth::PendingLogin,
    deadline: Instant,
    code: mpsc::Receiver<String>,
    stop: CancellationToken,
    worker: Option<thread::JoinHandle<()>>,
}

impl BrowserLogin {
    pub(super) fn start(state: String, url: String, login: auth::PendingLogin) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, CALLBACK_PORT))?;
        listener.set_nonblocking(true)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (sender, code) = mpsc::channel();
        let stop = CancellationToken::new();
        let cancelled = stop.clone();
        let expected = state.clone();
        let worker = thread::Builder::new()
            .name("rpi-codex-callback".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                        return;
                    };
                    tokio::select! {
                        _ = cancelled.cancelled() => {}
                        _ = tokio::time::sleep(auth::PENDING_TTL) => {}
                        _ = receive(listener, &expected, sender) => {}
                    }
                });
            })?;
        Ok(Self {
            state,
            url,
            login,
            deadline: Instant::now() + auth::PENDING_TTL,
            code,
            stop,
            worker: Some(worker),
        })
    }

    pub(super) fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(super) fn display(&self) -> Value {
        automatic_interaction(&self.url, None)
    }
}

impl Drop for BrowserLogin {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn receive(listener: tokio::net::TcpListener, expected: &str, sender: mpsc::Sender<String>) {
    while let Ok((mut stream, _)) = listener.accept().await {
        let Ok(Ok(Some(code))) =
            tokio::time::timeout(REQUEST_TIMEOUT, callback(&mut stream, expected)).await
        else {
            continue;
        };
        let _ = sender.send(code);
        return;
    }
}

async fn callback(stream: &mut TcpStream, expected: &str) -> io::Result<Option<String>> {
    let mut reader = BufReader::new(stream.take(REQUEST_LIMIT));
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let target = line
        .strip_suffix("\r\n")
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|line| line.strip_suffix(" HTTP/1.1"))
        .filter(|target| target.starts_with("/auth/callback?"))
        .map(str::to_owned);
    let mut host = None;
    let mut complete = false;
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            break;
        }
        if line == "\r\n" {
            complete = true;
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("host") {
                if host.is_some() {
                    return Ok(None);
                }
                host = Some(value.trim().eq_ignore_ascii_case("localhost:1455"));
            }
        }
    }
    let code = target
        .filter(|_| complete && host == Some(true))
        .and_then(|target| {
            let pasted = auth::Pasted::parse(&format!("http://localhost:1455{target}"));
            (pasted.state.as_deref() == Some(expected) && !pasted.code.is_empty())
                .then_some(pasted.code)
        });
    let (status, message) = if code.is_some() {
        (
            "200 OK",
            "Authorization received. You can close this tab and return to rpi.",
        )
    } else {
        (
            "400 Bad Request",
            "This callback does not match the active rpi login.",
        )
    };
    let stream = reader.into_inner().into_inner();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{message}",
        message.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    Ok(code)
}

pub(super) fn poll(owner: Arc<State>, input: &Value) -> Result<Value, String> {
    let state = input["value"].as_str().unwrap_or_default();
    let mut active = owner.browser_login.lock().unwrap();
    let attempt = active
        .as_ref()
        .filter(|attempt| attempt.state == state)
        .ok_or("Start a new ChatGPT browser login")?;
    if input["cancel"] == true {
        active.take();
        return Ok(cancelled());
    }
    if attempt.expired() {
        active.take();
        return Err("ChatGPT browser authorization expired".into());
    }
    let (code, verifier) = match attempt.code.try_recv() {
        Ok(code) => (code, attempt.login.verifier.clone()),
        Err(mpsc::TryRecvError::Empty) => return Ok(attempt.display()),
        Err(mpsc::TryRecvError::Disconnected) => {
            active.take();
            return Err("ChatGPT browser authorization expired".into());
        }
    };
    active.take();
    drop(active);
    block_on_oauth(move |net| async move {
        let tokens = auth::exchange_with_redirect(
            &net,
            &net.endpoints,
            &code,
            &verifier,
            auth::REDIRECT_URI,
        )
        .await?;
        Ok(login_credential(&tokens))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polling_expires_the_attempt_even_if_the_callback_worker_has_not_closed() {
        let (_sender, code) = mpsc::channel();
        let owner = Arc::new(State {
            browser_login: std::sync::Mutex::new(Some(BrowserLogin {
                state: "fixture-state".into(),
                url: "https://auth.openai.com/oauth/authorize".into(),
                login: auth::PendingLogin {
                    verifier: "fixture-verifier".into(),
                },
                deadline: Instant::now(),
                code,
                stop: CancellationToken::new(),
                worker: None,
            })),
            ..State::default()
        });
        let result = poll(owner.clone(), &serde_json::json!({"value":"fixture-state"}));
        assert_eq!(result.unwrap_err(), "ChatGPT browser authorization expired");
        assert!(owner.browser_login.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn callback_requires_matching_state_and_host_and_never_echoes_the_code() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = mpsc::channel();
        let server = tokio::spawn(receive(listener, "expected", sender));
        for (host, state, status) in [
            ("elsewhere:1455", "expected", "400"),
            ("localhost:1455", "wrong", "400"),
            ("localhost:1455", "expected", "200"),
        ] {
            let mut client = TcpStream::connect(address).await.unwrap();
            client
                .write_all(
                    format!("GET /auth/callback?state={state}&code=one-use HTTP/1.1\r\nHost: {host}\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with(&format!("HTTP/1.1 {status}")));
            assert!(!response.contains("one-use"));
        }
        server.await.unwrap();
        assert_eq!(receiver.try_recv().unwrap(), "one-use");
    }
}
