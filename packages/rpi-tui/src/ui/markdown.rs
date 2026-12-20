//! Markdown rendering that applies the theme `layout` borders to tables.
//!
//! The pinned native renderer draws GFM tables with hardcoded border
//! characters, so the standalone frontend renders table blocks itself with
//! the active [`crate::ui::layout`] characters and delegates every other
//! block to the native `Markdown` component.

use super::layout::{self, BorderChars, BorderStyle};
use rpi_tui::{visible_width, Component, Markdown};

/// One markdown block: plain text for the native renderer or a table for the
/// themed renderer.
enum Block {
    Text(String),
    Table {
        header: Vec<String>,
        rows: Vec<Vec<String>>,
        widths: Vec<usize>,
    },
}

fn join_rows(rows: &[Vec<String>]) -> String {
    rows.iter()
        .map(|row| row.join(" | "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_table_row(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 3
}

fn is_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let body = cell.trim().trim_matches(':');
            !body.is_empty() && body.chars().all(|c| c == '-') && body.len() >= 2
        })
}

fn split_row(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect()
}

fn split_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut chunk = String::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut in_code = false;

    // Close a pending pipe run: it is a table only when its second row is
    // a separator; anything else rejoins the prose for the native renderer.
    let flush_rows = |chunk: &mut String, rows: &mut Vec<Vec<String>>, blocks: &mut Vec<Block>| {
        if rows.len() >= 2 && is_separator(&rows[1]) {
            let widths = rows[0]
                .iter()
                .map(|cell| visible_width(cell))
                .collect::<Vec<_>>();
            blocks.push(Block::Table {
                header: rows[0].clone(),
                rows: rows[2..].to_vec(),
                widths,
            });
        } else if !rows.is_empty() {
            chunk.push_str(&join_rows(rows));
        }
        rows.clear();
    };

    let flush_text = |chunk: &mut String, blocks: &mut Vec<Block>| {
        if !chunk.is_empty() {
            blocks.push(Block::Text(std::mem::take(chunk)));
        }
    };

    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            // A fence toggles code mode; pipes inside code are prose.
            if !in_code {
                flush_rows(&mut chunk, &mut rows, &mut blocks);
            }
            in_code = !in_code;
            chunk.push_str(line);
            chunk.push('\n');
            continue;
        }
        if in_code {
            chunk.push_str(line);
            chunk.push('\n');
            continue;
        }
        if is_table_row(line) {
            // Prose before a table is its own block; the rows accumulate.
            flush_text(&mut chunk, &mut blocks);
            rows.push(split_row(line));
            continue;
        }
        if !rows.is_empty() {
            // A non-row line ends the candidate table.
            flush_rows(&mut chunk, &mut rows, &mut blocks);
        }
        chunk.push_str(line);
        chunk.push('\n');
    }
    flush_rows(&mut chunk, &mut rows, &mut blocks);
    flush_text(&mut chunk, &mut blocks);
    blocks
}

/// Render one GFM table with the active theme's border characters.
fn render_table(block: &Block, width: usize) -> Vec<String> {
    let Block::Table {
        header,
        rows,
        widths,
    } = block
    else {
        return Vec::new();
    };
    if header.is_empty() {
        return Vec::new();
    }
    let layout = layout::active();
    let style = layout.border_style.unwrap_or_default();
    if matches!(style, BorderStyle::None) {
        return Vec::new();
    }
    let chars: BorderChars = layout.border_chars();
    let (j_top, j_mid, j_bot) = junctions(style);
    let mut widths = widths.clone();
    // Drop columns from the right until the table fits the width.
    let mut total: usize =
        widths.iter().map(|w| w + 2).sum::<usize>() + widths.len().saturating_sub(1) + 2;
    while total > width && widths.len() > 1 {
        let last = widths.len() - 1;
        total = total.saturating_sub(widths[last] + 3);
        widths.remove(last);
    }
    let middle = |junction: &str| -> String {
        widths
            .iter()
            .map(|w| chars.horizontal.repeat(w + 2))
            .collect::<Vec<_>>()
            .join(junction)
    };
    let (side_left, side_right) = side_junctions(style);
    let mut out = vec![format!(
        "{}{}{}",
        chars.top_left,
        middle(j_top),
        chars.top_right
    )];
    out.push(format!(
        "{}{}{}",
        chars.vertical,
        cells_line(header, &widths, chars.vertical),
        chars.vertical
    ));
    out.push(format!("{}{}{}", side_left, middle(j_mid), side_right));
    for row in rows {
        out.push(format!(
            "{}{}{}",
            chars.vertical,
            cells_line(row, &widths, chars.vertical),
            chars.vertical
        ));
    }
    out.push(format!(
        "{}{}{}",
        chars.bottom_left,
        middle(j_bot),
        chars.bottom_right
    ));
    out
}

fn side_junctions(style: BorderStyle) -> (&'static str, &'static str) {
    match style {
        BorderStyle::Double => ("╠", "╣"),
        BorderStyle::Thick => ("┣", "┫"),
        BorderStyle::Rounded | BorderStyle::Sharp => ("├", "┤"),
        BorderStyle::None => (" ", " "),
    }
}

