//! Terminal presentation and input. Native session state lives in extcore.

mod images;
mod keybindings;
mod tools;

use std::collections::{HashMap, VecDeque};
use std::io::{self, IsTerminal};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use rpi_tui::{
    bash_execution::{BashExecutionComponent, BashTruncation},
    display_context::{self, DisplayContext},
    keybindings::keys,
    program_status::{ProgramState, ProgramStatus, ReplyFilter},
    theme,
    theme_json::ThemeJson,
    AltScreenSearch, AssistantBlock, AssistantMessageComponent, Component, Container, Editor,
    EditorOptions, EditorStyle, Focusable, KeybindingId, Keybindings, Markdown, ProcessTerminal,
    ScrollView, SearchBar, StackChild, StackEntry, Text, TuiAltScreen, VStack, TUI,
};
use serde_json::Value;

use crate::appearance::{resolve_theme, Preferences, ThemeChoice};
use images::{ImageBudget, StagedImages};
use tools::{safe_excerpt, ToolRow};

pub enum Input {
    Submit { text: String, follow_up: bool },
    Interrupt,
    Escape,
    Older,
    Dequeue,
    Shortcut(Shortcut),
}

#[derive(Clone, Copy)]
pub(crate) enum Shortcut {
    Model {
        backwards: bool,
    },
    Thinking,
    CompleteCommand,
    ChooseModel,
    ExternalEditor,
    ToggleToolOutputs,
    ToggleThinkingVisibility,
    Copy,
    Exit,
    #[cfg(unix)]
    Suspend,
}

pub(crate) struct Draft {
    text: String,
    attachments: StagedImages,
}

impl Draft {
    pub fn from_reclaimed(value: &Value) -> Result<Self, String> {
        let text = value["text"]
            .as_str()
            .ok_or("Reclaimed draft has no text")?;
        let images = value["images"]
            .as_array()
            .ok_or("Reclaimed draft has no image list")?;
        Ok(Self {
            text: text.to_owned(),
            attachments: StagedImages::from_reclaimed(images)?,
        })
    }
}

pub struct Screen {
    fullscreen: bool,
    display: Arc<DisplayContext>,
    show_images: AtomicBool,
    hide_thinking: AtomicBool,
    tool_outputs_expanded: bool,
    auto_copy: AtomicBool,
    terminal_progress: bool,
    terminal: Arc<TuiAltScreen>,
    editor: Arc<Editor>,
    bindings: Arc<Keybindings>,
    prompt_recall: Mutex<PromptRecall>,
    submissions: mpsc::Receiver<String>,
    input: Option<TerminalInput>,
    rows: Arc<Container>,
    search: AltScreenSearch,
    search_bar: Arc<SearchBar>,
    status: Arc<Text>,
    dialog: Arc<Text>,
    editor_slot: Arc<Container>,
    question: Mutex<Option<Question>>,
    attachments: Mutex<StagedImages>,
    attachment_status: Arc<Container>,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    clipboard: Mutex<Option<arboard::Clipboard>>,
    user_shell: Option<Arc<BashExecutionComponent>>,
    assistant: Option<usize>,
    assistants: Vec<AssistantRow>,
    tools: HashMap<String, ToolRow>,
    tool_args: HashMap<String, String>,
}

#[derive(Default)]
struct PromptRecall {
    entries: VecDeque<String>,
    position: Option<usize>,
    draft: Option<(String, usize, usize)>,
}

impl PromptRecall {
    fn stop_browsing(&mut self) {
        self.position = None;
        self.draft = None;
    }

    fn remember(&mut self, text: &str) {
        self.stop_browsing();
        let text = text.trim();
        if !text.is_empty()
            && !text.starts_with('/')
            && self.entries.front().is_none_or(|last| last != text)
        {
            self.entries.push_front(text.to_owned());
            self.entries.truncate(100);
        }
    }

    fn navigate(&mut self, editor: &Editor, older: bool) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let (row, column) = editor.cursor_position();
        let line_count = editor.line_count();
        if line_count > 1 && (if older { row > 0 } else { row + 1 < line_count }) {
            return false;
        }
        if older {
            let next = if let Some(position) = self.position {
                position + 1
            } else {
                let text = editor.get_expanded_text();
                if line_count == 1 && !text.is_empty() {
                    return false;
                }
                self.draft = Some((text, row, column));
                0
            };
            if let Some(text) = self.entries.get(next) {
                self.position = Some(next);
                set_editor_text_at_end(editor, text);
            }
        } else {
            match self.position {
                Some(0) => {
                    if let Some((text, row, column)) = self.draft.take() {
                        editor.set_text(&text);
                        editor.set_cursor(row, column);
                    }
                    self.position = None;
                }
                Some(position) => {
                    self.position = Some(position - 1);
                    set_editor_text_at_end(editor, &self.entries[position - 1]);
                }
                None => return false,
            }
        }
        true
    }
}

fn set_editor_text_at_end(editor: &Editor, text: &str) {
    editor.set_text(text);
    let row = editor.line_count() - 1;
    let column = text.rsplit('\n').next().unwrap_or_default().len();
    editor.set_cursor(row, column);
}

fn editor_draft(editor: &Editor) -> (String, usize) {
    let text = editor.get_text();
    let (row, column) = editor.cursor_position();
    let line_offset: usize = text.split_inclusive('\n').take(row).map(str::len).sum();
    (text, line_offset + column)
}

struct Question {
    id: String,
    editor: DialogEditor,
}

enum DialogEditor {
    Text(Arc<Editor>),
    Secret(Arc<rpi_tui::Input>),
}

