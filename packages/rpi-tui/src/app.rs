use std::collections::{BTreeSet, HashSet, VecDeque};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use rpi_extcore::host::HostSession;
use rpi_extcore::reply::ReplyKind;
use rpi_extcore::service::{self, BackendConfig, Service};
use rpi_tui::{
    keybindings::keys,
    program_status::{BlockedKind, ProgramState},
};
use serde_json::{json, Value};
use tokio::sync::broadcast;
use tokio::task::JoinSet;

use crate::appearance::{self, DoubleEscape, Preferences, ThemeChoice};
use crate::options_picker::{OptionRow, OptionsPicker, Pick, SettingsPage};
use crate::provider_auth::{Login, ProviderForm};
use crate::remote::{RemoteEvent, RemoteSession};
use crate::resource_browser::{Group, ResourceBrowser};
use crate::session::Session;
use crate::session_export::Export;
use crate::tree::Tree;
use crate::ui::{Draft, Input, Screen, Shortcut};
use crate::{Open, Options};

const TICK: Duration = Duration::from_millis(16);

pub async fn run(options: Options, stop: impl Future<Output = ()>) -> Result<(), String> {
    let mut screen = Screen::open(options.fullscreen, options.launch.footer)?;
    tokio::pin!(stop);
    if let Open::Remote(address) = &options.open {
        let token = options
            .token
            .or_else(|| std::env::var("RPI_SERVER_TOKEN").ok())
            .filter(|token| !token.trim().is_empty());
        let (remote, mut events) = tokio::select! {
            result = RemoteSession::connect(address, token.as_deref()) => result?,
            _ = &mut stop => return Ok(()),
        };
        let mut remote = Arc::new(remote);
        let session = Session::Remote(remote.clone());
        let mut projection = rpi_extcore::message::LiveMessageProjection::default();
        let mut commands = JoinSet::new();
        let result = tokio::select! {
            result = run_session(&session, &mut screen, &mut commands, false, None, async || {
                match events.recv().await? {
                    RemoteEvent::Native(mut value) => {
                        projection.project(&mut value);
                        Ok(Update::Event(value))
                    }
                    RemoteEvent::Lagged(skipped) => Ok(Update::Refresh(Some(skipped))),
                }
            }) => result.map(|_| ()),
            _ = &mut stop => Ok(()),
        };
        commands.shutdown().await;
        drop(session);
        drop(screen);
        let cleanup = Arc::get_mut(&mut remote)
            .ok_or("remote RPC commands are still owned")?
            .stop()
            .await;
        return result.and(cleanup);
    }
    let config = BackendConfig {
        project: options.project_dir()?,
        rpi_bin: options.native,
        registry: options.registry,
        session_dir: options.launch.session_dir,
        ..BackendConfig::default()
    };
    if (options.host_socket.is_some()
        || matches!(options.open, Open::Area(_) | Open::SelectedArea { .. }))
        && options.launch.native != Default::default()
    {
        return Err("configure native startup options on the shared Host".into());
    }
    let ephemeral = options.launch.native.no_session || options.launch.native.mini;
    let service = match options.host_socket {
        Some(socket) => Service::with_local_host_socket(config, socket).await,
        None => {
            let mut startup = options.launch.native;
            startup.local_user_shell =
                !matches!(options.open, Open::Area(_) | Open::SelectedArea { .. });
            Service::with_native_startup(config, startup)
        }
    }
    .map_err(|error| error.to_string())?;
    let result = tokio::select! {
        result = run_local(service.clone(), &mut screen, options.open, options.launcher_session.as_deref(), ephemeral) => result,
        _ = &mut stop => Ok(()),
    };
    drop(screen);
    service.shutdown().await;
    result
}

async fn run_local(
    service: Arc<Service>,
    screen: &mut Screen,
    open: Open,
    launcher: Option<&str>,
    ephemeral: bool,
) -> Result<(), String> {
    let can_switch = !ephemeral && !matches!(open, Open::Area(_) | Open::SelectedArea { .. });
    let Some(mut id) = open_session(&service, screen, open, launcher).await? else {
        return Ok(());
    };
    let mut notice = None;
    loop {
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
        let session = Session::Local {
            service: service.clone(),
            host,
            id: id.clone(),
        };
        let action = run_session(&session, screen, &mut JoinSet::new(), can_switch, notice.take(), async || {
            tokio::select! {
                _ = closed.wait_for(|closed| *closed) => Err("native RPC session closed".into()),
                update = events.recv() => match update {
                    Ok(event) => Ok(Update::Sequenced(event.seq, event.value)),
                    Err(broadcast::error::RecvError::Lagged(_)) => Ok(Update::Refresh(None)),
                    Err(broadcast::error::RecvError::Closed) => Err("native RPC event stream closed".into()),
                }
            }
        }).await?;
        let Some(action) = action else {
            return Ok(());
        };
        match open_next(&service, screen, &id, action, launcher).await {
            Ok(Some(next)) if next != id => {
                let reply = service::close_idle_session(&service, id).await;
                if let Err(error) = checked(reply.kind, reply.value) {
                    notice = Some(format!("Previous session is still owned: {error}"));
                }
                screen.clear_attachments();
                id = next;
            }
            Ok(_) => {}
            Err(error) => notice = Some(error),
        }
    }
}

enum SessionAction {
    New,
    Resume(Option<String>),
    Fork(Option<String>),
    Import(String),
}

async fn open_next(
    service: &Service,
    screen: &Screen,
    current: &str,
    action: SessionAction,
    launcher: Option<&str>,
) -> Result<Option<String>, String> {
    let project = service::session_project(service, current).await?;
    match action {
        SessionAction::New => {
            let (kind, reply) = service::create_session(
                service,
                service::CreateSessionRequest {
                    project_id: Some(project.id.clone()),
                    ..Default::default()
                },
            )
            .await;
            Ok(Some(required_id(&checked(kind, reply)?)?))
        }
        SessionAction::Resume(Some(id)) if id == current => Ok(None),
        SessionAction::Resume(Some(id)) => {
            reopen_in(service, id, Some(&project.id)).await.map(Some)
        }
        SessionAction::Resume(None) => {
            let mut excluded = vec![current];
            excluded.extend(launcher);
            picker(service, screen, &excluded, Some(&project.id)).await
        }
        SessionAction::Import(path) => {
            screen.status("Importing native session…");
            let id =
                service::import_into_project(service, &project.root.join(&path), Some(&project.id))
                    .await
                    .map_err(|(_, error)| {
                        error["error"]
                            .as_str()
                            .unwrap_or("Native session import failed")
                            .to_owned()
                    })?;
            reopen_in(service, id, Some(&project.id)).await.map(Some)
        }
        SessionAction::Fork(entry_id) => {
            screen.status("Forking native session…");
            let reply = service::fork_session(
                service,
                current.to_owned(),
                service::ForkRequest {
                    entry_id,
                    title: None,
                },
            )
            .await;
            Ok(Some(required_id(&checked(reply.kind, reply.value)?)?))
        }
    }
}

enum Update {
    Event(Value),
    Sequenced(u64, Value),
    Refresh(Option<u64>),
}

async fn run_session(
    session: &Session,
    screen: &mut Screen,
    commands: &mut JoinSet<(String, Result<Value, String>)>,
    can_switch: bool,
    notice: Option<String>,
    mut next: impl AsyncFnMut() -> Result<Update, String>,
) -> Result<Option<SessionAction>, String> {
    let mut state = ViewState {
        can_switch,
        ..Default::default()
    };
    screen.reset_prompt_history();
    let display = if matches!(session, Session::Local { host, .. } if host.supports_command("get_session_display"))
    {
        session
            .command(json!({"type":"get_session_display"}))
            .await
            .unwrap_or_default()
    } else {
        Value::Null
    };
    screen.set_hide_thinking(
        display["hideThinking"]
            .as_bool()
            .unwrap_or_else(|| Preferences::load().unwrap_or_default().hide_thinking),
    );
    screen.set_tool_outputs_expanded(display["toolOutputsExpanded"] == true);
    state.refresh_snapshot(session, screen).await?;
    state.update_model(session).await?;
    screen.document(&Value::Null);
    screen.set_side_view(&Value::Null);
    screen.set_panels(Value::Null);
    state.configure_extension_ui(session, screen).await;
    state.render_status(screen);
    state.show_startup(session, screen).await;
    if let Some(notice) = notice {
        screen.notice(&notice);
    }
    // The owned local child is subscribed and its transcript is visible.
    // Shared Host and remote sessions keep control of their own runs.
    if can_switch && state.pending_resume && !state.running && session.supports("resume_pending") {
        if let Err(error) = state
            .start_operation(session, screen, json!({"type":"resume_pending"}))
            .await
        {
            screen.notice(&error);
        }
    }
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut editor_tick = tokio::time::interval(Duration::from_millis(100));
    editor_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut git_tick = tokio::time::interval(Duration::from_secs(2));
    git_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let outcome = loop {
        tokio::select! {
            _=git_tick.tick(), if can_switch && matches!(session,Session::Local{..}) => {
                let cwd=std::path::PathBuf::from(&state.cwd);
                let branch=tokio::task::spawn_blocking(move ||crate::footer::git_branch(&cwd)).await.unwrap_or_default();
                if state.git_branch!=branch {state.git_branch=branch;state.render_status(screen);}
            }
            _ = tick.tick() => {
                let input = screen.poll()?.or_else(|| state.editor_auto_submit(screen));
                if let Some(input) = input {
                    if matches!(input, Input::Submit { .. } | Input::Interrupt | Input::Escape) {
                        state.auto_submit = None;
                    }
                    match state.handle_input(session, screen, input, commands).await {
                        Ok(true) => break Ok(state.next_session),
                        Ok(false) => {},
                        Err(error) => screen.notice(&error),
                    }
                }
            }
            _ = editor_tick.tick(), if state.share_editor => {
                state.publish_editor(session, screen).await;
            }
            output = commands.join_next(), if !commands.is_empty() => {
                match output {
                    Some(Ok((name, Ok(result)))) if name == "/reload" => {
                        screen.notice(result["summary"].as_str().unwrap_or("Resource reload finished"));
                        for detail in result["details"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                            screen.notice(detail);
                        }
                        if result["hadErrors"] != true {
                            state.update_model(session).await?;
                            state.configure_extension_ui(session,screen).await;
                            state.render_status(screen);
                        }
                    }
                    Some(Ok((name, Ok(result)))) => state.command_result(screen, name, result),
                    Some(Ok((_, Err(error)))) => screen.notice(&error),
                    Some(Err(error)) => screen.notice(&error.to_string()),
                    None => {},
                }
            }
            update = next() => match update? {
                Update::Event(value) => state.apply_event(session, screen, &value).await?,
                Update::Sequenced(seq, _) if seq <= state.seq => {},
                Update::Sequenced(seq, value) if seq == state.seq + 1 => {
                    state.seq = seq;
                    state.apply_event(session, screen, &value).await?;
                }
                Update::Sequenced(..) | Update::Refresh(None) => state.refresh_snapshot(session, screen).await?,
                Update::Refresh(Some(skipped)) => {
                    state.refresh_snapshot(session, screen).await?;
                    screen.notice(&format!("Remote event stream skipped {skipped} updates. Refreshed committed history."));
                }
            }
        }
        let selector = state.options.is_some()
            || state.resources.is_some()
            || state.tree.is_some()
            || state
                .command_dialog
                .as_ref()
                .is_some_and(|d| d.value["kind"] == "selector");
        if state.share_editor && selector != state.extension_prompt_open {
            state.extension_prompt_open = selector;
            if session.supports("extension_prompt") {
                let _ = session
                    .command(json!({"type":"extension_prompt","open":selector}))
                    .await;
            }
        }
    };
    commands.shutdown().await;
    screen.document(&Value::Null);
    screen.set_side_view(&Value::Null);
    screen.set_panels(Value::Null);
    screen.clear_user_shell();
    screen.clear_completion();
    screen.configure_shortcuts(&Value::Null);
    if state.extension_prompt_open && session.supports("extension_prompt") {
        let _ = session
            .command(json!({"type":"extension_prompt","open":false}))
            .await;
    }
    outcome
}

