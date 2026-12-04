use super::AppState;
use crate::security::{self, RequestAuthorization};
use axum::{
    extract::{Extension, Json, State},
    http::StatusCode,
    response::IntoResponse,
};
use rpi_extcore::protocol;
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({"ok":true,"service":state.service_name,"protocol":"rpi"}))
}
pub(super) async fn capabilities(State(state): State<AppState>) -> Json<Value> {
    let mut value = protocol::capabilities();
    // Clients cannot infer this from the command list, and the idle timeout is
    // measured server-side only: browser-local typing is invisible to it. A
    // client that knows the value can keep the selected session alive instead
    // of waiting for the retirement to surface as a 404.
    // The installed build identifies itself; older clients simply ignore it.
    if let Some(version) = state.service_version {
        value["version"] = json!(version);
    }
    // The native host has no version in its `ready` frame, so the service
    // probes the configured binary once (bounded, cached) and reports it here.
    // A missing or older host just omits the field.
    if let Some(version) = state.backend.host_version().await {
        value["hostVersion"] = json!(version);
    }
    value["sessionIdleTimeoutSeconds"] = match state.session_idle_timeout_seconds {
        Some(seconds) => json!(seconds),
        None => Value::Null,
    };
    // Naming is decided server-side, so the page cannot toggle it directly:
    // reporting the live values lets Settings describe and retune the running
    // service without a restart.
    let (auto_name, naming_model) = state.backend.naming_settings().await;
    value["autoName"] = json!(auto_name);
    value["namingModel"] = match naming_model {
        Some((provider, model)) => json!(format!("{provider}/{model}")),
        None => Value::Null,
    };
    Json(value)
}

/// One documented write for both naming preferences, persisted beside the
/// project config so they survive a service restart.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NamingSettingsRequest {
    enabled: Option<bool>,
    /// `null` follows the session model, `"provider/model"` pins one, and an
    /// absent key leaves the current choice alone. serde collapses `null` and
    /// an absent key into `None` by default, which would make "follow the
    /// session model" impossible to select once a model was pinned.
    #[serde(default, deserialize_with = "deserialize_some")]
    model: Option<Option<String>>,
}

/// Wrap a present-but-`null` value so it stays distinguishable from an absent
/// key; `#[serde(default)]` supplies the absent case.
fn deserialize_some<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Merge the two naming preferences into `<project>/.rpi/web.json`, keeping
/// every other key (a caller's other settings must not be dropped).
fn persist_naming_web_json(
    state: &AppState,
    enabled: bool,
    model: Option<(String, String)>,
) -> Result<(), String> {
    use std::io::Write;
    let dir = state.backend.config.project.join(".rpi");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let path = dir.join("web.json");
    let mut value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| json!({}));
    if !value.is_object() {
        return Err("the existing web.json is not a JSON object".to_string());
    }
    value["autoName"] = json!(enabled);
    value["namingModel"] = match model {
        Some((provider, model)) => json!(format!("{provider}/{model}")),
        None => Value::Null,
    };
    let bytes = serde_json::to_vec_pretty(&value).map_err(|error| error.to_string())?;
    let temp = path.with_extension("json.tmp");
    {
        let mut file = std::fs::File::create(&temp).map_err(|error| error.to_string())?;
        file.write_all(&bytes).map_err(|error| error.to_string())?;
    }
    std::fs::rename(&temp, &path).map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) async fn put_naming_settings(
    State(state): State<AppState>,
    Extension(authorization): Extension<RequestAuthorization>,
    Json(request): Json<NamingSettingsRequest>,
) -> axum::response::Response {
    let Some(_commit_fence) = security::commit_fence(&state.security, &authorization).await else {
        return security::unauthorized_response();
    };
    let (current_enabled, current_model) = state.backend.naming_settings().await;
    let enabled = request.enabled.unwrap_or(current_enabled);
    // Validate the override first, so a malformed value never reaches the
    // naming child or the registry write.
    let model = match request.model {
        None => Ok(current_model),
        Some(None) => Ok(None),
        Some(Some(text)) => {
            let text = text.trim();
            crate::config::split_provider_model(text)
                .map(Some)
                .ok_or_else(invalid_naming_model_response)
        }
    };
    let model = match model {
        Ok(model) => model,
        Err(response) => return response,
    };
    // Persist first, then apply: a failed write must leave the running service
    // untouched instead of reporting a choice it cannot keep. Both steps are
    // awaited so two quick clicks cannot land out of order.
    if persist_naming_web_json(&state, enabled, model.clone()).is_err() {
        return internal_error_response("cannot persist the naming settings");
    }
    if let Err(error) = state
        .backend
        .set_naming_settings(enabled, model.clone())
        .await
    {
        eprintln!("rpi-httpcore: cannot apply the naming settings: {error}");
        return internal_error_response("cannot apply the naming settings");
    }
    (
        StatusCode::OK,
        Json(json!({
            "enabled": enabled,
            "namingModel": match model {
                Some((provider, model)) => json!(format!("{provider}/{model}")),
                None => Value::Null,
            },
        })),
    )
        .into_response()
}

fn invalid_naming_model_response() -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error":"namingModel must be provider/model or null"})),
    )
        .into_response()
}

fn internal_error_response(reason: &str) -> axum::response::Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": reason})),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TtsRequest {
    text: String,
    voice: Option<String>,
}