impl DialogEditor {
    fn component(&self) -> Arc<dyn Component> {
        match self {
            Self::Text(editor) => editor.clone(),
            Self::Secret(editor) => editor.clone(),
        }
    }

    fn focus(&self, focused: bool) {
        match self {
            Self::Text(editor) => editor.set_focused(focused),
            Self::Secret(editor) => editor.set_focused(focused),
        }
    }

    fn value(&self) -> String {
        match self {
            Self::Text(editor) => editor.get_expanded_text(),
            Self::Secret(editor) => editor.get_value(),
        }
    }

    fn clear(&self) {
        match self {
            Self::Text(editor) => editor.set_text(""),
            Self::Secret(editor) => editor.clear(),
        }
    }

    fn key(&self, key: crossterm::event::KeyEvent) {
        match self {
            Self::Text(editor) => {
                editor.handle_key(key);
            }
            Self::Secret(editor) => editor.handle_key(key),
        }
    }

    fn paste(&self, text: &str) {
        let text = safe_text(text);
        match self {
            Self::Text(editor) => editor.handle_paste(&text),
            Self::Secret(editor) => editor.handle_paste(&text),
        }
    }
}

struct AssistantRow {
    component: Arc<AssistantMessageComponent>,
    error: Option<(String, String)>,
}

impl AssistantRow {
    fn toggle_thinking(&self) {
        self.set_thinking(!self.component.expand_thinking().unwrap_or(true));
    }

    fn set_thinking(&self, expanded: bool) {
        self.component.set_expand_thinking(Some(expanded));
        self.render_error();
    }

    fn render_error(&self) {
        if let Some((error, reason)) = &self.error {
            self.component.update_error(error, reason);
        }
    }
}

