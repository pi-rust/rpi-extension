use serde_json::{json, Value};

// Match both native reasoning-replay variants exactly. A partial match can
// silently discard policy text inserted by the user or an earlier plugin.
const INTRO: &str = "You are an expert coding assistant operating inside rpi, a coding agent harness. You help users by reading files, executing commands, editing code, and writing new files.\n\nAvailable tools:\n";
const GUIDELINES: &str = "In addition to the tools above, you may have access to other custom tools depending on the project.

Guidelines:
- Reply in the same language as the user's latest message (the conversation's language when
  that message is too short to tell), unless the user asks for another.
- Be concise in your responses
- Show file paths clearly when working with files
- Prefer the smallest change that solves the problem\n";
const STATE: [&str; 2] = [
    "- Your reasoning is carried back to you on the next turn: do not re-derive it or restate
  the plan. Continue from the last unfinished step, and when a step lands, say which one.",
    "- Your reasoning is not carried into your next turn; only your visible replies and tool
  output come back. Before each batch of tool calls, write one short line naming the step you
  are on and what remains, and say which step is done when it lands.",
];
const END: &str = "\n  Re-stating the same plan without acting on it is a bug, not progress.
- Read only what you need. If a file or search result was already shown earlier in this
  conversation, use it instead of fetching it again.

Current working directory: ";

pub(super) fn compact(prompt: &str) -> Option<String> {
    let (rows, rest) = prompt.strip_prefix(INTRO)?.split_once("\n\n")?;
    if rows.lines().count() != crate::tools::SNIPPETS.len()
        || !crate::tools::SNIPPETS.iter().all(|(name, snippet)| {
            let row = format!("- {name:<5} — {snippet}");
            rows.lines().any(|r| r == row)
        })
    {
        return None;
    }
    let rest = rest.strip_prefix(GUIDELINES)?;
    let suffix = STATE
        .iter()
        .find_map(|rule| rest.strip_prefix(rule))?
        .strip_prefix(END)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_drop_injected_rules_or_custom_tool_descriptions() {
        let rows = crate::tools::SNIPPETS
            .map(|(name, snippet)| format!("- {name:<5} — {snippet}"))
            .join("\n");
        for state in STATE {
            let prompt = format!("{INTRO}{rows}\n\n{GUIDELINES}{state}{END}/project\npolicy");
            assert!(compact(&prompt).unwrap().ends_with("/project\npolicy"));
            for key in [
                "You help users",
                "Run Bash commands",
                "- Be concise",
                "  Re-stating",
            ] {
                assert!(compact(&prompt.replace(key, "Custom policy")).is_none());
            }
        }
    }
}