pub(super) async fn tts(
    State(state): State<AppState>,
    Extension(authorization): Extension<RequestAuthorization>,
    Json(request): Json<TtsRequest>,
) -> axum::response::Response {
    let Some(_commit_fence) = security::commit_fence(&state.security, &authorization).await else {
        return security::unauthorized_response();
    };
    let text = request.text.trim().to_string();
    let voice = request
        .voice
        .unwrap_or_else(|| "zh-CN-XiaoxiaoNeural".to_string());
    if text.is_empty() || text.chars().count() > 12_000 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid TTS text"})),
        )
            .into_response();
    }
    if voice.is_empty()
        || voice.len() > 96
        || !voice
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid TTS voice"})),
        )
            .into_response();
    }
    let result = tokio::task::spawn_blocking(move || rpi_tts::synthesize(&text, &voice)).await;
    match result {
        Ok(Ok(audio)) => (
            [
                (axum::http::header::CONTENT_TYPE, "audio/mpeg"),
                (axum::http::header::CACHE_CONTROL, "no-store"),
            ],
            audio,
        )
            .into_response(),
        Ok(Err(error)) => {
            // The synthesizer's reason is the only clue when a chunk fails;
            // the spoken text and voice stay out of the log.
            eprintln!("rpi-web: TTS synthesis failed: {error}");
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error":"TTS synthesis failed"})),
            )
                .into_response()
        }
        Err(_error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":"TTS worker failed"})),
        )
            .into_response(),
    }
}

pub(super) fn routes() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/health", axum::routing::get(health))
        .route("/api/v1/capabilities", axum::routing::get(capabilities))
        .route(
            "/api/v1/naming-settings",
            axum::routing::put(put_naming_settings),
        )
        .route("/api/v1/tts", axum::routing::post(tts))
}

#[cfg(test)]
mod tests {
    use super::super::{app_state, secured_routes};
    use crate::{config::AppConfig, security::Security};
    use axum::{body::Body, http::StatusCode};
    use rpi_extcore::service::{BackendConfig, Service};
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tower::ServiceExt;

    struct Fixture {
        root: std::path::PathBuf,
        router: axum::Router,
    }

    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("rpi-naming-settings-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let config = AppConfig {
                project: root.clone(),
                registry: root.join("registry.json"),
                ..AppConfig::default()
            };
            let backend = Service::new(BackendConfig {
                project: config.project.clone(),
                registry: config.registry.clone(),
                ..BackendConfig::default()
            })
            .unwrap();
            let (_shutdown, receiver) = tokio::sync::watch::channel(false);
            let mut state = app_state(backend, &config, receiver);
            // The Host allowlist and password come from the environment at
            // startup; pin both so an operator's RPI_WEB_* variables cannot
            // change what these tests exercise.
            state.security = Arc::new(Security::new(vec!["localhost:3030".into()], None));
            Self {
                root,
                router: secured_routes(state, None),
            }
        }

        async fn put(&self, body: Value) -> (StatusCode, Value) {
            let request = axum::http::Request::put("/api/v1/naming-settings")
                .header("Host", "localhost:3030")
                .header("X-Rpi-Web", "1")
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = self.router.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        }

        fn persisted(&self) -> Value {
            let text = std::fs::read_to_string(self.root.join(".rpi/web.json")).unwrap();
            serde_json::from_str(&text).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The page writes this preference with `PUT`; registering the handler as
    /// `POST` made every Settings change fail with 405 and left the picker
    /// unusable.
    #[tokio::test]
    async fn the_naming_settings_route_answers_put_and_rejects_post() {
        let fixture = Fixture::new();
        let (status, body) = fixture.put(json!({"enabled": true})).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let request = axum::http::Request::post("/api/v1/naming-settings")
            .header("Host", "localhost:3030")
            .header("X-Rpi-Web", "1")
            .header("Content-Type", "application/json")
            .body(Body::from(json!({"enabled": true}).to_string()))
            .unwrap();
        let response = fixture.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            response
                .headers()
                .get("allow")
                .and_then(|v| v.to_str().ok()),
            Some("PUT")
        );
    }

    /// `{"model": null}` means "follow the session model" and must clear a
    /// pinned model both live and on disk; serde's default `Option<Option<_>>`
    /// reading would treat it as "unchanged".
    #[tokio::test]
    async fn an_explicit_null_model_clears_the_pin() {
        let fixture = Fixture::new();
        let (status, body) = fixture
            .put(json!({"model": "anthropic/claude-sonnet"}))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["namingModel"], "anthropic/claude-sonnet");
        assert_eq!(
            fixture.persisted()["namingModel"],
            "anthropic/claude-sonnet"
        );

        let (status, body) = fixture.put(json!({"model": null})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["namingModel"], Value::Null);
        assert_eq!(fixture.persisted()["namingModel"], Value::Null);

        let (status, body) = fixture.put(json!({"model": "  openai/gpt-5  "})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["namingModel"], "openai/gpt-5");
    }

    /// The Settings toggle sends only `enabled`; an omitted model keeps the
    /// current pin so re-enabling naming does not reset the picker.
    #[tokio::test]
    async fn an_omitted_model_keeps_the_pinned_choice() {
        let fixture = Fixture::new();
        fixture
            .put(json!({"model": "anthropic/claude-sonnet"}))
            .await;

        let (status, body) = fixture.put(json!({"enabled": false})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["namingModel"], "anthropic/claude-sonnet");
        assert_eq!(
            fixture.persisted()["namingModel"],
            "anthropic/claude-sonnet"
        );

        let (status, body) = fixture.put(json!({"enabled": true})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["namingModel"], "anthropic/claude-sonnet");
        assert_eq!(
            fixture.persisted()["namingModel"],
            "anthropic/claude-sonnet"
        );
    }

    #[tokio::test]
    async fn a_malformed_model_is_rejected_without_persisting() {
        let fixture = Fixture::new();
        fixture
            .put(json!({"model": "anthropic/claude-sonnet"}))
            .await;

        let (status, body) = fixture.put(json!({"model": "torn"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            fixture.persisted()["namingModel"],
            "anthropic/claude-sonnet"
        );
    }
}
