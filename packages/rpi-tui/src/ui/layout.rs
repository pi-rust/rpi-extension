//! Theme `layout` block parsing for the standalone `rpi-tui` frontend.
//!
//! The native crate pinned by this package owns the actual border rendering;
//! this module owns the extension-side contract: what a theme file may put in
//! `layout`, which values are legal, and what the effective border characters
//! are. Keeping the parser in the extension means the frontend can validate
//! layout errors without waiting for a main-repo release.
//!
//! `BorderChars` is the extension-side contract for consumers that render
//! their own borders; the pinned native renderer currently reads the style
//! enums directly, so the resolved chars are used by tests and external users.

use serde_json::Value;
use std::sync::{Mutex, OnceLock};

/// Upper bounds for tool panel padding: a taller panel must never be able
/// to allocate thousands of blank rows inside one render.
const MAX_TOOL_PANEL_PADDING_X: usize = 16;
const MAX_TOOL_PANEL_PADDING_Y: usize = 8;

/// Effective border character set after applying a corner override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BorderChars {
    pub top_left: &'static str,
    pub top_right: &'static str,
    pub bottom_left: &'static str,
    pub bottom_right: &'static str,
    pub horizontal: &'static str,
    pub vertical: &'static str,
}

/// Border line style from `layout.borderStyle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderStyle {
    Rounded,
    #[default]
    Sharp,
    Double,
    Thick,
    None,
}

impl BorderStyle {
    /// Character set for this line style (corners are overridden separately).
    pub fn chars(self) -> BorderChars {
        match self {
            BorderStyle::Rounded => BorderChars {
                top_left: "╭",
                top_right: "╮",
                bottom_left: "╰",
                bottom_right: "╯",
                horizontal: "─",
                vertical: "│",
            },
            BorderStyle::Sharp => BorderChars {
                top_left: "┌",
                top_right: "┐",
                bottom_left: "└",
                bottom_right: "┘",
                horizontal: "─",
                vertical: "│",
            },
            BorderStyle::Double => BorderChars {
                top_left: "╔",
                top_right: "╗",
                bottom_left: "╚",
                bottom_right: "╝",
                horizontal: "═",
                vertical: "║",
            },
            BorderStyle::Thick => BorderChars {
                top_left: "┏",
                top_right: "┓",
                bottom_left: "┗",
                bottom_right: "┛",
                horizontal: "━",
                vertical: "┃",
            },
            BorderStyle::None => BorderChars {
                top_left: " ",
                top_right: " ",
                bottom_left: " ",
                bottom_right: " ",
                horizontal: " ",
                vertical: " ",
            },
        }
    }
}

/// Corner shape from `layout.cornerStyle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CornerStyle {
    Rounded,
    #[default]
    Sharp,
}

/// Parsed `layout` block; all fields optional so absent blocks keep defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThemeLayout {
    pub tool_panel_padding_x: Option<usize>,
    pub tool_panel_padding_y: Option<usize>,
    pub border_style: Option<BorderStyle>,
    pub corner_style: Option<CornerStyle>,
}

impl ThemeLayout {
    /// Parse the `layout` member of a theme JSON object.
    ///
    /// `None` (missing member) yields defaults; unknown keys and malformed
    /// values are errors so a typo never silently changes the UI.
    pub fn parse(value: Option<&Value>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let obj = value
            .as_object()
            .ok_or_else(|| "\"layout\" must be an object".to_string())?;

        const KEYS: &[&str] = &[
            "toolPanelPaddingX",
            "toolPanelPaddingY",
            "borderStyle",
            "cornerStyle",
        ];
        if let Some(unknown) = obj.keys().find(|key| !KEYS.contains(&key.as_str())) {
            return Err(format!("unknown layout key \"{unknown}\""));
        }

        let mut out = Self::default();
        if let Some(v) = obj.get("toolPanelPaddingX") {
            out.tool_panel_padding_x = Some(parse_bounded(
                "layout.toolPanelPaddingX",
                v,
                MAX_TOOL_PANEL_PADDING_X,
            )?);
        }
        if let Some(v) = obj.get("toolPanelPaddingY") {
            out.tool_panel_padding_y = Some(parse_bounded(
                "layout.toolPanelPaddingY",
                v,
                MAX_TOOL_PANEL_PADDING_Y,
            )?);
        }
        if let Some(v) = obj.get("borderStyle") {
            let s = v
                .as_str()
                .ok_or_else(|| "\"layout.borderStyle\" must be a string".to_string())?;
            out.border_style = Some(match s {
                "rounded" => BorderStyle::Rounded,
                "sharp" => BorderStyle::Sharp,
                "double" => BorderStyle::Double,
                "thick" => BorderStyle::Thick,
                "none" => BorderStyle::None,
                _ => {
                    return Err(format!(
                        "layout.borderStyle: must be \"rounded\", \"sharp\", \"double\", \"thick\", or \"none\", got \"{s}\""
                    ))
                }
            });
        }
        if let Some(v) = obj.get("cornerStyle") {
            let s = v
                .as_str()
                .ok_or_else(|| "\"layout.cornerStyle\" must be a string".to_string())?;
            out.corner_style = Some(match s {
                "rounded" => CornerStyle::Rounded,
                "sharp" => CornerStyle::Sharp,
                _ => {
                    return Err(format!(
                        "layout.cornerStyle: must be \"rounded\" or \"sharp\", got \"{s}\""
                    ))
                }
            });
        }
        Ok(out)
    }

