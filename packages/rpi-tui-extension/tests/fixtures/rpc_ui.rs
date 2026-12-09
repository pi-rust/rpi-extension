//! Native SDK fixture for the independent terminal UI bridge.

use std::sync::OnceLock;

use rpi_plugin_sdk::{PluginApi, RuntimeActionId, StbStringRef};
use serde_json::{json, Value};

// UiNotify was added to the host after the workspace SDK pin.
const UI_NOTIFY: u32 = 34;

static HOST: OnceLock<PluginApi> = OnceLock::new();

fn action(id: u32, args: Value) -> bool {
    let Some(api) = HOST.get() else {
        return false;
    };
    let (code, _) = rpi_plugin_sdk::call_action!(*api, id, &args.to_string());
    code == 0
}

rpi_plugin_sdk::string_handler! {
    fn ui_fixture(args_json, out, _user_data) {
        let envelope: Value = serde_json::from_str(&args_json.to_owned()).unwrap_or_default();
        let args = envelope["args"].as_str().unwrap_or_default();
        let value: Value = serde_json::from_str(args).unwrap_or_default();
        let response = match (args, value["action"].as_str()) {
            ("editor", _) => json!({"kind":"editor","title":"Fixture editor","initialText":"prefilled editor fixture"}),
            ("input", _) => json!({"kind":"input","title":"Fixture input"}),
            (_, Some("edit" | "input")) => json!({"kind":"message","text":format!("Fixture accepted {}", value["text"].as_str().unwrap_or_default())}),
            ("status-clear", _) => {
                if !action(RuntimeActionId::SetStatus as u32, json!({"key":"fixture-ui","value":""})) { return 1; }
                json!({"kind":"message","text":"Fixture footer cleared"})
            }
            _ => {
                if !action(RuntimeActionId::SetStatus as u32, json!({"key":"fixture-ui","value":"Fixture footer active"}))
                    || !action(UI_NOTIFY, json!({"message":"Fixture native notification"}))
                    || !action(RuntimeActionId::SetEditorText as u32, json!({"text":"tree fixture editor"}))
                    || !action(RuntimeActionId::SetEditorText as u32, json!({"text":"bridge","mode":"append","autoSendMs":1000}))
                {
                    return 1;
                }
                json!({"kind":"message","text":"Fixture applied editor actions"})
            }
        };
        if !out.is_available() { return 1; }
        out.write(response.to_string());
        0
    }
}

fn register(api: &PluginApi) -> i32 {
    let _ = HOST.set(*api);
    let Some(register) = api.register_command else {
        return 1;
    };
    register(
        StbStringRef::from_str("rpc_ui_fixture"),
        StbStringRef::from_str("Exercise native terminal UI actions"),
        ui_fixture,
    )
}

rpi_plugin_sdk::export_plugin!(register);
