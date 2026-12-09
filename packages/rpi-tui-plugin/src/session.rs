//! TUI session — the core event loop that reproduces `rpi-cli`'s
//! `interactive_tui::interactive_tui()` as a plugin.
//!
//! The session owns:
//! - the terminal + TUI (rpi-tui)
//! - the layout root (scrollview + dock with editor/footer)
//! - the key dispatch loop (crossterm read on a blocking thread)
//! - the render tick (spinner animation, repaint)
//! - the host callback bridge (send prompt, abort, get state)

use std::collections::HashMap;
use std::io::IsTerminal;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use rpi_plugin_sdk::{HostTuiCallbacks, StbStringRef};
use rpi_tui::{
    theme, AltScreenSearch, AssistantBlock, AssistantMessageComponent, AssistantMessageOptions,
    AutocompleteManager, BashExecutionComponent, Component, Container, Editor,
    EditorOptions, EditorStyle, FilePathAutocompleteProvider, Focusable, FollowMode,
    FooterComponent, Keybindings, Loader, ProcessTerminal, ScrollView, ScrollViewOptions,
    SearchBar, SearchableSelectList, SelectItem, SelectList, SlashCommand,
    SlashCommandAutocompleteProvider, Spacer, StackChild, StackEntry, Text, ThemeManager,
    ToolExecutionComponent, TuiAltScreen, UserMessageComponent, VStack, TUI,
};
use tokio::sync::mpsc;

// ---------------------------------------------------------------------------
// TuiMessage — internal message channel
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum TuiMessage {
    UserInput(String),
    AgentEvent(AgentEventEnvelope),
    Exit,
}

#[derive(Debug, Clone)]
pub enum AgentEventEnvelope {
    AssistantStart { blocks: Vec<AssistantBlock> },
    AssistantUpdate { blocks: Vec<AssistantBlock> },
    AssistantEnd { blocks: Vec<AssistantBlock> },
    ToolStart { id: String, name: String, args: String },
    ToolEnd { id: String, result: String, is_error: bool },
}

// ---------------------------------------------------------------------------
// TuiState
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Idle,
    Working,
}

pub struct TuiState {
    pub status: Mutex<RunStatus>,
    pub chat_container: Arc<Container>,
    pub footer: Arc<FooterComponent>,
    pub editor: Arc<Editor>,
    pub tui: Arc<TuiAltScreen>,
    pub active_selector: Mutex<Option<Arc<dyn Component + Send + Sync>>>,
    pub hide_thinking: Mutex<bool>,
    pub tool_components: Mutex<HashMap<String, Arc<ToolExecutionComponent>>>,
    pub bash_components: Mutex<HashMap<String, Arc<BashExecutionComponent>>>,
    pub current_assistant: Mutex<Option<Arc<AssistantMessageComponent>>>,
    pub last_assistant_text: Mutex<String>,
    pub history: Mutex<Vec<String>>,
    pub history_index: Mutex<i32>,
    pub autocomplete: AutocompleteManager,
    pub autocomplete_container: Arc<Container>,
    pub theme_manager: Arc<ThemeManager>,
    pub show_images: Mutex<bool>,
    pub message_seq: AtomicU64,
    pub search: Arc<AltScreenSearch>,
    pub search_bar: Arc<SearchBar>,
    pub callbacks: &'static HostTuiCallbacks,
}

// ---------------------------------------------------------------------------
// TuiSession
// ---------------------------------------------------------------------------

pub struct TuiSession {
    callbacks: &'static HostTuiCallbacks,
    state: Arc<TuiState>,
    tx: mpsc::UnboundedSender<TuiMessage>,
    rx: Mutex<mpsc::UnboundedReceiver<TuiMessage>>,
    running: Arc<Mutex<bool>>,
}

