//! Request handler for `/api/v1/extensions/rpi-voice-input/api/*`.
//!
//! - `GET  /config`  → `{"ok":true, "config": <public config>}`
//! - `POST /config`  → partial config object; returns public config
//! - `POST /stt`     → `{"audio":"<base64>","mimeType":"audio/webm","language":"zh"}`
//!                      → `{"ok":true,"text":"..."}`
//! - `POST /polish`  → `{"text":"..."}` → `{"ok":true,"text":"..."}`
//! - `GET  /health`  → `{"ok":true,"version":"..."}`

use crate::Owner;
use base64::Engine as _;
use serde_json::{json, Value};
use std::time::Duration;

const MAX_AUDIO_BYTES: usize = 16 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

pub fn dispatch(owner: &Owner, method: &str, path: &str, body: &str) -> Value {
    let path = path.trim_end_matches('/');
    let route = path.rsplit_once('/').map(|(_, tail)| tail).unwrap_or(path);
    match (method.to_ascii_uppercase().as_str(), route) {
        ("GET", "health") => json!({"ok": true, "status": 200, "version": env!("CARGO_PKG_VERSION")}),
        ("GET", "config") => {
            let cfg = owner.config.lock().unwrap_or_else(|e| e.into_inner());
            ok(json!({"config": cfg.public()}))
        }
        ("POST", "config") => {
            let value: Value = match serde_json::from_str(body) {
                Ok(value) => value,
                Err(error) => return err(400, format!("invalid JSON: {error}")),
            };
            let mut cfg = owner.config.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(error) = cfg.update(&value) {
                return err(400, error);
            }
            if let Err(error) = cfg.save() {
                return err(500, format!("could not save config: {error}"));
            }
            ok(json!({"config": cfg.public()}))
        }
        ("POST", "stt") => handle_stt(owner, body),
        ("POST", "polish") => handle_polish(owner, body),
        _ => err(404, format!("unknown route {method} {path}")),
    }
}

fn ok(value: Value) -> Value {
    let mut value = value;
    if let Some(obj) = value.as_object_mut() {
        obj.insert("ok".into(), json!(true));
        obj.insert("status".into(), json!(200));
    }
    value
}

fn err(status: u16, message: impl AsRef<str>) -> Value {
    json!({"ok": false, "status": status, "error": message.as_ref()})
}

fn client() -> Result<reqwest::blocking::Client, Value> {
    reqwest::blocking::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| err(500, format!("HTTP client error: {e}")))
}

fn apply_auth(
    mut request: reqwest::blocking::RequestBuilder,
    endpoint: &crate::config::EffectiveEndpoint,
) -> reqwest::blocking::RequestBuilder {
    if !endpoint.api_key.is_empty() {
        request = request.bearer_auth(&endpoint.api_key);
    }
    for (key, value) in &endpoint.headers {
        if let Ok(name) = reqwest::header::HeaderName::from_bytes(key.as_bytes()) {
            if let Ok(header) = reqwest::header::HeaderValue::from_str(value) {
                request = request.header(name, header);
            }
        }
    }
    request
}

