//! Terminal presentation and input. Native session state lives in extcore.

use std::io::{self, IsTerminal};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};
use rpi_tui::{
    AssistantBlock, AssistantMessageComponent, Container, Editor, Focusable, ProcessTerminal,
    ScrollView, StackChild, StackEntry, Text, TuiAltScreen, VStack, TUI,
};
use serde_json::Value;

pub enum Input {
    Submit(String),
    Interrupt,
    Escape,
}

pub struct Screen {
    terminal: Arc<TuiAltScreen>,
    editor: Arc<Editor>,
    submissions: mpsc::Receiver<String>,
    input: Option<TerminalInput>,
    rows: Arc<Container>,
    status: Arc<Text>,
    dialog: Arc<Text>,
    assistant: Option<Arc<AssistantMessageComponent>>,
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
            StackChild::Entry(StackEntry::new(editor.clone()).shrink(0).min_size(3)),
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
            terminal,
            editor,
            submissions,
            input: None,
            rows,
            status,
            dialog,
            assistant: None,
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

    pub fn dialog(&self, text: &str) {
        self.dialog.set_text(safe_text(text));
        self.terminal.request_render(false);
    }

    pub fn notice(&self, text: &str) {
        self.rows
            .add_child(Arc::new(Text::new(safe_text(text), 1, 0)));
        self.terminal.request_render(false);
    }

    pub fn snapshot(&mut self, messages: &[Value]) {
        self.rows.clear();
        self.assistant = None;
        for message in messages {
            self.message(message, true);
        }
        self.terminal.request_render(true);
    }

    pub fn message(&mut self, message: &Value, finished: bool) {
        match message["role"].as_str() {
            Some("assistant") => {
                let assistant = self.assistant.get_or_insert_with(|| {
                    let row = Arc::new(AssistantMessageComponent::default());
                    self.rows.add_child(row.clone());
                    row
                });
                assistant.set_streaming(!finished);
                let blocks: Vec<_> = message["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|block| match block["type"].as_str()? {
                        "text" => Some(AssistantBlock::Text(safe_text(block["text"].as_str()?))),
                        "thinking" => Some(AssistantBlock::Thinking(safe_text(
                            block["thinking"].as_str()?,
                        ))),
                        _ => None,
                    })
                    .collect();
                assistant.update_blocks(&blocks);
                if let Some(error) = message["errorMessage"].as_str() {
                    assistant.update_error(
                        &safe_text(error),
                        message["stopReason"].as_str().unwrap_or("error"),
                    );
                }
                if finished {
                    self.assistant = None;
                }
            }
            Some("user") if finished => {
                self.notice(&format!("You: {}", text_content(&message["content"])))
            }
            Some("toolResult") if finished => {
                let tool = message["toolName"].as_str().unwrap_or("Tool");
                self.notice(&format!("{tool}: {}", text_content(&message["content"])));
            }
            _ => return,
        }
        self.terminal.request_render(false);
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
                if key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL {
                    return Ok(Some(Input::Interrupt));
                }
                if key.code == KeyCode::Esc {
                    return Ok(Some(Input::Escape));
                }
                self.editor.handle_key(key);
            }
            Event::Paste(text) => self.editor.handle_paste(&safe_text(&text)),
            Event::Resize(..) => self.terminal.note_resize(),
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.terminal.scroll_by(-3),
                MouseEventKind::ScrollDown => self.terminal.scroll_by(3),
                _ => {}
            },
            _ => return Ok(None),
        }
        self.terminal.request_render(false);
        Ok(self.submissions.try_recv().ok().map(Input::Submit))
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