impl Screen {
    pub fn open(fullscreen: bool) -> Result<Self, String> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err("rpi-tui requires a terminal on stdin and stdout".into());
        }
        let rows = Arc::new(Container::new());
        let status = Arc::new(Text::new("rpi-tui", 1, 0));
        let dialog = Arc::new(Text::new("", 1, 0));
        let preferences = Preferences::load();
        let terminal_progress = preferences
            .as_ref()
            .map_or(true, |value| value.terminal_progress);
        let editor_padding = preferences
            .as_ref()
            .map(|value| value.editor_padding.min(3))
            .unwrap_or_default();
        let bindings = Arc::new(keybindings::load());
        let editor = Arc::new(Editor::new(
            EditorOptions {
                padding_x: editor_padding,
                ..Default::default()
            },
            EditorStyle::default(),
            bindings.clone(),
        ));
        let editor_slot = Arc::new(Container::new());
        editor_slot.add_child(editor.clone());
        let attachment_status = Arc::new(Container::new());
        let scroll = Arc::new(ScrollView::primary(rows.clone()));
        let search_bar = Arc::new(SearchBar::new());
        let root = Arc::new(VStack::from_children(vec![
            StackChild::Entry(
                StackEntry::new(scroll)
                    .basis(0)
                    .grow(1)
                    .shrink(1)
                    .min_size(1),
            ),
            StackChild::Entry(StackEntry::new(search_bar.clone())),
            StackChild::Entry(StackEntry::new(status.clone())),
            StackChild::Entry(StackEntry::new(dialog.clone())),
            StackChild::Entry(StackEntry::new(attachment_status.clone())),
            StackChild::Entry(StackEntry::new(editor_slot.clone()).shrink(0).min_size(3)),
        ]));
        let display = Arc::new(DisplayContext::new(rpi_tui::get_capabilities()));
        let terminal = display_context::with(Some(&display), || {
            Arc::new(TuiAltScreen::new(
                Box::new(ProcessTerminal::new()),
                false,
                None,
            ))
        });
        terminal.set_main_screen_mode(!fullscreen);
        terminal.set_layout_root(Some(root));
        terminal.set_focus(Some(editor.clone()));
        editor.set_focused(true);
        let (submit, submissions) = mpsc::channel();
        editor.on_submit(Arc::new(move |text| {
            let _ = submit.send(text.to_owned());
        }));
        let mut screen = Self {
            fullscreen,
            display,
            show_images: AtomicBool::new(true),
            hide_thinking: AtomicBool::new(false),
            tool_outputs_expanded: false,
            auto_copy: AtomicBool::new(true),
            terminal_progress,
            terminal,
            editor,
            bindings,
            prompt_recall: Mutex::default(),
            submissions,
            input: None,
            rows,
            search: AltScreenSearch::new(),
            search_bar,
            status,
            dialog,
            editor_slot,
            question: Mutex::new(None),
            attachments: Mutex::default(),
            attachment_status,
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            clipboard: Mutex::default(),
            user_shell: None,
            assistant: None,
            assistants: Vec::new(),
            tools: HashMap::new(),
            tool_args: HashMap::new(),
        };
        screen.terminal.start_render_scheduler();
        screen.terminal.start_readerless();
        screen.input = Some(
            TerminalInput::start(screen.terminal.clone(), terminal_progress)
                .map_err(|error| error.to_string())?,
        );
        match preferences {
            Ok(preferences) => {
                screen.set_hide_thinking(preferences.hide_thinking);
                screen.set_copy_on_select(preferences.copy_on_select);
                screen.set_image_visibility(preferences.show_images);
                if let Err(error) =
                    resolve_theme(&preferences.theme).and_then(|choice| screen.apply_theme(&choice))
                {
                    screen.notice(&format!("Could not load the terminal theme: {error}"));
                }
            }
            Err(error) => screen.notice(&format!("Could not load terminal appearance: {error}")),
        }
        Ok(screen)
    }

    pub fn status(&self, text: &str) {
        self.status.set_text(safe_text(text));
        self.terminal.request_render(false);
    }

    pub(crate) fn program_status(&self, state: ProgramState) {
        if self.terminal_progress {
            self.terminal.set_program_status(&ProgramStatus {
                state,
                app: Some("rpi-tui"),
                message: None,
            });
        }
    }

    pub fn dialog(&self, request_id: Option<&str>, text: &str, initial: Option<&str>) {
        self.show_dialog(request_id, text, initial, false);
    }

    pub(crate) fn secret_dialog(&self, text: &str) {
        self.show_dialog(Some("provider-auth"), text, None, true);
    }

    fn show_dialog(
        &self,
        request_id: Option<&str>,
        text: &str,
        initial: Option<&str>,
        masked: bool,
    ) {
        if self.dialog.get_text() != safe_text(text) {
            self.dialog.set_text(safe_text(text));
            self.terminal.request_render(false);
        }
        let mut question = self.question.lock().expect("question editor");
        if question.as_ref().map(|q| q.id.as_str()) == request_id {
            return;
        }
        if let Some(previous) = question.take() {
            previous.editor.focus(false);
        }
        if let Some(id) = request_id {
            self.editor.set_focused(false);
            let editor = if masked {
                let input = Arc::new(rpi_tui::Input::new());
                input.set_masked(true);
                DialogEditor::Secret(input)
            } else {
                let editor = Arc::new(Editor::simple());
                if let Some(initial) = initial {
                    editor.set_text(&safe_text(initial));
                }
                DialogEditor::Text(editor)
            };
            editor.focus(true);
            let component = editor.component();
            self.editor_slot.replace_children(vec![component.clone()]);
            self.terminal.set_focus(Some(component));
            *question = Some(Question {
                id: id.to_owned(),
                editor,
            });
        } else {
            self.editor_slot.replace_children(vec![self.editor.clone()]);
            self.terminal.set_focus(Some(self.editor.clone()));
            self.editor.set_focused(true);
        }
        self.terminal.request_render(false);
    }

    pub fn restore_prompt_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let current = self.editor.get_expanded_text();
        let restored = if current.is_empty() {
            text.to_owned()
        } else {
            format!("{text}\n{current}")
        };
        self.prepare_prompt(&restored);
    }

    pub(crate) fn prepare_prompt(&self, text: &str) {
        self.prompt_recall
            .lock()
            .expect("prompt history")
            .stop_browsing();
        set_editor_text_at_end(&self.editor, text);
        self.terminal.request_render(false);
    }

    pub(crate) fn editor_draft(&self) -> (String, usize) {
        editor_draft(&self.editor)
    }

    pub(crate) async fn edit_prompt_externally(&mut self) -> Result<(), String> {
        let file = tempfile::Builder::new()
            .prefix("rpi-draft-")
            .suffix(".md")
            .tempfile()
            .map_err(|error| format!("Could not create editor file: {error}"))?;
        std::fs::write(file.path(), self.editor.get_expanded_text())
            .map_err(|error| format!("Could not write editor file: {error}"))?;
        let editor = ["RPI_EXTERNAL_EDITOR", "VISUAL", "EDITOR"]
            .into_iter()
            .filter_map(|key| std::env::var_os(key))
            .find(|value| !value.is_empty())
            .unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "nano" }.into());
        drop(self.input.take());
        self.terminal.suspend();
        let result = tokio::process::Command::new(&editor)
            .arg(file.path())
            .kill_on_drop(true)
            .status()
            .await;
        self.resume_terminal_input()?;
        let status =
            result.map_err(|error| format!("Could not launch external editor: {error}"))?;
        if !status.success() {
            return Err(format!("External editor exited with {status}"));
        }
        let text = std::fs::read_to_string(file.path())
            .map_err(|error| format!("Could not read editor file: {error}"))?;
        self.prepare_prompt(&text);
        Ok(())
    }

    fn resume_terminal_input(&mut self) -> Result<(), String> {
        self.terminal.resume();
        self.input = Some(
            TerminalInput::start(self.terminal.clone(), self.terminal_progress)
                .map_err(|error| format!("Could not restart terminal input: {error}"))?,
        );
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) fn suspend_job(&mut self) -> Result<(), String> {
        drop(self.input.take());
        self.terminal.suspend();
        // SAFETY: SIGTSTP is a valid signal and raise targets this process.
        #[allow(unsafe_code)]
        let raised = unsafe { libc::raise(libc::SIGTSTP) };
        self.resume_terminal_input()?;
        if raised == 0 {
            Ok(())
        } else {
            Err(format!(
                "Could not suspend the terminal: {}",
                io::Error::last_os_error()
            ))
        }
    }

    pub(crate) fn binding_label(&self, id: KeybindingId) -> String {
        let labels = self.bindings.get_keys(id);
        if labels.is_empty() {
            return "Unbound".into();
        }
        labels
            .iter()
            .map(|key| key.display())
            .collect::<Vec<_>>()
            .join("/")
    }

    fn bound(&self, key: &KeyEvent, id: KeybindingId) -> bool {
        keybindings::matches(&self.bindings, key, id)
    }

    pub(crate) fn remember_prompt(&self, text: &str) {
        self.prompt_recall
            .lock()
            .expect("prompt history")
            .remember(text);
    }

    pub(crate) fn reset_prompt_history(&self) {
        *self.prompt_recall.lock().expect("prompt history") = PromptRecall::default();
    }

    pub(crate) fn apply_editor_edit(&self, mode: &str, text: &str) -> Option<String> {
        let text = safe_text(text);
        let text = match mode {
            "append" => {
                let current = self.editor.get_expanded_text();
                if current.trim().is_empty() {
                    text
                } else {
                    format!("{current} {text}")
                }
            }
            "replace" => text,
            _ => return None,
        };
        self.prepare_prompt(&text);
        Some(text)
    }

    pub(crate) fn take_editor_text(&self) -> String {
        let text = self.editor.get_expanded_text();
        self.editor.clear();
        self.terminal.request_render(false);
        text
    }

    pub(crate) fn has_prompt_draft(&self) -> bool {
        self.has_attachments() || !self.editor.get_expanded_text().is_empty()
    }

    pub(crate) fn load_draft(&self, draft: Draft) {
        let images = draft.attachments.len();
        *self.attachments.lock().expect("image attachments") = draft.attachments;
        if images == 0 {
            self.attachment_status.clear();
        } else {
            self.show_attachment_count(images);
        }
        self.prepare_prompt(&draft.text);
    }

    pub(crate) fn dialog_open(&self) -> bool {
        self.question.lock().expect("question editor").is_some()
    }

    pub fn clear_dialog_input(&self) {
        if let Some(question) = self.question.lock().expect("question editor").as_ref() {
            question.editor.clear();
            self.terminal.request_render(false);
        }
    }

    pub fn notice(&self, text: &str) {
        self.rows
            .add_child(Arc::new(Text::new(safe_text(text), 1, 0)));
        self.terminal.request_render(false);
    }

    pub(crate) fn apply_theme(&self, choice: &ThemeChoice) -> Result<(), String> {
        display_context::with(Some(&self.display), || -> Result<(), String> {
            match choice {
                ThemeChoice::Preset(_, preset) => {
                    theme::apply_theme_preset(*preset);
                    Ok(())
                }
                ThemeChoice::File(_, path) => {
                    let theme = ThemeJson::from_file(path)
                        .and_then(|parsed| parsed.to_theme())
                        .map_err(|error| error.to_string())?;
                    theme::set_theme(theme);
                    Ok(())
                }
            }
        })?;
        self.terminal.request_render(true);
        Ok(())
    }

    pub(crate) fn thinking_hidden(&self) -> bool {
        self.hide_thinking.load(Ordering::Relaxed)
    }

    pub(crate) fn tool_outputs_expanded(&self) -> bool {
        self.tool_outputs_expanded
    }

    pub(crate) fn set_tool_outputs_expanded(&mut self, expanded: bool) {
        self.tool_outputs_expanded = expanded;
        for row in self.tools.values() {
            row.set_expanded(expanded);
        }
        for child in self.rows.get_children() {
            if let Some(panel) = child.as_any().downcast_ref::<BashExecutionComponent>() {
                panel.set_expanded(expanded);
            }
        }
        self.terminal.request_render(true);
    }

    pub(crate) fn set_hide_thinking(&self, hide: bool) {
        self.hide_thinking.store(hide, Ordering::Relaxed);
        for assistant in &self.assistants {
            assistant.component.set_hide_thinking(hide);
            assistant.render_error();
        }
        self.terminal.request_render(true);
    }

    pub(crate) fn set_copy_on_select(&self, copy: bool) {
        self.auto_copy.store(copy, Ordering::Relaxed);
    }

    pub(crate) fn images_visible(&self) -> bool {
        self.show_images.load(Ordering::Relaxed)
    }

    pub(crate) fn set_image_visibility(&self, visible: bool) {
        self.show_images.store(visible, Ordering::Relaxed);
        let mut pending = self.rows.get_children();
        while let Some(child) = pending.pop() {
            if let Some(container) = child.as_any().downcast_ref::<Container>() {
                pending.extend(container.get_children());
            }
            if let Some(image) = child.as_any().downcast_ref::<rpi_tui::Image>() {
                image.set_inline_visible(visible);
            }
            if let Some(assistant) = child.as_any().downcast_ref::<AssistantMessageComponent>() {
                assistant.set_show_images(visible);
            }
        }
        self.terminal.request_render(true);
    }

    pub(crate) fn markdown(&self, text: &str) {
        self.rows
            .add_child(Arc::new(Markdown::new(safe_text(text), 1, 0)));
        self.terminal.request_render(false);
    }

    pub fn show_sessions(&self, sessions: &[Value], offset: usize, total: usize) {
        self.rows.clear();
        for (index, session) in sessions.iter().enumerate() {
            self.notice(&format!(
                "{}. {} ({})",
                offset + index + 1,
                session["title"].as_str().unwrap_or("Untitled session"),
                session["sessionId"].as_str().unwrap_or_default()
            ));
        }
        self.status(&format!(
            "Resume a session · {}–{} of {total} · number to open, n/p to page, Esc to exit",
            offset + 1,
            offset + sessions.len()
        ));
        self.terminal.request_render(true);
    }

    pub fn append_older_to_scrollback(&mut self, messages: &[Value]) -> bool {
        if self.fullscreen {
            return false;
        }
        // The terminal controls regular-mode scrollback. Previously printed
        // lines cannot be prepended, so print the fetched page at the cursor.
        let active_assistant = self.assistant.take();
        self.notice("Earlier messages");
        for message in messages {
            self.message(message, true);
        }
        self.assistant = active_assistant;
        self.terminal.request_render(false);
        true
    }

    pub fn scroll_to_oldest(&self) {
        self.terminal.scroll_to_top();
        self.terminal.request_render(true);
    }

    pub(crate) fn open_search(&self, query: &str) {
        self.search.activate();
        self.search_bar.set_visible(true);
        self.set_search_query(query);
    }

    fn close_search(&self) {
        self.search.deactivate();
        self.search_bar.set_visible(false);
        self.terminal.request_render(false);
    }

    fn set_search_query(&self, query: &str) {
        const MAX_QUERY_BYTES: usize = 4096;
        let query = safe_text(query);
        let query = &query[..query.floor_char_boundary(query.len().min(MAX_QUERY_BYTES))];
        self.search.set_query(query);
        self.search_bar.set_query(query);
        self.refresh_search(None);
    }

    fn refresh_search(&self, backwards: Option<bool>) {
        if let Some(scroll) = self.terminal.get_primary_scroll_view() {
            if let Some(document) = scroll.rendered_document() {
                self.search
                    .update_matches((0..document.len()).filter_map(|row| document.line(row)));
            } else {
                let rows = self.rows.render(self.terminal.width());
                self.search.update_matches(rows.iter().map(String::as_str));
            }
            if let Some(backwards) = backwards {
                let found = if backwards {
                    self.search.previous_match()
                } else {
                    self.search.next_match()
                };
                if let Some(found) = found {
                    scroll.scroll_to(found.line.saturating_sub(scroll.viewport_height() / 2));
                }
            }
        }
        self.search_bar
            .set_match_info(self.search.get_match_index(), self.search.get_match_count());
        self.terminal.request_render(false);
    }

    fn search_key(&self, key: crossterm::event::KeyEvent) {
        if self.bound(&key, keys::SEARCH_CLOSE) || self.bound(&key, keys::CLEAR) {
            self.close_search();
            return;
        }
        if self.bound(&key, keys::SEARCH_PREVIOUS) {
            self.refresh_search(Some(true));
            return;
        }
        if self.bound(&key, keys::SEARCH_NEXT) {
            self.refresh_search(Some(false));
            return;
        }
        match (key.code, key.modifiers) {
            (KeyCode::Backspace, _) => {
                let mut query = self.search.get_query();
                query.pop();
                self.set_search_query(&query);
            }
            (KeyCode::Char(character), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                let mut query = self.search.get_query();
                query.push(character);
                self.set_search_query(&query);
            }
            _ => {}
        }
    }

    pub fn scroll_up(&self) {
        self.terminal.scroll_by(-12);
        self.terminal.request_render(false);
    }

    pub fn scroll_toward_latest(&self, latest: bool) -> bool {
        if !self.fullscreen {
            return false;
        }
        if latest {
            self.terminal.scroll_to_bottom();
        } else {
            self.terminal.scroll_by(12);
        }
        true
    }

    pub fn snapshot(&mut self, messages: &[Value]) {
        self.rows.clear();
        self.assistant = None;
        self.assistants.clear();
        self.tools.clear();
        self.tool_args.clear();
        for message in messages {
            self.message(message, true);
        }
        if let Some(panel) = &self.user_shell {
            self.rows.add_child(panel.clone());
        }
        self.terminal.request_render(true);
    }

    pub fn start_user_shell(&mut self, command: &str, excluded: bool) {
        let panel = Arc::new(BashExecutionComponent::new_with_context(
            safe_text(command),
            excluded,
        ));
        panel.set_expanded(self.tool_outputs_expanded);
        self.rows.add_child(panel.clone());
        self.user_shell = Some(panel);
        self.terminal.request_render(false);
    }

    pub fn user_shell_progress(&self, output: &str) {
        if let Some(panel) = &self.user_shell {
            panel.append_output(output);
            self.terminal.request_render(false);
        }
    }

    pub fn clear_user_shell(&mut self) {
        if let Some(panel) = self.user_shell.take() {
            let row: Arc<dyn Component> = panel;
            self.rows.remove_child(&row);
            self.terminal.request_render(false);
        }
    }

    pub fn message(&mut self, message: &Value, finished: bool) {
        let show_images = self.images_visible();
        match message["role"].as_str() {
            Some("assistant") => {
                let index = *self.assistant.get_or_insert_with(|| {
                    let component = Arc::new(AssistantMessageComponent::default());
                    component.set_show_images(show_images);
                    component.set_hide_thinking(self.hide_thinking.load(Ordering::Relaxed));
                    self.rows.add_child(component.clone());
                    self.assistants.push(AssistantRow {
                        component,
                        error: None,
                    });
                    self.assistants.len() - 1
                });
                let row = &mut self.assistants[index];
                row.component.set_message_id(&format!("assistant-{index}"));
                row.component.set_streaming(!finished);
                let mut images = ImageBudget::default();
                let blocks = message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|block| match block["type"].as_str()? {
                        "text" => Some(AssistantBlock::Text(safe_text(block["text"].as_str()?))),
                        "thinking" => Some(AssistantBlock::Thinking(safe_text(
                            block["thinking"].as_str()?,
                        ))),
                        "image" => images.decode(block).map(AssistantBlock::Image),
                        "toolCall" => {
                            if let Some(id) = block["id"].as_str() {
                                let args = safe_excerpt(&block["arguments"].to_string(), 4096);
                                self.tool_args.insert(id.to_owned(), args.clone());
                                if let Some(tool) = self.tools.get(id) {
                                    tool.set_args(&args);
                                }
                            }
                            None
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                row.component.update_blocks(&blocks);
                row.error = message["errorMessage"].as_str().map(|error| {
                    (
                        safe_text(error),
                        message["stopReason"].as_str().unwrap_or("error").into(),
                    )
                });
                row.render_error();
                if finished {
                    self.assistant = None;
                }
            }
            Some("user") if finished => {
                self.notice(&format!("You: {}", text_content(&message["content"])));
                let mut images = ImageBudget::default();
                for block in message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|b| b["type"] == "image")
                {
                    self.rows.add_child(images.component(block, show_images));
                }
            }
            Some("bashExecution") if finished => {
                let data = &message["data"];
                let panel = BashExecutionComponent::new_with_context(
                    safe_text(data["command"].as_str().unwrap_or_default()),
                    data["excludeFromContext"] == true,
                );
                panel.append_output(data["output"].as_str().unwrap_or_default());
                panel.set_complete(
                    data["exitCode"]
                        .as_i64()
                        .and_then(|code| i32::try_from(code).ok()),
                    data["cancelled"] == true,
                    BashTruncation {
                        truncated: data["truncated"] == true,
                        full_output_path: data["fullOutputPath"].as_str().map(safe_text),
                    },
                );
                panel.set_expanded(self.tool_outputs_expanded);
                self.rows.add_child(Arc::new(panel));
            }
            Some("toolResult") if finished => {
                if let Some(id) = message["toolCallId"].as_str() {
                    let row = self.tools.entry(id.into()).or_insert_with(|| {
                        ToolRow::new(
                            &self.rows,
                            message["toolName"].as_str().unwrap_or("Tool"),
                            self.tool_args.get(id).map(String::as_str).unwrap_or(""),
                            self.tool_outputs_expanded,
                        )
                    });
                    if !row.finished {
                        row.result(
                            &message["content"],
                            true,
                            message["isError"] == true,
                            show_images,
                        );
                    }
                } else {
                    self.notice(&format!(
                        "{}: {}",
                        message["toolName"].as_str().unwrap_or("Tool"),
                        text_content(&message["content"])
                    ));
                }
            }
            _ => return,
        }
        self.terminal.request_render(false);
    }

    pub fn tool_event(&mut self, event: &Value) {
        let show_images = self.images_visible();
        let Some(id) = event["toolCallId"].as_str() else {
            return;
        };
        let row = self.tools.entry(id.into()).or_insert_with(|| {
            ToolRow::new(
                &self.rows,
                event["toolName"].as_str().unwrap_or("Tool"),
                self.tool_args.get(id).map(String::as_str).unwrap_or(""),
                self.tool_outputs_expanded,
            )
        });
        let finished = event["type"] == "tool_execution_end";
        if !row.finished && event["type"] != "tool_execution_start" {
            let output = if finished {
                &event["result"]
            } else {
                &event["partialResult"]
            };
            row.result(
                output.get("content").unwrap_or(output),
                finished,
                event["isError"] == true,
                show_images,
            );
        }
        self.terminal.request_render(false);
    }

    pub fn prompt(&self, text: &str) -> Result<Value, String> {
        self.attachments
            .lock()
            .expect("image attachments")
            .prompt(text)
    }

    pub fn clear_attachments(&self) {
        *self.attachments.lock().expect("image attachments") = StagedImages::default();
        self.attachment_status.clear();
        self.terminal.request_render(false);
    }

    pub fn has_attachments(&self) -> bool {
        self.attachments.lock().expect("image attachments").len() > 0
    }

    pub fn copy_last_reply(&self, messages: &[Value]) -> Result<(), String> {
        let text = messages
            .iter()
            .rev()
            .filter(|message| message["role"] == "assistant")
            .map(|message| text_content(&message["content"]))
            .find(|text| !text.trim().is_empty())
            .ok_or("No assistant reply to copy")?;
        self.copy_text(&text)
    }

    pub(crate) fn copy_selected_text(&self) -> bool {
        self.copy_selection() || self.editor.copy_selection()
    }

    fn copy_selection(&self) -> bool {
        let Some(text) = self.terminal.selection_text() else {
            return false;
        };
        if let Err(error) = self.copy_text(&text) {
            self.notice(&error);
        } else {
            self.terminal.clear_selection();
        }
        self.terminal.request_render(false);
        true
    }

    pub(crate) fn copy_text(&self, text: &str) -> Result<(), String> {
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        if std::env::var_os("SSH_CONNECTION").is_none()
            && self
                .clipboard(|clipboard| clipboard.set_text(text.to_owned()).is_ok())
                .unwrap_or(false)
        {
            return Ok(());
        }
        if text.len() > 75_000 {
            return Err("Text is too large for the terminal clipboard".into());
        }
        use std::io::Write;
        let mut output = io::stdout().lock();
        write!(output, "\x1b]52;c;{}\x07", STANDARD.encode(text))
            .and_then(|()| output.flush())
            .map_err(|error| format!("Could not write to the terminal clipboard: {error}"))
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn clipboard<T>(&self, read: impl FnOnce(&mut arboard::Clipboard) -> T) -> Option<T> {
        let mut clipboard = self.clipboard.lock().ok()?;
        if clipboard.is_none() {
            *clipboard = arboard::Clipboard::new().ok();
        }
        clipboard.as_mut().map(read)
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn paste_clipboard(&self, editor: &Editor, allow_images: bool) -> bool {
        if allow_images {
            if let Some(bitmap) = self
                .clipboard(|clipboard| clipboard.get_image().ok())
                .flatten()
            {
                let mut attachments = self.attachments.lock().expect("image attachments");
                match attachments.stage_bitmap(bitmap) {
                    Ok(()) => self.show_attachment_count(attachments.len()),
                    Err(error) => self.notice(&error),
                }
                return true;
            }
        }
        if let Some(text) = self
            .clipboard(|clipboard| clipboard.get_text().ok())
            .flatten()
        {
            if allow_images {
                self.paste(&text);
            } else {
                editor.handle_paste(&safe_text(&text));
            }
            return true;
        }
        false
    }

    fn show_attachment_count(&self, count: usize) {
        self.attachment_status
            .replace_children(vec![Arc::new(Text::new(
                format!("Images attached: {count}"),
                1,
                0,
            ))]);
        self.terminal.request_render(false);
    }

    fn paste(&self, text: &str) {
        let mut attachments = self.attachments.lock().expect("image attachments");
        match attachments.stage(text) {
            Some(Ok(())) => self.show_attachment_count(attachments.len()),
            Some(Err(error)) => self.notice(&error),
            None => self.editor.handle_paste(&safe_text(text)),
        }
    }

    fn mouse(&self, mouse: MouseEvent) {
        if self
            .terminal
            .handle_scroll_to_end_indicator_mouse_event(&mouse)
        {
            return;
        }
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            let id = self.terminal.thinking_region_hit(&mouse);
            if let Some(row) = id
                .as_deref()
                .and_then(|id| id.strip_prefix("assistant-"))
                .and_then(|i| i.parse::<usize>().ok())
                .and_then(|i| self.assistants.get(i))
            {
                row.toggle_thinking();
                self.terminal.request_render(false);
                return;
            }
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => self.terminal.scroll_by(-3),
            MouseEventKind::ScrollDown => self.terminal.scroll_by(3),
            _ => {
                self.terminal.handle_selection_mouse_event(&mouse);
                if self.fullscreen
                    && mouse.kind == MouseEventKind::Up(MouseButton::Left)
                    && self.auto_copy.load(Ordering::Relaxed)
                    && self.terminal.selection_dragged()
                {
                    self.copy_selection();
                }
            }
        }
    }

    fn app_key(&self, key: &KeyEvent) -> Option<Input> {
        if self.bound(key, keys::PAGE_UP) {
            return Some(Input::Older);
        }
        if self.bound(key, keys::DEQUEUE) {
            return Some(Input::Dequeue);
        }
        if self.bound(key, keys::EXIT) && !self.has_prompt_draft() {
            return Some(Input::Shortcut(Shortcut::Exit));
        }
        if key.code == KeyCode::Tab && key.modifiers.is_empty() {
            let draft = self.editor.get_text();
            if draft.starts_with('/') && !draft.chars().any(char::is_whitespace) {
                return Some(Input::Shortcut(Shortcut::CompleteCommand));
            }
        }
        [
            (keys::TOOLS_EXPAND, Shortcut::ToggleToolOutputs),
            (keys::THINKING_TOGGLE, Shortcut::ToggleThinkingVisibility),
            (keys::MESSAGE_COPY, Shortcut::Copy),
            (keys::EXTERNAL_EDITOR, Shortcut::ExternalEditor),
            (keys::MODEL_SELECT, Shortcut::ChooseModel),
            (
                keys::MODEL_CYCLE_FORWARD,
                Shortcut::Model { backwards: false },
            ),
            (
                keys::MODEL_CYCLE_BACKWARD,
                Shortcut::Model { backwards: true },
            ),
            (keys::THINKING_CYCLE, Shortcut::Thinking),
            #[cfg(unix)]
            (keys::SUSPEND, Shortcut::Suspend),
        ]
        .into_iter()
        .find(|(id, _)| self.bound(key, id))
        .map(|(_, shortcut)| Input::Shortcut(shortcut))
    }

    fn navigate_key(&self, key: &KeyEvent) -> bool {
        if matches!(key.code, KeyCode::Up | KeyCode::Down)
            && key.modifiers.is_empty()
            && !self.has_attachments()
            && self
                .prompt_recall
                .lock()
                .expect("prompt history")
                .navigate(&self.editor, key.code == KeyCode::Up)
        {
            self.terminal.request_render(false);
            return true;
        }
        if !self.fullscreen || self.has_prompt_draft() {
            return false;
        }
        if self.bound(key, keys::TOP) {
            self.terminal.scroll_to_top();
        } else if self.bound(key, keys::BOTTOM) {
            self.terminal.scroll_to_bottom();
        } else if self.bound(key, keys::PAGE_DOWN) {
            let height = self
                .terminal
                .get_primary_scroll_view()
                .map_or(1, |view| view.viewport_height());
            let page = height.saturating_sub(4).clamp(1, i32::MAX as usize) as i32;
            self.terminal.scroll_by(page);
        } else {
            return false;
        }
        true
    }

    pub fn poll(&self) -> Result<Option<Input>, String> {
        self.terminal.ensure_size();
        let input = self.input.as_ref().ok_or("terminal input is unavailable")?;
        let event = match input.events.as_ref().expect("live input reader").try_recv() {
            Ok(event) => event.map_err(|error| error.to_string())?,
            Err(mpsc::TryRecvError::Empty) => return Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err("terminal input reader closed".into())
            }
        };
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let question = self.question.lock().expect("question editor");
                if question.is_none() {
                    if self.bound(&key, keys::SEARCH) {
                        self.open_search("");
                        return Ok(None);
                    }
                    if self.search.is_active() {
                        self.search_key(key);
                        return Ok(None);
                    }
                }
                if self.bound(&key, keys::CLEAR) {
                    return Ok((key.kind != KeyEventKind::Repeat).then_some(Input::Interrupt));
                }
                if self.bound(&key, keys::INTERRUPT) {
                    return Ok(Some(Input::Escape));
                }
                if question.is_none() {
                    if let Some(input) = self.app_key(&key) {
                        return Ok(Some(input));
                    }
                }
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                if self.bound(&key, keys::PASTE_IMAGE) {
                    let pasted = match question.as_ref().map(|question| &question.editor) {
                        Some(DialogEditor::Secret(editor)) => self
                            .clipboard(|clipboard| clipboard.get_text().ok())
                            .flatten()
                            .is_some_and(|text| {
                                editor.handle_paste(&safe_text(&text));
                                true
                            }),
                        Some(DialogEditor::Text(editor)) => self.paste_clipboard(editor, false),
                        None => self.paste_clipboard(&self.editor, true),
                    };
                    if pasted {
                        self.terminal.request_render(false);
                        return Ok(None);
                    }
                }
                if let Some(question) = question.as_ref() {
                    if key.code == KeyCode::Enter && key.modifiers.is_empty() {
                        return Ok(Some(Input::Submit {
                            text: question.editor.value(),
                            follow_up: false,
                        }));
                    }
                    question.editor.key(key);
                } else if self.bound(&key, keys::MESSAGE_FOLLOW_UP) {
                    let text = self.take_editor_text();
                    self.prompt_recall
                        .lock()
                        .expect("prompt history")
                        .stop_browsing();
                    return Ok(Some(Input::Submit {
                        text,
                        follow_up: true,
                    }));
                } else if !self.navigate_key(&key) {
                    self.editor.handle_key(key);
                }
            }
            Event::Paste(text) => {
                let question = self.question.lock().expect("question editor");
                if let Some(question) = question.as_ref() {
                    question.editor.paste(&text);
                } else if self.search.is_active() {
                    let mut query = self.search.get_query();
                    query.push_str(&text);
                    self.set_search_query(&query);
                } else {
                    self.paste(&text);
                }
            }

            Event::Resize(..) => self.terminal.note_resize(),
            Event::Mouse(mouse) => self.mouse(mouse),
            _ => return Ok(None),
        }
        self.terminal.request_render(false);
        Ok(self.submissions.try_recv().ok().map(|text| {
            self.prompt_recall
                .lock()
                .expect("prompt history")
                .stop_browsing();
            Input::Submit {
                text,
                follow_up: false,
            }
        }))
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        drop(self.input.take());
        self.terminal.stop(Default::default());
    }
}

