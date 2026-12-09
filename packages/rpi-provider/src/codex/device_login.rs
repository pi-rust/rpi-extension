//! ChatGPT device authorization for browsers that cannot reach the rpi host's loopback.
use super::{auth, automatic_interaction, block_on_oauth, cancelled, login_credential, State};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const DEVICE_PAGE: &str = "https://auth.openai.com/codex/device";
const USER_CODE_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/usercode";
const POLL_URL: &str = "https://auth.openai.com/api/accounts/deviceauth/token";
const DEVICE_REDIRECT: &str = "https://auth.openai.com/deviceauth/callback";
const LIFETIME: Duration = Duration::from_secs(15 * 60);

pub(super) struct DeviceLogin {
    id: String,
    code: String,
    interval: Duration,
    deadline: Instant,
    next_poll: Instant,
    polling: bool,
}

impl DeviceLogin {
    fn from_response(data: &Value, now: Instant) -> Result<Self, String> {
        let code = field(data, "user_code").or_else(|_| field(data, "usercode"))?;
        if code.len() > 32 || !code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err("Invalid ChatGPT verification code".into());
        }
        let interval = &data["interval"];
        let seconds = interval
            .as_u64()
            .or_else(|| {
                interval
                    .as_str()
                    .and_then(|value| value.trim().parse().ok())
            })
            .unwrap_or(5)
            .max(1);
        let interval = Duration::from_secs(seconds).min(LIFETIME);
        Ok(Self {
            id: field(data, "device_auth_id")?.to_owned(),
            code: code.to_owned(),
            interval,
            deadline: now + LIFETIME,
            next_poll: now + interval,
            polling: false,
        })
    }

    fn display(&self) -> Value {
        automatic_interaction(DEVICE_PAGE, Some(&self.code))
    }
}

fn field<'a>(data: &'a Value, name: &str) -> Result<&'a str, String> {
    data[name]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("ChatGPT device authorization response is missing {name}"))
}

async fn post<P: auth::Port>(
    port: &P,
    url: &str,
    payload: Value,
) -> Result<auth::Reply<P::Body>, String> {
    port.send(auth::Request {
        url: url.to_owned(),
        method: "POST".into(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("User-Agent".into(), port.user_agent()),
        ],
        body: Some(payload.to_string()),
        timeout_ms: 15_000,
    })
    .await
    .map_err(|_| "ChatGPT device authorization request failed".into())
}

pub(super) fn begin(state: &Arc<State>) -> Result<Value, String> {
    let attempt = block_on_oauth(|net| async move {
        let response = post(&net, USER_CODE_URL, json!({"client_id": auth::CLIENT_ID})).await?;
        match response.status {
            403 | 404 => Ok(None),
            _ if response.ok() => {
                let data = auth::json_body(response.body).await?;
                DeviceLogin::from_response(&data, Instant::now()).map(Some)
            }
            status => Err(format!(
                "ChatGPT device authorization failed (HTTP {status})"
            )),
        }
    })?;
    let mut active = state.device_login.lock().unwrap();
    let display = attempt.as_ref().map(DeviceLogin::display);
    *active = attempt;
    drop(active);
    match display {
        Some(display) => Ok(display),
        None => super::begin(state, false),
    }
}

pub(super) fn poll(state: Arc<State>, input: &Value) -> Result<Value, String> {
    let code = input["value"].as_str().unwrap_or_default();
    let cancel = input["cancel"] == true;
    let mut active = state.device_login.lock().unwrap();
    let attempt = active
        .as_mut()
        .filter(|attempt| attempt.code == code)
        .ok_or("Start a new ChatGPT device login")?;
    if cancel {
        active.take();
        return Ok(cancelled());
    }
    let now = Instant::now();
    if now >= attempt.deadline {
        active.take();
        return Err("ChatGPT device authorization expired".into());
    }
    if attempt.polling || now < attempt.next_poll {
        return Ok(attempt.display());
    }
    attempt.polling = true;
    let id = attempt.id.clone();
    let code = attempt.code.clone();
    drop(active);

    block_on_oauth(move |net| async move {
        let response = post(
            &net,
            POLL_URL,
            json!({"device_auth_id": id, "user_code": code}),
        )
        .await;
        let mut active = state.device_login.lock().unwrap();
        let attempt = active
            .as_mut()
            .filter(|attempt| attempt.id == id && Instant::now() < attempt.deadline)
            .ok_or("ChatGPT device authorization ended")?;
        attempt.polling = false;
        attempt.next_poll = Instant::now() + attempt.interval;
        let response = response?;
        if matches!(response.status, 403 | 404 | 429) {
            if response.status == 429 {
                attempt.interval = (attempt.interval + Duration::from_secs(5)).min(LIFETIME);
                attempt.next_poll = Instant::now() + attempt.interval;
            }
            return Ok(attempt.display());
        }
        active.take();
        drop(active);
        finish(&net, &net.endpoints, response).await
    })
}

pub(super) async fn finish<P: auth::Port>(
    port: &P,
    endpoints: &auth::Endpoints,
    response: auth::Reply<P::Body>,
) -> Result<Value, String> {
    if !response.ok() {
        return Err(format!(
            "ChatGPT device authorization failed (HTTP {})",
            response.status
        ));
    }
    let data = auth::json_body(response.body).await?;
    let tokens = auth::exchange_with_redirect(
        port,
        endpoints,
        field(&data, "authorization_code")?,
        field(&data, "code_verifier")?,
        DEVICE_REDIRECT,
    )
    .await?;
    Ok(login_credential(&tokens))
}
