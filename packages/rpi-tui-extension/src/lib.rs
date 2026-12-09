//! A terminal frontend over the existing native RPC session service.

mod app;
mod appearance;
mod launch;
mod options_picker;
mod plugin;
mod provider_auth;
mod registry_owner;
mod remote;
mod resource_browser;
mod session;
mod session_export;
mod tree;
mod ui;

use std::ffi::OsString;
use std::path::PathBuf;

use launch::LaunchOptions;

const HELP: &str = "Usage: rpi-tui [--rpi PATH] [--registry PATH] [--session-dir PATH]\n\
    \x20              [--resume | --session-id ID | --host-area NAME | --connect ADDRESS]\n\
    \x20              [--host-socket PATH] [--token TOKEN] [--tui-mode regular|fullscreen]\n\
    Run in the project directory. Use /help inside the terminal.";

#[derive(Default)]
enum Open {
    #[default]
    New,
    Picker,
    Saved(String),
    Area(String),
    Remote(String),
}

struct Options {
    native: PathBuf,
    registry: PathBuf,
    custom_registry: bool,
    launcher_session: Option<String>,
    launch: LaunchOptions,
    token: Option<String>,
    host_socket: Option<PathBuf>,
    open: Open,
    fullscreen: bool,
}

impl Default for Options {
    fn default() -> Self {
        let registry = rpi_extcore::registry::default_path();
        let registry = registry
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(".rpi-tui")
            .join("sessions.json");
        Self {
            native: PathBuf::from("rpi"),
            registry,
            custom_registry: false,
            launcher_session: None,
            launch: LaunchOptions::default(),
            token: None,
            host_socket: None,
            open: Open::New,
            fullscreen: true,
        }
    }
}

pub fn run_cli(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if options.launch.parse_option(&arg, &mut args)? {
            continue;
        }
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{} requires a value", arg.to_string_lossy()))
        };
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("--version" | "-V") => {
                println!("rpi-tui {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("--rpi") => options.native = value()?.into(),
            Some("--registry") => {
                options.registry = value()?.into();
                options.custom_registry = true;
            }
            Some("--connect") => options.set_open(Open::Remote(option_text(value()?)?))?,
            Some("--token") => options.token = Some(option_text(value()?)?),
            Some("--resume") => options.set_open(Open::Picker)?,
            Some("--session-id") => options.set_open(Open::Saved(option_text(value()?)?))?,
            Some("--host-area") if cfg!(target_os = "macos") => {
                options.set_open(Open::Area(option_text(value()?)?))?;
            }
            Some("--host-area") => return Err(
                "--host-area requires a macOS native Host; use --host-socket for a local Unix Host"
                    .into(),
            ),
            Some("--host-socket") => options.host_socket = Some(value()?.into()),
            Some("--tui-mode") => options.fullscreen = fullscreen(&option_text(value()?)?)?,
            _ => {
                return Err(format!(
                    "unknown option {}; use --help",
                    arg.to_string_lossy()
                ))
            }
        }
    }
    if options.host_socket.is_some() && matches!(options.open, Open::Area(_)) {
        return Err("choose one of --host-area and --host-socket".into());
    }
    if matches!(options.open, Open::Remote(_)) {
        if options.host_socket.is_some()
            || options.launch.session_dir.is_some()
            || options.launch.native != Default::default()
        {
            return Err("remote startup options must be configured on rpi-server".into());
        }
        return runtime()?.block_on(app::run(options, terminal_signal()));
    }
    if options.token.is_some() {
        return Err("--token requires --connect".into());
    }
    registry_owner::run(options, terminal_signal())
}

impl Options {
    fn set_open(&mut self, open: Open) -> Result<(), String> {
        if !matches!(self.open, Open::New) {
            return Err("choose one of --resume, --session-id, --host-area and --connect".into());
        }
        self.open = open;
        Ok(())
    }
}

fn option_text(value: OsString) -> Result<String, String> {
    value
        .into_string()
        .map_err(|_| "expected a UTF-8 option value".into())
}

fn fullscreen(value: &str) -> Result<bool, String> {
    match value {
        "regular" => Ok(false),
        "fullscreen" => Ok(true),
        _ => Err("--tui-mode must be regular or fullscreen".into()),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
}

async fn terminal_signal() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