impl TuiSession {
    pub fn new(callbacks: &HostTuiCallbacks) -> Result<Self, String> {
        if !std::io::stdout().is_terminal() {
            return Err("stdout is not a terminal".to_string());
        }

        let (tx, rx) = mpsc::unbounded_channel::<TuiMessage>();

        // Terminal + TUI
        let terminal = Box::new(ProcessTerminal::new());
        let tui = Arc::new(TuiAltScreen::new(terminal, true, None));

        // Theme
        let theme_manager = Arc::new(ThemeManager::new());
        theme_manager.set(theme());

        // Containers
        let chat_container = Arc::new(Container::new());
        let autocomplete_container = Arc::new(Container::new());

        // Editor
        let keybindings = Arc::new(Keybindings::new());
        let editor = Arc::new(Editor::new(
            EditorOptions::default(),
            EditorStyle::default(),
            keybindings.clone(),
        ));

        // Footer
        let footer = Arc::new(FooterComponent::new());
        footer.set_hints(
            "Enter: Send | Shift+Enter: New line | Ctrl+C: Clear/Exit | Esc: Abort | Ctrl+L: Model | Ctrl+P: Cycle | /help",
        );

        // Status + loader
        let _status_container = Arc::new(Container::new());
        let _loader = Arc::new(Loader::with_text("Working…"));

        // Autocomplete
        let slash_commands = vec![
            SlashCommand { name: "/help".into(), description: "Show help".into() },
            SlashCommand { name: "/model".into(), description: "Switch model".into() },
            SlashCommand { name: "/theme".into(), description: "Change theme".into() },
            SlashCommand { name: "/exit".into(), description: "Exit".into() },
            SlashCommand { name: "/abort".into(), description: "Abort run".into() },
        ];
        let mut combined = rpi_tui::CombinedAutocompleteProvider::new();
        combined.add_provider(Arc::new(SlashCommandAutocompleteProvider::new(slash_commands)));
        combined.add_provider(Arc::new(FilePathAutocompleteProvider::with_root(
            std::env::current_dir().unwrap_or_default(),
        )));
        let autocomplete = AutocompleteManager::new();
        autocomplete.set_provider(Arc::new(combined));

        let search = Arc::new(AltScreenSearch::new());
        let search_bar = Arc::new(SearchBar::new());

        let state = Arc::new(TuiState {
            status: Mutex::new(RunStatus::Idle),
            chat_container: chat_container.clone(),
            footer: footer.clone(),
            editor: editor.clone(),
            tui: tui.clone(),
            active_selector: Mutex::new(None),
            hide_thinking: Mutex::new(false),
            tool_components: Mutex::new(HashMap::new()),
            bash_components: Mutex::new(HashMap::new()),
            current_assistant: Mutex::new(None),
            last_assistant_text: Mutex::new(String::new()),
            history: Mutex::new(Vec::new()),
            history_index: Mutex::new(-1),
            autocomplete,
            autocomplete_container: autocomplete_container.clone(),
            theme_manager: theme_manager.clone(),
            show_images: Mutex::new(true),
            message_seq: AtomicU64::new(0),
            search: search.clone(),
            search_bar: search_bar.clone(),
            callbacks: unsafe { &*(callbacks as *const HostTuiCallbacks) },
        });

        // Build layout root: VStack[ scrollview(basis:0 grow:1), dock(shrink:1) ]
        // dock = VStack[ status, autocomplete, editor_container(shrink:0 min:3), footer ]

        let document_container = Arc::new(Container::new());
        document_container.add_child(chat_container.clone());
        document_container.add_child(Arc::new(Spacer::new(1)));

        let scroll_view = Arc::new(ScrollView::new(
            document_container.clone(),
            ScrollViewOptions {
                follow: FollowMode::End,
                primary: true,
                ..Default::default()
            },
        ));

        let editor_container = Arc::new(Container::new());
        editor_container.add_child(editor.clone());

        let dock = Arc::new(VStack::from_children(vec![
            StackChild::Entry(StackEntry::new(_status_container.clone())),
            StackChild::Entry(StackEntry::new(autocomplete_container.clone())),
            StackChild::Entry(
                StackEntry::new(editor_container.clone())
                    .shrink(0)
                    .min_size(3),
            ),
            StackChild::Entry(StackEntry::new(search_bar.clone())),
            StackChild::Entry(StackEntry::new(footer.clone())),
        ]));

        let transcript_stack = Arc::new(rpi_tui::HStack::from_entries(vec![
            StackEntry::new(scroll_view.clone())
                .basis(0)
                .grow(1)
                .shrink(1)
                .min_size(1),
        ]));
        let root = VStack::from_children(vec![
            StackChild::Entry(
                StackEntry::new(transcript_stack.clone())
                    .basis(0)
                    .grow(1)
                    .shrink(1)
                    .min_size(1),
            ),
            StackChild::Entry(StackEntry::new(dock).shrink(1)),
        ]);

        tui.set_layout_root(Some(Arc::new(root) as Arc<dyn Component>));
        tui.set_focus(Some(editor.clone()));
        editor.set_focused(true);

        Ok(Self {
            callbacks: unsafe { &*(callbacks as *const HostTuiCallbacks) },
            state,
            tx,
            rx: Mutex::new(rx),
            running: Arc::new(Mutex::new(true)),
        })
    }

