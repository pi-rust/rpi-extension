//! Persisted configuration for STT and polish endpoints.
//!
//! Everything is optional and can be overridden by environment variables.
//! The default STT endpoint is OpenAI-compatible; the default polish endpoint
//! is DashScope (Qwen) compatible-mode, with a DeepSeek preset available.
//! Users can point either endpoint at any custom OpenAI-compatible gateway.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EndpointConfig {
    /// OpenAI-compatible base URL, e.g. `https://api.openai.com/v1`.
    pub base_url: String,
    pub model: String,
    /// Optional bearer token. Never echoed back in the public config response.
    pub api_key: String,
    /// Extra headers (`{"X-Custom": "..."}`) for custom gateways.
    pub headers: HashMap<String, String>,
}

impl Default for EndpointConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            headers: HashMap::new(),
        }
    }
}

impl EndpointConfig {
    fn public(&self) -> Value {
        json!({
            "baseUrl": self.base_url,
            "model": self.model,
            "hasApiKey": !self.api_key.trim().is_empty(),
            "headers": self.headers,
        })
    }

    fn effective(&self, defaults: &EndpointDefaults) -> EffectiveEndpoint {
        EffectiveEndpoint {
            base_url: pick(&self.base_url, &defaults.env_base, &defaults.default_base),
            model: pick(&self.model, &defaults.env_model, &defaults.default_model),
            api_key: pick(&self.api_key, &defaults.env_key, ""),
            headers: self.headers.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct EffectiveEndpoint {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub headers: HashMap<String, String>,
}

impl EffectiveEndpoint {
    pub fn url(&self, suffix: &str) -> Result<String, String> {
        let base = self.base_url.trim().trim_end_matches('/');
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err("baseUrl must start with http:// or https://".to_owned());
        }
        Ok(format!("{base}{suffix}"))
    }
}

struct EndpointDefaults {
    env_base: &'static str,
    env_model: &'static str,
    env_key: &'static str,
    default_base: &'static str,
    default_model: &'static str,
}

fn pick(configured: &str, env_name: &str, default: &str) -> String {
    let configured = configured.trim();
    if !configured.is_empty() {
        return configured.to_owned();
    }
    if let Ok(value) = std::env::var(env_name) {
        let value = value.trim();
        if !value.is_empty() {
            return value.to_owned();
        }
    }
    default.to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub stt: EndpointConfig,
    pub polish: EndpointConfig,
    /// Optional language hint passed to the STT endpoint (`zh`, `en`, ...).
    pub language: String,
    /// System instruction used by the polish endpoint.
    pub polish_prompt: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            stt: EndpointConfig::default(),
            polish: EndpointConfig::default(),
            language: String::new(),
            polish_prompt: DEFAULT_POLISH_PROMPT.to_owned(),
        }
    }
}

pub const DEFAULT_POLISH_PROMPT: &str = "You are a prompt editor. Clean up the user's dictation in the SAME language: remove filler words, false starts, repetitions and spoken artifacts; fix punctuation; organize the logic into a clear, natural prompt. Preserve the user's intent, technical terms, code identifiers, file paths and all concrete requirements. Do not answer the prompt, do not add new requirements, and do not wrap the result in markdown fences. Return only the polished prompt text.";

pub const PRESETS: &[(&str, &str, &str, &str)] = &[
    (
        "qwen",
        "Qwen / DashScope (通义千问)",
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "qwen-plus",
    ),
    ("openai", "OpenAI", "https://api.openai.com/v1", "gpt-4o-mini"),
    (
        "deepseek",
        "DeepSeek",
        "https://api.deepseek.com/v1",
        "deepseek-chat",
    ),
];

impl Config {
    pub fn path() -> PathBuf {
        if let Ok(dir) = std::env::var("RPI_AGENT_DIR") {
            return PathBuf::from(dir).join("voice-input.json");
        }
        let home = if cfg!(windows) {
            std::env::var_os("USERPROFILE")
        } else {
            std::env::var_os("HOME")
        };
        let base = home
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".rpi")
            .join("agent");
        base.join("voice-input.json")
    }

    pub fn path_display(&self) -> String {
        Self::path().to_string_lossy().into_owned()
    }

    pub fn load() -> Self {
        let path = Self::path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        save_atomic(&path, &serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?)
    }

    pub fn public(&self) -> Value {
        json!({
            "stt": self.stt.public(),
            "polish": self.polish.public(),
            "language": self.language,
            "polishPrompt": self.polish_prompt,
            "presets": PRESETS.iter().map(|(id, label, base, model)| json!({
                "id": id, "label": label, "baseUrl": base, "model": model
            })).collect::<Vec<_>>(),
            "configPath": self.path_display(),
        })
    }

    pub fn effective_stt(&self) -> EffectiveEndpoint {
        self.stt.effective(&EndpointDefaults {
            env_base: "RPI_VOICE_INPUT_STT_BASE_URL",
            env_model: "RPI_VOICE_INPUT_STT_MODEL",
            env_key: "RPI_VOICE_INPUT_STT_API_KEY",
            default_base: "https://api.openai.com/v1",
            default_model: "whisper-1",
        })
    }

    pub fn effective_polish(&self) -> EffectiveEndpoint {
        self.polish.effective(&EndpointDefaults {
            env_base: "RPI_VOICE_INPUT_POLISH_BASE_URL",
            env_model: "RPI_VOICE_INPUT_POLISH_MODEL",
            env_key: "RPI_VOICE_INPUT_POLISH_API_KEY",
            default_base: "https://dashscope.aliyuncs.com/compatible-mode/v1",
            default_model: "qwen-plus",
        })
    }

    pub fn effective_language(&self) -> Option<String> {
        let value = pick(&self.language, "RPI_VOICE_INPUT_LANGUAGE", "");
        let value = value.trim().to_ascii_lowercase();
        (!value.is_empty()).then_some(value)
    }

    pub fn update(&mut self, value: &Value) -> Result<(), String> {
        let obj = value.as_object().ok_or("config must be a JSON object")?;
        if let Some(stt) = obj.get("stt") {
            merge_endpoint(&mut self.stt, stt, "stt")?;
        }
        if let Some(polish) = obj.get("polish") {
            merge_endpoint(&mut self.polish, polish, "polish")?;
        }
        if let Some(language) = obj.get("language") {
            self.language = string_field(language, "language")?.trim().to_owned();
        }
        if let Some(prompt) = obj.get("polishPrompt") {
            let prompt = string_field(prompt, "polishPrompt")?.trim().to_owned();
            if prompt.len() > 4000 {
                return Err("polishPrompt is too long (max 4000 bytes)".to_owned());
            }
            if prompt.is_empty() {
                self.polish_prompt = DEFAULT_POLISH_PROMPT.to_owned();
            } else {
                self.polish_prompt = prompt;
            }
        }
        Ok(())
    }
}

