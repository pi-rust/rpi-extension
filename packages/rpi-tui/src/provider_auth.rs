use serde_json::{json, Value};

use crate::session::Session;

pub(crate) struct Login {
    pub provider: String,
    oauth: bool,
    display: Value,
}

impl Login {
    pub(crate) async fn begin(
        session: &Session,
        provider: String,
        oauth: bool,
    ) -> Result<Option<Self>, String> {
        let mut login = Self {
            provider,
            oauth,
            display: Value::Null,
        };
        if oauth && login.oauth_step(session, "begin", json!({})).await? {
            return Ok(None);
        }
        Ok(Some(login))
    }

    pub(crate) fn text(&self) -> String {
        let input = if self.oauth {
            "OAuth response"
        } else {
            "API key"
        };
        let mut lines = vec![format!("Enter {input} for {} · Esc cancels", self.provider)];
        for key in ["title", "url", "verification_uri", "user_code"] {
            if let Some(value) = self.display[key].as_str() {
                lines.push(value.to_owned());
            }
        }
        if let Some(text) = self.display["instructions"].as_str() {
            lines.push(text.to_owned());
        } else if let Some(lines_from_provider) = self.display["instructions"].as_array() {
            lines.extend(
                lines_from_provider
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
        lines.join("\n")
    }

    pub(crate) async fn submit(&mut self, session: &Session, value: &str) -> Result<bool, String> {
        let value = value.trim();
        if value.is_empty() || value.len() > 16 * 1024 {
            return Err("Enter a non-empty credential or cancel with Esc".into());
        }
        if self.oauth {
            self.oauth_step(session, "exchange", json!({"value":value}))
                .await
        } else {
            session
                .command(json!({"type":"set_api_key","provider":self.provider,"apiKey":value}))
                .await?;
            Ok(true)
        }
    }

    async fn oauth_step(
        &mut self,
        session: &Session,
        action: &str,
        input: Value,
    ) -> Result<bool, String> {
        let result = session
            .command(json!({"type":"oauth","provider":self.provider,"action":action,"input":input}))
            .await?;
        match result["status"].as_str() {
            Some("interaction") => {
                self.display = result["display"].clone();
                Ok(false)
            }
            Some("authenticated") => Ok(true),
            _ => Err("OAuth login did not return credentials".into()),
        }
    }
}

#[derive(Default)]
pub(crate) struct ProviderForm {
    step: usize,
    fields: serde_json::Map<String, Value>,
}

impl ProviderForm {
    const FIELDS: [(&str, &str); 6] = [
        ("provider", "Provider ID"),
        (
            "api",
            "1. OpenAI Completions · 2. Anthropic Messages · 3. OpenAI Responses",
        ),
        ("baseUrl", "Base URL (http:// or https://)"),
        ("apiKey", "API key or $ENV reference"),
        ("modelId", "Model ID"),
        ("modelName", "Model name (optional)"),
    ];

    pub(crate) fn text(&self) -> String {
        format!(
            "Add provider · {}/{}\n{} · Esc cancels",
            self.step + 1,
            Self::FIELDS.len(),
            Self::FIELDS[self.step].1
        )
    }

    pub(crate) fn masked(&self) -> bool {
        Self::FIELDS[self.step].0 == "apiKey"
    }

    pub(crate) fn required(&self) -> bool {
        self.step + 1 < Self::FIELDS.len()
    }

    pub(crate) fn submit(&mut self, input: &str) -> Result<Option<Value>, String> {
        let input = input.trim();
        if input.len() > 4096 || input.chars().any(char::is_control) {
            return Err("Enter a single line of at most 4096 bytes".into());
        }
        let (field, _) = Self::FIELDS[self.step];
        let value = match field {
            "api" => match input {
                "1" => "openai-completions",
                "2" => "anthropic-messages",
                "3" => "openai-responses",
                _ => return Err("Choose a provider protocol by number".into()),
            },
            "baseUrl" if !(input.starts_with("http://") || input.starts_with("https://")) => {
                return Err("Base URL must start with http:// or https://".into());
            }
            _ => input,
        };
        self.fields.insert(field.into(), json!(value));
        if self.required() {
            self.step += 1;
            Ok(None)
        } else {
            let mut request = self.fields.clone();
            request.insert("type".into(), json!("set_provider_config"));
            Ok(Some(Value::Object(request)))
        }
    }
}
