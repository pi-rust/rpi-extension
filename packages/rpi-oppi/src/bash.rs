//! Recover the missing head only from a matching local rpi shell capture.
use rustix::fs::{open, openat, Mode, OFlags};
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const HEAD: usize = 4000;
const TAIL: usize = 8000;

fn host_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

// A tool (or an earlier transform) can supply arbitrary JSON. Never open an
// arbitrary path from details or parse a filename out of command output.
fn open_log(root: &Path, path: &Path, total: u64) -> Option<File> {
    let dir = path.parent()?;
    let name = path.file_name()?.to_str()?;
    if !root.is_absolute()
        || dir.parent()? != root
        || !host_id(dir.file_name()?.to_str()?.strip_prefix("tmp-")?)
        || !host_id(name.strip_prefix("bash-")?.strip_suffix(".log")?)
    {
        return None;
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let directory = File::from(open(dir, flags | OFlags::DIRECTORY, Mode::empty()).ok()?);
    let uid = rustix::process::geteuid().as_raw();
    let parent = directory.metadata().ok()?;
    if parent.uid() != uid || parent.mode() & 0o022 != 0 {
        return None;
    }
    let file = File::from(openat(&directory, name, flags, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    (meta.is_file()
        && meta.uid() == uid
        && meta.nlink() == 1
        && meta.mode() & 0o022 == 0
        && meta.len() == total)
        .then_some(file)
}

pub(super) fn preview(root: &Path, text: &str, details: &Value, error: bool) -> Option<String> {
    let t = &details["truncation"];
    let total = t["total_bytes"].as_u64()?;
    let tail = t["content"].as_str()?;
    let path = details["full_output_path"].as_str()?;
    if path.len() > 4096
        || path.chars().any(char::is_control)
        || t["truncated"] != true
        || tail.is_empty()
        || tail.len() > 50 * 1024
        || total <= tail.len() as u64
    {
        return None;
    }
    // Keep the host's failure message verbatim. Skip modified/redacted results.
    let notice = text.strip_prefix(tail)?.strip_prefix("\n\n[Showing ")?;
    let (summary, status) = notice.split_once(&format!(". Full output: {path}]"))?;
    if summary.contains('\n') || !(summary.starts_with("lines ") || summary.starts_with("last ")) {
        return None;
    }
    match (error, details["failure_kind"].as_str()) {
        (false, None) if status.is_empty() => (),
        (true, Some("command_failed")) if status.starts_with("\n\nCommand exited with code ") => (),
        (true, Some("timeout")) if status.starts_with("\n\nCommand timed out ") => (),
        _ => return None,
    }
    let mut file = open_log(root, Path::new(path), total)?;
    // A truncated host preview can lack the log's final LF. Verify the whole
    // visible tail before exposing any new bytes, even for a single long line.
    let n = (tail.len() + 1).max(TAIL).min(total.try_into().ok()?);
    let mut end = vec![0; n];
    file.seek(SeekFrom::End(-(n as i64))).ok()?;
    file.read_exact(&mut end).ok()?;
    if !end.ends_with(tail.as_bytes()) && !end.strip_suffix(b"\n")?.ends_with(tail.as_bytes()) {
        return None;
    }
    file.rewind().ok()?;
    if total <= (HEAD + TAIL) as u64 {
        let mut full = String::new();
        file.take(total).read_to_string(&mut full).ok()?;
        return (full.len() as u64 == total)
            .then(|| format!("{full}\n[Full output: {path}]{status}"));
    }
    let mut head = [0; HEAD];
    file.read_exact(&mut head).ok()?;
    let head = match std::str::from_utf8(&head) {
        Ok(s) => s,
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&head[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    let end = &end[end.len() - TAIL..];
    let start = end.iter().position(|b| b & 0xc0 != 0x80)?;
    let tail = std::str::from_utf8(&end[start..]).ok()?;
    // Prefer complete lines unless doing so would discard most of a preview.
    let head = match head.rsplit_once('\n') {
        Some((lines, _)) if lines.len() >= HEAD / 2 => lines,
        _ => head,
    };
    let tail = match tail.split_once('\n') {
        Some((_, lines)) if lines.len() >= TAIL / 2 && end.get(start) != Some(&b'\n') => lines,
        _ => tail,
    };
    let skipped = total - (head.len() + tail.len()) as u64;
    Some(format!(
        "{head}\n[... {skipped} bytes omitted. Full output: {path}]\n{tail}{status}"
    ))
}
