//! Adapts the pinned native process terminal to the extension ABI.

#![allow(unsafe_code)]

use std::{
    ffi::c_void,
    io, ptr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use crossterm::{event, terminal as console};
use rpi_plugin_sdk::{callbacks::free_string, guard_or, StbString, StbStringRef};
use rpi_tui::{ProcessTerminal, Terminal};

use crate::abi::{self as op, DriverV1};

pub(crate) static DRIVER_V1: DriverV1 = DriverV1 {
    create,
    destroy,
    call,
    free_string,
};

struct Driver {
    terminal: ProcessTerminal,
    needs_restore: AtomicBool,
}

impl Driver {
    fn new() -> Self {
        Self {
            terminal: ProcessTerminal::new(),
            needs_restore: AtomicBool::new(false),
        }
    }

    fn stop(&self) {
        if self.needs_restore.load(Ordering::Relaxed) {
            self.terminal.stop();
            self.needs_restore.store(false, Ordering::Relaxed);
        }
    }

    fn dispatch(&self, operation: u32, text: &str, first: u32, second: u32) -> io::Result<String> {
        let terminal = &self.terminal;
        match operation {
            op::INFO => {
                let info = terminal.info();
                return json([
                    info.columns,
                    info.rows,
                    usize::from(info.supports_true_color),
                    usize::from(info.supports_mouse),
                    usize::from(info.supports_kitty_keyboard),
                ]);
            }
            op::WRITE => terminal.write(text),
            op::WRITE_AND_FLUSH => terminal.write_and_flush(text)?,
            op::HIDE_CURSOR => terminal.hide_cursor(),
            op::SHOW_CURSOR => terminal.show_cursor(),
            op::MOVE_CURSOR => terminal.move_cursor(first as usize, second as usize),
            op::CLEAR_SCREEN => terminal.clear_screen(),
            op::SET_TITLE => terminal.set_title(text),
            op::ENABLE_MOUSE => terminal.enable_mouse(),
            op::DISABLE_MOUSE => terminal.disable_mouse(),
            op::ENTER_RAW_MODE => {
                self.needs_restore.store(true, Ordering::Relaxed);
                terminal.enter_raw_mode();
            }
            op::EXIT_RAW_MODE => terminal.exit_raw_mode(),
            op::REFRESH_SIZE => terminal.refresh_size(),
            op::WINDOW_SIZE => {
                return json(
                    terminal
                        .window_size()
                        .map(|size| [size.columns, size.rows, size.width, size.height]),
                );
            }
            op::STOP => self.stop(),
            op::IS_TTY => return json(terminal.is_tty()),
            op::SET_PROGRESS => terminal.set_progress(first != 0),
            op::FLUSH => terminal.flush(),
            op::READ => {
                let input = if event::poll(Duration::from_millis(u64::from(first)))? {
                    Some(event::read()?)
                } else {
                    None
                };
                return json(input);
            }
            op::IS_RAW_MODE => return json(console::is_raw_mode_enabled()?),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "unknown terminal operation",
                ))
            }
        }
        Ok(String::new())
    }
}

fn json(value: impl serde::Serialize) -> io::Result<String> {
    serde_json::to_string(&value).map_err(io::Error::other)
}

#[cfg(unix)]
fn retain_signal_handler_image() -> bool {
    static RETAINED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RETAINED.get_or_init(|| {
        let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
        // SAFETY: the address is from this loaded image. This call initializes
        // `info` on success, and the library name lives through the next call.
        unsafe {
            if libc::dladdr(create as *const c_void, info.as_mut_ptr()) == 0 {
                return false;
            }
            let name = info.assume_init().dli_fname;
            // Crossterm's Unix event reader registers a process-global
            // SIGWINCH handler. Keep one OS reference to its code for the
            // process lifetime. Driver state and raw mode still have owners.
            !name.is_null() && !libc::dlopen(name, libc::RTLD_NOW | libc::RTLD_NOLOAD).is_null()
        }
    })
}

extern "C" fn create() -> *mut c_void {
    guard_or(ptr::null_mut(), || {
        #[cfg(unix)]
        if !retain_signal_handler_image() {
            return ptr::null_mut();
        }
        Box::into_raw(Box::new(Driver::new())).cast()
    })
}

extern "C" fn destroy(handle: *mut c_void) {
    guard_or((), || {
        if !handle.is_null() {
            // SAFETY: the host transfers the unique live handle from create
            // after ending all calls. This is its only owning pointer.
            let driver = unsafe { Box::from_raw(handle.cast::<Driver>()) };
            driver.stop();
        }
    });
}

extern "C" fn call(
    handle: *mut c_void,
    operation: u32,
    text: StbStringRef,
    first: u32,
    second: u32,
    out: *mut StbString,
) -> i32 {
    guard_or(1, || {
        if handle.is_null() || out.is_null() {
            return 1;
        }
        // SAFETY: the host borrows a live, thread-safe driver and UTF-8 input
        // for this call and supplies an exclusive, initialized output slot.
        let result = unsafe {
            (&*handle.cast::<Driver>()).dispatch(operation, text.as_str(), first, second)
        };
        let (status, output) = match result {
            Ok(output) => (0, output),
            Err(error) => (1, error.to_string()),
        };
        if !output.is_empty() {
            // SAFETY: the host owns the slot and reclaims the returned string
            // through the vtable's free_string callback.
            unsafe { out.write(StbString::from_string(output)) };
        }
        status
    })
}