    /// Run the TUI session. Blocks until the user quits. Returns exit code.
    pub fn run(&self) -> i32 {
        // Submit handler
        let state = Arc::clone(&self.state);
        let tx = self.tx.clone();
        let tui = Arc::clone(&self.state.tui);

        self.state.editor.on_submit(Arc::new(move |text: &str| {
            let text = text.trim();
            if text.is_empty() {
                return;
            }
            if text.starts_with('/') {
                Self::dispatch_slash(text, &state, &tx);
                return;
            }
            let _ = tx.send(TuiMessage::UserInput(text.to_string()));
            Self::add_user_message(&state, text);
            if let Some(scroll) = tui.get_primary_scroll_view() {
                scroll.scroll_to_end();
            }
            tui.request_render(false);
            Self::push_history(&state, text);
        }));

        // Start render scheduler + readerless
        self.state.tui.start_render_scheduler();
        self.state.tui.start_readerless();

        // Key dispatch loop (spawn_blocking)
        let running = Arc::clone(&self.running);
        let tx_key = self.tx.clone();
        let tui_key = Arc::clone(&self.state.tui);
        let editor_key = Arc::clone(&self.state.editor);
        let state_key = Arc::clone(&self.state);

        let key_handle = tokio::task::spawn_blocking(move || {
            let mut last_sigint_time: Option<Instant> = None;
            loop {
                if !*running.lock().unwrap() {
                    break;
                }
                if crossterm::event::poll(std::time::Duration::from_millis(100)).unwrap_or(false) {
                    match crossterm::event::read() {
                        Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => {
                            Self::handle_key(&key, &state_key, &tx_key, &tui_key, &editor_key, &mut last_sigint_time);
                        }
                        Ok(Event::Resize(_cols, _rows)) => {
                            tui_key.ensure_size();
                        }
                        _ => {}
                    }
                }
            }
        });

        // Main message loop
        while *self.running.lock().unwrap() {
            // Drain available messages (non-blocking)
            let mut exit_requested = false;
            while let Ok(msg) = self.rx.lock().unwrap().try_recv() {
                match msg {
                    TuiMessage::UserInput(text) => {
                        if text.is_empty() {
                            exit_requested = true;
                        } else {
                            Self::send_prompt(self.callbacks, &text);
                        }
                    }
                    TuiMessage::AgentEvent(event) => {
                        Self::handle_agent_event(&event, &self.state, &self.state.tui);
                    }
                    TuiMessage::Exit => {
                        exit_requested = true;
                    }
                }
            }
            if exit_requested {
                break;
            }
            // Idle sleep
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        // Signal key loop to stop
        *self.running.lock().unwrap() = false;
        // Detach the key handle (it checks `running` and exits)
        drop(key_handle);

        0
    }

    // -----------------------------------------------------------------------
    // Key handling
    // -----------------------------------------------------------------------

    fn handle_key(
        key: &KeyEvent,
        state: &Arc<TuiState>,
        tx: &mpsc::UnboundedSender<TuiMessage>,
        tui: &Arc<TuiAltScreen>,
        editor: &Arc<Editor>,
        last_sigint_time: &mut Option<Instant>,
    ) {
        // Check if a selector is active
        if state.active_selector.lock().unwrap().is_some() {
            // Selector key handling would go here
            tui.request_render(false);
            return;
        }

        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let now = Instant::now();
                match last_sigint_time {
                    Some(last) if now.duration_since(*last) < std::time::Duration::from_millis(500) => {
                        // Double Ctrl+C — exit
                        let _ = tx.send(TuiMessage::Exit);
                    }
                    _ => {
                        *last_sigint_time = Some(now);
                        let status = *state.status.lock().unwrap();
                        if status == RunStatus::Working {
                            Self::send_abort(state);
                        } else {
                            editor.clear();
                        }
                    }
                }
                tui.request_render(false);
            }
            KeyCode::Esc => {
                let status = *state.status.lock().unwrap();
                if status == RunStatus::Working {
                    Self::send_abort(state);
                }
                tui.request_render(false);
            }
            KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                Self::open_model_selector(state);
            }
            KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                tui.request_render(false);
            }
            KeyCode::Char('t') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let mut hide = state.hide_thinking.lock().unwrap();
                *hide = !*hide;
                tui.request_render(false);
            }
            KeyCode::Up => {
                let history = state.history.lock().unwrap();
                let mut index = state.history_index.lock().unwrap();
                if !history.is_empty() {
                    if *index < 0 {
                        *index = history.len() as i32 - 1;
                    } else if *index > 0 {
                        *index -= 1;
                    }
                    if let Some(msg) = history.get(*index as usize) {
                        editor.set_text(msg);
                    }
                }
                drop(history);
                drop(index);
                tui.request_render(false);
            }
            KeyCode::Down => {
                let mut index = state.history_index.lock().unwrap();
                if *index >= 0 {
                    *index += 1;
                    let history = state.history.lock().unwrap();
                    if let Some(msg) = history.get(*index as usize) {
                        editor.set_text(msg);
                    } else {
                        *index = -1;
                        editor.clear();
                    }
                }
                drop(index);
                tui.request_render(false);
            }
            _ => {
                if editor.is_focused() {
                    let _ = editor.handle_key(*key);
                    tui.request_render(false);
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Slash command dispatch
    // -----------------------------------------------------------------------

    fn dispatch_slash(text: &str, state: &Arc<TuiState>, tx: &mpsc::UnboundedSender<TuiMessage>) {
        let chat = state.chat_container.clone();
        let tui = Arc::clone(&state.tui);
        match text {
            "/help" => {
                Self::add_note_message(&chat, "Commands: /help, /model, /theme, /exit, /abort");
            }
            "/exit" | "/quit" => {
                let _ = tx.send(TuiMessage::Exit);
            }
            "/abort" => {
                Self::send_abort(state);
            }
            "/model" => {
                Self::open_model_selector(state);
            }
            "/theme" => {
                Self::add_note_message(&chat, "Theme selector (stub — use /theme in native TUI)");
            }
            _ => {
                Self::add_note_message(&chat, &format!("Unknown command: {text}"));
            }
        }
        tui.request_render(false);
    }

    fn open_model_selector(state: &Arc<TuiState>) {
        let catalog_json = Self::fetch_model_catalog(state.callbacks);
        let items: Vec<SelectItem> = serde_json::from_str::<Vec<serde_json::Value>>(&catalog_json)
            .unwrap_or_default()
            .into_iter()
            .map(|m| {
                let id = m.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                SelectItem {
                    value: id.clone(),
                    label: id,
                    description: None,
                    search_text: None,
                }
            })
            .collect();
        if items.is_empty() {
            Self::add_note_message(&state.chat_container, "No models available");
            state.tui.request_render(false);
            return;
        }
        let list = Arc::new(SelectList::new(items, 10));
        let selector = Arc::new(SearchableSelectList::new(
            Some("Select model"),
            None,
            list,
        ));
        *state.active_selector.lock().unwrap() = Some(selector as Arc<dyn Component + Send + Sync>);
        state.tui.request_render(false);
    }

    fn fetch_model_catalog(callbacks: &HostTuiCallbacks) -> String {
        // Calls host callback get_model_catalog(out_ptr, user_data)
        let mut out = rpi_plugin_sdk::StbString::empty();
        let out_ptr: *mut rpi_plugin_sdk::StbString = &mut out;
        let rc = match callbacks.get_model_catalog {
            Some(f) => f(out_ptr, std::ptr::null_mut()),
            None => return String::new(),
        };
        if rc != 0 || out.is_empty() {
            return String::new();
        }
        let text = unsafe { out.to_string_lossy() };
        unsafe { out.free_with(Some(callbacks.free_string)) };
        text
    }

    // -----------------------------------------------------------------------
    // Host callbacks
    // -----------------------------------------------------------------------

    fn send_abort(state: &Arc<TuiState>) {
        // Stub: in a full implementation this calls callbacks.abort()
        *state.status.lock().unwrap() = RunStatus::Idle;
    }

    fn send_prompt(callbacks: &HostTuiCallbacks, text: &str) {
        if let Some(send) = callbacks.send_prompt {
            let text_ref = StbStringRef::from_str(text);
            send(text_ref, std::ptr::null_mut());
        }
    }

    // -----------------------------------------------------------------------
    // Transcript rendering
    // -----------------------------------------------------------------------

    fn add_user_message(state: &Arc<TuiState>, text: &str) {
        let component = Arc::new(UserMessageComponent::new(text.to_string()));
        state.chat_container.add_child(component);
        state.message_seq.fetch_add(1, Ordering::SeqCst);
    }

    fn add_assistant_message(state: &Arc<TuiState>, text: &str) {
        let component = Arc::new(AssistantMessageComponent::new(AssistantMessageOptions::default()));
        component.update_blocks(&[AssistantBlock::Text(text.to_string())]);
        state.chat_container.add_child(component);
        state.message_seq.fetch_add(1, Ordering::SeqCst);
    }

    fn add_note_message(container: &Arc<Container>, text: &str) {
        let note = Arc::new(Text::new(text, 1, 0));
        container.add_child(note);
    }

    fn push_history(state: &Arc<TuiState>, text: &str) {
        let mut history = state.history.lock().unwrap();
        history.push(text.to_string());
        *state.history_index.lock().unwrap() = -1;
    }

    // -----------------------------------------------------------------------
    // Agent event handling
    // -----------------------------------------------------------------------

    fn handle_agent_event(
        event: &AgentEventEnvelope,
        state: &Arc<TuiState>,
        _tui: &Arc<TuiAltScreen>,
    ) {
        match event {
            AgentEventEnvelope::AssistantStart { blocks } => {
                let component = Arc::new(AssistantMessageComponent::new(
                    AssistantMessageOptions::default(),
                ));
                component.update_blocks(blocks);
                *state.current_assistant.lock().unwrap() = Some(component.clone());
                state.chat_container.add_child(component);
            }
            AgentEventEnvelope::AssistantUpdate { blocks } => {
                if let Some(comp) = state.current_assistant.lock().unwrap().as_ref() {
                    comp.update_blocks(blocks);
                }
            }
            AgentEventEnvelope::AssistantEnd { blocks } => {
                let text: String = blocks
                    .iter()
                    .filter_map(|b| match b {
                        AssistantBlock::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                *state.last_assistant_text.lock().unwrap() = text.clone();
                Self::add_assistant_message(state, &text);
                *state.current_assistant.lock().unwrap() = None;
            }
            AgentEventEnvelope::ToolStart { id, name, args } => {
                let comp = Arc::new(ToolExecutionComponent::new(name, args));
                state.tool_components.lock().unwrap().insert(id.clone(), comp);
            }
            AgentEventEnvelope::ToolEnd { id, .. } => {
                if let Some(comp) = state.tool_components.lock().unwrap().remove(id) {
                    state.chat_container.add_child(comp);
                }
            }
        }
    }
}
