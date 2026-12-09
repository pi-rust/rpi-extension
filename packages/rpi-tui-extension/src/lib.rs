//! Plugin registration and the process-terminal negotiation entry point.

mod abi;
mod terminal;

use rpi_plugin_sdk::{
    EventTag, PluginApi, RuntimeActionId, StablePluginEvent, StbStringRef, EVENT_HANDLER_ABORT,
};
use std::ffi::c_void;

extern "C" fn require_companion_host(_: StablePluginEvent, _: *mut c_void) -> i32 {
    rpi_plugin_sdk::guard_or(EVENT_HANDLER_ABORT, || {
        eprintln!("error: --tui requires an rpi host with process-terminal driver support");
        EVENT_HANDLER_ABORT
    })
}

fn register(api: &PluginApi) -> i32 {
    let Some(register_flag) = api.register_flag else {
        return 1;
    };
    if register_flag(
        StbStringRef::from_str("tui"),
        StbStringRef::from_str("Use the native TUI with the extension's process terminal"),
    ) != 0
    {
        return 1;
    }

    // Supporting hosts consume --tui as a native flag. Older hosts expose it
    // here as an unknown flag and would otherwise start their built-in TUI.
    let (status, body) =
        rpi_plugin_sdk::call_action!(api, RuntimeActionId::GetCliFlag, r#"{"name":"tui"}"#);
    if status == 0
        && serde_json::from_str::<serde_json::Value>(&body)
            .is_ok_and(|value| !value["value"].is_null())
    {
        let Some(handler) = api.register_event_handler else {
            return 1;
        };
        return handler(
            EventTag::BeforeTuiStart,
            require_companion_host,
            std::ptr::null_mut(),
        );
    }
    0
}

rpi_plugin_sdk::export_shared_plugin!(register);

// SAFETY: this symbol implements the host SDK's process-terminal entry point.
#[allow(unsafe_code)]
#[no_mangle]
extern "C" fn rpi_plugin_process_terminal(version: u32) -> *const c_void {
    match version {
        abi::ABI_V1 => std::ptr::from_ref(&terminal::DRIVER_V1).cast(),
        _ => std::ptr::null(),
    }
}
