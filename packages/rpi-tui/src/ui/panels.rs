use super::safe_text;
use rpi_tui::tui::{OverlayHandle, OverlayMargin, SizeValue};
use rpi_tui::{
    Component, Container, HStack, OverlayAnchor, OverlayOptions, ScrollView, StackEntryOptions,
    Text, TuiAltScreen, TUI,
};
use serde_json::Value;
use std::sync::Arc;

/// Slots around the main editor belong to this terminal. Specs are snapshots
/// of the native extension mailbox, never executable terminal sequences.
pub(super) struct Panels {
    pub transcript: Arc<HStack>,
    pub above: Arc<Container>,
    pub below: Arc<Container>,
    pub footer: Arc<Container>,
    scroll: Arc<ScrollView>,
    side_text: Arc<Text>,
    pub side_scroll: Arc<ScrollView>,
    document: Arc<Text>,
    document_side: Option<bool>,
    pub has_side: bool,
    handles: Vec<Arc<dyn OverlayHandle>>,
    specs: Value,
    size: (usize, usize),
}

fn highlight(line: &str, spec: &Value) -> String {
    let mut rest = line;
    let mut out = String::new();
    let colors = rpi_tui::theme().colors;
    while !rest.is_empty() {
        let first = spec["highlights"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|h| {
                let pattern = h["text"]
                    .as_str()
                    .filter(|s| !s.is_empty() && !s.contains(char::is_control))?;
                let at = rest.find(pattern)?;
                let color = match h["color"].as_str()? {
                    "warning" => colors.warning,
                    "error" => colors.error,
                    _ => return None,
                };
                Some((at, pattern, color))
            })
            .min_by_key(|item| item.0);
        let Some((at, pattern, color)) = first else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..at]);
        out.push_str(&color.fg(pattern));
        rest = &rest[at + pattern.len()..];
    }
    out
}

impl Panels {
    pub fn new(scroll: Arc<ScrollView>) -> Self {
        let transcript = Arc::new(HStack::new());
        transcript.add_child_with_options(
            scroll.clone(),
            StackEntryOptions {
                basis: Some(0),
                grow: 1,
                min_size: 1,
                ..Default::default()
            },
        );
        let side_text = Arc::new(Text::new("", 1, 0));
        let side_scroll = Arc::new(ScrollView::simple(side_text.clone()));
        Self {
            transcript,
            scroll,
            side_text,
            side_scroll,
            document: Arc::new(Text::new("", 0, 0)),
            document_side: None,
            has_side: false,
            above: Arc::new(Container::new()),
            below: Arc::new(Container::new()),
            footer: Arc::new(Container::new()),
            handles: vec![],
            specs: Value::Null,
            size: (0, 0),
        }
    }

