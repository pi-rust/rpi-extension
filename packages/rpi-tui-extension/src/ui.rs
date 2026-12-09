//! Terminal presentation and input. Native session state lives in extcore.

mod images;
mod tools;

use std::collections::HashMap;
use std::io::{self, IsTerminal};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD, Engine};
use crossterm::event::{
    self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use rpi_tui::{
    AssistantBlock, AssistantMessageComponent, Container, Editor, Focusable, Markdown,
    ProcessTerminal, ScrollView, StackChild, StackEntry, Text, TuiAltScreen, VStack, TUI,
};
use serde_json::Value;

use images::{ImageBudget, StagedImages};
use tools::{safe_excerpt, ToolRow};

pub enum Input {
    Submit { text: String, follow_up: bool },
    Interrupt,
    Escape,
    Older,
    Dequeue,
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
    terminal: Arc<TuiAltScreen>,
    editor: Arc<Editor>,
    submissions: mpsc::Receiver<String>,
    input: Option<TerminalInput>,
    rows: Arc<Container>,
    status: Arc<Text>,
    dialog: Arc<Text>,
    editor_slot: Arc<Container>,
    question: Mutex<Option<Question>>,
    attachments: Mutex<StagedImages>,
    attachment_status: Arc<Container>,
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    clipboard: Mutex<Option<arboard::Clipboard>>,
    assistant: Option<usize>,
    assistants: Vec<AssistantRow>,
    tools: HashMap<String, ToolRow>,
    tool_args: HashMap<String, String>,
}

struct Question {
    id: String,
    editor: Arc<Editor>,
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
        let editor = Arc::new(Editor::simple());
        let editor_slot = Arc::new(Container::new());
        editor_slot.add_child(editor.clone());
        let attachment_status = Arc::new(Container::new());
        let scroll = Arc::new(ScrollView::primary(rows.clone()));
        let root = Arc::new(VStack::from_children(vec![
            StackChild::Entry(
                StackEntry::new(scroll)
                    .basis(0)
                    .grow(1)
                    .shrink(1)
                    .min_size(1),
            ),
            StackChild::Entry(StackEntry::new(status.clone())),
            StackChild::Entry(StackEntry::new(dialog.clone())),
            StackChild::Entry(StackEntry::new(attachment_status.clone())),
            StackChild::Entry(StackEntry::new(editor_slot.clone()).shrink(0).min_size(3)),
        ]));
        let terminal = Arc::new(TuiAltScreen::new(
            Box::new(ProcessTerminal::new()),
            false,
            None,
        ));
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
            terminal,
            editor,
            submissions,
            input: None,
            rows,
            status,
            dialog,
            editor_slot,
            question: Mutex::new(None),
            attachments: Mutex::default(),
            attachment_status,
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            clipboard: Mutex::default(),
            assistant: None,
            assistants: Vec::new(),
            tools: HashMap::new(),
            tool_args: HashMap::new(),
        };
        screen.terminal.start_render_scheduler();
        screen.terminal.start_readerless();
        screen.input = Some(TerminalInput::start().map_err(|error| error.to_string())?);
        Ok(screen)
    }

    pub fn status(&self, text: &str) {
        self.status.set_text(safe_text(text));
        self.terminal.request_render(false);
    }

    pub fn dialog(&self, request_id: Option<&str>, text: &str, initial: Option<&str>) {
        if self.dialog.get_text() != safe_text(text) {
            self.dialog.set_text(safe_text(text));
            self.terminal.request_render(false);
        }
        let mut question = self.question.lock().expect("question editor");
        if question.as_ref().map(|q| q.id.as_str()) == request_id {
            return;
        }
        if let Some(previous) = question.take() {
            previous.editor.set_focused(false);
        }
        let editor = if let Some(id) = request_id {
            self.editor.set_focused(false);
            let editor = Arc::new(Editor::simple());
            if let Some(initial) = initial {
                editor.set_text(&safe_text(initial));
            }
            *question = Some(Question {
                id: id.to_owned(),
                editor: editor.clone(),
            });
            editor
        } else {
            self.editor.clone()
        };
        self.editor_slot.replace_children(vec![editor.clone()]);
        self.terminal.set_focus(Some(editor.clone()));
        editor.set_focused(true);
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
        self.editor.set_text(text);
        let mut lines = text.split('\n');
        let row = lines.clone().count().saturating_sub(1);
        self.editor
            .set_cursor(row, lines.next_back().map(str::len).unwrap_or(0));
        self.terminal.request_render(false);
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

    pub fn clear_dialog_input(&self) {
        if let Some(question) = self.question.lock().expect("question editor").as_ref() {
            question.editor.set_text("");
            self.terminal.request_render(false);
        }
    }

    pub fn notice(&self, text: &str) {
        self.rows
            .add_child(Arc::new(Text::new(safe_text(text), 1, 0)));
        self.terminal.request_render(false);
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
        self.terminal.request_render(true);
    }

    pub fn message(&mut self, message: &Value, finished: bool) {
        match message["role"].as_str() {
            Some("assistant") => {
                let index = *self.assistant.get_or_insert_with(|| {
                    let component = Arc::new(AssistantMessageComponent::default());
                    component.set_show_images(true);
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
                    self.rows.add_child(images.component(block));
                }
            }
            Some("toolResult") if finished => {
                if let Some(id) = message["toolCallId"].as_str() {
                    let row = self.tools.entry(id.into()).or_insert_with(|| {
                        ToolRow::new(
                            &self.rows,
                            message["toolName"].as_str().unwrap_or("Tool"),
                            self.tool_args.get(id).map(String::as_str).unwrap_or(""),
                        )
                    });
                    if !row.finished {
                        row.result(&message["content"], true, message["isError"] == true);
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
        let Some(id) = event["toolCallId"].as_str() else {
            return;
        };
        let row = self.tools.entry(id.into()).or_insert_with(|| {
            ToolRow::new(
                &self.rows,
                event["toolName"].as_str().unwrap_or("Tool"),
                self.tool_args.get(id).map(String::as_str).unwrap_or(""),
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

    fn copy_selection(&self) -> bool {
        let Some(text) = self.terminal.selection_text() else {
            return false;
        };
        if let Err(error) = self.copy_text(&text) {
            self.notice(&error);
        }
        self.terminal.clear_selection();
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
            }
        }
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
                if key.code == KeyCode::PageUp && question.is_none() {
                    return Ok(Some(Input::Older));
                }
                if question.is_none() && key.modifiers == KeyModifiers::ALT {
                    let shortcut = if cfg!(windows) {
                        KeyCode::Char('q')
                    } else {
                        KeyCode::Up
                    };
                    if key.code == shortcut {
                        return Ok(Some(Input::Dequeue));
                    }
                }
                if key.code == KeyCode::Char('c')
                    && key.modifiers == KeyModifiers::CONTROL
                    && self.copy_selection()
                {
                    return Ok(None);
                }
                if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL {
                    return Ok(Some(Input::Interrupt));
                }
                if key.code == KeyCode::Esc {
                    return Ok(Some(Input::Escape));
                }
                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                if key.code == KeyCode::Char('v') && key.modifiers == KeyModifiers::CONTROL {
                    let editor = question
                        .as_ref()
                        .map_or(self.editor.as_ref(), |question| question.editor.as_ref());
                    if self.paste_clipboard(editor, question.is_none()) {
                        self.terminal.request_render(false);
                        return Ok(None);
                    }
                }
                if let Some(question) = question.as_ref() {
                    if key.code == KeyCode::Enter && key.modifiers.is_empty() {
                        return Ok(Some(Input::Submit {
                            text: question.editor.get_expanded_text(),
                            follow_up: false,
                        }));
                    }
                    question.editor.handle_key(key);
                } else if (key.code == KeyCode::Enter && key.modifiers == KeyModifiers::ALT)
                    || (cfg!(windows)
                        && key.code == KeyCode::Char('q')
                        && key.modifiers == KeyModifiers::CONTROL)
                {
                    let text = self.editor.get_expanded_text();
                    self.editor.clear();
                    self.terminal.request_render(false);
                    return Ok(Some(Input::Submit {
                        text,
                        follow_up: true,
                    }));
                } else {
                    self.editor.handle_key(key);
                }
            }
            Event::Paste(text) => {
                let question = self.question.lock().expect("question editor");
                if let Some(question) = question.as_ref() {
                    question.editor.handle_paste(&safe_text(&text));
                } else {
                    self.paste(&text);
                }
            }

            Event::Resize(..) => self.terminal.note_resize(),
            Event::Mouse(mouse) => self.mouse(mouse),
            _ => return Ok(None),
        }
        self.terminal.request_render(false);
        Ok(self.submissions.try_recv().ok().map(|text| Input::Submit {
            text,
            follow_up: false,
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
    fn start() -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (sender, events) = mpsc::sync_channel(64);
        let worker = std::thread::Builder::new()
            .name("rpi-tui-input".into())
            .spawn(move || {
                while !stopping.load(Ordering::Acquire) {
                    let event = match event::poll(Duration::from_millis(50)) {
                        Ok(true) => event::read(),
                        Ok(false) => continue,
                        Err(error) => Err(error),
                    };
                    let failed = event.is_err();
                    if sender.send(event).is_err() || failed {
                        break;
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
