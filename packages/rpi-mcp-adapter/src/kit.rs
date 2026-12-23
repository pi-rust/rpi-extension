//! Nonblocking tool ABI bridge. Workers are cancelled and joined before destroy.
use crate::control::Control;
use rpi_plugin_sdk::handles::ToolHandles;
use rpi_plugin_sdk::{StbString, StepHandle, StepResult, ToolPartialCb};
use serde_json::{json, Value};
use std::ffi::c_void;
use std::sync::{
    mpsc::{self, Receiver},
    Arc, Mutex, Weak,
};
use std::thread::JoinHandle;

struct State {
    receiver: Receiver<Result<Value, String>>,
    completed: bool,
}
static HANDLES: ToolHandles<Drive> = ToolHandles::new();

struct Drive {
    worker: Arc<Worker>,
    state: Mutex<State>,
}

struct Worker {
    control: Control,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Worker {
    fn join(&self) {
        if let Some(thread) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
pub(crate) struct Workers(Mutex<WorkerSet>);

#[derive(Default)]
struct WorkerSet {
    stopping: bool,
    live: Vec<Weak<Worker>>,
}

impl Workers {
    pub(crate) fn is_stopping(&self) -> bool {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).stopping
    }

    pub(crate) fn stop(&self) {
        let mut set = self.0.lock().unwrap_or_else(|p| p.into_inner());
        set.stopping = true;
        for worker in set.live.iter().filter_map(Weak::upgrade) {
            worker.control.cancel();
        }
    }

    pub(crate) fn join(&self) {
        let mut set = self.0.lock().unwrap_or_else(|p| p.into_inner());
        for worker in set.live.drain(..).filter_map(|worker| worker.upgrade()) {
            worker.join();
        }
    }
}

/// Treat blank optional selectors as omitted before checking for conflicts.
/// Only `offset`, `retainSchemaTurns` and `protocolVersion` also treat zero as omission.
pub(crate) fn drop_blank_optionals(mut params: Value) -> Value {
    if let Some(map) = params.as_object_mut() {
        if let Some(items) = map.get_mut("tools").and_then(Value::as_array_mut) {
            items.retain(|item| !item.as_str().is_some_and(|s| s.trim().is_empty()));
        }
        map.retain(|key, value| {
            // Remote arguments and other non-selector fields are not normalized.
            !matches!(
                key.as_str(),
                "url"
                    | "configPath"
                    | "server"
                    | "tool"
                    | "uri"
                    | "tools"
                    | "offset"
                    | "retainSchemaTurns"
                    | "protocolVersion"
            ) || !(value.is_null()
                || value.as_str().is_some_and(|s| s.trim().is_empty())
                || value.as_array().is_some_and(Vec::is_empty)
                || (matches!(
                    key.as_str(),
                    "offset" | "retainSchemaTurns" | "protocolVersion"
                ) && value.as_u64() == Some(0)))
        });
    }
    params
}

pub fn execute(
    text: String,
    workers: &Workers,
    normalize: fn(Value) -> Value,
    builder: impl FnOnce(&Value, &Control) -> Result<Value, String> + Send + 'static,
) -> StepHandle {
    let mut set = workers.0.lock().unwrap_or_else(|p| p.into_inner());
    if set.stopping {
        return std::ptr::null_mut();
    }
    let control = Control::default();
    let worker_control = control.clone();
    let (sender, receiver) = mpsc::sync_channel(1);
    let Ok(thread) = std::thread::Builder::new().spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            worker_control.check()?;
            let params: Value = serde_json::from_str(&text)
                .map_err(|e| format!("invalid MCP tool parameters: {e}"))?;
            if !params.is_object() {
                return Err("MCP tool parameters must be an object".into());
            }
            let params = normalize(params);
            builder(&params, &worker_control)
        }))
        .unwrap_or_else(|_| Err("MCP worker panicked".into()));
        let _ = sender.send(result);
    }) else {
        return std::ptr::null_mut();
    };
    let worker = Arc::new(Worker {
        control,
        thread: Mutex::new(Some(thread)),
    });
    set.live.retain(|worker| worker.strong_count() != 0);
    set.live.push(Arc::downgrade(&worker));
    HANDLES.insert(Drive {
        worker,
        state: Mutex::new(State {
            receiver,
            completed: false,
        }),
    })
}

