//! Plugin registration and the versioned process-terminal export.

mod abi;
mod terminal;

use rpi_plugin_sdk::{PluginApi, StbStringRef};

fn register(api: &PluginApi) -> i32 {
    let Some(register_flag) = api.register_flag else {
        return 1;
    };
    register_flag(
        StbStringRef::from_str("tui"),
        StbStringRef::from_str("Use the native TUI with the extension's process terminal"),
    )
}

rpi_plugin_sdk::export_shared_plugin!(register);

// SAFETY: this unique symbol implements the host SDK's v1 process-terminal ABI.
#[allow(unsafe_code)]
#[no_mangle]
extern "C" fn rpi_plugin_process_terminal_v1() -> abi::DriverV1 {
    terminal::DRIVER
}
