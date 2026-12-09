use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::time::Duration;

use rpi_extcore::host::HostSession;
use rpi_extcore::protocol::ApiCommand;
use rpi_extcore::reply::ReplyKind;
use rpi_extcore::service::{self, BackendConfig, Service};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::ui::{Input, Screen};
use crate::{Open, Options};

const TICK: Duration = Duration::from_millis(16);

pub async fn run(options: Options, stop: impl Future<Output = ()>) -> Result<(), String> {
    let mut screen = Screen::open(options.fullscreen)?;
    let config = BackendConfig {
        project: std::env::current_dir().map_err(|error| error.to_string())?,
        rpi_bin: options.native,
        registry: options.registry,
        session_dir: options.session_dir,
        ..BackendConfig::default()
    };
    let service = match options.host_socket {
        Some(socket) => Service::with_local_host_socket(config, socket).await,
        None => Service::new(config),
    }
    .map_err(|error| error.to_string())?;
    let result = tokio::select! {
        result = run_session(&service, &mut screen, options.open) => result,
        _ = stop => Ok(()),
    };
    drop(screen);
    service.shutdown().await;
    result
}

async fn run_session(service: &Service, screen: &mut Screen, open: Open) -> Result<(), String> {
    let Some(id) = open_session(service, screen, open).await? else {
        return Ok(());
    };
    let host = service
        .live_session(&id)
        .await
        .ok_or("native RPC session is unavailable")?;
    let subscription = service
        .subscribe_events(&id, Some(u64::MAX))
        .await
        .ok_or("native RPC event stream is unavailable")?;
    let mut events = subscription.receiver;
    let mut closed = subscription.closing;
    let mut state = ViewState::default();
    state.refresh_snapshot(service, &host, &id, screen).await?;
    state.update_model(&host).await?;
    state.render_status(screen);
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = closed.wait_for(|closed| *closed) => return Err("native RPC session closed".into()),
            _ = tick.tick() => {
                if let Some(input) = screen.poll()? {
                    match state.handle_input(service, &host, &id, screen, input).await {
                        Ok(true) => return Ok(()),
                        Ok(false) => {},
                        Err(error) => screen.notice(&error),
                    }
                }
            }
            event = events.recv() => match event {
                Ok(event) if event.seq <= state.seq => {},
                Ok(event) if event.seq == state.seq + 1 => {
                    state.seq = event.seq;
                    state.on_event(screen, &event.value);
                    if event.value["type"] == "agent_settled" {
                        state.refresh_snapshot(service, &host, &id, screen).await?;
                    }
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
                    state.refresh_snapshot(service, &host, &id, screen).await?;
                }
                Err(broadcast::error::RecvError::Closed) => return Err("native RPC event stream closed".into()),
            }
        }
    }
}

async fn open_session(
    service: &Service,
    screen: &Screen,
    open: Open,
) -> Result<Option<String>, String> {
    match open {
        Open::New => {
            screen.status("Opening native RPC session…");
            let (kind, reply) = service::create_session(service, Default::default()).await;
            Ok(Some(required_id(&checked(kind, reply)?)?))
        }
        Open::Saved(id) => reopen(service, &id).await.map(Some),
        Open::Picker => {
            if let Some(id) = picker(service, screen).await? {
                reopen(service, &id).await.map(Some)
            } else {
                Ok(None)
            }
        }
        Open::Area(area) => {
            screen.status("Attaching to native Host area…");
            service.attach_host_area(&area).await?;
            for session in default_project_sessions(service).await {
                let id = required_id(&session)?;
                if service.live_session(&id).await.is_some() {
                    return Ok(Some(id));
                }
            }
            Err("native Host area did not yield a session".into())
        }
    }
}

async fn reopen(service: &Service, id: &str) -> Result<String, String> {
    let (kind, reply) = service::open_session(service, id.to_owned()).await;
    checked(kind, reply)?;
    Ok(id.to_owned())
}

async fn default_project_sessions(service: &Service) -> Vec<Value> {
    let projects = service::list_projects(service).await;
    let project_id = projects["defaultProjectId"].as_str().map(str::to_owned);
    service::list_sessions(
        service,
        service::SessionListQuery {
            project_id,
            archived: Some(false),
            ..Default::default()
        },
    )
    .await
    .get_mut("sessions")
    .and_then(|sessions| sessions.as_array_mut().map(std::mem::take))
    .unwrap_or_default()
}

async fn picker(service: &Service, screen: &Screen) -> Result<Option<String>, String> {
    let mut sessions = default_project_sessions(service).await;
    sessions.truncate(50);
    if sessions.is_empty() {
        return Err("no saved RPC TUI sessions for this project".into());
    }
    screen.status("Resume a session · enter its number, or Esc to exit");
    for (index, session) in sessions.iter().enumerate() {
        screen.notice(&format!(
            "{}. {} ({})",
            index + 1,
            session["title"].as_str().unwrap_or("Untitled session"),
            required_id(session)?
        ));
    }
    let mut tick = tokio::time::interval(TICK);
    loop {
        tick.tick().await;
        match screen.poll()? {
            Some(Input::Escape | Input::Interrupt) => return Ok(None),
            Some(Input::Submit(text)) => {
                if let Some(session) = index(text.trim()).and_then(|i| sessions.get(i)) {
                    return Ok(Some(required_id(session)?));
                }
                screen.status("Choose a listed session number, or Esc to exit");
            }
            None => {}
        }
    }
}

