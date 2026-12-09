//! GitHub Copilot Chat transport for a Copilot token minted by the OAuth provider.
use rpi_ai::model::{MaxTokensField, OpenaiCompletionsCompat, StreamingProtocolCompat};
use rpi_ai::{Api, AssistantMessageEventStream, Context, Model, Provider, SimpleStreamOptions};
use std::sync::Arc;

pub(crate) const PROVIDER_ID: &str = "github-copilot";
const BASE_URL: &str = "https://api.individual.githubcopilot.com";

pub(crate) const COPILOT_HEADERS: [(&str, &str); 4] = [
    ("User-Agent", "GitHubCopilotChat/0.35.0"),
    ("Editor-Version", "vscode/1.107.0"),
    ("Editor-Plugin-Version", "copilot-chat/0.35.0"),
    ("Copilot-Integration-Id", "vscode-chat"),
];

fn model() -> Model {
    let mut model = Model::new(
        "gpt-5-mini",
        "GPT-5 mini",
        Api::OpenaiCompletions,
        PROVIDER_ID,
        BASE_URL,
    );
    model.context_window = 128_000;
    model.max_tokens = 16_384;
    model.compat = Some(StreamingProtocolCompat::OpenaiCompletions(
        OpenaiCompletionsCompat {
            max_tokens_field: Some(MaxTokensField::MaxCompletionTokens),
            supports_store: Some(false),
            ..Default::default()
        },
    ));
    model
}

fn endpoint(token: &str) -> &'static str {
    match token
        .split(';')
        .find_map(|field| field.strip_prefix("proxy-ep="))
    {
        Some("proxy.business.githubcopilot.com") => "https://api.business.githubcopilot.com",
        Some("proxy.enterprise.githubcopilot.com") => "https://api.enterprise.githubcopilot.com",
        Some("proxy.githubcopilot.com") => "https://api.githubcopilot.com",
        _ => BASE_URL,
    }
}

struct Copilot {
    client: reqwest::Client,
    models: Vec<Model>,
}

#[async_trait::async_trait]
impl Provider for Copilot {
    fn id(&self) -> &str {
        PROVIDER_ID
    }
    fn models(&self) -> &[Model] {
        &self.models
    }
    async fn stream_simple(
        &self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
    ) -> AssistantMessageEventStream {
        let mut model = model.clone();
        model.base_url = endpoint(options.api_key.as_deref().unwrap_or_default()).into();
        let mut options = options.clone();
        let headers = options.headers.get_or_insert_default();
        for (name, value) in COPILOT_HEADERS {
            headers.entry(name.into()).or_insert_with(|| value.into());
        }
        headers
            .entry("openai-intent".into())
            .or_insert_with(|| "conversation-panel".into());
        crate::transport::stream(Some(&self.client), &model, context, &options, false).await
    }
}

fn create(
    context: &rpi_plugin_sdk::provider::ProviderContext,
    model: &Model,
    options: &SimpleStreamOptions,
) -> Result<Arc<dyn Provider>, String> {
    let client = context.client(endpoint(options.api_key.as_deref().unwrap_or_default()))?;
    Ok(Arc::new(Copilot {
        client,
        models: vec![model.clone()],
    }))
}

crate::registration::register_provider!(
    PROVIDER_ID,
    BASE_URL,
    "openai-completions",
    serde_json::json!({"id":PROVIDER_ID, "models":[model()], "requiresAuth":true}),
    create
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copilot_bearer_routing_is_limited_to_githubs_api_hosts() {
        assert_eq!(
            endpoint("tid=1;proxy-ep=proxy.business.githubcopilot.com;"),
            "https://api.business.githubcopilot.com"
        );
        assert_eq!(
            endpoint("tid=1;proxy-ep=proxy.enterprise.githubcopilot.com;"),
            "https://api.enterprise.githubcopilot.com"
        );
        assert_eq!(endpoint("tid=1;proxy-ep=proxy.evil.example;"), BASE_URL);
    }
}
