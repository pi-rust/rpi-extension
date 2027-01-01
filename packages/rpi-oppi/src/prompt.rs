use serde_json::{json, Value};

// Only shorten the stock CLI preamble. Preserve custom system prompts, all
// appended instructions, host context, skills, and project-specific rules.
pub(super) fn compact(prompt: &str) -> Option<String> {
    if !prompt.starts_with(
        "You are an expert coding assistant operating inside rpi, a coding agent harness.",
    ) {
        return None;
    }
    let (_, rest) = prompt.split_once("\n\nAvailable tools:\n")?;
    let (rows, rest) = rest.split_once("\n\n")?;
    let tools = rows
        .lines()
        .map(|row| row.strip_prefix("- ")?.split_whitespace().next())
        .collect::<Option<Vec<_>>>()?;
    if tools.len() != 4
        || !["bash", "read", "edit", "write"]
            .iter()
            .all(|t| tools.contains(t))
    {
        return None;
    }
    let (stock, suffix) = rest.split_once("\n\nCurrent working directory: ")?;
    if !stock.starts_with("In addition to the tools above,")
        || !stock.ends_with("instead of fetching it again.")
    {
        return None;
    }
    let timeout = crate::shell::timeout();
    let limit = crate::shell::limit();
    Some(format!(
        r#"You are an autonomous coding agent. No one will answer questions. Complete the task, verify it, and summarize briefly in the user's language. Respect permissions and project instructions. Prefer the task's dates, paths, versions and data over assumptions.

Tools:
- bash runs a fresh shell each time. cd does not persist. Default timeout {timeout}s. Pass a longer timeout in seconds if needed. For services use nohup CMD > log 2>&1 & and check readiness. Output over {limit} characters keeps the start and end and links to the full log.
- read views text (offset/limit) or images.
- edit makes exact replacements. Batch non-overlapping changes to one file per call.
- write creates or overwrites a file.

Current working directory: {suffix}"#
    ))
}

rpi_plugin_sdk::string_handler! {
    pub(super) fn before_start(input, out, _data) {
        let Ok(event) = serde_json::from_str::<Value>(input) else {return 1};
        if let Some(prompt) = event["systemPrompt"].as_str().and_then(compact) {
            out.write(json!({"systemPrompt":prompt}).to_string());
        }
        0
    }
}
