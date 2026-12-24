//! Discover Web-capable plugins installed alongside rpi-web.
//!
//! The host ABI cannot register Web routes from a plugin loaded into an
//! unrelated `rpi --mode rpc` process, so the `--webserver` host looks for
//! sibling plugin assets installed under `~/.rpi/agent/extensions/web-assets/`.
//! Installing a Web plugin is what creates that directory; with none installed
//! this returns an empty registry and rpi-web behaves exactly as before.

use rpi_httpcore::WebExtensionRegistry;
use serde::Deserialize;
use std::path::PathBuf;

use crate::server::AppConfig;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginManifest {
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

fn agent_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RPI_AGENT_DIR") {
        return Some(PathBuf::from(dir));
    }
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE")
    } else {
        std::env::var_os("HOME")
    }?;
    Some(PathBuf::from(home).join(".rpi").join("agent"))
}

pub(crate) fn discover_web_extensions(_config: &AppConfig) -> WebExtensionRegistry {
    let registry = WebExtensionRegistry::default();
    let Some(root) = agent_dir().map(|dir| dir.join("extensions").join("web-assets")) else {
        return registry;
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return registry;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(dir.join("manifest.json")) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<PluginManifest>(&text) else {
            continue;
        };
        if manifest.name.is_empty()
            || manifest.name.len() > 64
            || !manifest
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            continue;
        }
        // The Web plugin owns its static UI; API calls are dispatched to the
        // host-side plugin cdylib by `rpi-voice-input`'s own HTTP handler.
        let api_prefix = manifest
            .api_prefix
            .unwrap_or_else(|| format!("/api/v1/extensions/{}", manifest.name));
        let _ = (manifest.version, manifest.title, manifest.ui, manifest.assets_prefix, manifest.capabilities);
        let _ = registry.register_static(
            &manifest.name,
            dir.join("ui"),
            api_prefix,
        );
    }
    registry
}