    /// Resolve the effective border characters: line style for edges, then
    /// the four corners from `corner_style` (orthogonal axes).
    pub fn border_chars(&self) -> BorderChars {
        let style = self.border_style.unwrap_or_default();
        let mut chars = style.chars();
        // An explicit rounded override wins; otherwise the corners follow
        // the line style (a double frame has double corners).
        let (top_left, top_right, bottom_left, bottom_right) =
            match self.corner_style.unwrap_or_default() {
                CornerStyle::Rounded => ("╭", "╮", "╰", "╯"),
                CornerStyle::Sharp => match style {
                    BorderStyle::Double => ("╔", "╗", "╚", "╝"),
                    BorderStyle::Thick => ("┏", "┓", "┗", "┛"),
                    BorderStyle::None => (" ", " ", " ", " "),
                    BorderStyle::Rounded | BorderStyle::Sharp => ("┌", "┐", "└", "┘"),
                },
            };
        chars.top_left = top_left;
        chars.top_right = top_right;
        chars.bottom_left = bottom_left;
        chars.bottom_right = bottom_right;
        chars
    }
}

fn parse_usize(field: &str, value: &Value) -> Result<usize, String> {
    let n = value
        .as_u64()
        .ok_or_else(|| format!("{field}: must be a non-negative integer, got {value}"))?;
    usize::try_from(n).map_err(|_| format!("{field}: value too large: {n}"))
}

/// Parse a non-negative integer bounded by `max`: values beyond the safe
/// range are refused so a theme file can never make one render allocate
/// thousands of rows.
fn parse_bounded(field: &str, value: &Value, max: usize) -> Result<usize, String> {
    let n = parse_usize(field, value)?;
    (n <= max)
        .then_some(n)
        .ok_or_else(|| format!("{field}: value must be at most {max}, got {n}"))
}

/// Horizontal rule character for the active line style.
fn rule_char(style: BorderStyle) -> &'static str {
    match style {
        BorderStyle::Double => "═",
        BorderStyle::Thick => "━",
        BorderStyle::None => " ",
        BorderStyle::Rounded | BorderStyle::Sharp => "─",
    }
}

static ACTIVE: OnceLock<Mutex<ThemeLayout>> = OnceLock::new();

/// Serializes tests that read or replace the process-wide active layout and
/// native theme (both are globals shared with the event loop).
#[cfg(test)]
pub(super) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn active_lock() -> &'static Mutex<ThemeLayout> {
    ACTIVE.get_or_init(|| Mutex::new(ThemeLayout::default()))
}

/// The layout resolved by the last successfully applied theme file.
pub(super) fn active() -> ThemeLayout {
    active_lock()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
}

pub(super) fn set_active(layout: ThemeLayout) {
    *active_lock()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = layout;
}

/// A dialog or panel rule that follows the active theme's border style:
/// double themes draw `═`, thick draws `━`.
pub(super) struct ThemedRule {
    color: Option<rpi_tui::theme::Color>,
}

impl ThemedRule {
    pub(super) fn new() -> Self {
        Self { color: None }
    }

    pub(super) fn with_color(color: rpi_tui::theme::Color) -> Self {
        Self { color: Some(color) }
    }
}

impl Default for ThemedRule {
    fn default() -> Self {
        Self::new()
    }
}

impl rpi_tui::Component for ThemedRule {
    fn render(&self, width: usize) -> Vec<String> {
        let layout = active();
        let char = rule_char(layout.border_style.unwrap_or_default());
        let rule = char.repeat(width.max(1));
        let rendered = match &self.color {
            Some(color) => color.fg(&rule),
            // Match DynamicBorder: an uncolored rule is deliberately faint.
            None => format!(
                "\x1b[2m{}\x1b[22m",
                rpi_tui::theme().colors.border_muted.fg(&rule)
            ),
        };
        vec![rendered]
    }

