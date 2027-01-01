//! Only full mode registers tools. Each handle owns and joins one cancellable worker.
use rpi_plugin_sdk::{
    handles::ToolHandles, FreeStringFn, PluginApi, StableToolSchema, StbString, StbStringRef,
    StepHandle, StepResult, ToolPartialCb,
};
use rpi_tools::{ExecutionToolContext, OsExecutionEnv};
use serde_json::{json, Value};
use std::{
    ffi::c_void,
    path::Path,
    sync::{Arc, Mutex, Weak},
    thread,
};
use tokio_util::sync::CancellationToken;

struct Call {
    cancel: CancellationToken,
    worker: Option<thread::JoinHandle<Result<String, String>>>,
}
static CALLS: ToolHandles<Call> = ToolHandles::new();

// Concurrent edits in one directory share rpi-tools' canonical path mutation queue.
fn environment(cwd: &Path) -> Arc<OsExecutionEnv> {
    static ACTIVE: Mutex<Vec<Weak<OsExecutionEnv>>> = Mutex::new(Vec::new());
    use rpi_tools::FileSystem;
    let mut list = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|item| item.strong_count() != 0);
    if let Some(found) = list
        .iter()
        .filter_map(Weak::upgrade)
        .find(|env| env.cwd() == cwd)
    {
        return found;
    }
    let env = Arc::new(OsExecutionEnv::with_cwd(cwd.into()));
    list.push(Arc::downgrade(&env));
    env
}

pub(super) fn run(
    name: &str,
    id: &str,
    raw: &str,
    cancel: CancellationToken,
) -> Result<String, String> {
    let mut args: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let host = args
        .as_object_mut()
        .and_then(|args| args.remove("__rpi"))
        .ok_or("Missing tool context")?;
    if host.get("agentId").is_some() {
        return Err("Oppi full mode requires a local CLI session".into());
    }
    let cwd = Path::new(
        host["cwd"]
            .as_str()
            .ok_or("Missing host working directory")?,
    );
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err("Invalid host working directory".into());
    }
    if name == "bash" {
        return crate::shell::run(cwd, &args, &cancel);
    }
    let env = environment(cwd);
    let ctx = ExecutionToolContext::new(env.clone(), Some(env));
    let tool = match name {
        "read" => rpi_tools::create_read_tool(
            &ctx,
            Some(rpi_tools::ReadToolOptions {
                image_processor: Some(Arc::new(rpi_tools::image_processing::InlineImageProcessor)),
                ..Default::default()
            }),
        ),
        "edit" => rpi_tools::create_edit_tool(&ctx),
        "write" => rpi_tools::create_write_tool(&ctx),
        _ => return Err("Unknown tool".into()),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let result = runtime
        .block_on(tool.execute(id, args, cancel, Arc::new(|_| {})))
        .map_err(|e| e.to_string())?;
    serde_json::to_string(&result).map_err(|e| e.to_string())
}

fn start(
    name: &'static str,
    id: StbStringRef,
    params: StbString,
    free: Option<FreeStringFn>,
) -> StepHandle {
    rpi_plugin_sdk::guard_or(std::ptr::null_mut(), || {
        let id = rpi_plugin_sdk::stb_text!(id).to_string();
        let raw = rpi_plugin_sdk::stb_take!(params, free);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let worker = thread::Builder::new()
            .name(format!("oppi-{name}"))
            .spawn(move || run(name, &id, &raw, token));
        match worker {
            Ok(worker) => CALLS.insert(Call {
                cancel,
                worker: Some(worker),
            }),
            Err(_) => std::ptr::null_mut(),
        }
    })
}