async fn open_session(
    service: &Service,
    screen: &Screen,
    open: Open,
    launcher: Option<&str>,
) -> Result<Option<String>, String> {
    match open {
        Open::New => {
            screen.status("Opening native RPC session…");
            let (kind, reply) = service::create_session(service, Default::default()).await;
            Ok(Some(required_id(&checked(kind, reply)?)?))
        }
        Open::Saved(id) => reopen(service, id).await.map(Some),
        Open::ExactFile { id, path } => service::open_local_session_file(service, id, path)
            .await
            .map(Some)
            .map_err(|(_, error)| {
                error["error"]
                    .as_str()
                    .unwrap_or("native session restore failed")
                    .to_owned()
            }),
        Open::Latest | Open::Selector(_) | Open::Fork(_) => {
            let fork = matches!(open, Open::Fork(_));
            let selector = match &open {
                Open::Selector(s) | Open::Fork(s) => Some(s.as_str()),
                _ => None,
            };
            let projects = service::list_projects(service).await;
            let project = projects["defaultProjectId"]
                .as_str()
                .ok_or("No startup project")?;
            let rows = service::list_local_catalog(service, project)
                .await
                .map_err(|(_, e)| {
                    e["error"]
                        .as_str()
                        .unwrap_or("session discovery failed")
                        .to_owned()
                })?;
            let selected = match selector {
                Some(name) => {
                    let path = std::path::Path::new(name);
                    let file_id = path
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .and_then(|n| n.rsplit_once('_'))
                        .map(|(_, id)| id);
                    let key = if path.is_file() {
                        file_id.ok_or("Invalid native session filename")?
                    } else {
                        name
                    };
                    let mut candidates = rows
                        .iter()
                        .filter(|r| !key.is_empty() && r.id.starts_with(key));
                    let row = candidates
                        .next()
                        .ok_or("No matching session in the native journal root")?;
                    if candidates.next().is_some() {
                        return Err("Ambiguous session selector".into());
                    }
                    if path.is_file() {
                        let meta = rpi_extcore::history::saved_session_metadata(path, &row.id)?;
                        if meta.cwd != row.cwd {
                            return Err("session path and catalog workspace differ".into());
                        }
                    }
                    row
                }
                None => rows
                    .iter()
                    .filter(|r| Some(r.id.as_str()) != launcher)
                    .max_by_key(|r| r.modified_at_ms.unwrap_or(r.created_at_ms))
                    .ok_or("No saved session to continue")?,
            };
            let id = service::open_local_catalog_entry(
                service,
                selected.id.clone(),
                &selected.cwd,
                selector.map(std::path::Path::new).filter(|p| p.is_file()),
            )
            .await
            .map_err(|(_, e)| {
                e["error"]
                    .as_str()
                    .unwrap_or("session open failed")
                    .to_owned()
            })?;
            if fork {
                let reply = service::fork_session(service, id.clone(), Default::default()).await;
                let _ = service::close_idle_session(service, id).await;
                Ok(Some(required_id(&checked(reply.kind, reply.value)?)?))
            } else {
                Ok(Some(id))
            }
        }
        Open::Transition(id, transition) => {
            let operation = service
                .apply_native_transition(id.clone(), transition)
                .await
                .map_err(|e| e.to_string())?;
            if !matches!(
                operation.status,
                rpi_extcore::resources::ResourceOperationStatus::Applied
            ) {
                return Err(operation
                    .error
                    .unwrap_or_else(|| "Resource transition was not applied".into()));
            }
            if service.live_session(&id).await.is_none() {
                reopen(service, id.clone()).await?;
            }
            Ok(Some(id))
        }
        Open::Picker => picker(service, screen, launcher.as_slice(), None).await,
        Open::SelectedArea {
            name,
            host,
            agent,
            session,
        } => {
            screen.status("Attaching to native Host area…");
            service
                .attach_selected_host_area(&name, &host, &agent, &session)
                .await?;
            Ok(Some(session))
        }
        Open::Area(area) => {
            screen.status("Attaching to native Host area…");
            service.attach_host_area(&area).await?;
            for entry in default_project_sessions(service).await {
                let id = required_id(&entry)?;
                if service.live_session(&id).await.is_some() {
                    return Ok(Some(id));
                }
            }
            Err("native Host area did not yield a session".into())
        }
        Open::Remote(_) => unreachable!("remote connection has no local service"),
    }
}

async fn reopen(service: &Service, id: String) -> Result<String, String> {
    reopen_in(service, id, None).await
}

async fn reopen_in(service: &Service, id: String, project: Option<&str>) -> Result<String, String> {
    let (kind, reply) = service::open_saved_session(service, id.clone(), project).await;
    checked(kind, reply)?;
    Ok(id)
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

async fn picker(
    service: &Service,
    screen: &Screen,
    excluded: &[&str],
    project_id: Option<&str>,
) -> Result<Option<String>, String> {
    let projects = service::list_projects(service).await;
    let project = project_id
        .or(projects["defaultProjectId"].as_str())
        .ok_or("Missing session project")?;
    let mut all = false;
    let mut query = String::new();
    const PAGE: usize = 12;
    'scope: loop {
        let mut registered = service::list_sessions(
            service,
            service::SessionListQuery {
                project_id: (!all).then(|| project.to_owned()),
                archived: Some(false),
                ..Default::default()
            },
        )
        .await;
        let mut rows = registered["sessions"]
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        // Registry entries outside the admitted project list require a native
        // header and an explicit cwd selection to establish a workspace.
        rows.retain(|row| {
            projects["projects"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|p| p["id"] == row["projectId"])
        });
        let saved = if all {
            service::list_local_catalog(service, project).await
        } else {
            service::list_saved_sessions(service, Some(project), 32_768).await
        };
        match saved {
            Ok(saved) => rows.extend(saved.into_iter().map(|entry|json!({"sessionId":entry.id,"title":"Native session","cwd":entry.cwd,"updatedAt":entry.modified_at_ms.unwrap_or(entry.created_at_ms)}))),
            Err((kind,error)) if rows.is_empty() => {checked(kind,error)?;},
            Err((_,error)) => screen.notice(error["error"].as_str().unwrap_or("Session discovery unavailable")),
        }
        let mut seen = HashSet::new();
        rows.retain(|row| {
            row["sessionId"]
                .as_str()
                .is_some_and(|id| !excluded.contains(&id) && seen.insert(id.to_owned()))
        });
        rows.sort_by_key(|row| {
            (
                row["status"].is_null(),
                std::cmp::Reverse(row["updatedAt"].as_i64().unwrap_or_default()),
            )
        });
        let mut offset = 0;
        let mut tick = tokio::time::interval(TICK);
        loop {
            let filtered: Vec<_> = rows
                .iter()
                .filter(|r| {
                    ["title", "cwd", "sessionId"].iter().any(|k| {
                        r[*k]
                            .as_str()
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(&query)
                    })
                })
                .collect();
            let end = (offset + PAGE).min(filtered.len());
            screen.show_sessions(&filtered[offset..end], offset, filtered.len(), all, &query);
            loop {
                tick.tick().await;
                match screen.poll_picker()? {
                    Some(Input::Escape | Input::Interrupt) => return Ok(None),
                    Some(Input::Shortcut(Shortcut::CompleteCommand)) => {
                        all = !all;
                        continue 'scope;
                    }
                    Some(Input::Older) if offset >= PAGE => {
                        offset -= PAGE;
                        break;
                    }
                    Some(Input::Submit { text, .. }) => match text.trim() {
                        "n" if end < filtered.len() => {
                            offset = end;
                            break;
                        }
                        "p" if offset >= PAGE => {
                            offset -= PAGE;
                            break;
                        }
                        text => {
                            if let Some(index) = index(text) {
                                if (offset..end).contains(&index) {
                                    let row = filtered[index];
                                    let id = required_id(row)?;
                                    if all {
                                        if let Some(cwd) = row["cwd"].as_str() {
                                            return service::open_local_catalog_entry(
                                                service,
                                                id,
                                                std::path::Path::new(cwd),
                                                None,
                                            )
                                            .await
                                            .map(Some)
                                            .map_err(|(_, e)| {
                                                e["error"]
                                                    .as_str()
                                                    .unwrap_or("Cannot open session")
                                                    .to_owned()
                                            });
                                        }
                                    }
                                    return reopen_in(
                                        service,
                                        id,
                                        row["projectId"].as_str().or(Some(project)),
                                    )
                                    .await
                                    .map(Some);
                                }
                            } else {
                                query = text.to_lowercase();
                                offset = 0;
                                break;
                            }
                        }
                    },
                    _ => {}
                }
            }
        }
    }
}

fn bool_rows(current: bool, on: &str, off: &str, pick: impl Fn(bool) -> Pick) -> Vec<OptionRow> {
    [(true, on), (false, off)]
        .into_iter()
        .map(|(value, label)| OptionRow {
            label: option_label(label, value == current),
            pick: pick(value),
        })
        .collect()
}

fn model_identity(model: &Value) -> Option<(&str, &str, String)> {
    let provider = model["provider"].as_str()?;
    let id = model["id"].as_str()?;
    Some((provider, id, format!("{provider}/{id}")))
}

fn exact_model<'a>(data: &'a Value, term: &str) -> Option<(&'a str, &'a str)> {
    let models = || {
        data["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(model_identity)
    };
    let mut qualified = models().filter(|(_, _, name)| name.eq_ignore_ascii_case(term));
    if let Some((provider, id, _)) = qualified.next() {
        return qualified.next().is_none().then_some((provider, id));
    }
    let mut bare = models().filter(|(_, id, _)| id.eq_ignore_ascii_case(term));
    let (provider, id, _) = bare.next()?;
    bare.next().is_none().then_some((provider, id))
}

fn model_picker(
    data: &Value,
    current: &str,
    provider: Option<&str>,
    save_default: bool,
) -> Result<OptionsPicker, String> {
    let rows = data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(model_identity)
        .filter(|(id, _, _)| provider.is_none_or(|provider| id.eq_ignore_ascii_case(provider)))
        .map(|(provider, id, name)| OptionRow {
            label: option_label(&name, name == current),
            pick: Pick::Set(
                json!({"type":if save_default { "set_model_defaults" } else { "set_model" },
                "modelId":id,"provider":provider}),
            ),
        })
        .collect();
    OptionsPicker::new(
        if save_default {
            "Default model"
        } else {
            "Models"
        },
        rows,
    )
}

fn cycle_index(len: usize, current: Option<usize>, backwards: bool) -> usize {
    if backwards {
        current
            .and_then(|index| index.checked_sub(1))
            .unwrap_or_else(|| len.saturating_sub(1))
    } else {
        current.map_or(0, |index| if index + 1 == len { 0 } else { index + 1 })
    }
}

fn apply_theme(screen: &Screen, choice: &ThemeChoice) -> Result<(), String> {
    screen.apply_theme(choice)?;
    if let Err(error) = Preferences::update(|preferences| preferences.theme = choice.setting()) {
        screen.notice(&format!("Could not save the theme: {error}"));
    }
    screen.notice(&format!("Theme set to {}", choice.label()));
    Ok(())
}

fn apply_images(screen: &Screen, visible: bool) {
    screen.set_image_visibility(visible);
    let note = if !visible {
        "Image placeholders enabled"
    } else if rpi_tui::get_capabilities().protocol == rpi_tui::ImageProtocol::None {
        "Inline images enabled where the terminal supports them"
    } else {
        "Inline images enabled"
    };
    if let Err(error) = Preferences::update(|preferences| preferences.show_images = visible) {
        screen.notice(&format!("Could not save image visibility: {error}"));
    }
    screen.notice(note);
}

async fn changelog(session: &Session, all: bool) -> Result<String, String> {
    let mut markdown = String::new();
    loop {
        let offset = markdown.len();
        let reply = session
            .command(json!({"type":"get_changelog","all":all,"offset":offset}))
            .await?;
        let page = reply["markdown"]
            .as_str()
            .filter(|page| page.len() <= 16 * 1024)
            .ok_or("Invalid native changelog page")?;
        markdown.push_str(page);
        if reply["nextOffset"].is_null() {
            break;
        }
        if page.is_empty() || reply["nextOffset"] != markdown.len() {
            return Err("Invalid native changelog cursor".into());
        }
    }
    if markdown.is_empty() {
        markdown = "No changelog entries found.".into();
    }
    Ok(markdown)
}

fn display_name(name: &Value) -> String {
    name.as_str()
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control())
        .take(120)
        .collect()
}

#[derive(Default)]
struct ViewState {
    seq: u64,
    can_switch: bool,
    previous_escape: Option<tokio::time::Instant>,
    previous_interrupt: Option<tokio::time::Instant>,
    next_session: Option<SessionAction>,
    running: bool,
    ephemeral: bool,
    pending_resume: bool,
    user_shell: Option<String>,
    model: String,
    session_name: String,
    extension_status: String,
    native_version: Option<String>,
    footer_metrics: crate::footer::Metrics,
    cwd: String,
    git_branch: Option<String>,
    footer_visibility: crate::footer::AutoVisibility,
    cache_miss_notices: bool,
    share_editor: bool,
    markdown_transform: bool,
    side_thread: Value,
    side_focused: bool,
    document_active: bool,
    document_refresh: Option<tokio::time::Instant>,
    side_draft: String,
    extension_prompt_open: bool,
    completion_retries: u8,
    last_editor: Option<(String, usize)>,
    auto_submit: Option<(tokio::time::Instant, String)>,
    thinking: Option<String>,
    options: Option<OptionsPicker>,
    login: Option<Login>,
    provider_form: Option<ProviderForm>,
    resources: Option<ResourceBrowser>,
    committed: HashSet<String>,
    dialogs: VecDeque<Value>,
    messages: Vec<Value>,
    before: Option<String>,
    live_assistant: Option<Value>,
    command_dialog: Option<CommandDialog>,
    tree: Option<Tree>,
    reclaimed: VecDeque<Draft>,
    paged_reclaim: bool,
    last_recovered_batch: Option<String>,
}

impl ViewState {
    async fn configure_extension_ui(&mut self, session: &Session, screen: &Screen) {
        self.last_editor = None;
        screen.configure_shortcuts(&Value::Null);
        screen.clear_completion();
        if session.supports("configure_extension_ui") {
            let editor = self.can_switch && matches!(session, Session::Local { .. });
            if let Ok(reply) = session
                .command(json!({"type":"configure_extension_ui","status":true,"draft":editor,"workspace":editor}))
                .await
            {
                self.share_editor = editor && reply["draft"] == true;
                self.markdown_transform = self.share_editor && reply["markdown"] == true && session.supports("render_markdown");
                if self.share_editor && session.supports("extension_key") {
                    screen.configure_shortcuts(&reply["shortcuts"]);
                }
            }
        }
    }

    async fn publish_editor(&mut self, session: &Session, screen: &Screen) {
        if self.document_active
            && self
                .document_refresh
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(320))
        {
            self.document_refresh = Some(tokio::time::Instant::now());
            let (width, height) = screen.document_size();
            if let Ok(frame) = session
                .command(json!({"type":"extension_document_frame","width":width,"height":height}))
                .await
            {
                screen.document(&frame);
            }
        }
        if screen.dialog_open() {
            screen.clear_completion();
            return;
        }
        let draft = screen.editor_draft();
        if draft.0.len() > 65_536 {
            screen.clear_completion();
            return;
        }
        let changed = self.last_editor.as_ref() != Some(&draft);
        if changed {
            self.completion_retries = 4;
            if session
                .command(json!({"type":"publish_editor_draft","text":draft.0,"cursor":draft.1}))
                .await
                .is_err()
            {
                self.share_editor = false;
                screen.clear_completion();
                return;
            }
            self.last_editor = Some(draft.clone());
        }
        if draft.0.is_empty() || !session.supports("complete_editor") {
            screen.clear_completion();
            return;
        }
        if changed || self.completion_retries > 0 {
            self.completion_retries = self.completion_retries.saturating_sub(1);
            let mut frame = session
                .command(json!({"type":"complete_editor","text":draft.0,"cursor":draft.1}))
                .await
                .unwrap_or_default();
            if frame["items"].is_null() {
                if let Some(commands) = Self::command_completion(session, &draft.0, draft.1).await {
                    frame = commands;
                }
            }
            if frame["retry"] != true
                || frame["items"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            {
                self.completion_retries = 0;
            }
            screen.show_completion(draft, &frame);
        }
    }