    fn invalidate(&self) {}

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_layout_keeps_sharp_legacy_defaults() {
        let layout = ThemeLayout::parse(None).unwrap();
        assert_eq!(layout, ThemeLayout::default());
        let chars = layout.border_chars();
        assert_eq!(chars.top_left, "┌");
        assert_eq!(chars.horizontal, "─");
        assert_eq!(chars.vertical, "│");
    }

    #[test]
    fn theme_file_without_layout_block_keeps_defaults() {
        let root: Value = serde_json::from_str(r#"{"name":"t","colors":{}}"#).unwrap();
        let layout = ThemeLayout::parse(root.get("layout")).unwrap();
        assert_eq!(layout, ThemeLayout::default());
        assert_eq!(layout.border_chars().top_left, "┌");
    }

    #[test]
    fn applies_all_fields() {
        let root: Value = serde_json::from_str(
            r#"{"name":"t","layout":{"toolPanelPaddingX":4,"toolPanelPaddingY":2,"borderStyle":"double","cornerStyle":"rounded"}}"#,
        )
        .unwrap();
        let layout = ThemeLayout::parse(root.get("layout")).unwrap();
        assert_eq!(layout.tool_panel_padding_x, Some(4));
        assert_eq!(layout.tool_panel_padding_y, Some(2));
        assert_eq!(layout.border_style, Some(BorderStyle::Double));
        assert_eq!(layout.corner_style, Some(CornerStyle::Rounded));
        let chars = layout.border_chars();
        assert_eq!(chars.top_left, "╭");
        assert_eq!(chars.top_right, "╮");
        assert_eq!(chars.bottom_left, "╰");
        assert_eq!(chars.bottom_right, "╯");
        assert_eq!(chars.horizontal, "═");
        assert_eq!(chars.vertical, "║");
    }

    #[test]
    fn corner_overrides_are_independent_of_line_style() {
        let layout = ThemeLayout {
            border_style: Some(BorderStyle::Thick),
            corner_style: Some(CornerStyle::Rounded),
            ..Default::default()
        };
        let chars = layout.border_chars();
        assert_eq!(chars.top_left, "╭");
        assert_eq!(chars.horizontal, "━");
        assert_eq!(chars.vertical, "┃");
    }

    #[test]
    fn none_border_keeps_everything_spaces() {
        let layout = ThemeLayout {
            border_style: Some(BorderStyle::None),
            corner_style: Some(CornerStyle::Sharp),
            ..Default::default()
        };
        let chars = layout.border_chars();
        assert_eq!(chars.top_left, " ");
        assert_eq!(chars.horizontal, " ");
        assert_eq!(chars.vertical, " ");
    }

    #[test]
    fn malformed_values_are_rejected() {
        for (json, fragment) in [
            (r#"{"bogus":1}"#, "bogus"),
            (r#"{"borderStyle":"wavy"}"#, "borderStyle"),
            (r#"{"cornerStyle":"bevel"}"#, "cornerStyle"),
            (r#"{"toolPanelPaddingX":-1}"#, "toolPanelPaddingX"),
            (r#"[]"#, "must be an object"),
        ] {
            let value: Value = serde_json::from_str(json).unwrap();
            let err = ThemeLayout::parse(Some(&value)).unwrap_err();
            assert!(err.contains(fragment), "{json}: {err}");
        }
    }
}

#[cfg(test)]
mod cap_tests {
    use super::*;

    #[test]
    fn oversized_tool_panel_padding_is_refused_at_parse() {
        for (json, field) in [
            (r#"{"toolPanelPaddingX":100000000}"#, "toolPanelPaddingX"),
            (r#"{"toolPanelPaddingY":100000000}"#, "toolPanelPaddingY"),
        ] {
            let root: Value = serde_json::from_str(json).unwrap();
            let err = ThemeLayout::parse(Some(&root)).unwrap_err();
            assert!(err.contains(field), "{json}: {err}");
        }
    }

    #[test]
    fn in_range_padding_is_accepted() {
        let root: Value =
            serde_json::from_str(r#"{"toolPanelPaddingX":16,"toolPanelPaddingY":8}"#).unwrap();
        let layout = ThemeLayout::parse(Some(&root)).unwrap();
        assert_eq!(layout.tool_panel_padding_x, Some(16));
        assert_eq!(layout.tool_panel_padding_y, Some(8));
    }

    #[test]
    fn oversized_value_reported_as_rejected() {
        let root: Value = serde_json::from_str(r#"{"toolPanelPaddingY":99999999999}"#).unwrap();
        let err = ThemeLayout::parse(Some(&root)).unwrap_err();
        assert!(err.contains("toolPanelPaddingY"), "{err}");
    }
}
