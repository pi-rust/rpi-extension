//! GitHub Copilot device OAuth. Wire behavior follows pi-ai's Copilot provider.
use super::{
    credential, envelope, http_error, oauth_json, post_oauth, post_token, required_string,
};
use crate::github_copilot::COPILOT_HEADERS;
use serde_json::{json, Value};
use std::{
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98"; // Public Copilot client used by pi-ai.
const DEVICE_URL: &str = "https://github.com/login/device/code";
const VERIFY_URL: &str = "https://github.com/login/device";
const GRANT_URL: &str = "https://github.com/login/oauth/access_token";
const COPILOT_TOKEN: &str = "https://api.github.com/copilot_internal/v2/token";
const FORM: &str = "application/x-www-form-urlencoded";
const MAX_LIFETIME: Duration = Duration::from_secs(30 * 60);

pub(super) struct DeviceLogin {
    secret: String,
    code: String,
    deadline: Instant,
    next_poll: Instant,
    interval: Duration,
    polling: bool,
}

impl DeviceLogin {
    fn from_response(data: &Value, now: Instant) -> Result<Self, String> {
        let code = required_string(data, "user_code")?;
        if code.len() > 32 || !code.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err("Invalid GitHub Copilot device code".into());
        }
        let lifetime = data["expires_in"]
            .as_u64()
            .filter(|seconds| *seconds > 0)
            .map(Duration::from_secs)
            .ok_or("Invalid GitHub Copilot device code lifetime")?
            .min(MAX_LIFETIME);
        let interval =
            Duration::from_secs(data["interval"].as_u64().unwrap_or(5).max(1)).min(lifetime);
        Ok(Self {
            secret: required_string(data, "device_code")?.to_owned(),
            code: code.to_owned(),
            deadline: now + lifetime,
            next_poll: now + interval,
            interval,
            polling: false,
        })
    }

    fn display(&self) -> Value {
        envelope(
            "interaction",
            json!({"display": {
                "title": "Sign in with GitHub Copilot",
                "url": VERIFY_URL,
                "verification_uri": VERIFY_URL,
                "user_code": self.code,
                "instructions": [format!("Enter {} on GitHub and authorize Copilot. Then enter the same code here to check approval.", self.code)],
            }}),
        )
    }

    fn schedule_next(&mut self, slowdown: bool, interval: Option<u64>, now: Instant) {
        if slowdown {
            self.interval = (self.interval + Duration::from_secs(5))
                .max(Duration::from_secs(interval.unwrap_or_default()))
                .min(MAX_LIFETIME);
        }
        self.next_poll = now + self.interval;
    }
}

pub(super) fn action(
    pending: &Mutex<Option<DeviceLogin>>,
    action: &str,
    input: &Value,
) -> Result<Value, String> {
    match action {
        "begin" => begin(pending, DEVICE_URL),
        "exchange" => poll(pending, input, GRANT_URL, COPILOT_TOKEN),
        "refresh" => mint(
            required_string(&input["credential"], "refresh")?,
            COPILOT_TOKEN,
        ),
        "revoke" => Ok(envelope("success", json!({}))),
        _ => Err("Unknown GitHub Copilot OAuth action".into()),
    }
}

fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish()
}

fn begin(pending: &Mutex<Option<DeviceLogin>>, device_url: &str) -> Result<Value, String> {
    let data = post_token(
        device_url,
        FORM,
        form(&[("client_id", CLIENT_ID), ("scope", "read:user")]),
    )?;
    let attempt = DeviceLogin::from_response(&data, Instant::now())?;
    let display = attempt.display();
    *pending.lock().unwrap() = Some(attempt);
    Ok(display)
}