fn junctions(style: BorderStyle) -> (&'static str, &'static str, &'static str) {
    match style {
        BorderStyle::Double => ("╦", "╠", "╩"),
        BorderStyle::Thick => ("┳", "┣", "┻"),
        BorderStyle::Rounded | BorderStyle::Sharp => ("┬", "├", "┴"),
        BorderStyle::None => (" ", " ", " "),
    }
}

fn cells_line(cells: &[String], widths: &[usize], side: &str) -> String {
    let mut line = String::new();
    for (index, cell) in cells.iter().enumerate() {
        if index >= widths.len() {
            break;
        }
        let w = widths[index].max(visible_width(cell));
        line.push(' ');
        line.push_str(cell);
        line.push_str(&" ".repeat(w.saturating_sub(visible_width(cell))));
        line.push(' ');
        if index + 1 < cells.len() {
            line.push_str(side);
        }
    }
    line
}

pub(super) struct ThemedMarkdown {
    text: String,
}

impl ThemedMarkdown {
    pub(super) fn new(text: String) -> Self {
        Self { text }
    }
}

impl Component for ThemedMarkdown {
    fn render(&self, width: usize) -> Vec<String> {
        let mut out = Vec::new();
        for block in split_blocks(&self.text) {
            match block {
                Block::Text(text) => {
                    out.extend(Markdown::new(text.trim_end(), 1, 0).render(width));
                }
                Block::Table {
                    header,
                    rows,
                    widths,
                } => {
                    let rendered = render_table(
                        &Block::Table {
                            header,
                            rows,
                            widths,
                        },
                        width,
                    );
                    out.extend(rendered);
                }
            }
        }
        out
    }

    fn invalidate(&self) {}

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::layout::{self, BorderStyle, CornerStyle, ThemeLayout};

    fn render(text: &str, width: usize) -> Vec<String> {
        layout::set_active(ThemeLayout::default());
        ThemedMarkdown::new(text.to_string()).render(width)
    }

    #[test]
    fn table_uses_double_borders_from_the_layout() {
        let _guard = layout::TEST_LOCK.lock().unwrap();
        layout::set_active(ThemeLayout {
            border_style: Some(BorderStyle::Double),
            ..ThemeLayout::default()
        });
        let out = ThemedMarkdown::new(
            "# Title\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\ntext after".to_string(),
        )
        .render(40);
        assert!(out.join("\n").contains("╔═══╦═══╗"), "{:?}", out);
        assert!(out.join("\n").contains("║ a ║ b ║"), "{:?}", out);
        assert!(out.join("\n").contains("╚═══╩═══╝"), "{:?}", out);
        // Non-table markdown still renders through the native component.
        assert!(
            out.iter()
                .any(|line| line.contains("# Title") || line.contains("Title")),
            "{:?}",
            out
        );
    }

    #[test]
    fn corner_override_applies_on_top_of_the_line_style() {
        let _guard = layout::TEST_LOCK.lock().unwrap();
        layout::set_active(ThemeLayout {
            border_style: Some(BorderStyle::Double),
            corner_style: Some(CornerStyle::Rounded),
            ..ThemeLayout::default()
        });
        let out = ThemedMarkdown::new("| a |\n|---|\n| 1 |".to_string()).render(20);
        let text = out.join("\n");
        assert!(text.starts_with('╭'), "{:?}", out);
        assert!(text.contains("═"), "{:?}", out);
        assert!(text.ends_with('╯'), "{:?}", out);
    }

    #[test]
    fn omitted_layout_keeps_sharp_default_borders() {
        let _guard = layout::TEST_LOCK.lock().unwrap();
        let out = render("| a | b |\n|---|---|\n| 1 | 2 |", 40);
        let text = out.join("\n");
        assert!(text.contains("┌───┬───┐"), "{:?}", out);
        assert!(text.contains("│ a │ b │"), "{:?}", out);
        assert!(text.contains("└───┴───┘"), "{:?}", out);
    }

    #[test]
    fn pipes_inside_code_stays_prose() {
        let _guard = layout::TEST_LOCK.lock().unwrap();
        let out = render(
            "```\n| not | a | table |\n```\n\n| real |\n|---|\n| yes |",
            40,
        );
        let text = out.join("\n");
        // The fenced pipes stay one prose line; only the real table frames.
        assert_eq!(text.matches("┌").count(), 1, "{:?}", out);
        assert!(text.contains("| not | a | table |"), "{:?}", out);
        assert!(text.contains("│ real │"), "{:?}", out);
    }

    #[test]
    fn none_border_renders_no_table_frame() {
        let _guard = layout::TEST_LOCK.lock().unwrap();
        layout::set_active(ThemeLayout {
            border_style: Some(BorderStyle::None),
            ..ThemeLayout::default()
        });
        let out = ThemedMarkdown::new("| a |\n|---|\n| 1 |".to_string()).render(20);
        assert!(out.iter().all(|line| !line.contains('│')), "{:?}", out);
    }
}
