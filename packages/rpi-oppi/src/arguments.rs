//! Normalize model dialects before the host validates and authorizes a call.
use serde_json::{json, Value};

fn aliases(args: &mut Value, target: &str, names: &[&str]) {
    if let Some(map) = args.as_object_mut() {
        for name in names {
            if let Some(value) = map.remove(*name) {
                map.entry(target).or_insert(value);
            }
        }
    }
}

fn replacement(args: &mut Value) {
    aliases(args, "oldText", &["old_string", "old_str", "old"]);
    aliases(args, "newText", &["new_string", "new_str", "new"]);
}

pub(super) fn normalize(name: &str, mut args: Value) -> Result<Value, String> {
    if !args.is_object() || args.get("__rpi").is_some() {
        return Err(format!("{name} requires an object without host metadata"));
    }
    if name != "bash" {
        aliases(
            &mut args,
            "path",
            &["file_path", "filePath", "filename", "file", "absolute_path"],
        );
    }
    let (required, help): (&[&str], &str) = match name {
        "bash" => {
            aliases(&mut args, "command", &["cmd", "script"]);
            aliases(
                &mut args,
                "timeout",
                &["timeout_seconds", "timeoutSeconds", "timeout_sec"],
            );
            if args["timeout"].is_null() {
                args.as_object_mut().unwrap().remove("timeout");
            }
            if let Some(value) = args.get_mut("timeout") {
                let seconds = value.as_f64().or_else(|| value.as_str()?.parse().ok())
                    .filter(|x| x.is_finite() && *x > 0.0)
                    .ok_or("bash takes command (required string), timeout (optional positive seconds, maximum 86400), description (optional string)")?;
                *value = json!(seconds.min(86400.0));
            }
            (&["command"], "command (required string), timeout (optional seconds), description (optional string)")
        }
        "read" => {
            aliases(&mut args, "offset", &["start_line", "line"]);
            aliases(&mut args, "limit", &["lines", "max_lines"]);
            (&["path"], "path (required string), offset (optional first line, 1-based), limit (optional line count)")
        }
        "write" => {
            aliases(&mut args, "content", &["contents", "text", "data"]);
            (
                &["path", "content"],
                "path (required string), content (required string)",
            )
        }
        "edit" => {
            replacement(&mut args);
            if let Some(raw) = args["edits"].as_str() {
                args["edits"] = serde_json::from_str(raw)
                    .map_err(|_| "edit takes path and edits (array of {oldText,newText})")?;
            }
            if args["edits"].is_object() {
                let edit = args["edits"].take();
                args["edits"] = Value::Array(vec![edit]);
            }
            if args.get("oldText").is_some() || args.get("newText").is_some() {
                let map = args.as_object_mut().unwrap();
                let old = map.remove("oldText");
                let new = map.remove("newText");
                map.entry("edits")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .ok_or("edit takes path and edits (array of {oldText,newText})")?
                    .push(json!({"oldText":old,"newText":new}));
            }
            if let Some(edits) = args["edits"].as_array_mut() {
                for (index, edit) in edits.iter_mut().enumerate() {
                    replacement(edit);
                    if !edit["oldText"].is_string() || !edit["newText"].is_string() {
                        return Err(format!("edit takes path and edits. edits[{index}] requires oldText and newText strings"));
                    }
                }
            }
            (
                &["path", "edits"],
                "path (required string), edits (required array of {oldText,newText})",
            )
        }
        _ => return Err("Unknown tool".into()),
    };
    for key in required {
        if args[*key].is_null() {
            let unknown: Vec<_> = args
                .as_object()
                .unwrap()
                .keys()
                .filter(|k| {
                    !required.contains(&k.as_str())
                        && !matches!(
                            (name, k.as_str()),
                            ("bash", "description" | "timeout") | ("read", "offset" | "limit")
                        )
                })
                .take(5)
                .collect();
            return Err(format!("{name}: missing required argument {key}. Unexpected keys {unknown:?}. {name} takes {help}."));
        }
    }
    Ok(args)
}

rpi_plugin_sdk::string_handler! {
    pub(super) fn prepare(input, out, _data) {
        let Ok(event) = serde_json::from_str::<Value>(input) else {return 1};
        let Some(name) = event["toolName"].as_str() else {return 1};
        let response = match normalize(name, event["value"].clone()) {
            Ok(value) if value == event["value"] => json!({}),
            Ok(value) => json!({"action":"replace","value":value}),
            Err(reason) => json!({"action":"block","reason":reason}),
        };
        out.write(response.to_string());
        0
    }
}