fn poll(
    pending: &Mutex<Option<DeviceLogin>>,
    input: &Value,
    grant_url: &str,
    copilot_url: &str,
) -> Result<Value, String> {
    let code = input["value"].as_str().unwrap_or_default();
    let mut active = pending.lock().unwrap();
    let attempt = active
        .as_mut()
        .filter(|attempt| attempt.code.eq_ignore_ascii_case(code))
        .ok_or("Start a new GitHub Copilot login first")?;
    if input["cancel"] == true {
        active.take();
        return Ok(envelope("success", json!({})));
    }
    let now = Instant::now();
    if now >= attempt.deadline {
        active.take();
        return Err("GitHub Copilot device code expired".into());
    }
    if attempt.polling || now < attempt.next_poll {
        return Ok(attempt.display());
    }
    attempt.polling = true;
    let secret = attempt.secret.clone();
    drop(active);

    let response = post_oauth(
        grant_url,
        FORM,
        form(&[
            ("client_id", CLIENT_ID),
            ("device_code", &secret),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ]),
    );
    let mut active = pending.lock().unwrap();
    let attempt = active
        .as_mut()
        .filter(|attempt| attempt.secret == secret)
        .ok_or("GitHub Copilot login ended")?;
    attempt.polling = false;
    attempt.schedule_next(false, None, Instant::now());
    let (status, data) = response?;
    match data["error"].as_str() {
        Some("authorization_pending") => return Ok(attempt.display()),
        Some("slow_down") => {
            attempt.schedule_next(true, data["interval"].as_u64(), Instant::now());
            return Ok(attempt.display());
        }
        _ => {}
    }
    active.take();
    drop(active);
    match data["error"].as_str() {
        Some("access_denied") => Err("GitHub Copilot authorization was denied".into()),
        Some("expired_token") => Err("GitHub Copilot device code expired".into()),
        _ if !status.is_success() => Err(http_error(status)),
        _ => mint(required_string(&data, "access_token")?, copilot_url),
    }
}

fn mint(github_token: &str, url: &str) -> Result<Value, String> {
    let bearer = github_token.to_owned();
    let (status, data) = oauth_json(url, move |client, url| {
        COPILOT_HEADERS.iter().fold(
            client.get(url).bearer_auth(bearer),
            |request, &(name, value)| request.header(name, value),
        )
    })?;
    if !status.is_success() {
        return Err(http_error(status));
    }
    let token = required_string(&data, "token")?;
    let expires = data["expires_at"]
        .as_i64()
        .ok_or("GitHub Copilot did not return a token expiry")?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "Invalid system clock")?
        .as_secs() as i64;
    if expires <= now {
        return Err("GitHub Copilot returned an expired token".into());
    }
    let refresh_at = expires - 300.min((expires - now) / 2);
    Ok(credential(token, github_token, refresh_at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::tests::{server, server_for};

    #[test]
    fn device_code_is_private_and_github_tokens_are_exchanged_before_persistence() {
        let pending = Mutex::new(None);
        let (device, device_worker) = server(|request| {
            assert_eq!(request.content_type, FORM);
            assert_eq!(
                request.body,
                form(&[("client_id", CLIENT_ID), ("scope", "read:user")])
            );
            json!({
                "device_code": "private",
                "user_code": "ABCD-EFGH",
                "interval": 5,
                "expires_in": 900
            })
        });
        let interaction = begin(&pending, &device).unwrap();
        assert_eq!(interaction["payload"]["display"]["user_code"], "ABCD-EFGH");
        assert!(!interaction.to_string().contains("private"));
        device_worker.join().unwrap();

        let input = json!({"value": "ABCD-EFGH"});
        assert!(poll(&pending, &json!({"value": "wrong"}), "", "").is_err());
        assert_eq!(
            poll(&pending, &input, "", "").unwrap()["kind"],
            "interaction"
        );

        let (slow, slow_worker) = server(|_| json!({"error": "slow_down"}));
        pending.lock().unwrap().as_mut().unwrap().next_poll = Instant::now();
        assert_eq!(
            poll(&pending, &input, &slow, "").unwrap()["kind"],
            "interaction"
        );
        assert_eq!(
            pending.lock().unwrap().as_ref().unwrap().interval,
            Duration::from_secs(10)
        );
        slow_worker.join().unwrap();

        let (grant, grant_worker) = server(|request| {
            assert!(request.body.contains("device_code=private"));
            json!({"access_token": "fixture-github"})
        });
        let (copilot, copilot_worker) = server_for("GET", "200 OK", |request| {
            assert_eq!(request.authorization, "Bearer fixture-github");
            json!({"token": "fixture-copilot", "expires_at": 9_999_999_999_i64})
        });
        pending.lock().unwrap().as_mut().unwrap().next_poll = Instant::now();
        let result = poll(&pending, &input, &grant, &copilot).unwrap();
        assert_eq!(result["kind"], "credential");
        assert_eq!(result["payload"]["access"], "fixture-copilot");
        assert_eq!(result["payload"]["refresh"], "fixture-github");
        assert!(pending.lock().unwrap().is_none());
        grant_worker.join().unwrap();
        copilot_worker.join().unwrap();
    }
}