pub fn poll(handle: StepHandle, _: Option<ToolPartialCb>, _: *mut c_void) -> StepResult {
    if handle.is_null() {
        return StepResult::err(StbString::from_string("null MCP tool handle".into()));
    }
    let Some(entry) = HANDLES.get(handle) else {
        return StepResult::err(StbString::from_string(
            "invalid or destroyed tool handle".into(),
        ));
    };
    let drive = entry.lock();
    let mut state = match drive.state.lock() {
        Ok(state) => state,
        Err(_) => return StepResult::err(StbString::from_string("MCP tool state poisoned".into())),
    };
    if state.completed {
        return StepResult::err(StbString::from_string(
            "MCP tool polled after completion".into(),
        ));
    }
    match state.receiver.try_recv() {
        Ok(result) => {
            state.completed = true;
            // The worker only has sender destruction left; joining belongs in destroy,
            // not poll, whose ABI contract is nonblocking.
            match result {
                Ok(value) => StepResult::done(StbString::from_string(value.to_string())),
                Err(error) => StepResult::err(StbString::from_string(error)),
            }
        }
        Err(mpsc::TryRecvError::Empty) => StepResult::pending(StbString::empty()),
        Err(mpsc::TryRecvError::Disconnected) => {
            state.completed = true;
            StepResult::err(StbString::from_string("MCP worker disconnected".into()))
        }
    }
}
pub fn cancel(handle: StepHandle) {
    if let Some(entry) = HANDLES.get(handle) {
        entry.cancel();
        entry.lock().worker.control.cancel();
    }
}
pub fn destroy(handle: StepHandle) {
    if let Some(entry) = HANDLES.remove(handle) {
        let drive = entry.lock();
        drive.worker.control.cancel();
        drive.worker.join();
    }
}
pub fn text_result(text: impl Into<String>) -> Value {
    json!({"content":[{"type":"text","text":text.into()}]})
}
pub fn schema(name: &str, description: &str, parameters: &str) -> rpi_plugin_sdk::StableToolSchema {
    rpi_plugin_sdk::StableToolSchema {
        name: StbString::from_string(name.into()),
        description: StbString::from_string(description.into()),
        parameters: StbString::from_string(parameters.into()),
    }
}
pub use rpi_plugin_sdk::callbacks::free_string as plugin_free_string;
pub fn string_param(params: &Value, name: &str) -> Result<String, String> {
    params
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("missing string parameter `{name}`"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn placeholder_arguments_are_treated_as_omitted() {
        use serde_json::json;
        // A config-only listing can arrive with blank target selectors.
        let sent = json!({"detail":"full","url":"","configPath":"","server":"","action":"list",
            "timeoutSeconds":15,"tools":["list"],"offset":0,"probe":false,"retainSchemaTurns":0});
        assert_eq!(
            super::drop_blank_optionals(sent),
            json!({"detail":"full","action":"list","timeoutSeconds":15,"tools":["list"],"probe":false})
        );
        // Explicit selectors are never removed, so the dispatcher can reject a bad combination.
        let explicit = json!({"tools":["search"]});
        assert_eq!(super::drop_blank_optionals(explicit.clone()), explicit);
        // Keep nonblank selectors and empty values nested in remote arguments.
        let call = json!({"server":"fixture","url":"","tool":"lookup","arguments":{"empty":["",null,[]]},"tools":["a"],"offset":2});
        // mcp_request payloads are passed through untouched.
        let raw = json!({"url":"http://x/mcp","method":"m","params":["", "a", " "],"id":""});
        assert_eq!(super::drop_blank_optionals(raw.clone()), raw);
        let listing = json!({"detail":"full","url":[],"configPath":null,"server":"fixture","action":"list",
            "timeoutSeconds":15,"tools":[" "],"offset":0,"probe":false,"retainSchemaTurns":0});
        assert_eq!(
            super::drop_blank_optionals(listing),
            json!({"detail":"full","server":"fixture","action":"list","timeoutSeconds":15,"probe":false})
        );
        assert_eq!(
            super::drop_blank_optionals(call),
            json!({"server":"fixture","tool":"lookup","arguments":{"empty":["",null,[]]},"tools":["a"],"offset":2})
        );
    }

    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn poll_is_nonblocking_and_cancel_joins_worker() {
        fn wait(_: &Value, control: &Control) -> Result<Value, String> {
            loop {
                control.check()?;
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let handle = execute(
            "{}".into(),
            &Workers::default(),
            std::convert::identity,
            wait,
        );
        let start = Instant::now();
        let result = poll(handle, None, std::ptr::null_mut());
        assert_eq!(result.tag, rpi_plugin_sdk::StepResultTag::Pending);
        assert!(start.elapsed() < Duration::from_millis(100));
        cancel(handle);
        loop {
            let result = poll(handle, None, std::ptr::null_mut());
            if result.tag == rpi_plugin_sdk::StepResultTag::Err {
                let rpi_plugin_sdk::callbacks::Step::Err(error) =
                    rpi_plugin_sdk::take_step!(result)
                else {
                    unreachable!()
                };
                assert!(error.contains("cancelled"));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
        }
        destroy(handle);
    }
}
