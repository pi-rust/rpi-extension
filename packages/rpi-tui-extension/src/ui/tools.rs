use std::sync::Arc;

use rpi_tui::{Component, Container, Text, ToolExecutionComponent};
use serde_json::Value;

use super::{images::ImageBudget, safe_text};

pub(super) struct ToolRow {
    card: Arc<ToolExecutionComponent>,
    output: Arc<Container>,
    pub(super) finished: bool,
}

impl ToolRow {
    pub(super) fn new(rows: &Container, name: &str, args: &str, expanded: bool) -> Self {
        let card = Arc::new(ToolExecutionComponent::new(&safe_text(name), args));
        card.set_running();
        card.set_expanded(expanded);
        let output = Arc::new(Container::new());
        let row = Arc::new(Container::new());
        row.replace_children(vec![card.clone(), output.clone()]);
        rows.add_child(row);
        Self {
            card,
            output,
            finished: false,
        }
    }

    pub(super) fn set_expanded(&self, expanded: bool) {
        self.card.set_expanded(expanded);
    }

    pub(super) fn set_args(&self, args: &str) {
        self.card.set_args(args);
    }

    pub(super) fn result(
        &mut self,
        content: &Value,
        finished: bool,
        error: bool,
        show_images: bool,
    ) {
        let mut text = String::new();
        let mut rows = Vec::new();
        let mut images = ImageBudget::default();
        if let Some(plain) = content.as_str() {
            text = safe_excerpt(plain, 8 * 1024);
        }
        for block in content.as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => {
                    if let Some(part) = block["text"].as_str() {
                        let remaining = (8 * 1024_usize).saturating_sub(text.len());
                        if remaining > 0 {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(&safe_excerpt(part, remaining));
                        }
                    }
                }
                Some("image") => rows.push(images.component(block, show_images)),
                _ => {}
            }
        }
        if finished {
            self.card.set_result(&text, error);
            self.finished = true;
        } else if !text.is_empty() {
            rows.insert(0, Arc::new(Text::new(text, 1, 0)) as Arc<dyn Component>);
        }
        self.output.replace_children(rows);
    }
}

pub(super) fn safe_excerpt(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return safe_text(text);
    }
    format!("{}…", safe_text(&text[..text.floor_char_boundary(limit)]))
}
