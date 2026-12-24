//! Optional Web extension mount point for rpi-web.
//!
//! By default this registry is empty and no route is added: installing a
//! Web-capable plugin is what exposes `/api/v1/extensions/<name>` and
//! `/extensions/<name>/...`. Extending the HTTP router at runtime is
//! deliberately not supported — plugins register their manifest, static asset
//! directory, and (when host-side) a JSON request handler at startup.

use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::{any, get},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path as FsPath, PathBuf},
    sync::Arc,
};

/// Manifest shipped by a Web extension (`manifest.json` in its assets dir).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WebExtensionManifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub ui: String,
    #[serde(default)]
    pub assets_prefix: Option<String>,
    #[serde(default)]
    pub api_prefix: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Raw C ABI manifest (camelCase) normalized before storage.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AbiManifest {
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    ui: String,
    #[serde(default)]
    assets_prefix: Option<String>,
    #[serde(default)]
    api_prefix: Option<String>,
    #[serde(default)]
    capabilities: Vec<String>,
}

impl WebExtensionManifest {
    pub fn from_abi_json(raw: &str) -> Result<Self, String> {
        let raw: AbiManifest = serde_json::from_str(raw)
            .map_err(|error| format!("invalid web extension manifest: {error}"))?;
        let name = raw.name.trim().to_owned();
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err("invalid web extension name".to_owned());
        }
        Ok(Self {
            name,
            version: raw.version,
            title: raw.title,
            ui: raw.ui,
            assets_prefix: raw.assets_prefix,
            api_prefix: raw.api_prefix,
            capabilities: raw.capabilities,
        })
    }

    pub fn assets_dir(&self) -> PathBuf {
        let mut name = self.name.replace('-', "_");
        if !name.starts_with("librpi_") {
            name.insert_str(0, "librpi_");
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".rpi/agent/extensions/web-assets")
            .join(name)
    }
}

pub type WebExtensionHandler = extern "C" fn(
    method: rpi_plugin_sdk::StbStringRef,
    path: rpi_plugin_sdk::StbStringRef,
    body: rpi_plugin_sdk::StbStringRef,
    user_data: usize,
    free_string: rpi_plugin_sdk::FreeStringFn,
) -> rpi_plugin_sdk::StbString;

#[derive(Clone)]
pub struct RegisteredWebExtension {
    pub manifest: WebExtensionManifest,
    pub assets_dir: PathBuf,
    pub api_prefix: String,
    pub api_base_url: Option<String>,
    pub handler: Option<WebExtensionHandler>,
    pub user_data: usize,
    pub free_string: Option<rpi_plugin_sdk::FreeStringFn>,
}

#[derive(Clone, Default)]
pub struct WebExtensionRegistry {
    extensions: Arc<std::sync::RwLock<HashMap<String, RegisteredWebExtension>>>,
}

impl WebExtensionRegistry {
    /// Register a static-only Web UI plugin discovered on disk.
    pub fn register_static(
        &self,
        name: &str,
        assets_dir: PathBuf,
        api_prefix: String,
    ) -> Result<(), String> {
        let mut map = self.extensions.write().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(name) {
            return Err(format!("web extension `{name}` is already registered"));
        }
        map.insert(
            name.to_owned(),
            RegisteredWebExtension {
                manifest: WebExtensionManifest {
                    name: name.to_owned(),
                    version: String::new(),
                    title: String::new(),
                    ui: format!("/extensions/{name}/index.html"),
                    assets_prefix: Some(format!("/extensions/{name}")),
                    api_prefix: Some(api_prefix.clone()),
                    capabilities: Vec::new(),
                },
                assets_dir,
                api_prefix,
                api_base_url: None,
                handler: None,
                user_data: 0,
                free_string: None,
            },
        );
        Ok(())
    }

    pub fn register(
        &self,
        manifest: WebExtensionManifest,
        handler: WebExtensionHandler,
        free_string: rpi_plugin_sdk::FreeStringFn,
        user_data: usize,
    ) -> Result<(), String> {
        let mut map = self.extensions.write().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(&manifest.name) {
            return Err(format!("web extension `{}` is already registered", manifest.name));
        }
        let api_prefix = manifest
            .api_prefix
            .clone()
            .unwrap_or_else(|| format!("/api/v1/extensions/{}", manifest.name));
        let api_base_url = manifest.api_prefix.clone();
        let assets_dir = manifest.assets_dir();
        map.insert(
            manifest.name.clone(),
            RegisteredWebExtension {
                manifest,
                assets_dir,
                api_prefix,
                api_base_url,
                handler: Some(handler),
                user_data,
                free_string: Some(free_string),
            },
        );
        Ok(())
    }

    pub fn unregister(&self, name: &str, user_data: usize) {
        let mut map = self.extensions.write().unwrap_or_else(|e| e.into_inner());
        if map.get(name).is_some_and(|e| e.user_data == user_data) {
            map.remove(name);
        }
    }