#[derive(Default)]
struct ViewState {
    seq: u64,
    running: bool,
    model: String,
    committed: HashSet<String>,
    dialogs: VecDeque<Value>,
}

impl ViewState {
    async fn update_model(&mut self, host: &HostSession) -> Result<(), String> {
        let native = host.state_unlocked().await?;
        self.model = match (native["provider"].as_str(), native["model"].as_str()) {
            (Some(provider), Some(model)) => format!("{provider}/{model}"),
            (_, Some(model)) => model.to_owned(),
            _ => "no model".into(),
        };
        Ok(())
    }

    async fn refresh_snapshot(
        &mut self,
        service: &Service,
        host: &HostSession,
        id: &str,
        screen: &mut Screen,
    ) -> Result<(), String> {
        let options = service::SnapshotOptions {
            include_history: Some(false),
            ..Default::default()
        };
        let mut attempts = 3;
        let snapshot = loop {
            let reply =
                service::snapshot_with_options(service, id.to_owned(), options.clone()).await;
            attempts -= 1;
            if reply.value["code"] != "snapshot_events_evicted" || attempts == 0 {
                break checked(reply.kind, reply.value)?;
            }
        };
        let messages = snapshot["messages"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        self.committed = messages
            .iter()
            .filter_map(|msg| msg["entryId"].as_str().map(str::to_owned))
            .collect();
        self.seq = snapshot["lastSeq"]
            .as_u64()
            .ok_or("snapshot has no event boundary")?;
        self.running = matches!(
            snapshot["status"].as_str(),
            Some("running" | "awaiting_input")
        );
        self.dialogs = snapshot["pendingDialogs"]
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        screen.snapshot(messages);
        for event in snapshot["events"].as_array().into_iter().flatten() {
            self.update_lifecycle(&event["event"]);
        }
        // The native message page already contains committed entries. Restore
        // only the latest unfinished assistant from extcore's bounded replay.
        if self.running {
            let tail = host.history(None).await;
            let active = tail
                .iter()
                .rev()
                .filter(|event| event.seq <= self.seq)
                .map(|event| &event.value)
                .take_while(|event| {
                    !matches!(
                        event["type"].as_str(),
                        Some("agent_settled" | "message_end")
                    )
                })
                .find(|event| event["message"]["role"] == "assistant");
            if let Some(event) = active {
                self.show_message(screen, event, false);
            }
        }
        self.render_status(screen);
        Ok(())
    }

    fn render_status(&self, screen: &Screen) {
        let state = if self.running {
            "running · Ctrl+C cancels"
        } else {
            "ready · /help"
        };
        screen.status(&format!("rpi-tui · {} · {state}", self.model));
        screen.dialog(&self.dialogs.front().map(dialog_text).unwrap_or_default());
    }

    fn show_message(&mut self, screen: &mut Screen, event: &Value, finished: bool) {
        if let Some(id) = event["messageId"].as_str() {
            if self.committed.contains(id) {
                return;
            }
            if finished {
                self.committed.insert(id.to_owned());
            }
        }
        screen.message(&event["message"], finished);
    }

    fn on_event(&mut self, screen: &mut Screen, event: &Value) {
        match event["type"].as_str() {
            Some("message_update") if event["message"]["role"] == "assistant" => {
                self.show_message(screen, event, false)
            }
            Some("message_end") => self.show_message(screen, event, true),
            Some("tool_execution_start") => screen.notice(&format!(
                "Running tool {}…",
                event["toolName"].as_str().unwrap_or("")
            )),
            _ => self.update_lifecycle(event),
        }
        self.render_status(screen);
    }

    fn update_lifecycle(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("agent_start") => self.running = true,
            Some("ui_dialog_request") => {
                if !self
                    .dialogs
                    .iter()
                    .any(|dialog| dialog["requestId"] == event["requestId"])
                {
                    self.dialogs.push_back(event.clone());
                }
            }
            Some("ui_dialog_closed") => self
                .dialogs
                .retain(|dialog| dialog["requestId"] != event["requestId"]),
            Some("agent_settled") => {
                self.running = false;
                self.dialogs.clear();
            }
            _ => {}
        }
    }