fn merge_endpoint(target: &mut EndpointConfig, value: &Value, name: &str) -> Result<(), String> {
    let obj = value.as_object().ok_or(format!("{name} must be an object"))?;
    if let Some(v) = obj.get("baseUrl") {
        let v = string_field(v, &format!("{name}.baseUrl"))?.trim().to_owned();
        if v.len() > 1024 {
            return Err(format!("{name}.baseUrl is too long"));
        }
        target.base_url = v;
    }
    if let Some(v) = obj.get("model") {
        let v = string_field(v, &format!("{name}.model"))?.trim().to_owned();
        if v.len() > 256 {
            return Err(format!("{name}.model is too long"));
        }
        target.model = v;
    }
    if let Some(v) = obj.get("apiKey") {
        let v = string_field(v, &format!("{name}.apiKey"))?.trim().to_owned();
        if v.len() > 2048 {
            return Err(format!("{name}.apiKey is too long"));
        }
        // Empty string clears a stored key; omitted keeps the existing one.
        target.api_key = v;
    }
    if let Some(v) = obj.get("headers") {
        let obj = v.as_object().ok_or(format!("{name}.headers must be an object"))?;
        if obj.len() > 16 {
            return Err(format!("{name}.headers allows at most 16 entries"));
        }
        let mut headers = HashMap::new();
        for (key, value) in obj {
            if key.len() > 128 || key.is_empty() {
                return Err(format!("invalid header name in {name}.headers"));
            }
            let value = string_field(value, &format!("{name}.headers.{key}"))?;
            if value.len() > 1024 || value.chars().any(|c| c.is_control()) {
                return Err(format!("invalid header value in {name}.headers.{key}"));
            }
            headers.insert(key.clone(), value.to_owned());
        }
        target.headers = headers;
    }
    Ok(())
}

fn string_field<'a>(value: &'a Value, name: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("{name} must be a string"))
}

fn save_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "voice-input.json".to_owned());
    let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    {
        use std::io::Write as _;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&temp, path).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        e.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_config_never_leaks_api_keys() {
        let mut cfg = Config::default();
        cfg.stt.api_key = "secret-stt".into();
        cfg.polish.api_key = "secret-polish".into();
        let public = cfg.public();
        let public_text = public.to_string();
        assert!(!public_text.contains("secret-stt"));
        assert!(!public_text.contains("secret-polish"));
        assert_eq!(public["polish"]["hasApiKey"], true);
    }

    #[test]
    fn config_update_merges_and_clears_keys() {
        let mut cfg = Config::default();
        cfg.update(&json!({
            "stt": {"baseUrl": "http://127.0.0.1:9000/v1", "model": "whisper-1", "apiKey": "k1"},
            "polish": {"baseUrl": "https://api.deepseek.com/v1", "model": "deepseek-chat", "apiKey": "k2"}
        })).unwrap();
        assert_eq!(cfg.effective_stt().base_url, "http://127.0.0.1:9000/v1");
        assert_eq!(cfg.effective_polish().api_key, "k2");
        cfg.update(&json!({"stt": {"apiKey": ""}})).unwrap();
        assert_eq!(cfg.effective_stt().api_key, "");
        assert_eq!(cfg.effective_polish().api_key, "k2");
    }

    #[test]
    fn endpoint_url_rejects_non_http_schemes() {
        let mut ep = EffectiveEndpoint {
            base_url: "ftp://example.com/v1".into(),
            model: "m".into(),
            api_key: String::new(),
            headers: HashMap::new(),
        };
        assert!(ep.url("/audio/transcriptions").is_err());
        ep.base_url = "https://api.openai.com/v1/".into();
        assert_eq!(
            ep.url("/audio/transcriptions").unwrap(),
            "https://api.openai.com/v1/audio/transcriptions"
        );
    }
}
