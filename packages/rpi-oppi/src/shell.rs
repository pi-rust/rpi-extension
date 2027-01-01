//! Dedicated process group, file-backed output, and a bounded snapshot.
use rpi_plugin_sdk::process::ProcessTree;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(super) fn timeout() -> f64 {
    env::var("OPPI_BASH_TIMEOUT")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|x| x.is_finite() && *x > 0.)
        .unwrap_or(300.)
        .min(86400.)
}
pub(super) fn limit() -> usize {
    env::var("OPPI_MAX_OUTPUT_CHARS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(12000)
        .min(120000)
}

fn wait(
    child: &mut Child,
    tree: &ProcessTree,
    cancel: &CancellationToken,
    duration: Duration,
) -> io::Result<(ExitStatus, bool)> {
    let start = Instant::now();
    while start.elapsed() < duration && !cancel.is_cancelled() {
        if let Some(status) = child.try_wait()? {
            return Ok((status, false));
        }
        thread::sleep(Duration::from_millis(10));
    }
    // Bash normally starts asynchronous jobs with SIGINT ignored. Give the
    // foreground time to stop. Explicit cancellation always stops the group.
    #[cfg(unix)]
    if !cancel.is_cancelled() {
        use rustix::process::{kill_process_group, Pid, Signal};
        if let Some(group) = Pid::from_raw(child.id() as i32) {
            let _ = kill_process_group(group, Signal::INT);
            let grace = Instant::now();
            while grace.elapsed() < Duration::from_secs(2) && !cancel.is_cancelled() {
                if let Some(status) = child.try_wait()? {
                    return Ok((status, true));
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    tree.kill();
    let _ = child.kill();
    child.wait().map(|s| (s, true))
}

fn log_dir() -> io::Result<PathBuf> {
    let dir = env::var_os("OPPI_OUTPUT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| env::temp_dir().join("oppi-output"));
    if !dir.is_absolute()
        || dir
            .to_str()
            .is_none_or(|s| s.len() > 4096 || s.chars().any(char::is_control))
    {
        return Err(io::Error::other(
            "OPPI_OUTPUT_DIR requires an absolute UTF-8 path",
        ));
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() {
        return Err(io::Error::other("Unsafe log directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "OPPI_OUTPUT_DIR must be owned by you and not writable by others",
            ));
        }
    }
    Ok(dir)
}

// One deadline covers preview scanning and the optional second pass. Keeping
// the cancellation check inside Read also covers io::copy and sparse files.
struct LogReader<'a, R> {
    source: R,
    cancel: &'a CancellationToken,
    deadline: Instant,
}

impl<R: Read> Read for LogReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            // io::copy automatically retries ErrorKind::Interrupted.
            return Err(io::Error::other("Command aborted"));
        }
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Log processing timed out",
            ));
        }
        let n = buf.len().min(64 * 1024);
        self.source.read(&mut buf[..n])
    }
}

fn snapshot(mut file: impl Read, dir: &Path, len: u64) -> io::Result<PathBuf> {
    let mut saved = tempfile::Builder::new()
        .prefix("bash-")
        .suffix(".full.log")
        .tempfile_in(dir)?;
    if io::copy(&mut file, &mut saved)? != len {
        return Err(io::Error::other("log shortened"));
    }
    saved.into_temp_path().keep().map_err(|e| e.error)
}

// Read only CLI shell configuration. A malformed configuration must not silently
// skip a configured shell or prefix. Never source project-local settings here.
fn command_for(script: &str) -> Result<Command, String> {
    let home = env::var_os("RPI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".rpi/agent")))
        .filter(|path| path.is_absolute())
        .ok_or("Missing absolute rpi agent directory")?;
    let settings = match fs::File::open(home.join("settings.json")) {
        Ok(file) => serde_json::from_reader::<_, Value>(file.take(4 * 1024 * 1024))
            .map_err(|_| "Cannot read rpi shell settings")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(_) => return Err("Cannot open rpi shell settings".into()),
    };
    let program = settings["shellPath"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("RPI_BASH_PATH").map(PathBuf::from))
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "bash.exe".into()
            } else {
                "/bin/bash".into()
            }
        });
    let mut cmd = Command::new(program);
    cmd.arg("-c");
    match &settings["shellCommandPrefix"] {
        Value::Null => cmd.arg(script),
        Value::String(prefix) => cmd.arg(format!("{prefix}\n{script}")),
        _ => return Err("Invalid rpi shell command prefix".into()),
    };
    for (key, value) in [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GCM_INTERACTIVE", "Never"),
        ("SSH_ASKPASS_REQUIRE", "never"),
    ] {
        if env::var_os(key).is_none() {
            cmd.env(key, value);
        }
    }
    for (key, _) in env::vars_os() {
        if key.to_str().is_some_and(rpi_tools::is_host_private_env) || key == "OPPI_MODE" {
            cmd.env_remove(key);
        }
    }
    Ok(cmd)
}