    pub fn document(&mut self, frame: &Value, tui: &TuiAltScreen, fullscreen: bool) {
        let side = frame["side"].as_bool();
        if side.is_some() {
            let text = frame["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(safe_text)
                .collect::<Vec<_>>()
                .join("\n");
            self.document.set_text(text);
        }
        if self.document_side != side {
            self.document_side = side;
            self.size = (0, 0);
            self.reflow(tui, fullscreen);
        }
        tui.request_render(false);
    }
    pub fn side(&mut self, view: &Value, tui: &TuiAltScreen, fullscreen: bool) {
        let visible = view["threadId"].is_string();
        let mut rows = vec![format!(
            "BTW · {}",
            view["status"].as_str().unwrap_or("idle")
        )];
        if view["historyTruncated"] == true {
            rows.push("Recent side history".to_owned());
        }
        for turn in view["turns"].as_array().into_iter().flatten() {
            rows.push(format!(
                "You: {}",
                turn["question"].as_str().unwrap_or_default()
            ));
            rows.extend(
                ["text", "error"]
                    .iter()
                    .filter_map(|k| turn[*k].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
        self.side_text.set_text(safe_text(&rows.join("\n")));
        if visible != self.has_side {
            self.has_side = visible;
            self.size = (0, 0);
            self.reflow(tui, fullscreen);
        }
        self.side_scroll.scroll_to_end();
        tui.request_render(false);
    }

    pub fn replace(&mut self, specs: Value, tui: &TuiAltScreen, fullscreen: bool) {
        self.specs = specs;
        self.size = (0, 0);
        self.reflow(tui, fullscreen);
    }

    pub fn reflow(&mut self, tui: &TuiAltScreen, fullscreen: bool) {
        let size = (tui.width(), tui.terminal().rows());
        if size == self.size {
            return;
        }
        self.size = size;
        for handle in self.handles.drain(..) {
            handle.hide();
        }
        for slot in [&self.above, &self.below, &self.footer] {
            slot.clear();
        }
        let left = Arc::new(Container::new());
        let right = Arc::new(Container::new());
        let (mut left_width, mut right_width) = (0, 0);
        for p in self.specs.as_array().into_iter().flatten() {
            if p["version"] != 1 || p["minScreenWidth"].as_u64().unwrap_or(0) > size.0 as u64 {
                continue;
            }
            let width = p["width"].as_u64().unwrap_or(44).clamp(4, 240) as usize;
            let height = p["maxHeight"].as_u64().unwrap_or(16).clamp(1, 80) as usize;
            let border = p["border"] == true && height >= 2;
            let inner = width.saturating_sub(if border { 4 } else { 0 });
            let lines = p["title"]
                .as_str()
                .filter(|t| !t.is_empty())
                .into_iter()
                .chain(
                    p["lines"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                );
            let mut body = Vec::new();
            if border {
                body.push(format!("┌{}┐", "─".repeat(width - 2)));
            }
            for line in lines.take(height - if border { 2 } else { 0 }) {
                let clean = safe_text(line).replace(['\n', '\t'], " ");
                let row = rpi_tui::utils::truncate_to_width(&highlight(&clean, p), inner, "");
                body.push(if border {
                    format!(
                        "│ {row}{} │",
                        " ".repeat(inner.saturating_sub(rpi_tui::visible_width(&row)))
                    )
                } else {
                    row
                });
            }
            if border {
                body.push(format!("└{}┘", "─".repeat(width - 2)));
            }
            let card: Arc<dyn Component> = Arc::new(Text::new(body.join("\n"), 0, 0));
            let anchor = match p["anchor"].as_str() {
                Some("top-left") => OverlayAnchor::TopLeft,
                Some("top-center") => OverlayAnchor::TopCenter,
                Some("left-center") => OverlayAnchor::LeftCenter,
                Some("center") => OverlayAnchor::Center,
                Some("right-center") => OverlayAnchor::RightCenter,
                Some("bottom-left") => OverlayAnchor::BottomLeft,
                Some("bottom-center") => OverlayAnchor::BottomCenter,
                Some("bottom-right") => OverlayAnchor::BottomRight,
                _ => OverlayAnchor::TopRight,
            };
            match p["layout"].as_str() {
                Some("editor-above") => self.above.add_child(card),
                Some("editor-below") => self.below.add_child(card),
                Some("footer") => self.footer.add_child(card),
                Some("sidebar") if !fullscreen => self.above.add_child(card),
                Some("sidebar") => {
                    if matches!(
                        anchor,
                        OverlayAnchor::TopLeft
                            | OverlayAnchor::LeftCenter
                            | OverlayAnchor::BottomLeft
                    ) {
                        left_width = left_width.max(width);
                        left.add_child(card);
                    } else {
                        right_width = right_width.max(width);
                        right.add_child(card);
                    }
                }
                _ => self.handles.push(tui.show_overlay(
                    card,
                    Some(OverlayOptions {
                        anchor,
                        offset_x: p["offsetX"].as_i64().unwrap_or(0).clamp(-1000, 1000) as i32,
                        offset_y: p["offsetY"].as_i64().unwrap_or(0).clamp(-1000, 1000) as i32,
                        non_capturing: true,
                        width: Some(SizeValue::Absolute(width)),
                        max_height: Some(SizeValue::Absolute(height)),
                        margin: Some(OverlayMargin {
                            bottom: size.1.saturating_sub(self.scroll.viewport_height()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                )),
            }
        }
        let dock = left_width + right_width + 48 <= size.0;
        self.transcript.clear();
        if dock && left_width > 0 {
            self.transcript.add_child_with_options(
                left,
                StackEntryOptions {
                    basis: Some(left_width),
                    shrink: 0,
                    ..Default::default()
                },
            );
        }
        let main: Arc<dyn Component> = if self.document_side == Some(false) {
            self.document.clone()
        } else {
            self.scroll.clone()
        };
        self.transcript.add_child_with_options(
            main,
            StackEntryOptions {
                basis: Some(0),
                grow: 1,
                min_size: 1,
                ..Default::default()
            },
        );
        if self.document_side == Some(true) {
            self.transcript.add_child_with_options(
                self.document.clone(),
                StackEntryOptions {
                    basis: Some(28),
                    shrink: 0,
                    ..Default::default()
                },
            );
        }
        if dock && right_width > 0 {
            self.transcript.add_child_with_options(
                right,
                StackEntryOptions {
                    basis: Some(right_width),
                    shrink: 0,
                    ..Default::default()
                },
            );
        }
        if self.has_side {
            if fullscreen && size.0 >= 72 {
                self.transcript.add_child_with_options(
                    self.side_scroll.clone(),
                    StackEntryOptions {
                        basis: Some(size.0 / 2),
                        shrink: 0,
                        ..Default::default()
                    },
                );
            } else {
                self.above.add_child(self.side_text.clone());
            }
        }
        tui.request_render(false);
    }
}

impl Drop for Panels {
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            handle.hide();
        }
    }
}