    pub fn list(&self) -> Vec<Value> {
        let map = self.extensions.read().unwrap_or_else(|e| e.into_inner());
        let mut entries: Vec<_> = map.values().collect();
        entries.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        entries
            .into_iter()
            .map(|entry| {
                json!({
                    "name": entry.manifest.name,
                    "version": entry.manifest.version,
                    "title": entry.manifest.title,
                    "ui": entry.manifest.ui,
                    "apiPrefix": entry.api_prefix,
                    "apiBaseUrl": entry.api_base_url,
                    "capabilities": entry.manifest.capabilities,
                })
            })
            .collect()
    }

    fn get(&self, name: &str) -> Option<RegisteredWebExtension> {
        self.extensions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
    }
}

pub fn routes<S>(registry: WebExtensionRegistry) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route("/api/v1/extensions", get(list_extensions))
        .route("/api/v1/extensions/{name}/health", get(health))
        .route("/api/v1/extensions/{name}/api/{*tail}", any(dispatch))
        .route("/extensions/{name}/{*file}", get(static_asset))
        .route("/extensions/{name}/index.html", get(static_index))
        .route("/extensions/{name}", get(static_index))
        .with_state(registry)
}

async fn list_extensions(State(registry): State<WebExtensionRegistry>) -> Json<Value> {
    Json(json!({"extensions": registry.list()}))
}

async fn health(
    State(registry): State<WebExtensionRegistry>,
    Path(name): Path<String>,
) -> axum::response::Response {
    match registry.get(&name) {
        Some(entry) => Json(json!({
            "ok": true,
            "name": entry.manifest.name,
            "version": entry.manifest.version,
            "apiPrefix": entry.api_prefix,
        }))
        .into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({"ok": false}))).into_response(),
    }
}

async fn dispatch(
    State(registry): State<WebExtensionRegistry>,
    Path((name, tail)): Path<(String, String)>,
    method: axum::http::Method,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let Some(entry) = registry.get(&name) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "extension not found"})),
        )
            .into_response();
    };
    let (Some(handler), Some(free_string)) = (entry.handler, entry.free_string) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"ok": false, "error": "extension has no API handler"})),
        )
            .into_response();
    };
    let path = format!("{}/{tail}", entry.api_prefix.trim_end_matches('/'));
    let raw_body = String::from_utf8_lossy(&body).into_owned();
    let reply = handler(
        rpi_plugin_sdk::StbStringRef::from_str(method.as_str()),
        rpi_plugin_sdk::StbStringRef::from_str(&path),
        rpi_plugin_sdk::StbStringRef::from_str(&raw_body),
        entry.user_data,
        free_string,
    );
    let text = rpi_plugin_sdk::stb_take!(reply, Some(free_string));
    let (status, parsed) = match serde_json::from_str::<Value>(&text) {
        Ok(value) => {
            let status = value
                .get("status")
                .and_then(Value::as_u64)
                .and_then(|code| u16::try_from(code).ok())
                .filter(|code| (200..=599).contains(code))
                .unwrap_or(200);
            (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), value)
        }
        Err(_) => (StatusCode::OK, json!({"ok": true, "text": text})),
    };
    (status, Json(parsed)).into_response()
}

async fn static_index(
    State(registry): State<WebExtensionRegistry>,
    Path(name): Path<String>,
) -> axum::response::Response {
    serve_asset(&registry, &name, "index.html").await
}

async fn static_asset(
    State(registry): State<WebExtensionRegistry>,
    Path((name, file)): Path<(String, String)>,
) -> axum::response::Response {
    serve_asset(&registry, &name, &file).await
}

async fn serve_asset(
    registry: &WebExtensionRegistry,
    name: &str,
    file: &str,
) -> axum::response::Response {
    let Some(entry) = registry.get(name) else {
        return (StatusCode::NOT_FOUND, "extension not found").into_response();
    };
    let relative = FsPath::new(file);
    if relative.is_absolute()
        || relative.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = entry.assets_dir.join(relative);
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("json") => "application/json; charset=utf-8",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_normalizes_camel_case_and_rejects_bad_names() {
        let m = WebExtensionManifest::from_abi_json(
            r#"{"name":"rpi-voice-input","version":"0.1.0","assetsPrefix":"/extensions/rpi-voice-input","apiPrefix":"/api/v1/extensions/rpi-voice-input"}"#,
        )
        .unwrap();
        assert_eq!(m.name, "rpi-voice-input");
        assert_eq!(
            m.api_prefix.as_deref(),
            Some("/api/v1/extensions/rpi-voice-input")
        );
        assert!(WebExtensionManifest::from_abi_json(r#"{"name":"../evil"}"#).is_err());
        assert!(WebExtensionManifest::from_abi_json(r#"{"name":""}"#).is_err());
    }

    #[test]
    fn static_registry_is_empty_by_default() {
        let registry = WebExtensionRegistry::default();
        assert!(registry.list().is_empty());
    }
}
