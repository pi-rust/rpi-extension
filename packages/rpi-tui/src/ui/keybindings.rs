use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rpi_tui::{keybindings::keys, KeyCombo, KeybindingId, Keybindings};
use serde_json::Value;

use crate::appearance::agent_dir;

const CONFIGURABLE: &[KeybindingId] = &[
    keys::INTERRUPT,
    keys::CLEAR,
    keys::EXIT,
    keys::MODEL_SELECT,
    keys::MODEL_CYCLE_FORWARD,
    keys::TOOLS_EXPAND,
    keys::THINKING_TOGGLE,
    keys::EXTERNAL_EDITOR,
    keys::THINKING_CYCLE,
    keys::PASTE_IMAGE,
    keys::DEQUEUE,
    keys::BOTTOM,
    keys::TOP,
    keys::PAGE_UP,
    keys::PAGE_DOWN,
];

pub(super) fn load() -> Keybindings {
    let settings = agent_dir()
        .and_then(|dir| std::fs::read_to_string(dir.join("settings.json")).ok())
        .and_then(|text| parse_settings(&text).ok())
        .unwrap_or_default();
    bindings_from_settings(&settings["keybindings"])
}

fn bindings_from_settings(overrides: &Value) -> Keybindings {
    let mut bindings = Keybindings::new();
    for &id in CONFIGURABLE {
        let Some(value) = overrides.get(id) else {
            continue;
        };
        let names = match value {
            Value::String(name) => vec![name.as_str()],
            Value::Array(names) => names.iter().filter_map(Value::as_str).collect(),
            Value::Null => Vec::new(),
            _ => continue,
        };
        let combos = names
            .iter()
            .filter_map(|name| parse_key(name))
            .collect::<Vec<_>>();
        if names.is_empty() || !combos.is_empty() {
            bindings.set(id, combos);
        }
    }
    bindings
}

fn parse_settings(text: &str) -> serde_json::Result<Value> {
    serde_json::from_str(text).or_else(|first| {
        let mut cleaned = String::with_capacity(text.len());
        for line in text.lines() {
            let mut in_string = false;
            let mut escaped = false;
            let mut end = line.len();
            for (index, character) in line.char_indices() {
                if escaped {
                    escaped = false;
                    continue;
                }
                match character {
                    '\\' if in_string => escaped = true,
                    '"' => in_string = !in_string,
                    '/' if !in_string && line.as_bytes().get(index + 1) == Some(&b'/') => {
                        end = index;
                        break;
                    }
                    _ => {}
                }
            }
            cleaned.push_str(&line[..end]);
            cleaned.push('\n');
        }
        serde_json::from_str(&cleaned).map_err(|_| first)
    })
}

fn parse_key(name: &str) -> Option<KeyCombo> {
    let name = name.trim().to_ascii_lowercase();
    let mut modifiers = KeyModifiers::NONE;
    let mut key = None;
    for part in name.split('+').filter(|part| !part.is_empty()) {
        match part {
            "ctrl" | "control" => modifiers |= KeyModifiers::CONTROL,
            "shift" => modifiers |= KeyModifiers::SHIFT,
            "alt" | "option" => modifiers |= KeyModifiers::ALT,
            "super" | "cmd" | "command" | "meta" => modifiers |= KeyModifiers::SUPER,
            _ => key = Some(part),
        }
    }
    let code = match key? {
        "esc" | "escape" => KeyCode::Esc,
        "enter" | "return" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "backspace" | "back" => KeyCode::Backspace,
        "delete" | "del" => KeyCode::Delete,
        "up" | "arrowup" => KeyCode::Up,
        "down" | "arrowdown" => KeyCode::Down,
        "left" | "arrowleft" => KeyCode::Left,
        "right" | "arrowright" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "page-up" => KeyCode::PageUp,
        "pagedown" | "page-down" => KeyCode::PageDown,
        "space" => KeyCode::Char(' '),
        key if key.chars().count() == 1 => KeyCode::Char(key.chars().next()?),
        key => {
            let number: u8 = key.strip_prefix('f')?.parse().ok()?;
            if !(1..=12).contains(&number) {
                return None;
            }
            KeyCode::F(number)
        }
    };
    Some(KeyCombo::new(code, modifiers))
}

pub(super) fn matches(bindings: &Keybindings, key: &KeyEvent, id: KeybindingId) -> bool {
    let normalized = if key.code == KeyCode::BackTab {
        KeyEvent::new(KeyCode::Tab, key.modifiers | KeyModifiers::SHIFT)
    } else {
        *key
    };
    bindings.matches(&normalized, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_overrides_accept_comments_and_keep_default_for_invalid_keys() {
        let settings = parse_settings(
            r#"{
            // Keep URLs in strings when stripping comments.
            "url": "https://example.org",
            "keybindings": {
                "app.model.select": ["F2", "Control+L"],
                "app.clear": null,
                "app.exit": "invalid-key",
                "app.thinking.cycle": "shift+tab"
            }
        }"#,
        )
        .unwrap();
        assert_eq!(settings["url"], "https://example.org");
        let bindings = bindings_from_settings(&settings["keybindings"]);
        assert!(matches(
            &bindings,
            &KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE),
            keys::MODEL_SELECT
        ));
        assert!(bindings.get_keys(keys::CLEAR).is_empty());
        assert!(matches(
            &bindings,
            &KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            keys::EXIT
        ));
        assert!(matches(
            &bindings,
            &KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE),
            keys::THINKING_CYCLE
        ));
    }
}
