//! Tool previews and opt-in local tools with owner-scoped argument preparation.
#![forbid(unsafe_code)]

mod arguments;
#[cfg(unix)]
mod bash;
mod output;
mod prompt;
mod shell;
#[cfg(test)]
mod tests;
mod tools;

use serde_json::Value;

fn transform(mut event: Value) -> Option<Value> {
    let error = event["isError"].as_bool()?;
    let details = &event["details"];
    if details.get("blocked").is_some() {
        return None;
    }
    let blocks = event["content"].as_array()?;
    let first = blocks.first()?;
    if first["type"] != "text" {
        return None;
    }
    let text = first["text"].as_str()?;
    let updated = match event["toolName"].as_str()? {
        "edit" if !error && blocks.len() == 1 => {
            let diff = details["diff"].as_str()?;
            if diff.is_empty()
                || !text.starts_with("Successfully replaced ")
                || text.contains("\n\nDiff:\n")
            {
                return None;
            }
            let mut preview: String = diff.chars().take(3000).collect();
            if preview.len() < diff.len() {
                preview.push_str("\n[Diff truncated. Read the file for more context.]");
            }
            format!("{text}\n\nDiff:\n{preview}")
        }
        "read" if !error && blocks.len() == 2 && blocks[1]["type"] == "image" => {
            let path = event["input"]["path"].as_str()?;
            let label = text.strip_prefix("Read image file [image/")?;
            if path.is_empty() || path.len() > 4096 {
                return None;
            }
            format!(
                "Read image file {} [image/{label}",
                serde_json::to_string(path).ok()?
            )
        }
        "write" if !error && text.starts_with("Successfully wrote to ") && blocks.len() == 1 => {
            let content = event["input"]["content"].as_str()?;
            let lines = content.lines().count();
            let path = event["input"]["path"].as_str()?;
            format!(
                "Wrote {} ({lines} lines, {} bytes).",
                serde_json::to_string(path).ok()?,
                content.len()
            )
        }
        #[cfg(unix)]
        "bash" if blocks.len() == 1 => bash::preview(&std::env::temp_dir(), text, details, error)?,
        _ => return None,
    };
    event["content"][0]["text"] = Value::String(updated);
    let mut patch = Value::Object(Default::default());
    patch["content"] = event["content"].take();
    Some(patch)
}

rpi_plugin_sdk::string_handler! {
    fn on_result(input, out, _data) {
        if let Some(patch) = serde_json::from_str(input).ok().and_then(transform) {
            out.write(patch.to_string());
        }
        0
    }
}

fn register(api: &rpi_plugin_sdk::PluginApi) -> i32 {
    match std::env::var("OPPI_MODE").as_deref() {
        Ok("full") => {
            let rc = tools::register(api);
            if rc != 0 {
                return rc;
            }
        }
        Ok("preview") | Err(std::env::VarError::NotPresent) => (),
        _ => return 1,
    }
    rpi_plugin_sdk::register_tool_result(api, on_result, std::ptr::null_mut())
}

rpi_plugin_sdk::export_shared_plugin!(register);