struct TerminalInput {
    stop: Arc<AtomicBool>,
    events: Option<mpsc::Receiver<io::Result<Event>>>,
    worker: Option<JoinHandle<()>>,
}

impl TerminalInput {
    fn start(terminal: Arc<TuiAltScreen>, progress: bool) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (sender, events) = mpsc::sync_channel(64);
        let worker = std::thread::Builder::new()
            .name("rpi-tui-input".into())
            .spawn(move || {
                let mut filter = ReplyFilter::default();
                if progress {
                    match std::env::var("RPI_PROGRAM_STATUS").as_deref() {
                        Ok("1" | "true" | "on") => terminal.note_program_status_reply(),
                        Ok("0" | "false" | "off") => {}
                        _ => {
                            filter = ReplyFilter::armed(std::time::Instant::now());
                            terminal.probe_program_status();
                        }
                    }
                }
                while !stopping.load(Ordering::Acquire) {
                    if let Some(event) = filter.pop_ready(std::time::Instant::now()) {
                        if sender.send(Ok(event)).is_err() {
                            return;
                        }
                        continue;
                    }
                    let event = match event::poll(Duration::from_millis(50)) {
                        Ok(true) => event::read(),
                        Ok(false) => continue,
                        Err(error) => Err(error),
                    };
                    match event {
                        Ok(event) => {
                            if filter.feed(event, std::time::Instant::now()) {
                                terminal.note_program_status_reply();
                            }
                        }
                        Err(error) => {
                            let _ = sender.send(Err(error));
                            return;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            events: Some(events),
            worker: Some(worker),
        })
    }
}

impl Drop for TerminalInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Release a sender waiting on the bounded queue before joining it.
        drop(self.events.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn text_content(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn safe_text(value: &str) -> String {
    rpi_tui::strip_ansi(value)
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

#[cfg(test)]
mod editor_tests {
    use super::*;

    #[test]
    fn recall_preserves_a_multiline_draft_and_cursor() {
        let mut history = PromptRecall::default();
        let editor = Editor::simple();
        history.remember("older");
        history.remember("newest");
        editor.set_text("你好\ndraft");
        editor.set_cursor(0, 3);
        assert!(history.navigate(&editor, true));
        assert_eq!(editor.get_text(), "newest");
        assert!(history.navigate(&editor, true));
        assert_eq!(editor.get_text(), "older");
        assert!(history.navigate(&editor, false));
        assert!(history.navigate(&editor, false));
        assert_eq!(editor.get_text(), "你好\ndraft");
        assert_eq!(editor.cursor_position(), (0, 3));
    }

    #[test]
    fn extension_draft_reports_the_utf8_byte_cursor() {
        let editor = Editor::simple();
        editor.set_text("first\n甲乙 xyz");
        editor.set_cursor(1, 3);
        assert_eq!(editor_draft(&editor), ("first\n甲乙 xyz".into(), 9));
    }
}