fn handle_stt(owner: &Owner, body: &str) -> Value {
    let request: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => return err(400, format!("invalid JSON: {error}")),
    };
    let audio_b64 = match request.get("audio").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => value,
        _ => return err(400, "missing audio (base64)"),
    };
    let audio = match base64::engine::general_purpose::STANDARD.decode(audio_b64) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => return err(400, "empty audio"),
        Err(error) => return err(400, format!("invalid base64 audio: {error}")),
    };
    if audio.len() > MAX_AUDIO_BYTES {
        return err(413, "audio exceeds the 16 MiB limit");
    }
    let mime = request
        .get("mimeType")
        .and_then(Value::as_str)
        .unwrap_or("audio/webm")
        .trim();
    if mime.is_empty()
        || mime.len() > 96
        || !mime.starts_with("audio/")
        || mime.chars().any(|c| c.is_control() || c == '"')
    {
        return err(400, "invalid audio mimeType");
    }
    let filename = match mime {
        "audio/webm" => "audio.webm",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "audio.m4a",
        "audio/ogg" => "audio.ogg",
        "audio/wav" | "audio/wave" | "audio/x-wav" => "audio.wav",
        "audio/mpeg" | "audio/mp3" => "audio.mp3",
        _ => "audio.webm",
    };
    let language = request
        .get("language")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let cfg = owner.config.lock().unwrap_or_else(|e| e.into_inner());
            cfg.effective_language()
        });

    let cfg = owner.config.lock().unwrap_or_else(|e| e.into_inner());
    let endpoint = cfg.effective_stt();
    let url = match endpoint.url("/audio/transcriptions") {
        Ok(url) => url,
        Err(error) => return err(400, error),
    };
    let client = match client() {
        Ok(client) => client,
        Err(value) => return value,
    };
    let part = match reqwest::blocking::multipart::Part::bytes(audio)
        .file_name(filename.to_owned())
        .mime_str(mime)
    {
        Ok(part) => part,
        Err(error) => return err(400, format!("invalid audio part: {error}")),
    };
    let mut form = reqwest::blocking::multipart::Form::new()
        .text("model", endpoint.model.clone())
        .part("file", part);
    if let Some(language) = language {
        form = form.text("language", language);
    }
    let built = apply_auth(client.post(&url).multipart(form), &endpoint);
    let response = match built.send() {
        Ok(response) => response,
        Err(error) => return err(502, format!("STT request failed: {error}")),
    };
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if !status.is_success() {
        return err(502, format!("STT API error ({status}): {}", truncate(&text, 400)));
    }
    let parsed: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => return ok(json!({"text": text.trim()})),
    };
    let transcript = parsed
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    ok(json!({"text": transcript}))
}

fn handle_polish(owner: &Owner, body: &str) -> Value {
    let request: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => return err(400, format!("invalid JSON: {error}")),
    };
    let text = match request.get("text").and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => value.trim(),
        _ => return err(400, "missing text"),
    };
    if text.len() > MAX_TEXT_BYTES {
        return err(413, "text exceeds the 64 KiB limit");
    }
    let cfg = owner.config.lock().unwrap_or_else(|e| e.into_inner());
    let endpoint = cfg.effective_polish();
    let url = match endpoint.url("/chat/completions") {
        Ok(url) => url,
        Err(error) => return err(400, error),
    };
    let client = match client() {
        Ok(client) => client,
        Err(value) => return value,
    };
    let payload = json!({
        "model": endpoint.model,
        "messages": [
            {"role": "system", "content": cfg.polish_prompt},
            {"role": "user", "content": text}
        ],
        "temperature": 0.2,
        "stream": false
    });
    let built = apply_auth(client.post(&url).json(&payload), &endpoint);
    let response = match built.send() {
        Ok(response) => response,
        Err(error) => return err(502, format!("polish request failed: {error}")),
    };
    let status = response.status();
    let response_text = response.text().unwrap_or_default();
    if !status.is_success() {
        return err(
            502,
            format!("polish API error ({status}): {}", truncate(&response_text, 400)),
        );
    }
    let parsed: Value = match serde_json::from_str(&response_text) {
        Ok(value) => value,
        Err(error) => return err(502, format!("invalid polish JSON: {error}")),
    };
    let polished = parsed
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match polished {
        Some(text) => ok(json!({"text": text})),
        None => err(502, "polish API returned no content"),
    }
}

fn truncate(text: &str, max: usize) -> String {
    let cleaned: String = text.chars().filter(|c| !c.is_control()).collect();
    if cleaned.chars().count() <= max {
        cleaned
    } else {
        format!("{}…", cleaned.chars().take(max).collect::<String>())
    }
}
