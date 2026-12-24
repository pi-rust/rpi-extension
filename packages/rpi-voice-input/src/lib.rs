//! rpi-voice-input — Web voice dictation & prompt polish extension.
//!
//! Host-side companion for the `rpi-voice-input` Web UI plugin. It owns the
//! configured STT / polish endpoints and credentials so they never have to be
//! typed into a browser. The browser side records audio and posts it to
//! `/api/v1/extensions/rpi-voice-input/api/...`, which rpi-web dispatches here.
//!
//! Both STT and polish accept custom OpenAI-compatible endpoints (Qwen /
//! DashScope, OpenAI, DeepSeek, Groq, local whisper.cpp / faster-whisper, ...).

#![forbid(unsafe_code)]

mod config;
mod provider;

use rpi_plugin_sdk::{
    EventTag, FreeStringFn, PluginApi, StablePluginEvent, StbString, StbStringRef,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::config::Config;

const EXTENSION_NAME: &str = "rpi-voice-input";
const EXTENSION_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy)]
struct Host(PluginApi);

impl Host {
    fn action(self, id: rpi_plugin_sdk::RuntimeActionId, args: Value) -> Option<Value> {
        let (code, body) = rpi_plugin_sdk::call_action!(self.0, id, &args.to_string());
        if code == 0 {
            serde_json::from_str(&body).ok()
        } else {
            None
        }
    }

    fn notify(self, message: &str, notify_type: &str) {
        let _ = self.action(
            rpi_plugin_sdk::RuntimeActionId::UiNotify,
            json!({"message": message, "notifyType": notify_type}),
        );
    }
}

struct Owner {
    #[allow(dead_code)]
    token: usize,
    #[allow(dead_code)]
    host: Host,
    config: Mutex<Config>,
    stopping: AtomicBool,
}

static OWNERS: std::sync::LazyLock<Mutex<HashMap<usize, Arc<Owner>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(1);

fn owner_from(data: *mut c_void) -> Option<Arc<Owner>> {
    OWNERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(data as usize))
        .cloned()
        .filter(|owner| !owner.stopping.load(Ordering::Acquire))
}

fn manifest() -> Value {
    json!({
        "name": EXTENSION_NAME,
        "version": EXTENSION_VERSION,
        "title": "Voice Input",
        "ui": format!("/extensions/{EXTENSION_NAME}/index.html"),
        "assetsPrefix": format!("/extensions/{EXTENSION_NAME}"),
        "apiPrefix": format!("/api/v1/extensions/{EXTENSION_NAME}"),
        "capabilities": ["stt", "polish", "config"]
    })
}

extern "C" fn handle_web_request(
    method: StbStringRef,
    path: StbStringRef,
    body: StbStringRef,
    user_data: *mut c_void,
    _free_string: FreeStringFn,
) -> StbString {
    let method = rpi_plugin_sdk::stb_text!(method).to_owned();
    let path = rpi_plugin_sdk::stb_text!(path).to_owned();
    let body = rpi_plugin_sdk::stb_text!(body).to_owned();
    let response = match owner_from(user_data) {
        Some(owner) => provider::dispatch(&owner, &method, &path, &body),
        None => json!({"ok": false, "error": "extension is not active", "status": 503}),
    };
    StbString::from_string(response.to_string())
}

extern "C" fn begin(user_data: *mut c_void) {
    if let Some(owner) = OWNERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(user_data as usize))
        .cloned()
    {
        owner.stopping.store(true, Ordering::Release);
    }
}

extern "C" fn finish(user_data: *mut c_void) -> i32 {
    OWNERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(user_data as usize));
    0
}

extern "C" fn session_shutdown(_: StablePluginEvent, user_data: *mut c_void) -> i32 {
    begin(user_data);
    0
}

rpi_plugin_sdk::string_handler! {
fn voice_input_command(_args_json, out, _user_data) {
    let cfg = Config::load();
    out.write(json!({
        "name": EXTENSION_NAME,
        "version": EXTENSION_VERSION,
        "stt": cfg.public()["stt"],
        "polish": cfg.public()["polish"],
        "configPath": cfg.path_display(),
        "webUi": manifest()["ui"],
        "hint": "Hold Space in rpi Web to dictate; click the polish button to tidy the prompt."
    }).to_string());
    0
}
}

fn register_plugin(api: &PluginApi) -> i32 {
    if api.abi_version != rpi_plugin_sdk::RPI_PLUGIN_ABI_VERSION_UNIFIED {
        return -1;
    }
    let Some(lifecycle) = api.register_plugin_lifecycle else {
        return 0;
    };

    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    let owner = Arc::new(Owner {
        token,
        host: Host(*api),
        config: Mutex::new(Config::load()),
        stopping: AtomicBool::new(false),
    });
    {
        let mut owners = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
        if owners.insert(token, owner.clone()).is_some() {
            return 1;
        }
    }
    let rc = lifecycle(begin, finish, token as *mut c_void);
    if rc != 0 {
        OWNERS.lock().unwrap_or_else(|e| e.into_inner()).remove(&token);
        return rc;
    }

    let manifest_json = manifest().to_string();
    let rc = rpi_plugin_sdk::web_extension::register_web_extension(
        api,
        StbStringRef::from_str(&manifest_json),
        handle_web_request,
        token as *mut c_void,
    );
    if rc != 0 {
        begin(token as *mut c_void);
        let _ = finish(token as *mut c_void);
        return 0;
    }
    if let Some(register_event_handler) = api.register_event_handler {
        let _ = register_event_handler(
            EventTag::SessionShutdown,
            session_shutdown,
            token as *mut c_void,
        );
    }
    if let Some(register_command) = api.register_command {
        let _ = register_command(
            StbStringRef::from_str("voice-input"),
            StbStringRef::from_str("Show rpi-voice-input configuration and Web UI status"),
            voice_input_command,
        );
    }
    let _ = owner.host.notify("rpi-voice-input ready", "info");
    0
}

rpi_plugin_sdk::export_shared_plugin!(register_plugin);
