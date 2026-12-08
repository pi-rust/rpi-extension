//! rpi-tui — a cdylib TUI backend that reproduces the native
//! `rpi-cli` interactive TUI 1:1, loaded as a plugin extension.
//!
//! The host (`rpi-cli`) loads this cdylib via `libloading` when the user
//! passes `--tui-backend rpi-tui`. The plugin exports three symbols:
//!
//! - `rpi_plugin_register` — registers the TUI backend with the host.
//! - `tui_start` — starts a TUI session (blocks until the user quits).
//! - `tui_destroy` — cleans up the TUI session handle.
//!
//! All harness interaction happens through the host-provided callback
//! vtable (`HostTuiCallbacks`), which the plugin calls from its blocking
//! thread. Events flow through the existing event-handler system.

#![allow(unsafe_code)]

use std::ffi::c_void;

use rpi_plugin_sdk::{HostTuiCallbacks, TuiDestroyFn, TuiStartFn};

pub mod session;

/// Plugin entrypoint: register the TUI backend with the host.
#[no_mangle]
pub extern "C" fn rpi_plugin_register(api: &rpi_plugin_sdk::PluginApi) -> i32 {
    rpi_plugin_sdk::guard_or(-1, || {
        rpi_plugin_sdk::register_tui_backend(api, tui_start, tui_destroy, std::ptr::null_mut())
    })
}

/// Start a TUI session. Called by the host on a blocking thread.
#[no_mangle]
pub extern "C" fn tui_start(
    callbacks: *const HostTuiCallbacks,
    _user_data: *mut c_void,
    out_handle: *mut *mut c_void,
) -> i32 {
    rpi_plugin_sdk::guard_or(1, || {
        if callbacks.is_null() || out_handle.is_null() {
            return 1;
        }
        let callbacks = unsafe { &*callbacks };
        let session = match session::TuiSession::new(callbacks) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("TUI session init failed: {e}");
                return 1;
            }
        };
        let code = session.run();
        unsafe { *out_handle = std::ptr::null_mut() };
        code
    })
}

/// Destroy a TUI session handle.
#[no_mangle]
pub extern "C" fn tui_destroy(_handle: *mut c_void) -> i32 {
    0
}
