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