extern "C" fn poll(h: StepHandle, _: Option<ToolPartialCb>, _: *mut c_void) -> StepResult {
    let Some(state) = CALLS.get(h) else {
        return StepResult::err(StbString::from_string("Unknown tool call".into()));
    };
    let mut call = state.lock();
    let Some(worker) = call.worker.as_ref() else {
        return StepResult::err(StbString::from_string("Tool call already completed".into()));
    };
    if !worker.is_finished() {
        return StepResult::pending(StbString::empty());
    }
    match call.worker.take().unwrap().join() {
        Ok(Ok(payload)) => StepResult::done(StbString::from_string(payload)),
        Ok(Err(e)) => StepResult::err(StbString::from_string(e)),
        Err(_) => StepResult::err(StbString::from_string("Oppi worker failed".into())),
    }
}
extern "C" fn cancel(h: StepHandle) {
    if let Some(state) = CALLS.get(h) {
        state.lock().cancel.cancel();
    }
}
extern "C" fn destroy(h: StepHandle) {
    if let Some(state) = CALLS.remove(h) {
        let mut call = state.lock();
        call.cancel.cancel();
        if let Some(worker) = call.worker.take() {
            let _ = worker.join();
        }
    }
}

fn schema(name: &str) -> StableToolSchema {
    let path = json!({"type":"string","minLength":1});
    let (description,parameters) = match name {
        "bash" => (format!("Run Bash in a fresh shell. Default {}s, maximum 86400s. Long output (>{} chars) keeps both ends and links to a saved log. Verify background services after timeouts.",crate::shell::timeout(),crate::shell::limit()),
            json!({"type":"object","x-rpi-result-envelope":1,"required":["command"],"properties":{"command":{"type":"string"},"timeout":{"type":"number","description":"Seconds"},"description":{"type":"string","description":"Short purpose"}}})),
        "read" => ("Read text (2000 lines or 50 KB). Use 1-based offset and line limit to continue. Images include their path.".to_string(),json!({"type":"object","required":["path"],"properties":{"path":path,"offset":{"type":"integer","minimum":1},"limit":{"type":"integer","minimum":0}}})),
        "edit" => ("Replace unique, non-overlapping exact text in one original file. Batch edits in one call. Returns a diff preview.".to_string(),json!({"type":"object","required":["path","edits"],"properties":{"path":path,"edits":{"type":"array","minItems":1,"items":{"type":"object","properties":{"oldText":{"type":"string"},"newText":{"type":"string"}},"required":["oldText","newText"]}}}})),
        _ => ("Create or overwrite a UTF-8 file and create parent directories. Returns line and byte counts.".to_string(),json!({"type":"object","required":["path","content"],"properties":{"path":path,"content":{"type":"string"}}})),
    };
    StableToolSchema {
        name: StbString::from_string(name.into()),
        description: StbString::from_string(description),
        parameters: StbString::from_string(parameters.to_string()),
    }
}

pub(super) const SNIPPETS: [(&str, &str); 4] = [
    ("read", "Read text or named images"),
    ("edit", "Batch exact replacements and preview the diff"),
    ("write", "Create or overwrite a file"),
    ("bash", "Run Bash commands"),
];

pub(super) fn register(api: &PluginApi) -> i32 {
    let (Some(register), Some(before)) = (api.register_tool, api.register_before_agent_start)
    else {
        return 1;
    };
    let rc = rpi_plugin_sdk::register_prepare_arguments(
        api,
        crate::arguments::prepare,
        std::ptr::null_mut(),
    );
    if rc != 0 {
        return rc;
    }
    let rc = before(
        crate::prompt::before_start,
        rpi_plugin_sdk::callbacks::free_string,
        std::ptr::null_mut(),
    );
    if rc != 0 {
        return rc;
    }
    macro_rules! add {
        ($index:literal) => {{
            extern "C" fn execute(
                id: StbStringRef,
                params: StbString,
                free: Option<FreeStringFn>,
            ) -> StepHandle {
                start(SNIPPETS[$index].0, id, params, free)
            }
            let (name, snippet) = SNIPPETS[$index];
            let rc = register(
                &schema(name),
                execute,
                poll,
                cancel,
                destroy,
                rpi_plugin_sdk::callbacks::free_string,
            );
            if rc != 0 {
                return rc;
            }
            let Some(prompt) = api.register_tool_prompt else {return 1};
            let info = json!({"promptSnippet":snippet}).to_string();
            let rc = prompt(StbStringRef::from_str(name), StbStringRef::from_str(&info));
            if rc != 0 {return rc;}
        }};
    }
    add!(0);
    add!(1);
    add!(2);
    add!(3);
    0
}