pub(super) fn run(cwd: &Path, args: &Value, cancel: &CancellationToken) -> Result<String, String> {
    let command = args["command"].as_str().ok_or("Missing bash command")?;
    let seconds = args["timeout"].as_f64().unwrap_or_else(timeout);
    if !seconds.is_finite() || !(0.0..=86400.).contains(&seconds) || seconds == 0. {
        return Err("Invalid timeout in seconds".into());
    }
    let dir = log_dir().map_err(|e| e.to_string())?;
    execute(command_for(command)?, cwd, &dir, seconds, cancel)
}

pub(super) fn execute(
    mut cmd: Command,
    cwd: &Path,
    dir: &Path,
    seconds: f64,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let log = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    // Independent read descriptor so seeking never changes a background writer's offset.
    let mut reader = log.reopen().map_err(|e| e.to_string())?;
    let file = log.into_file();
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(file.try_clone().map_err(|e| e.to_string())?)
        .stderr(file);
    if cancel.is_cancelled() {
        return Err("Command aborted".into());
    }
    ProcessTree::prepare(&mut cmd);
    let start = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start bash: {e}"))?;
    let tree = ProcessTree::attach(&child).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let (status, timed_out) = wait(&mut child, &tree, cancel, Duration::from_secs_f64(seconds))
        .map_err(|e| {
            tree.kill();
            let _ = child.kill();
            let _ = child.wait();
            e.to_string()
        })?;
    if cancel.is_cancelled() {
        return Err("Command aborted".into());
    }
    let elapsed = start.elapsed().as_secs_f64();
    let len = reader.metadata().map_err(|e| e.to_string())?.len();
    let deadline = Instant::now() + Duration::from_secs(15);
    let input = |source| LogReader {
        source,
        cancel,
        deadline,
    };
    let view = crate::output::capture(input((&mut reader).take(len)), limit());
    let path = if view.as_ref().is_ok_and(|p| p.truncated()) {
        reader
            .rewind()
            .and_then(|_| {
                snapshot(
                    LogReader {
                        source: reader.take(len),
                        cancel,
                        deadline,
                    },
                    dir,
                    len,
                )
            })
            .ok()
    } else {
        None
    };
    if cancel.is_cancelled() {
        if let Some(path) = path {
            let _ = fs::remove_file(path);
        }
        return Err("Command aborted".into());
    }
    let mut text = match view {
        Ok(view) => view.render(path.as_deref().and_then(Path::to_str)),
        Err(error) => format!("[Command output unavailable: {error}]"),
    };
    text.truncate(text.trim_end_matches('\n').len());
    if text.trim().is_empty() {
        text = "(no output)".into();
    }
    let kind = if timed_out {
        text.push_str(&format!("\n\nCommand timed out after {seconds}s. Check any background jobs before retrying. Pass a larger timeout (seconds) or use nohup CMD > log 2>&1 & and verify readiness."));
        Some("timeout")
    } else if !status.success() {
        if let Some(code) = status.code() {
            text.push_str(&format!("\n\nCommand exited with code {code}"));
        } else {
            text.push_str(&format!("\n\nCommand stopped: {status}"));
        }
        Some("command_failed")
    } else {
        None
    };
    if elapsed >= 30. && !timed_out {
        text.push_str(&format!("\n[took {elapsed:.1}s]"));
    }
    let details = json!({"exit_code":status.code(),"failure_kind":kind,"timed_out":timed_out,"seconds":elapsed,"full_output_path":path});
    Ok(json!({"$rpiToolResult":1,"isError":kind.is_some(),"result":{"content":[{"type":"text","text":text}],"details":details,"terminate":false}}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancel_during_log_reads_stops_both_passes_and_removes_partial_file() {
        struct CancelAfterChunk(CancellationToken);
        impl Read for CancelAfterChunk {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                assert!(!self.0.is_cancelled());
                self.0.cancel();
                buf.fill(b'x');
                Ok(buf.len())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let reader = |cancel: &CancellationToken| CancelAfterChunk(cancel.clone());
        let deadline = Instant::now() + Duration::from_secs(10);
        let input = LogReader {
            source: reader(&cancel),
            cancel: &cancel,
            deadline,
        };
        assert!(crate::output::capture(input, 12).is_err());
        let cancel = CancellationToken::new();
        let input = LogReader {
            source: reader(&cancel),
            cancel: &cancel,
            deadline,
        };
        assert!(snapshot(input, dir.path(), u64::MAX).is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        let cancel = CancellationToken::new();
        let mut expired = LogReader {
            source: io::repeat(0),
            cancel: &cancel,
            deadline: Instant::now(),
        };
        assert_eq!(
            expired.read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
}