    async fn handle_input(
        &mut self,
        service: &Service,
        host: &HostSession,
        id: &str,
        screen: &mut Screen,
        input: Input,
    ) -> Result<bool, String> {
        if let Some(dialog) = self.dialogs.front() {
            let request = dialog_response(dialog, input)?;
            command(service, id, request).await?;
            self.dialogs.pop_front();
            self.render_status(screen);
            return Ok(false);
        }
        let text = match input {
            Input::Interrupt | Input::Escape => {
                if self.running {
                    host.abort_run().await?;
                    return Ok(false);
                }
                return Ok(matches!(input, Input::Interrupt));
            }
            Input::Submit(text) => text,
        };
        let trimmed = text.trim();
        let (word, args) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        let args = args.trim();
        match word {
            "" => {},
            "/q" | "/quit" | "/exit" => return Ok(true),
            "/abort" => host.abort_run().await?,
            "/help" => screen.notice("Enter sends a message. /models lists models. /model [provider/]id changes model. /thinking LEVEL, /abort, /quit. Ctrl+C cancels a run or exits."),
            "/models" | "/model" if args.is_empty() => {
                let data = command(service, id, json!({"type":"get_available_models"})).await?;
                let models = data["models"].as_array().into_iter().flatten().filter_map(|model| {
                    Some(format!("{}/{}", model["provider"].as_str()?, model["id"].as_str()?))
                }).collect::<Vec<_>>();
                screen.notice(&models.join(" · "));
            }
            "/model" => {
                let (provider, model) = args.split_once('/').map_or((None, args), |(p, m)| (Some(p), m));
                command(service, id, json!({"type":"set_model","modelId":model,"provider":provider})).await?;
                self.update_model(host).await?;
                self.render_status(screen);
            }
            "/thinking" => {
                command(service, id, json!({"type":"set_thinking_level","level":args})).await?;
                screen.notice(&format!("Thinking: {args}"));
            }
            word if word.starts_with('/') => return Err(format!("Unknown command {word}. See /help.")),
            _ if self.running => return Err("A run is in progress. Ctrl+C cancels it.".into()),
            _ => {
                command(service, id, json!({"type":"prompt","message":text})).await?;
                self.running = true;
                self.render_status(screen);
            }
        }
        Ok(false)
    }
}

async fn command(service: &Service, id: &str, request: Value) -> Result<Value, String> {
    let request: ApiCommand = serde_json::from_value(request).map_err(|error| error.to_string())?;
    let (kind, reply) = service::command(service, id.to_owned(), request).await;
    let reply = checked(kind, reply)?;
    if reply["success"] != true {
        return Err(reply["error"]
            .as_str()
            .unwrap_or("native RPC command failed")
            .into());
    }
    Ok(reply.get("data").cloned().unwrap_or_default())
}

fn required_id(value: &Value) -> Result<String, String> {
    value["sessionId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "native RPC session has no ID".into())
}

fn checked(kind: ReplyKind, value: Value) -> Result<Value, String> {
    match kind {
        ReplyKind::Success | ReplyKind::Created => Ok(value),
        _ => Err(value["error"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("native RPC request failed ({kind:?})"))),
    }
}

fn index(text: &str) -> Option<usize> {
    text.parse::<usize>().ok()?.checked_sub(1)
}

fn dialog_text(dialog: &Value) -> String {
    let ui = &dialog["ui"];
    let question = ui["question"]
        .as_str()
        .or_else(|| ui["summary"].as_str())
        .unwrap_or("Input requested");
    let Some(options) = rpi_extcore::dialogs::titles(ui) else {
        return format!("{question} · Esc to cancel");
    };
    if options.is_empty() {
        return format!("{question} · Enter submits, Esc cancels");
    }
    let options = options
        .iter()
        .enumerate()
        .map(|(index, title)| format!("{}. {title}", index + 1))
        .collect::<Vec<_>>();
    let instruction = if ui["allowMultiple"] == true {
        "comma-separated numbers"
    } else {
        "a number"
    };
    let freeform = if ui["allowFreeform"] == true {
        " or a written answer"
    } else {
        ""
    };
    format!(
        "{question}\n{}\nEnter {instruction}{freeform}, or Esc to cancel",
        options.join(" · ")
    )
}

fn dialog_response(dialog: &Value, input: Input) -> Result<Value, String> {
    let id = dialog["requestId"]
        .as_str()
        .ok_or("dialog has no request ID")?;
    let ui = &dialog["ui"];
    let Input::Submit(text) = input else {
        return Ok(rpi_extcore::dialogs::answer(
            id,
            ui,
            &json!({"cancelled":true}),
        ));
    };
    let options = rpi_extcore::dialogs::titles(ui).ok_or("unsupported dialog options")?;
    let selections = text
        .split(',')
        .map(|v| index(v.trim()).and_then(|index| options.get(index).copied()))
        .collect::<Option<Vec<_>>>();
    let values = selections.unwrap_or_else(|| vec![text.trim()]);
    let answer = rpi_extcore::dialogs::answer(id, ui, &json!({"answer":{"values":values}}));
    if answer["cancelled"] == true {
        return Err("Enter a valid dialog answer or press Esc to cancel".into());
    }
    Ok(answer)
}