    fn editor_auto_submit(&mut self, screen: &Screen) -> Option<Input> {
        let (deadline, draft) = self.auto_submit.as_ref()?;
        if screen.editor_draft().0 != *draft {
            self.auto_submit = None;
            return None;
        }
        if tokio::time::Instant::now() < *deadline || self.running || screen.dialog_open() {
            return None;
        }
        self.auto_submit = None;
        Some(Input::Submit {
            text: screen.take_editor_text(),
            follow_up: false,
        })
    }

    async fn show_startup(&mut self, session: &Session, screen: &Screen) {
        let Ok(preferences) = Preferences::load() else {
            return;
        };
        self.cache_miss_notices = preferences.cache_miss_notices;
        if !preferences.quiet_startup {
            screen.startup_logo();
            screen.notice(&format!("Model · {}", self.model));
            if let Ok(state) = session.command(json!({"type":"get_state"})).await {
                let tools = state["activeTools"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>();
                if !tools.is_empty() {
                    screen.notice(&format!("Tools · {}", tools.join(", ")));
                }
            }
        }
        if !self.can_switch || !matches!(session, Session::Local { .. }) {
            return;
        }
        let Some(version) = &self.native_version else {
            return;
        };
        if preferences.last_host_version.as_deref() == Some(version) {
            return;
        }
        if preferences.last_host_version.is_some() {
            if preferences.collapse_changelog {
                screen.notice(&format!(
                    "Updated to rpi {version}. Use /changelog to view release notes."
                ));
            } else if let Ok(notes) = changelog(session, false).await {
                screen.markdown(&notes);
            }
        }
        let _ = Preferences::update(|preferences| {
            preferences.last_host_version = Some(version.clone())
        });
    }

    async fn update_model(&mut self, session: &Session) -> Result<(), String> {
        let native = session.command(json!({"type":"get_state"})).await?;
        self.model = match (
            native["provider"].as_str(),
            native["model"]
                .as_str()
                .or_else(|| native["modelId"].as_str()),
        ) {
            (Some(provider), Some(model)) => format!("{provider}/{model}"),
            (_, Some(model)) => model.to_owned(),
            _ => "no model".into(),
        };
        let overview = if session.supports("get_branch_overview") {
            session
                .command(json!({"type":"get_branch_overview"}))
                .await
                .unwrap_or_default()
        } else {
            Value::Null
        };
        self.footer_metrics = crate::footer::Metrics::read(&native, &overview);
        if let (Session::Local { service, id, .. }, true) = (session, self.can_switch) {
            let project = service::session_project(service, id).await?;
            self.cwd = project.path;
            self.git_branch = crate::footer::git_branch(&project.root);
        } else {
            self.cwd = native["cwd"].as_str().unwrap_or_default().to_owned();
            self.git_branch = native["gitBranch"].as_str().map(str::to_owned);
        }
        self.ephemeral = matches!(session,Session::Local{host,..} if host.ready()["sharedHostArea"].is_null())
            && native["sessionId"] == "ephemeral";
        self.session_name = display_name(&native["sessionName"]);
        self.native_version = native["rpiVersion"].as_str().map(str::to_owned);
        self.thinking = native["thinkingLevel"].as_str().map(str::to_owned);
        self.running |= native["activeOperation"].is_object();
        self.paged_reclaim = native["queue"]["draftRecovery"] == 1;
        Ok(())
    }

    async fn refresh_snapshot(
        &mut self,
        session: &Session,
        screen: &mut Screen,
    ) -> Result<(), String> {
        let shell_settled = if let Some(id) = &self.user_shell {
            session
                .command(json!({"type":"get_state"}))
                .await
                .is_ok_and(|state| {
                    state.get("userShellId").is_some() && state["userShellId"] != id.as_str()
                })
        } else {
            false
        };
        let mut snapshot = match session {
            Session::Local { service, host, id } => self.local_snapshot(service, host, id).await?,
            Session::Remote(_) => {
                session
                    .command(json!({"type":"get_messages","limit":80}))
                    .await?
            }
        };
        self.before = page_cursor(&snapshot);
        if let Some(pending) = snapshot["pendingResume"].as_bool() {
            self.pending_resume = pending;
        }
        self.messages = snapshot
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();
        self.committed = self
            .messages
            .iter()
            .filter_map(|m| m["entryId"].as_str().map(str::to_owned))
            .collect();
        self.repaint(screen);
        if let (Some(id), Session::Local { host, .. }) = (&self.user_shell, session) {
            // A snapshot advances the replay cursor past pending display events.
            let tail = host.history(None).await;
            let event = tail
                .iter()
                .rev()
                .find(|event| event.seq <= self.seq && event.value["shellId"] == id.as_str());
            match event {
                Some(event) if !shell_settled || event.value["type"] == "user_shell_finished" => {
                    self.on_event(screen, &event.value);
                }
                _ if shell_settled => {
                    self.user_shell = None;
                    screen.clear_user_shell();
                }
                _ => {}
            }
        }
        self.render_status(screen);
        Ok(())
    }

    async fn local_snapshot(
        &mut self,
        service: &Service,
        host: &HostSession,
        id: &str,
    ) -> Result<Value, String> {
        let options = service::SnapshotOptions {
            include_history: Some(false),
            ..Default::default()
        };
        let mut attempts = 3;
        let snapshot = loop {
            let reply = service::display_snapshot(service, id.to_owned(), options.clone()).await;
            attempts -= 1;
            if reply.value["code"] != "snapshot_events_evicted" || attempts == 0 {
                break checked(reply.kind, reply.value)?;
            }
        };
        self.seq = snapshot["replayAfter"]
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
        self.live_assistant = None;
        if self.running {
            let tail = host.history(None).await;
            self.live_assistant = tail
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
                .find(|event| event["message"]["role"] == "assistant")
                .map(|event| event["message"].clone());
        }
        Ok(snapshot)
    }

    fn repaint(&self, screen: &mut Screen) {
        screen.snapshot(&self.messages);
        if let Some(assistant) = &self.live_assistant {
            screen.message(assistant, false);
        }
    }

    fn render_status(&self, screen: &Screen) {
        let label = if self.user_shell.is_some() {
            format!(
                "shell running · {} cancels",
                screen.binding_label(keys::INTERRUPT)
            )
        } else if self.running {
            format!(
                "running · {} cancels",
                screen.binding_label(keys::INTERRUPT)
            )
        } else if self.pending_resume {
            "interrupted · /resume-pending".to_owned()
        } else {
            "ready · /help".to_owned()
        };
        let history = if self.before.is_some() {
            " · PgUp loads older messages"
        } else {
            ""
        };
        let mut status = format!("{} · {label}{history}", self.model);
        if !self.session_name.is_empty() {
            status.push_str(" · ");
            status.push_str(&self.session_name);
        }
        screen.session_footer(
            &self.footer_metrics,
            (&self.cwd, self.git_branch.as_deref()),
            &self.session_name,
            &status,
            self.thinking.as_deref(),
            &self.extension_status,
            self.footer_visibility,
        );
        let program_state = if let Some(dialog) = self.dialogs.front() {
            ProgramState::Blocked(if dialog["ui"]["purpose"] == "permission" {
                BlockedKind::Permission
            } else {
                BlockedKind::Question
            })
        } else if self.login.is_some()
            || self
                .provider_form
                .as_ref()
                .is_some_and(ProviderForm::masked)
        {
            ProgramState::Blocked(BlockedKind::Auth)
        } else if self.running || self.user_shell.is_some() {
            ProgramState::Working
        } else {
            ProgramState::Idle
        };
        screen.program_status(program_state);
        if let Some(dialog) = self.dialogs.front() {
            screen.dialog(dialog["requestId"].as_str(), &dialog_text(dialog), None);
        } else if let Some(dialog) = &self.command_dialog {
            screen.dialog(
                Some("command-dialog"),
                &dialog.text(),
                dialog.value["initialText"].as_str(),
            );
        } else if let Some(login) = &self.login {
            screen.secret_dialog(&login.text());
        } else if let Some(form) = &self.provider_form {
            if form.masked() {
                screen.secret_dialog(&form.text());
            } else {
                screen.dialog(Some("provider-form"), &form.text(), None);
            }
        } else if let Some(options) = &self.options {
            screen.dialog(Some("native-options"), &options.text(), None);
        } else if let Some(resources) = &self.resources {
            screen.dialog(Some("loaded-resources"), &resources.text(), None);
        } else if let Some(tree) = &self.tree {
            screen.dialog(Some("session-tree"), &tree.text(), None);
        } else if let Some(thread) = self.side_thread["threadId"]
            .as_str()
            .filter(|_| self.side_focused)
        {
            screen.dialog(Some(&format!("side:{thread}")), &format!("BTW · {} queued · Enter asks · Esc hides · Ctrl+C cancels · Tab switches editor",self.side_thread["queued"].as_u64().unwrap_or(0)),Some(&self.side_draft));
        } else {
            screen.dialog(None, "", None);
        }
    }

    fn command_result(&mut self, screen: &Screen, name: String, result: Value) {
        let kind = result["kind"].as_str();
        if matches!(kind, Some("selector" | "editor" | "input")) {
            self.command_dialog = Some(CommandDialog {
                name,
                value: result,
            });
            self.render_status(screen);
        } else if let Some(text) = result.as_str().or_else(|| result["text"].as_str()) {
            screen.notice(text);
        } else if !result.is_null() {
            screen.notice(&result.to_string());
        }
    }

    async fn apply_event(
        &mut self,
        session: &Session,
        screen: &mut Screen,
        event: &Value,
    ) -> Result<(), String> {
        if event["type"] == "extension_panels" && self.share_editor && event["nextOffset"].is_u64()
        {
            let mut frame = event.clone();
            let mut rows = frame["panels"]
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default();
            while let Some(offset) = frame["nextOffset"].as_u64() {
                if offset != rows.len() as u64 {
                    return Err("invalid panel continuation".into());
                }
                let Ok(mut next)=session.command(json!({"type":"read_extension_panels","revision":event["revision"],"offset":offset})).await else { return Ok(()); }; // a newer revision will publish its own first page
                let page = next["panels"]
                    .as_array_mut()
                    .filter(|p| !p.is_empty())
                    .ok_or("empty panel continuation")?;
                rows.append(page);
                frame = next;
            }
            frame["panels"] = Value::Array(rows);
            self.on_event(screen, &frame);
        } else if event["type"] == "session_tree_changed" {
            self.refresh_snapshot(session, screen).await?;
            self.update_model(session).await?;
            self.render_status(screen);
        } else if event["type"] == "session_entry_committed"
            && event["lane"] == "main"
            && matches!(session, Session::Local{host,..} if host.supports_command("get_display_history"))
            && matches!(
                event["entryType"].as_str(),
                Some("compaction" | "branch_summary" | "custom")
            )
        {
            if let Some(id) = event["entryId"]
                .as_str()
                .filter(|id| !self.committed.contains(*id))
            {
                let mut page = session
                    .command(json!({"type":"get_display_history","entryId":id}))
                    .await?;
                if page["message"]["entryId"] == id {
                    self.commit_message(screen, Some(id), page["message"].take());
                }
            }
        } else if event["type"] == "session_entry_committed"
            && event["messageRole"] == "user"
            && event["lane"] == "main"
        {
            if let Some(id) = event["entryId"]
                .as_str()
                .filter(|id| !self.committed.contains(*id))
            {
                if let Ok(mut page) = session
                    .command(json!({"type":"get_message_window","anchorId":id,"limit":1}))
                    .await
                {
                    let message = page
                        .get_mut("messages")
                        .and_then(|messages| messages.get_mut(0))
                        .filter(|message| message["entryId"] == id && message["role"] == "user");
                    if let Some(message) = message {
                        self.commit_message(screen, Some(id), message.take());
                    }
                }
            }
        } else {
            let display_event =
                if self.markdown_transform && event["message"]["role"] == "assistant" {
                    self.transform_event(session, event).await
                } else {
                    None
                };
            self.on_event(screen, display_event.as_ref().unwrap_or(event));
            if event["type"] == "agent_settled" && self.update_model(session).await.is_ok() {
                self.render_status(screen);
            }
        }
        Ok(())
    }

    async fn transform_event(&self, session: &Session, event: &Value) -> Option<Value> {
        let blocks = event["message"]["content"].as_array()?;
        let texts: Vec<_> = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let key = b["type"].as_str()?;
                if matches!(key, "text" | "thinking") {
                    Some((i, b[key].as_str()?))
                } else {
                    None
                }
            })
            .collect();
        if texts.is_empty()
            || texts.len() > 256
            || texts.iter().map(|(_, s)| s.len()).sum::<usize>() > 1024 * 1024
        {
            return None;
        }
        let reply=session.command(json!({"type":"render_markdown","blocks":texts.iter().map(|(_,s)|s).collect::<Vec<_>>()})).await.ok()?;
        let transformed = reply["blocks"].as_array()?;
        if transformed.len() != texts.len() || transformed.iter().all(Value::is_null) {
            return None;
        }
        let mut output = event.clone();
        for ((i, _), rendered) in texts.into_iter().zip(transformed) {
            if rendered.is_string() {
                output["message"]["content"][i]["displayText"] = rendered.clone();
            }
        }
        Some(output)
    }

    fn commit_message(&mut self, screen: &mut Screen, id: Option<&str>, mut message: Value) {
        if id.is_some_and(|id| !self.committed.insert(id.to_owned())) {
            return;
        }
        if message["role"] == "assistant" {
            self.live_assistant = None;
        }
        if let Some(id) = id {
            message["entryId"] = json!(id);
        }
        screen.message(&message, true);
        self.messages.push(message);
    }

    fn on_event(&mut self, screen: &mut Screen, event: &Value) {
        match event["type"].as_str() {
            Some("extension_panels") if self.share_editor => {
                self.footer_visibility =
                    crate::footer::AutoVisibility::read(&event["footerVisibility"]);
                screen.set_panels(event["panels"].clone());
            }
            Some("side_question_view") if self.share_editor => {
                let view = &event["view"];
                if self.side_thread["threadId"] != view["threadId"] {
                    self.side_draft.clear();
                    self.side_focused = view.is_object();
                }
                if self.side_thread["focusRevision"] != view["focusRevision"] && view.is_object() {
                    self.side_focused = true;
                }
                self.side_thread = view.clone();
                screen.set_side_view(view);
            }
            Some("cache_miss") if self.cache_miss_notices => {
                if let Some(tokens) = event["missedTokens"].as_u64() {
                    let cost = event["missedCost"]
                        .as_f64()
                        .filter(|cost| *cost > 0.0)
                        .map(|cost| format!(" (~${cost:.4})"))
                        .unwrap_or_default();
                    screen.notice(&format!("Cache miss: {tokens} tokens re-billed{cost}"));
                }
            }
            Some("extension_status") => {
                self.document_active = self.share_editor && event["document"] == true;
                if !self.document_active && self.document_refresh.take().is_some() {
                    screen.document(&Value::Null);
                }
                self.footer_visibility =
                    crate::footer::AutoVisibility::read(&event["footerVisibility"]);
                self.extension_status = event["text"].as_str().unwrap_or_default().to_owned();
            }
            Some("extension_editor_edit") if self.share_editor => {
                let content = event["text"].as_str().zip(event["mode"].as_str());
                if let Some(draft) =
                    content.and_then(|(text, mode)| screen.apply_editor_edit(mode, text))
                {
                    self.auto_submit = event["autoSendMs"]
                        .as_u64()
                        .filter(|millis| *millis > 0)
                        .and_then(|millis| {
                            tokio::time::Instant::now().checked_add(Duration::from_millis(millis))
                        })
                        .filter(|_| !draft.trim().is_empty())
                        .map(|deadline| (deadline, draft));
                }
            }
            Some("extension_ui_request") if event["method"] == "notify" => {
                if let Some(message) = event["message"].as_str() {
                    screen.notice(message);
                }
            }
            Some("session_name_changed") => {
                self.session_name = display_name(&event["sessionName"]);
                self.render_status(screen);
            }
            Some("message_start" | "message_update") if event["message"]["role"] == "assistant" => {
                let message = event["message"].clone();
                screen.message(&message, false);
                self.live_assistant = Some(message);
            }
            Some("user_shell_progress")
                if event["shellId"].as_str() == self.user_shell.as_deref()
                    && self.user_shell.is_some() =>
            {
                screen.user_shell_progress(event["output"].as_str().unwrap_or_default());
            }
            Some("user_shell_finished")
                if event["shellId"].as_str() == self.user_shell.as_deref()
                    && self.user_shell.is_some() =>
            {
                self.user_shell = None;
                screen.clear_user_shell();
                if let Some(error) = event["error"].as_str() {
                    screen.notice(error);
                }
                self.commit_message(screen, event["entryId"].as_str(), event["message"].clone());
            }
            Some("message_end") if event["message"].is_object() => {
                self.commit_message(
                    screen,
                    event["messageId"].as_str(),
                    event["message"].clone(),
                );
            }
            Some("tool_execution_start" | "tool_execution_update" | "tool_execution_end") => {
                screen.tool_event(event)
            }
            Some("agent_settled") => {
                if let Some(error) = event["error"].as_str() {
                    screen.notice(error);
                } else if event["outcome"] == "compacted" {
                    screen.notice("Conversation compacted");
                }
                self.update_lifecycle(event);
            }
            _ => self.update_lifecycle(event),
        }
        self.render_status(screen);
    }

    fn update_lifecycle(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("agent_start") => self.running = true,
            Some("model_changed") => {
                if let Some(model) = event["modelId"].as_str() {
                    self.model = event["provider"].as_str().map_or_else(
                        || model.to_owned(),
                        |provider| format!("{provider}/{model}"),
                    );
                }
            }
            Some("thinking_level_changed") => {
                self.thinking = event["thinkingLevel"].as_str().map(str::to_owned);
            }
            Some("ui_dialog_request") if event["requestId"].is_string() => {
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
                if let Some(pending) = event["pendingResume"].as_bool() {
                    self.pending_resume = pending;
                }
                self.dialogs.clear();
            }
            _ => {}
        }
    }

    async fn older(&mut self, session: &Session, screen: &mut Screen) -> Result<(), String> {
        let Some(cursor) = self.before.clone() else {
            screen.scroll_up();
            return Ok(());
        };
        let (mut messages, next) = session.older(cursor.clone()).await?;
        if next.as_ref() == Some(&cursor) {
            return Err("native history cursor did not advance".into());
        }
        messages.retain(|message| {
            message["entryId"]
                .as_str()
                .is_none_or(|id| self.committed.insert(id.to_owned()))
        });
        let appended = screen.append_older_to_scrollback(&messages);
        messages.append(&mut self.messages);
        self.messages = messages;
        self.before = next;
        if !appended {
            self.repaint(screen);
            screen.scroll_to_oldest();
        }
        self.render_status(screen);
        Ok(())
    }

    async fn handle_input(
        &mut self,
        session: &Session,
        screen: &mut Screen,
        input: Input,
        commands: &mut JoinSet<(String, Result<Value, String>)>,
    ) -> Result<bool, String> {
        if let Input::Shortcut(shortcut) = input {
            match shortcut {
                Shortcut::CompleteCommand => self.complete_command(session, screen).await?,
                Shortcut::SideFocus => {
                    if let Some(draft) = screen.side_draft() {
                        self.side_draft = draft;
                    }
                    self.side_focused = !self.side_focused;
                    self.render_status(screen);
                }
                Shortcut::ExtensionKey(key) => {
                    let claimed = self.share_editor
                        && session
                            .command(Screen::extension_key_payload(key))
                            .await
                            .is_ok_and(|reply| reply["claimed"] == true);
                    screen.finish_extension_key(key, claimed);
                }
                Shortcut::ExternalEditor => {
                    if self.running || !commands.is_empty() {
                        return Err(
                            "Wait for active operations before opening the external editor".into(),
                        );
                    }
                    self.auto_submit = None;
                    screen.edit_prompt_externally().await?;
                }

                Shortcut::ChooseModel => {
                    self.open_settings_page(session, screen, SettingsPage::Model)
                        .await?
                }
                Shortcut::ToggleToolOutputs => {
                    let expanded = !screen.tool_outputs_expanded();
                    self.save_display(session, "toolOutputsExpanded", expanded)
                        .await?;
                    screen.set_tool_outputs_expanded(expanded);
                }
                Shortcut::ToggleThinkingVisibility => {
                    let hidden = !screen.thinking_hidden();
                    self.save_display(session, "hideThinking", hidden).await?;
                    screen.set_hide_thinking(hidden);
                    screen.notice(if hidden {
                        "Thinking hidden"
                    } else {
                        "Thinking shown"
                    });
                }
                Shortcut::Copy => {
                    if !screen.copy_selected_text() {
                        screen.copy_last_reply(&self.messages)?;
                        screen.notice("Copied the last assistant reply");
                    }
                }
                Shortcut::Model { .. } | Shortcut::Thinking => {
                    self.cycle_setting(session, screen, shortcut).await?;
                }
                Shortcut::Exit => return Ok(true),
                #[cfg(unix)]
                Shortcut::Suspend => screen.suspend_job()?,
            }
            return Ok(false);
        }
        if matches!(input, Input::Older) {
            self.older(session, screen).await?;
            return Ok(false);
        }
        if matches!(input, Input::Dequeue) {
            self.dequeue(session, screen).await?;
            return Ok(false);
        }
        if let Some(dialog) = self.dialogs.front() {
            let request = dialog_response(dialog, input)?;
            session.command(request).await?;
            self.dialogs.pop_front();
            self.render_status(screen);
            return Ok(false);
        }
        if let Some(dialog) = &self.command_dialog {
            let args = dialog.answer(input)?;
            let name = dialog.name.clone();
            self.command_dialog = None;
            spawn_command(commands, session, &name, &args.to_string());
            self.render_status(screen);
            return Ok(false);
        }
        if let Some(login) = &mut self.login {
            match input {
                Input::Escape | Input::Interrupt => self.login = None,
                Input::Submit { text, .. } => {
                    screen.clear_dialog_input();
                    if login.submit(session, &text).await? {
                        screen.notice(&format!("Saved credentials for {}", login.provider));
                        self.login = None;
                        reload_provider_catalog(commands, session, screen);
                    }
                }
                Input::Older | Input::Dequeue | Input::Shortcut(_) => unreachable!(),
            }
            self.render_status(screen);
            return Ok(false);
        }
        if let Some(form) = &mut self.provider_form {
            match input {
                Input::Escape | Input::Interrupt => self.provider_form = None,
                Input::Submit { text, .. } => {
                    screen.clear_dialog_input();
                    if text.trim().is_empty() && form.required() {
                        self.provider_form = None;
                    } else if let Some(request) = form.submit(&text)? {
                        let result = session.command(request).await?;
                        let provider = result["provider"].as_str().unwrap_or("provider");
                        screen.notice(&format!("Added provider {provider}"));
                        self.provider_form = None;
                        reload_provider_catalog(commands, session, screen);
                    }
                }
                Input::Older | Input::Dequeue | Input::Shortcut(_) => unreachable!(),
            }
            self.render_status(screen);
            return Ok(false);
        }
        if self.options.is_some() {
            self.handle_options(session, screen, input, commands)
                .await?;
            return Ok(false);
        }
        if let Some(resources) = &mut self.resources {
            match input {
                Input::Escape | Input::Interrupt => self.resources = None,
                Input::Submit { text, .. } => {
                    let selected = resources.select(session, &text).await?;
                    screen.clear_dialog_input();
                    if let Some(prompt) = selected {
                        self.resources = None;
                        screen.prepare_prompt(&prompt);
                    }
                }
                Input::Older | Input::Dequeue | Input::Shortcut(_) => unreachable!(),
            }
            self.render_status(screen);
            return Ok(false);
        }
        if let Some(tree) = &mut self.tree {
            match input {
                Input::Escape | Input::Interrupt => self.tree = None,
                Input::Submit { text, .. } => match text.trim() {
                    "n" => {
                        tree.older(session).await?;
                        screen.clear_dialog_input();
                    }
                    "p" => {
                        tree.newer(session).await?;
                        screen.clear_dialog_input();
                    }
                    query if query.starts_with('/') || index(query).is_none() => {
                        tree.filter(session, query.trim_start_matches('/')).await?;
                        screen.clear_dialog_input();
                    }
                    text => {
                        let target = index(text)
                            .and_then(|row| tree.entry(row))
                            .ok_or("Choose a visible row number")?;
                        let result = session
                            .command(json!({"type":"navigate","targetId":target}))
                            .await?;
                        if result["outcome"] != "completed" {
                            return Err(result["error"]
                                .as_str()
                                .unwrap_or("Could not move to that entry")
                                .into());
                        }
                        self.tree = None;
                        self.refresh_snapshot(session, screen).await?;
                        self.update_model(session).await?;
                        screen.notice("Moved to the selected session entry");
                    }
                },
                Input::Older | Input::Dequeue | Input::Shortcut(_) => unreachable!(),
            }
            self.render_status(screen);
            return Ok(false);
        }
        if let Some(thread) = self.side_thread["threadId"]
            .as_str()
            .filter(|_| self.side_focused)
        {
            let (op, question) = match input {
                Input::Escape => ("hide", String::new()),
                Input::Interrupt => ("cancel", String::new()),
                Input::Submit { text, .. } if !text.trim().is_empty() => ("start", text),
                _ => return Ok(false),
            };
            session.command(json!({"type":"side_question_action","owner":self.side_thread["owner"],"threadId":thread,"op":op,"question":question})).await?;
            if op == "start" {
                screen.clear_dialog_input();
            }
            if op == "hide" {
                self.side_thread = Value::Null;
                self.render_status(screen);
            }
            return Ok(false);
        }
        if !matches!(input, Input::Escape) {
            self.previous_escape = None;
        }
        let (text, follow_up) = match input {
            Input::Interrupt => {
                let now = tokio::time::Instant::now();
                let previous = self.previous_interrupt.replace(now);
                if previous.is_some_and(|previous| {
                    now.duration_since(previous) <= Duration::from_millis(500)
                }) {
                    return Ok(true);
                }
                screen.prepare_prompt("");
                screen.clear_attachments();
                return Ok(false);
            }
            Input::Escape => {
                if self.document_active {
                    spawn_command(commands, session, "/pet", "quiet");
                    if !self.running {
                        return Ok(false);
                    }
                }
                if self.running || self.user_shell.is_some() {
                    self.abort(session, screen).await?;
                    return Ok(false);
                }
                if !screen.has_prompt_draft() && commands.is_empty() {
                    let now = tokio::time::Instant::now();
                    let previous = self.previous_escape.replace(now);
                    if previous.is_some_and(|previous| {
                        now.duration_since(previous) <= Duration::from_millis(500)
                    }) {
                        self.previous_escape = None;
                        match Preferences::load()?.double_escape {
                            DoubleEscape::Tree if session.supports("get_session_tree") => {
                                self.tree = Some(Tree::open(session).await?);
                                self.render_status(screen);
                            }
                            DoubleEscape::Fork if self.can_switch => {
                                self.next_session = Some(SessionAction::Fork(None));
                                return Ok(true);
                            }
                            _ => {}
                        }
                    }
                }
                return Ok(false);
            }
            Input::Submit { text, follow_up } => (text, follow_up),
            Input::Older | Input::Dequeue | Input::Shortcut(_) => unreachable!(),
        };
        let trimmed = text.trim();
        if let Some(command) = trimmed.strip_prefix('!') {
            let excluded = command.starts_with('!');
            let command = command.strip_prefix('!').unwrap_or(command).trim();
            if !command.is_empty() {
                if let Err(error) = self
                    .start_user_shell(session, screen, command, excluded)
                    .await
                {
                    screen.restore_prompt_text(&text);
                    return Err(error);
                }
                return Ok(false);
            }
        }
        let (word, args) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        let args = args.trim();
        let word = match word {
            "/?" => "/help",
            "/m" => "/model",
            "/think" => "/thinking",
            _ => word,
        };
        match word {
            "" if !screen.has_attachments() => {}
            "/q" | "/quit" | "/exit" => return Ok(true),
            "/abort" => self.abort(session, screen).await?,
            "/compact" | "/resume-pending" => {
                if self.running || !commands.is_empty() {
                    return Err(
                        "Wait for active operations before starting another operation".into(),
                    );
                }
                let request = if word == "/compact" {
                    json!({"type":"compact","customInstructions":(!args.is_empty()).then_some(args)})
                } else {
                    json!({"type":"resume_pending"})
                };
                self.start_operation(session, screen, request).await?;
            }
            "/queue" => {
                let state = session.command(json!({"type":"get_state"})).await?;
                let queue = &state["queue"];
                if !queue.is_object() {
                    return Err("Queue details are unavailable on this host".into());
                }
                let mut lines = Vec::new();
                for (key, label) in [("steering", "Steering"), ("followUp", "Follow-up")] {
                    for text in queue[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        lines.push(format!("{label} · {text}"));
                    }
                }
                if lines.is_empty() {
                    screen.notice("No queued messages");
                }
                for line in lines {
                    screen.notice(&line);
                }
            }
            "/dequeue" => self.dequeue(session, screen).await?,
            "/draft-next" => {
                if screen.has_prompt_draft() {
                    return Err("Finish the current draft before loading a recovered one".into());
                }
                if self.reclaimed.is_empty() && self.paged_reclaim {
                    self.recover_paged(session, screen).await?;
                    if screen.has_prompt_draft() {
                        return Ok(false);
                    }
                }
                if !self.load_reclaimed(screen) {
                    screen.notice("No recovered drafts");
                }
            }
            "/new" | "/clear" | "/session" | "/resume" | "/clone" | "/fork" | "/import" => {
                if !self.can_switch && !(self.ephemeral && matches!(word, "/new" | "/clear")) {
                    return Err("This connection owns one session. Open another terminal to change sessions.".into());
                }
                if self.running || !commands.is_empty() {
                    return Err("Wait for active operations before switching sessions".into());
                }
                let arg = (!args.is_empty()).then(|| args.to_owned());
                self.next_session = Some(match word {
                    "/new" | "/clear" => SessionAction::New,
                    "/session" | "/resume" => SessionAction::Resume(arg),
                    "/clone" => SessionAction::Fork(None),
                    "/import" => SessionAction::Import(arg.ok_or("Use /import <session.jsonl>")?),
                    _ => SessionAction::Fork(arg),
                });
                return Ok(true);
            }
            "/name" => {
                if args.is_empty() {
                    return Err("Use /name <display name>".into());
                }
                let native = session.supports("set_session_name");
                if native {
                    let reply = session
                        .command(json!({"type":"set_session_name","name":args}))
                        .await?;
                    self.session_name = display_name(&reply["sessionName"]);
                }
                if let Session::Local { service, id, .. } = session {
                    let reply = service::rename_session(
                        service,
                        id.clone(),
                        service::RenameRequest {
                            title: args.to_owned(),
                        },
                    )
                    .await;
                    if let Err(error) = checked(reply.kind, reply.value) {
                        if !native {
                            return Err(error);
                        }
                        screen.notice(&format!("Could not update the session picker: {error}"));
                    }
                }
                screen.notice(&format!("Session named {args}"));
                self.render_status(screen);
            }
            "/help" | "/commands" => {
                screen.notice("Enter sends a message. Type / to complete a command, or use /hotkeys for shortcuts.");
                let inventory = session
                    .command(json!({"type":"get_commands","includeBuiltins":true}))
                    .await?;
                let mut listed = BTreeSet::new();
                for group in ["builtins", "commands"] {
                    for row in inventory[group].as_array().into_iter().flatten() {
                        if let Some(name) = row["name"].as_str() {
                            if listed.insert(name.trim_start_matches('/')) {
                                screen.notice(&format!(
                                    "/{}  {}",
                                    name.trim_start_matches('/'),
                                    row["description"].as_str().unwrap_or_default()
                                ));
                            }
                        }
                    }
                }
                screen.notice("/history [older|newer|latest] · /session · /tree · /find · /skills · /prompts · /usage · /settings · /share [gist|clipboard] · /quit");
            }
            "/version" | "/v" => {
                let native = session.command(json!({"type":"get_state"})).await?;
                let version = native["rpiVersion"].as_str().unwrap_or("unavailable");
                screen.notice(&format!(
                    "rpi-tui {} · native rpi {version}",
                    env!("CARGO_PKG_VERSION")
                ));
            }
            "/changelog" => {
                if !matches!(args, "" | "all") {
                    return Err("Use /changelog [all]".into());
                }
                let markdown = changelog(session, args == "all").await?;
                screen.markdown(&markdown);
            }
            "/hotkeys" => {
                let label = |id| screen.binding_label(id);
                let mut help = format!(concat!(
                    "Enter sends or steers · {} queues a follow-up · {} recalls queued drafts\n",
                    "{} opens models · {} and {} cycle models · {} cycles thinking\n",
                    "Up and Down recall sent prompts · {} opens the external editor\n",
                    "{} or /find searches the visible transcript\n",
                    "{} loads earlier messages · {} pastes a bitmap\n",
                    "{} toggles tool output · {} toggles thinking visibility · {} copies\n",
                    "{} clears the draft, twice exits · {} exits with an empty draft · {} closes or cancels"
                ), label(keys::MESSAGE_FOLLOW_UP), label(keys::DEQUEUE), label(keys::MODEL_SELECT),
                    label(keys::MODEL_CYCLE_FORWARD), label(keys::MODEL_CYCLE_BACKWARD), label(keys::THINKING_CYCLE),
                    label(keys::EXTERNAL_EDITOR), label(keys::SEARCH), label(keys::PAGE_UP), label(keys::PASTE_IMAGE),
                    label(keys::TOOLS_EXPAND), label(keys::THINKING_TOGGLE), label(keys::MESSAGE_COPY),
                    label(keys::CLEAR), label(keys::EXIT), label(keys::INTERRUPT));
                if cfg!(unix) {
                    help.push_str(&format!(
                        "\n{} suspends the terminal job",
                        label(keys::SUSPEND)
                    ));
                }
                screen.notice(&help);
            }
            "/find" => screen.open_search(args),
            "/older" => self.older(session, screen).await?,
            "/history" => match args {
                "" | "older" => self.older(session, screen).await?,
                "newer" | "latest" => {
                    if !screen.scroll_toward_latest(args == "latest") {
                        self.refresh_snapshot(session, screen).await?;
                    }
                }
                _ => return Err("Use /history [older|newer|latest]".into()),
            },
            "/copy" => {
                screen.copy_last_reply(&self.messages)?;
                screen.notice("Copied the last assistant reply");
            }
            "/export" => {
                let format = match args.to_ascii_lowercase().as_str() {
                    "" | "md" | "markdown" => "md",
                    "html" => "html",
                    "jsonl" => "jsonl",
                    _ => return Err("Use /export [md|html|jsonl]".into()),
                };
                let export = Export::download(session, format, true).await?;
                let path = export.save()?;
                screen.notice(&format!("Exported session to {}", path.display()));
            }
            "/share" => {
                if !matches!(args, "" | "clipboard" | "gist") {
                    return Err("Use /share [clipboard|gist]".into());
                }
                let export = Export::download(session, "md", false).await?;
                if args != "clipboard" {
                    match export.gist().await {
                        Ok(url) => {
                            screen.notice(&format!("Shared session: {url}"));
                            return Ok(false);
                        }
                        Err(error) if args == "gist" => return Err(error),
                        Err(error) => {
                            screen.notice(&format!("{error}. Falling back to the clipboard."))
                        }
                    }
                }
                screen.copy_text(&export.markdown()?)?;
                screen.notice("Session transcript copied to the clipboard");
            }
            "/usage" => screen.notice(&usage_text(session).await?),
            "/context" => {
                let group = if args.is_empty() {
                    Group::Files
                } else {
                    Group::parse(args).ok_or("Use /context [files|skills|templates]")?
                };
                self.browse_resources(session, screen, group).await?;
            }
            "/skills" if args.is_empty() => {
                self.browse_resources(session, screen, Group::Skills)
                    .await?
            }
            "/prompts" if args.is_empty() => {
                self.browse_resources(session, screen, Group::Templates)
                    .await?
            }
            "/skills" => {
                let name = args
                    .split_whitespace()
                    .next()
                    .ok_or("Choose a skill name")?;
                self.submit_resource(
                    session,
                    screen,
                    Group::Skills,
                    name,
                    &format!("/skills {args}"),
                    follow_up,
                )
                .await?;
            }
            word if word.starts_with("/skill:") || word.starts_with("/template:") => {
                let (prefix, name) = word.split_once(':').expect("resource command prefix");
                let group = if prefix == "/skill" {
                    Group::Skills
                } else {
                    Group::Templates
                };
                self.submit_resource(
                    session,
                    screen,
                    group,
                    name,
                    &format!("{word} {args}"),
                    follow_up,
                )
                .await?;
            }
            "/login" | "/logout" => {
                if !self.can_switch || !matches!(session, Session::Local { .. }) {
                    return Err("Provider credentials are managed by the session owner".into());
                }
                if self.running || !commands.is_empty() {
                    return Err(
                        "Wait for active operations before changing provider credentials".into(),
                    );
                }
                let logout = word == "/logout";
                let data = session.command(json!({"type":"get_auth_status"})).await?;
                let mut rows: Vec<_> = data["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|item| !logout || item["saved"] == true)
                    .filter_map(|item| {
                        let provider = item["provider"].as_str()?.to_owned();
                        let oauth = item["oauthAvailable"] == true;
                        let pick = if logout {
                            Pick::Logout(provider.clone())
                        } else {
                            Pick::Login {
                                provider: provider.clone(),
                                oauth,
                            }
                        };
                        Some(OptionRow {
                            label: provider,
                            pick,
                        })
                    })
                    .collect();
                if args.is_empty() {
                    self.options = Some(OptionsPicker::new(
                        if logout {
                            "Saved providers"
                        } else {
                            "Sign in to provider"
                        },
                        rows,
                    )?);
                } else {
                    let pick = rows
                        .drain(..)
                        .find(|row| row.label.eq_ignore_ascii_case(args))
                        .ok_or("Choose a provider from the credential selector")?
                        .pick;
                    self.select_provider_auth(session, screen, commands, pick)
                        .await?;
                }
                self.render_status(screen);
            }
            "/trust" => {
                let Session::Local { service, id, .. } = session else {
                    return Err("Project trust is set by the local workspace owner".into());
                };
                if !self.can_switch {
                    return Err("Project trust is set by the named Host owner".into());
                }
                let value = match args.to_ascii_lowercase().as_str() {
                    "" | "yes" | "y" | "true" => Some(true),
                    "no" | "n" | "false" => Some(false),
                    "clear" | "reset" | "none" => None,
                    _ => return Err("Use /trust [yes|no|clear]".into()),
                };
                service::set_project_trust(
                    service,
                    value,
                    Some(&service::session_project(service, id).await?.id),
                )
                .await
                .map_err(|(_, error)| {
                    error["error"]
                        .as_str()
                        .unwrap_or("Could not save project trust")
                        .to_owned()
                })?;
                screen.notice(match value {
                    Some(true) => "Current project marked trusted",
                    Some(false) => "Current project marked untrusted",
                    None => "Current project trust decision cleared",
                });
            }
            "/tree" => {
                if self.running {
                    return Err("Wait for the current run before opening the session tree".into());
                }
                self.tree = Some(Tree::open(session).await?);
                self.render_status(screen);
            }
            "/reload" => {
                if self.running || !commands.is_empty() {
                    return Err("Wait for active operations before reloading resources".into());
                }
                screen.notice("Reloading extensions and resources…");
                spawn_request(
                    commands,
                    session,
                    "/reload",
                    json!({"type":"reload_resources"}),
                );
            }
            "/settings" => {
                let mut pages = vec![
                    ("Current model", SettingsPage::Model),
                    ("Current thinking level", SettingsPage::Thinking),
                    ("Model cycle scope", SettingsPage::Scope),
                    ("Theme", SettingsPage::Theme),
                    ("Images", SettingsPage::Images),
                    ("Thinking visibility", SettingsPage::ThinkingVisibility),
                    ("Copy on selection", SettingsPage::CopySelection),
                    ("Editor padding", SettingsPage::EditorPadding),
                    ("Double Escape", SettingsPage::DoubleEscape),
                    ("Terminal progress", SettingsPage::TerminalProgress),
                    ("Quiet startup", SettingsPage::QuietStartup),
                    ("Collapse changelog", SettingsPage::CollapseChangelog),
                    ("Cache miss notices", SettingsPage::CacheMissNotices),
                    ("Autocomplete items", SettingsPage::AutocompleteItems),
                ];
                if self.can_switch
                    && matches!(session, Session::Local { .. })
                    && session.supports("set_model_defaults")
                {
                    pages.extend([
                        ("Default model", SettingsPage::DefaultModel),
                        ("Default thinking", SettingsPage::DefaultThinking),
                    ]);
                }
                if self.can_switch
                    && matches!(session, Session::Local { .. })
                    && session.supports("set_http_idle_timeout")
                {
                    pages.push(("HTTP idle timeout", SettingsPage::HttpIdleTimeout));
                }
                let rows = pages
                    .into_iter()
                    .map(|(label, page)| OptionRow {
                        label: label.into(),
                        pick: Pick::Settings(page),
                    })
                    .collect();
                self.options = Some(OptionsPicker::new("Settings", rows)?);
                self.render_status(screen);
            }
            "/scoped-models" => {
                self.open_settings_page(session, screen, SettingsPage::Scope)
                    .await?
            }
            "/theme" if args.is_empty() => {
                self.open_settings_page(session, screen, SettingsPage::Theme)
                    .await?;
            }
            "/theme" => {
                apply_theme(screen, &appearance::resolve_theme(args)?)?;
            }
            "/images" if args.is_empty() => {
                self.open_settings_page(session, screen, SettingsPage::Images)
                    .await?;
            }
            "/images" => {
                let visible = match args.to_ascii_lowercase().as_str() {
                    "on" | "yes" => true,
                    "off" | "no" => false,
                    _ => return Err("Use /images [on|off]".into()),
                };
                apply_images(screen, visible);
            }
            "/detach-images" => screen.clear_attachments(),
            "/provider" if matches!(args, "add" | "new") => {
                self.open_provider_form(session, screen, commands)?;
            }
            "/provider" if args.starts_with("remove ") => {
                self.check_provider_configuration(session, commands, "delete_provider_config")?;
                let provider = args["remove ".len()..].trim();
                session
                    .command(json!({"type":"delete_provider_config","provider":provider}))
                    .await?;
                screen.notice(&format!("Removed provider {provider}"));
                reload_provider_catalog(commands, session, screen);
            }
            "/provider" if args.is_empty() => {
                let state = session.command(json!({"type":"get_state"})).await?;
                let current = state["provider"].as_str();
                let data = session
                    .command(json!({"type":"get_available_models"}))
                    .await?;
                let providers = data["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|model| model["provider"].as_str())
                    .collect::<std::collections::BTreeSet<_>>();
                let mut providers: Vec<_> = providers.into_iter().collect();
                let is_current = |provider: &str| {
                    current.is_some_and(|value| provider.eq_ignore_ascii_case(value))
                };
                providers.sort_by_key(|provider| !is_current(provider));
                let mut rows: Vec<_> = providers
                    .into_iter()
                    .map(|provider| OptionRow {
                        label: option_label(provider, is_current(provider)),
                        pick: Pick::Provider(provider.to_owned()),
                    })
                    .collect();
                if self.can_edit_providers(session) && session.supports("set_provider_config") {
                    rows.push(OptionRow {
                        label: "Add provider".into(),
                        pick: Pick::AddProvider,
                    });
                }
                self.options = Some(OptionsPicker::new("Providers", rows)?);
                self.render_status(screen);
            }
            "/provider" => {
                self.open_model_picker(session, Some(args), false).await?;
                self.render_status(screen);
            }
            "/model" if args.is_empty() => {
                self.open_settings_page(session, screen, SettingsPage::Model)
                    .await?;
            }
            "/models" => {
                let data = session
                    .command(json!({"type":"get_available_models"}))
                    .await?;
                let models = data["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|model| {
                        Some(format!(
                            "{}/{}",
                            model["provider"].as_str()?,
                            model["id"].as_str()?
                        ))
                    })
                    .collect::<Vec<_>>();
                screen.notice(&models.join(" · "));
            }
            "/model" => {
                let data = session
                    .command(json!({"type":"get_available_models"}))
                    .await?;
                if let Some((provider, id)) = exact_model(&data, args) {
                    session
                        .command(json!({"type":"set_model","modelId":id,"provider":provider}))
                        .await?;
                    self.update_model(session).await?;
                } else {
                    self.options =
                        Some(model_picker(&data, &self.model, None, false)?.with_filter(args));
                }
                self.render_status(screen);
            }
            "/thinking" if args.is_empty() => {
                self.open_settings_page(session, screen, SettingsPage::Thinking)
                    .await?;
            }
            "/thinking" => {
                let reply = session
                    .command(json!({"type":"set_thinking_level","level":args}))
                    .await?;
                self.thinking = reply["thinkingLevel"].as_str().map(str::to_owned);
                screen.notice(&format!("Thinking · {args}"));
            }
            "/tools" => {
                if session.supports("get_available_tools") {
                    let data = session.available_tools().await?;
                    self.show_tool_picker(&data)?;
                    self.render_status(screen);
                } else {
                    let state = session.command(json!({"type":"get_state"})).await?;
                    let tools = state["activeTools"]
                        .as_array()
                        .ok_or("This host does not report active tools")?;
                    screen.notice(
                        &tools
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" · "),
                    );
                }
            }
            word if word.starts_with('/') => {
                if !commands.is_empty() {
                    return Err("An extension command is already running".into());
                }
                let name = word.trim_start_matches('/');
                if self.is_template_command(session, name).await? {
                    self.submit_prompt_or_restore(
                        session,
                        screen,
                        &format!("/template:{name} {args}"),
                        follow_up,
                    )
                    .await?;
                } else {
                    spawn_command(commands, session, word, args);
                }
            }
            _ => {
                self.submit_prompt_or_restore(session, screen, &text, follow_up)
                    .await?;
            }
        }
        Ok(false)
    }
    async fn browse_resources(
        &mut self,
        session: &Session,
        screen: &Screen,
        group: Group,
    ) -> Result<(), String> {
        match ResourceBrowser::open(session, group).await {
            Ok(browser) => {
                self.resources = Some(browser);
                self.render_status(screen);
            }
            Err(error) if matches!(group, Group::Files) => {
                let data = session
                    .command(json!({"type":"get_context_files"}))
                    .await
                    .map_err(|_| error)?;
                let files = data["files"]
                    .as_array()
                    .ok_or("Context files are unavailable on this host")?;
                if files.is_empty() {
                    screen.notice("No context files loaded");
                }
                for path in files.iter().filter_map(|file| file["path"].as_str()) {
                    screen.notice(path);
                }
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    async fn submit_resource(
        &mut self,
        session: &Session,
        screen: &Screen,
        group: Group,
        name: &str,
        prompt: &str,
        follow_up: bool,
    ) -> Result<(), String> {
        if name.is_empty() {
            return Err("A loaded resource name is required".into());
        }
        if session.supports("get_context_inventory") {
            if !ResourceBrowser::contains(session, group, name).await? {
                return Err(format!("No loaded resource named {name}"));
            }
        } else if !prompt.starts_with("/skill:") {
            return Err("This RPC host cannot invoke loaded resources".into());
        }
        self.submit_prompt_or_restore(session, screen, prompt, follow_up)
            .await
    }

    async fn is_template_command(&self, session: &Session, name: &str) -> Result<bool, String> {
        if name.is_empty() || !session.supports("get_context_inventory") {
            return Ok(false);
        }
        // The native interactive registry gives extension slash commands
        // precedence over prompt templates with the same name.
        if session.supports("get_commands") {
            let data = session.command(json!({"type":"get_commands"})).await?;
            let commands = data["commands"].as_array().into_iter().flatten();
            if commands
                .filter_map(|command| command["name"].as_str())
                .any(|command| command.trim_start_matches('/') == name)
            {
                return Ok(false);
            }
        }
        match ResourceBrowser::contains(session, Group::Templates, name).await {
            Err(error) if error.contains("unknown command type") => Ok(false),
            result => result,
        }
    }

    async fn open_model_picker(
        &mut self,
        session: &Session,
        provider: Option<&str>,
        save_default: bool,
    ) -> Result<(), String> {
        let data = session
            .command(json!({"type":"get_available_models"}))
            .await?;
        self.options = Some(model_picker(&data, &self.model, provider, save_default)?);
        Ok(())
    }

    fn show_tool_picker(&mut self, data: &Value) -> Result<(), String> {
        let active = effective_tools(data)?;
        let rows = data["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|name| OptionRow {
                label: format!(
                    "{} {name}",
                    if active.iter().any(|tool| tool == name) {
                        "[on]"
                    } else {
                        "[off]"
                    }
                ),
                pick: Pick::ToggleTool(name.to_owned()),
            })
            .collect();
        self.options = Some(OptionsPicker::new("Tools", rows)?);
        Ok(())
    }

    async fn open_settings_page(
        &mut self,
        session: &Session,
        screen: &Screen,
        page: SettingsPage,
    ) -> Result<(), String> {
        let rows = match page {
            SettingsPage::Model | SettingsPage::DefaultModel => {
                self.open_model_picker(session, None, matches!(page, SettingsPage::DefaultModel))
                    .await?;
                self.render_status(screen);
                return Ok(());
            }
            SettingsPage::Thinking | SettingsPage::DefaultThinking => {
                let save_default = matches!(page, SettingsPage::DefaultThinking);
                let data = session
                    .command(json!({"type":"get_available_thinking_levels"}))
                    .await?;
                let rows = data["levels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|level| OptionRow {
                        label: option_label(level, self.thinking.as_deref() == Some(level)),
                        pick: Pick::Set(if save_default {
                            json!({"type":"set_model_defaults","thinkingLevel":level})
                        } else {
                            json!({"type":"set_thinking_level","level":level})
                        }),
                    })
                    .collect();
                (
                    if save_default {
                        "Default thinking"
                    } else {
                        "Thinking levels"
                    },
                    rows,
                )
            }
            SettingsPage::Scope => {
                let scope = Preferences::load()?.scoped_models;
                let data = session
                    .command(json!({"type":"get_available_models"}))
                    .await?;
                let rows = data["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(model_identity)
                    .map(|(_, _, name)| OptionRow {
                        label: format!(
                            "[{}] {name}",
                            if scope.contains(&name) { "on" } else { "off" }
                        ),
                        pick: Pick::ToggleScopedModel(name),
                    })
                    .collect();
                ("Scoped models (empty selection cycles all)", rows)
            }
            SettingsPage::ThinkingVisibility => {
                let current = Preferences::load()?.hide_thinking;
                (
                    "Thinking visibility",
                    [false, true]
                        .into_iter()
                        .map(|hide| OptionRow {
                            label: option_label(
                                if hide {
                                    "Hide thinking"
                                } else {
                                    "Show thinking"
                                },
                                hide == current,
                            ),
                            pick: Pick::HideThinking(hide),
                        })
                        .collect(),
                )
            }
            SettingsPage::CopySelection => {
                let current = Preferences::load()?.copy_on_select;
                (
                    "Copy on selection",
                    [true, false]
                        .into_iter()
                        .map(|copy| OptionRow {
                            label: option_label(
                                if copy {
                                    "Copy on selection"
                                } else {
                                    "Manual copy"
                                },
                                copy == current,
                            ),
                            pick: Pick::CopyOnSelect(copy),
                        })
                        .collect(),
                )
            }
            SettingsPage::DoubleEscape => {
                let current = Preferences::load()?.double_escape;
                (
                    "Double Escape",
                    [
                        ("Tree", DoubleEscape::Tree),
                        ("Fork", DoubleEscape::Fork),
                        ("None", DoubleEscape::None),
                    ]
                    .into_iter()
                    .filter(|(_, choice)| *choice != DoubleEscape::Fork || self.can_switch)
                    .map(|(name, choice)| OptionRow {
                        label: option_label(name, current == choice),
                        pick: Pick::DoubleEscape(choice),
                    })
                    .collect(),
                )
            }
            SettingsPage::TerminalProgress => {
                let current = Preferences::load()?.terminal_progress;
                (
                    "Terminal progress on next launch",
                    [true, false]
                        .into_iter()
                        .map(|progress| OptionRow {
                            label: option_label(
                                if progress {
                                    "Show progress"
                                } else {
                                    "Disable progress"
                                },
                                progress == current,
                            ),
                            pick: Pick::TerminalProgress(progress),
                        })
                        .collect(),
                )
            }
            SettingsPage::QuietStartup => {
                let current = Preferences::load()?.quiet_startup;
                (
                    "Quiet startup",
                    bool_rows(
                        current,
                        "Quiet startup",
                        "Show startup details",
                        Pick::QuietStartup,
                    ),
                )
            }
            SettingsPage::CollapseChangelog => {
                let current = Preferences::load()?.collapse_changelog;
                (
                    "Collapse changelog",
                    bool_rows(
                        current,
                        "Show a short upgrade notice",
                        "Show full release notes",
                        Pick::CollapseChangelog,
                    ),
                )
            }
            SettingsPage::CacheMissNotices => (
                "Cache miss notices",
                bool_rows(
                    self.cache_miss_notices,
                    "Show cache misses",
                    "Hide cache misses",
                    Pick::CacheMissNotices,
                ),
            ),
            SettingsPage::HttpIdleTimeout => {
                let data = session
                    .command(json!({"type":"get_http_idle_timeout"}))
                    .await?;
                let current = data["millis"].as_u64().unwrap_or(300_000);
                (
                    "HTTP idle timeout for new sessions",
                    [
                        ("30 seconds", 30_000),
                        ("1 minute", 60_000),
                        ("5 minutes", 300_000),
                        ("Disabled", 0),
                    ]
                    .into_iter()
                    .map(|(label, millis)| OptionRow {
                        label: option_label(label, millis == current),
                        pick: Pick::Set(json!({"type":"set_http_idle_timeout","millis":millis})),
                    })
                    .collect(),
                )
            }
            SettingsPage::AutocompleteItems => {
                let current = Preferences::load()?.autocomplete_items;
                (
                    "Autocomplete items",
                    [3, 5, 7, 10, 15, 20]
                        .into_iter()
                        .map(|count| OptionRow {
                            label: option_label(&count.to_string(), count == current),
                            pick: Pick::AutocompleteItems(count),
                        })
                        .collect(),
                )
            }
            SettingsPage::EditorPadding => {
                let current = Preferences::load()?.editor_padding;
                (
                    "Editor padding on next launch",
                    (0..=3)
                        .map(|padding| OptionRow {
                            label: option_label(&padding.to_string(), padding == current),
                            pick: Pick::EditorPadding(padding),
                        })
                        .collect(),
                )
            }
            SettingsPage::Theme => (
                "Themes",
                appearance::themes()
                    .into_iter()
                    .map(|choice| OptionRow {
                        label: choice.label().to_owned(),
                        pick: Pick::Theme(choice),
                    })
                    .collect(),
            ),
            SettingsPage::Images => {
                let rows = [(true, "Inline images"), (false, "Placeholders")]
                    .into_iter()
                    .map(|(visible, label)| OptionRow {
                        label: option_label(label, screen.images_visible() == visible),
                        pick: Pick::InlineImages(visible),
                    })
                    .collect();
                ("Images", rows)
            }
        };
        self.options = Some(OptionsPicker::new(rows.0, rows.1)?);
        self.render_status(screen);
        Ok(())
    }

    async fn command_matches(session: &Session, prefix: &str) -> Vec<(String, Option<String>)> {
        const COMMANDS: &[&str] = &[
            "/abort",
            "/changelog",
            "/clear",
            "/clone",
            "/commands",
            "/compact",
            "/context",
            "/copy",
            "/dequeue",
            "/detach-images",
            "/draft-next",
            "/export",
            "/find",
            "/fork",
            "/help",
            "/history",
            "/hotkeys",
            "/images",
            "/import",
            "/login",
            "/logout",
            "/model",
            "/models",
            "/name",
            "/new",
            "/older",
            "/prompts",
            "/provider",
            "/queue",
            "/quit",
            "/reload",
            "/resume",
            "/resume-pending",
            "/scoped-models",
            "/session",
            "/settings",
            "/share",
            "/skills",
            "/theme",
            "/thinking",
            "/tools",
            "/tree",
            "/trust",
            "/usage",
            "/version",
        ];
        let mut candidates: Vec<_> = COMMANDS
            .iter()
            .map(|name| ((*name).to_owned(), None))
            .collect();
        if session.supports("get_commands") {
            if let Ok(reply) = session.command(json!({"type":"get_commands"})).await {
                for row in reply["commands"].as_array().into_iter().flatten() {
                    if let Some(name) = row["name"].as_str() {
                        candidates.push((format!("/{}", name.trim_start_matches('/')), None));
                    }
                }
            }
        }
        let query = prefix.strip_prefix('/').unwrap_or(prefix);
        if session.supports("get_context_inventory") {
            // Keep the unqualified inventory query compatible with older hosts.
            let groups: &[(&str, &str, &str)] = if let Some(name) = query.strip_prefix("skill:") {
                &[("skills", "/skill:", name)]
            } else if let Some(name) = query.strip_prefix("template:") {
                &[("templates", "/template:", name)]
            } else {
                &[("templates", "/", query), ("skills", "/skill:", query)]
            };
            for (group, command_prefix, filter) in groups {
                if let Ok(reply) = session
                    .command(json!({"type":"get_context_inventory","group":group,"query":filter,"limit":40,"forCompletion":true}))
                    .await
                {
                    for row in reply["items"].as_array().into_iter().flatten() {
                        if let Some(name) = row["name"].as_str() {
                            let description = row["description"]
                                .as_str()
                                .filter(|text| !text.trim().is_empty())
                                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "));
                            candidates.push((format!("{command_prefix}{name}"), description));
                        }
                    }
                }
            }
        }
        ranked_commands(query, candidates)
    }

    async fn command_completion(session: &Session, draft: &str, cursor: usize) -> Option<Value> {
        let prefix = draft.get(..cursor)?;
        if !prefix.starts_with('/') || prefix.contains(char::is_whitespace) {
            return None;
        }
        let end = draft.find(char::is_whitespace).unwrap_or(draft.len());
        let items = Self::command_matches(session, prefix)
            .await
            .into_iter()
            .take(40)
            .map(|(name, description)| {
                let label = description.map(|description| format!("{name} · {description}"));
                json!({"text":name,"label":label,"space":true})
            })
            .collect::<Vec<_>>();
        Some(json!({"start":0,"end":end,"items":items,"commandName":true}))
    }

    async fn complete_command(&mut self, session: &Session, screen: &Screen) -> Result<(), String> {
        let draft = screen.editor_draft();
        if self.share_editor && draft.0.len() <= 65_536 && session.supports("complete_editor") {
            let frame = session
                .command(json!({"type":"complete_editor","text":draft.0,"cursor":draft.1}))
                .await?;
            if !frame["items"].is_null() {
                screen.show_completion(draft, &frame);
                screen.accept_completion();
                return Ok(());
            }
        }
        if let Some(frame) = Self::command_completion(session, &draft.0, draft.1).await {
            screen.show_completion(draft, &frame);
            screen.accept_completion();
        }
        Ok(())
    }

    async fn save_display(
        &self,
        session: &Session,
        preference: &str,
        enabled: bool,
    ) -> Result<(), String> {
        if self.can_switch
            && matches!(session, Session::Local { host, .. } if host.supports_command("set_session_display"))
        {
            session
                .command(
                    json!({"type":"set_session_display","preference":preference,"enabled":enabled}),
                )
                .await?;
        }
        Ok(())
    }

    async fn cycle_setting(
        &mut self,
        session: &Session,
        screen: &Screen,
        shortcut: Shortcut,
    ) -> Result<(), String> {
        if self.running {
            return Err("Wait for the current run before cycling model settings".into());
        }
        let request = match shortcut {
            Shortcut::Model { backwards } => {
                let scope = Preferences::load()?.scoped_models;
                let data = session
                    .command(json!({"type":"get_available_models"}))
                    .await?;
                let models = data["models"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(model_identity)
                    .filter(|(_, id, name)| {
                        scope.is_empty()
                            || scope
                                .iter()
                                .any(|pattern| pattern == name || pattern == *id)
                    })
                    .collect::<Vec<_>>();
                let current = models.iter().position(|(_, _, name)| *name == self.model);
                let (provider, id, _) = models
                    .get(cycle_index(models.len(), current, backwards))
                    .ok_or("No scoped models are available for this session")?;
                json!({"type":"set_model","provider":provider,"modelId":id})
            }
            Shortcut::Thinking => {
                let data = session
                    .command(json!({"type":"get_available_thinking_levels"}))
                    .await?;
                let levels = data["levels"]
                    .as_array()
                    .ok_or("Thinking levels are unavailable")?;
                let current = levels
                    .iter()
                    .position(|level| level.as_str() == self.thinking.as_deref());
                let level = levels
                    .get(cycle_index(levels.len(), current, false))
                    .ok_or("No thinking levels are available")?;
                json!({"type":"set_thinking_level","level":level})
            }
            _ => unreachable!("handled by the input dispatcher"),
        };
        session.command(request).await?;
        self.update_model(session).await?;
        self.render_status(screen);
        if matches!(shortcut, Shortcut::Thinking) {
            if let Some(level) = &self.thinking {
                screen.notice(&format!("Thinking · {level}"));
            }
        }
        Ok(())
    }

    fn can_edit_providers(&self, session: &Session) -> bool {
        self.can_switch && matches!(session, Session::Local { .. })
    }

    fn check_provider_configuration(
        &self,
        session: &Session,
        commands: &JoinSet<(String, Result<Value, String>)>,
        kind: &str,
    ) -> Result<(), String> {
        if !self.can_edit_providers(session) || !session.supports(kind) {
            return Err("Provider configuration is managed by the session owner".into());
        }
        if self.running || !commands.is_empty() {
            return Err("Wait for active operations before changing providers".into());
        }
        Ok(())
    }

    fn open_provider_form(
        &mut self,
        session: &Session,
        screen: &Screen,
        commands: &JoinSet<(String, Result<Value, String>)>,
    ) -> Result<(), String> {
        self.check_provider_configuration(session, commands, "set_provider_config")?;
        self.options = None;
        self.provider_form = Some(ProviderForm::default());
        self.render_status(screen);
        Ok(())
    }

    async fn select_provider_auth(
        &mut self,
        session: &Session,
        screen: &Screen,
        commands: &mut JoinSet<(String, Result<Value, String>)>,
        pick: Pick,
    ) -> Result<(), String> {
        match pick {
            Pick::Login { provider, oauth } => {
                self.login = Login::begin(session, provider.clone(), oauth).await?;
                if self.login.is_none() {
                    screen.notice(&format!("Saved credentials for {provider}"));
                    reload_provider_catalog(commands, session, screen);
                }
            }
            Pick::Logout(provider) => {
                let response = session
                    .command(json!({"type":"logout_provider","provider":provider}))
                    .await?;
                if response["removed"] == true {
                    screen.notice(&format!("Removed saved credentials for {provider}"));
                    reload_provider_catalog(commands, session, screen);
                } else {
                    screen.notice(&format!("No saved credentials for {provider}"));
                }
            }
            _ => unreachable!("provider picker item"),
        }
        self.options = None;
        Ok(())
    }

    async fn handle_options(
        &mut self,
        session: &Session,
        screen: &Screen,
        input: Input,
        commands: &mut JoinSet<(String, Result<Value, String>)>,
    ) -> Result<(), String> {
        let pick = match input {
            Input::Escape | Input::Interrupt => {
                self.options = None;
                None
            }
            Input::Submit { text, .. } => {
                let picker = self.options.as_mut().expect("visible options picker");
                let result = picker.select(&text)?;
                screen.clear_dialog_input();
                result
            }
            Input::Older | Input::Dequeue | Input::Shortcut(_) => unreachable!(),
        };
        match pick {
            Some(Pick::AddProvider) => self.open_provider_form(session, screen, commands)?,
            Some(Pick::Provider(provider)) => {
                self.open_model_picker(session, Some(&provider), false)
                    .await?
            }
            Some(Pick::Set(request)) => {
                let reply = session.command(request).await?;
                self.options = None;
                self.update_model(session).await?;
                if reply["requiresRestart"] == true {
                    screen.notice("Preference saved for the next native session");
                } else if reply["saved"] == true {
                    screen.notice("Default saved");
                } else if let Some(error) = reply["saveError"].as_str() {
                    screen.notice(&format!(
                        "Applied to this session. Could not save the default: {error}"
                    ));
                }
            }
            Some(pick @ (Pick::Login { .. } | Pick::Logout(_))) => {
                self.select_provider_auth(session, screen, commands, pick)
                    .await?;
            }
            Some(Pick::Settings(page)) => self.open_settings_page(session, screen, page).await?,
            Some(Pick::ToggleScopedModel(name)) => {
                Preferences::update(|preferences| {
                    if let Some(index) = preferences
                        .scoped_models
                        .iter()
                        .position(|model| *model == name)
                    {
                        preferences.scoped_models.remove(index);
                    } else {
                        preferences.scoped_models.push(name);
                    }
                })?;
                self.open_settings_page(session, screen, SettingsPage::Scope)
                    .await?;
            }
            Some(Pick::HideThinking(hide)) => {
                Preferences::update(|preferences| preferences.hide_thinking = hide)?;
                screen.set_hide_thinking(hide);
                self.options = None;
            }
            Some(Pick::CopyOnSelect(copy)) => {
                Preferences::update(|preferences| preferences.copy_on_select = copy)?;
                screen.set_copy_on_select(copy);
                self.options = None;
            }
            Some(Pick::DoubleEscape(choice)) => {
                Preferences::update(|preferences| preferences.double_escape = choice)?;
                self.options = None;
            }
            Some(Pick::TerminalProgress(progress)) => {
                Preferences::update(|preferences| preferences.terminal_progress = progress)?;
                screen.notice("Terminal progress saved for the next launch");
                self.options = None;
            }
            Some(Pick::QuietStartup(quiet)) => {
                Preferences::update(|preferences| preferences.quiet_startup = quiet)?;
                self.options = None;
            }
            Some(Pick::CollapseChangelog(collapse)) => {
                Preferences::update(|preferences| preferences.collapse_changelog = collapse)?;
                self.options = None;
            }
            Some(Pick::CacheMissNotices(show)) => {
                Preferences::update(|preferences| preferences.cache_miss_notices = show)?;
                self.cache_miss_notices = show;
                self.options = None;
            }
            Some(Pick::AutocompleteItems(count)) => {
                Preferences::update(|preferences| preferences.autocomplete_items = count)?;
                self.options = None;
            }
            Some(Pick::EditorPadding(padding)) => {
                Preferences::update(|preferences| preferences.editor_padding = padding)?;
                screen.notice("Editor padding saved for the next terminal launch");
                self.options = None;
            }
            Some(Pick::Theme(choice)) => {
                apply_theme(screen, &choice)?;
                self.options = None;
            }
            Some(Pick::InlineImages(visible)) => {
                apply_images(screen, visible);
                self.options = None;
            }
            Some(Pick::ToggleTool(name)) => {
                let data = session.available_tools().await?;
                if data["toolsEditable"] == false {
                    return Err("This session has fixed tool permissions.".into());
                }
                let mut tools = effective_tools(&data)?.clone();
                if let Some(index) = tools.iter().position(|tool| tool == &name) {
                    if tools.len() == 1 {
                        return Err(
                            "Keep at least one tool enabled. An empty selection enables all tools."
                                .into(),
                        );
                    }
                    tools.remove(index);
                } else {
                    tools.push(json!(name));
                }
                session
                    .command(json!({"type":"set_active_tools","tools":tools}))
                    .await?;
                let confirmed = session.available_tools().await?;
                self.show_tool_picker(&confirmed)?;
            }
            None => {}
        }
        self.render_status(screen);
        Ok(())
    }

    async fn start_user_shell(
        &mut self,
        session: &Session,
        screen: &mut Screen,
        command: &str,
        excluded: bool,
    ) -> Result<(), String> {
        if self.user_shell.is_some() {
            return Err("A shell command is already running. Press Esc to cancel it first.".into());
        }
        if !matches!(session, Session::Local { host, .. } if host.supports_command("run_user_shell"))
        {
            return Err(
                "User shell commands require an owned local session with shell support".into(),
            );
        }
        let receipt = session
            .command(
                json!({"type":"run_user_shell","command":command,"excludeFromContext":excluded}),
            )
            .await?;
        let id = receipt["shellId"]
            .as_str()
            .ok_or("Native RPC omitted the shell execution ID")?;
        self.user_shell = Some(id.to_owned());
        screen.start_user_shell(command, excluded);
        self.render_status(screen);
        Ok(())
    }

    async fn start_operation(
        &mut self,
        session: &Session,
        screen: &Screen,
        request: Value,
    ) -> Result<(), String> {
        let reply = session.command(request).await?;
        if reply["resumed"] == false {
            self.pending_resume = false;
            self.render_status(screen);
            screen.notice("No interrupted run to resume");
        } else if reply["accepted"] == true {
            self.running = true;
            self.render_status(screen);
        }
        Ok(())
    }

    async fn abort(&mut self, session: &Session, screen: &Screen) -> Result<(), String> {
        if let Some(id) = self.user_shell.as_ref().filter(|_| !self.running) {
            session
                .command(json!({"type":"abort_user_shell","shellId":id}))
                .await?;
            return Ok(());
        }
        if self.paged_reclaim {
            self.recover_paged(session, screen).await?;
            session.abort(true).await?;
            return self.recover_paged(session, screen).await;
        }
        let receipt = session.abort(false).await?;
        let restored = ["steer", "followUp"]
            .into_iter()
            .flat_map(|key| receipt[key].as_array().into_iter().flatten())
            .map(Draft::from_reclaimed)
            .collect::<Result<Vec<_>, _>>()?;
        self.store_reclaimed(screen, restored);
        Ok(())
    }

    async fn dequeue(&mut self, session: &Session, screen: &Screen) -> Result<(), String> {
        if !self.paged_reclaim {
            return Err("This RPC host cannot return dequeued drafts with attachments".into());
        }
        self.recover_paged(session, screen).await?;
        let reply = session
            .command(json!({"type":"clear_queue","reclaimDrafts":true}))
            .await?;
        if reply["cleared"] == 0 {
            screen.notice("No queued messages to restore");
        }
        self.recover_paged(session, screen).await
    }

    async fn recover_paged(&mut self, session: &Session, screen: &Screen) -> Result<(), String> {
        let manifest = session
            .command(json!({"type":"get_reclaimed_draft"}))
            .await?;
        if manifest.is_null() {
            return Ok(());
        }
        let id = manifest["batchId"]
            .as_str()
            .ok_or("Missing recalled draft batch ID")?;
        if self.last_recovered_batch.as_deref() != Some(id) {
            let count = manifest["count"]
                .as_u64()
                .and_then(|count| usize::try_from(count).ok())
                .ok_or("Invalid recalled draft count")?;
            let mut drafts = Vec::new();
            for index in 0..count {
                drafts.push(Draft::from_reclaimed(
                    &session.read_reclaimed_draft(id, index).await?,
                )?);
            }
            self.last_recovered_batch = Some(id.to_owned());
            self.store_reclaimed(screen, drafts);
        }
        session
            .command(json!({"type":"release_reclaimed_drafts","batchId":id}))
            .await?;
        Ok(())
    }

    fn store_reclaimed(&mut self, screen: &Screen, restored: Vec<Draft>) {
        if restored.is_empty() {
            return;
        }
        screen.notice(&format!("Recovered {} queued draft(s)", restored.len()));
        self.reclaimed.extend(restored);
        if !screen.has_prompt_draft() {
            self.load_reclaimed(screen);
        } else {
            screen.notice("Recovered drafts are available via /draft-next");
        }
    }

    fn load_reclaimed(&mut self, screen: &Screen) -> bool {
        let Some(draft) = self.reclaimed.pop_front() else {
            return false;
        };
        screen.load_draft(draft);
        if !self.reclaimed.is_empty() {
            screen.notice(&format!(
                "{} more recovered draft(s) · /draft-next",
                self.reclaimed.len()
            ));
        }
        true
    }

    async fn submit_prompt_or_restore(
        &mut self,
        session: &Session,
        screen: &Screen,
        text: &str,
        follow_up: bool,
    ) -> Result<(), String> {
        if let Err(error) = self.submit_prompt(session, screen, text, follow_up).await {
            screen.restore_prompt_text(text);
            return Err(error);
        }
        Ok(())
    }

    async fn submit_prompt(
        &mut self,
        session: &Session,
        screen: &Screen,
        text: &str,
        follow_up: bool,
    ) -> Result<(), String> {
        let delivery = self
            .running
            .then_some(if follow_up { "followUp" } else { "steer" });
        let result = session
            .submit_prompt(screen.prompt(text)?, delivery)
            .await?;
        screen.remember_prompt(text);
        screen.clear_attachments();
        self.load_reclaimed(screen);
        if result["disposition"] == "queued" {
            screen.notice(if follow_up {
                "Queued follow-up message"
            } else {
                "Queued steering message"
            });
        } else {
            self.running = true;
            self.render_status(screen);
        }
        Ok(())
    }
}

fn ranked_commands(
    query: &str,
    candidates: Vec<(String, Option<String>)>,
) -> Vec<(String, Option<String>)> {
    // Keep the first registration on a collision and preserve dispatch order
    // on ties. Use the same matcher as the built-in terminal.
    let mut seen = HashSet::new();
    let mut ranked: Vec<_> = candidates
        .into_iter()
        .filter_map(|item| {
            let rank = rpi_tui::autocomplete::slash_command_rank(query, item.0.strip_prefix('/')?)?;
            seen.insert(item.0.clone()).then_some((rank, item))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, item)| item).collect()
}

fn reload_provider_catalog(
    commands: &mut JoinSet<(String, Result<Value, String>)>,
    session: &Session,
    screen: &Screen,
) {
    if session.supports("reload_resources") {
        spawn_request(
            commands,
            session,
            "/reload",
            json!({"type":"reload_resources"}),
        );
    } else {
        screen.notice("Reopen the session to refresh the provider catalog");
    }
}

async fn usage_text(session: &Session) -> Result<String, String> {
    let (tokens, cached, uncached, messages, cost) =
        match session.command(json!({"type":"get_branch_overview"})).await {
            Ok(overview) => {
                let cached = overview["cacheRead"]
                    .as_i64()
                    .ok_or("Invalid branch usage")?;
                let uncached = overview["input"].as_i64().ok_or("Invalid branch usage")?
                    + overview["cacheWrite"]
                        .as_i64()
                        .ok_or("Invalid branch usage")?;
                let tokens = cached
                    + uncached
                    + overview["output"].as_i64().ok_or("Invalid branch usage")?;
                (
                    tokens,
                    cached,
                    uncached,
                    overview["messageCount"].as_u64(),
                    overview["costTotal"].as_f64(),
                )
            }
            Err(_) => {
                let state = session.command(json!({"type":"get_state"})).await?;
                let stats = &state["stats"];
                (
                    stats["totalTokens"]
                        .as_i64()
                        .ok_or("Session usage is unavailable on this host")?,
                    stats["cachedTokens"].as_i64().unwrap_or_default(),
                    stats["uncachedTokens"].as_i64().unwrap_or_default(),
                    stats["messageCount"].as_u64(),
                    stats["costTotal"].as_f64(),
                )
            }
        };
    Ok(format!("Tokens {tokens} · Cached input {cached} · Uncached input {uncached}\nMessages {} · Cost ${:.4}",
        messages.unwrap_or_default(), cost.unwrap_or_default()))
}

fn effective_tools(data: &Value) -> Result<&Vec<Value>, String> {
    data["effectiveActiveTools"]
        .as_array()
        .or_else(|| data["activeTools"].as_array())
        .ok_or_else(|| "This host does not report active tools".to_owned())
}

fn option_label(name: &str, current: bool) -> String {
    if current {
        format!("{name} (current)")
    } else {
        name.to_owned()
    }
}

fn page_cursor(data: &Value) -> Option<String> {
    (data["hasMore"] == true)
        .then(|| data["firstId"].as_str().map(str::to_owned))
        .flatten()
}

fn spawn_command(
    commands: &mut JoinSet<(String, Result<Value, String>)>,
    session: &Session,
    name: &str,
    args: &str,
) {
    spawn_request(
        commands,
        session,
        name,
        json!({"type":"execute_command","command":name,"args":args}),
    );
}

fn spawn_request(
    commands: &mut JoinSet<(String, Result<Value, String>)>,
    session: &Session,
    name: &str,
    request: Value,
) {
    let session = session.clone();
    let name = name.to_owned();
    commands.spawn(async move { (name, session.command(request).await) });
}

struct CommandDialog {
    name: String,
    value: Value,
}

impl CommandDialog {
    fn text(&self) -> String {
        let mut text = self.value["title"]
            .as_str()
            .unwrap_or(&self.name)
            .to_owned();
        for (index, item) in self.value["items"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let label = item["label"]
                .as_str()
                .or_else(|| item["value"].as_str())
                .unwrap_or_default();
            text.push_str(&format!("\n{}. {label}", index + 1));
            if let Some(description) = item["description"].as_str() {
                text.push_str(&format!(" · {description}"));
            }
        }
        if self.value["kind"] == "selector" {
            text.push_str("\nEnter a choice number or Esc to cancel");
        } else {
            text.push_str("\nEnter submits, Esc cancels");
        }
        text
    }

    fn answer(&self, input: Input) -> Result<Value, String> {
        let Input::Submit { text, .. } = input else {
            return Ok(json!({"action":"cancel"}));
        };
        match self.value["kind"].as_str() {
            Some("selector") => {
                let choice = index(text.trim())
                    .and_then(|index| self.value["items"].get(index))
                    .and_then(|item| item.get("value"))
                    .ok_or("Choose a listed option")?;
                Ok(json!({"action":"select","value":choice}))
            }
            Some("editor") => Ok(json!({"action":"edit","text":text})),
            _ => Ok(json!({"action":"input","value":text,"text":text})),
        }
    }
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

fn dialog_ui(raw: &Value) -> Value {
    let mut ui = raw.clone();
    if let Some(question) = raw["questions"]
        .as_array()
        .and_then(|questions| questions.first())
    {
        for key in [
            "question",
            "summary",
            "title",
            "header",
            "context",
            "options",
            "suggest",
            "allowMultiple",
            "allowFreeform",
            "allowComment",
        ] {
            if let Some(value) = question.get(key).filter(|value| !value.is_null()) {
                ui[key] = value.clone();
            }
        }
    }
    if ui["kind"] == "confirm" {
        ui["allowMultiple"] = json!(false);
        ui["allowFreeform"] = json!(false);
    }
    ui
}

fn dialog_text(dialog: &Value) -> String {
    let ui = &dialog_ui(&dialog["ui"]);
    let question = ui["question"]
        .as_str()
        .or_else(|| ui["summary"].as_str())
        .or_else(|| ui["title"].as_str())
        .unwrap_or("Input requested");
    let Some(options) = rpi_extcore::dialogs::titles(ui) else {
        return format!("{question} · Esc to cancel");
    };
    let context = ui["context"]
        .as_str()
        .filter(|text| !text.is_empty())
        .map(|text| format!("\n{text}"))
        .unwrap_or_default();
    let header = ui["header"]
        .as_str()
        .filter(|text| !text.is_empty())
        .map(|text| format!("{text}\n"))
        .unwrap_or_default();
    if options.is_empty() {
        let suggestion = ui["suggest"]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(|text| format!("\nSuggested answer: {text}"))
            .unwrap_or_default();
        return format!("{header}{question}{context}{suggestion} · Enter submits, Esc cancels");
    }
    let options = options
        .iter()
        .enumerate()
        .map(|(index, title)| {
            let mut text = format!("{}. {title}", index + 1);
            if let Some(description) = ui["options"]
                .get(index)
                .and_then(|option| option["description"].as_str())
            {
                text.push_str(&format!(" · {description}"));
            }
            text
        })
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
    let comment = if ui["allowComment"] == true {
        " · Append | followed by a comment"
    } else {
        ""
    };
    format!(
        "{header}{question}{context}\n{}\nEnter {instruction}{freeform}, or Esc to cancel{comment}",
        options.join(" · ")
    )
}

fn dialog_response(dialog: &Value, input: Input) -> Result<Value, String> {
    let id = dialog["requestId"]
        .as_str()
        .ok_or("dialog has no request ID")?;
    let ui = &dialog_ui(&dialog["ui"]);
    let Input::Submit { text, .. } = input else {
        return Ok(rpi_extcore::dialogs::answer(
            id,
            ui,
            &json!({"cancelled":true}),
        ));
    };
    let options = rpi_extcore::dialogs::titles(ui).ok_or("unsupported dialog options")?;
    let (text, comment) = if !options.is_empty() && ui["allowComment"] == true {
        text.split_once('|')
            .map_or((text.as_str(), None), |(choice, comment)| {
                (choice, Some(comment.trim()))
            })
    } else {
        (text.as_str(), None)
    };
    let selections = text
        .split(',')
        .map(|v| index(v.trim()).and_then(|index| options.get(index).copied()))
        .collect::<Option<Vec<_>>>();
    let values = selections.unwrap_or_else(|| vec![text.trim()]);
    let mut input = json!({"answer":{"values":values}});
    if let Some(comment) = comment {
        input["answer"]["text"] = json!(comment);
    }
    let answer = rpi_extcore::dialogs::answer(id, ui, &input);
    if answer["cancelled"] == true {
        return Err("Enter a valid dialog answer or press Esc to cancel".into());
    }
    Ok(answer)
}

#[cfg(test)]
mod command_tests {
    use super::ranked_commands;

    #[test]
    fn skill_short_names_and_explicit_commands_share_the_host_matcher() {
        let names = |query| {
            let items = ["/help", "/help", "/skill:help", "/skill:context-check"]
                .into_iter()
                .map(|name| (name.to_owned(), None))
                .collect();
            ranked_commands(query, items)
                .into_iter()
                .map(|item| item.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("help"), ["/help", "/skill:help"]);
        assert_eq!(names("ctchk"), ["/skill:context-check"]);
        assert_eq!(names("skill:con"), ["/skill:context-check"]);
    }
}
