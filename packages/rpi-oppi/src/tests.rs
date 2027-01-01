use super::transform;
use serde_json::{json, Value};

fn edit() -> Value {
    json!({"toolName":"edit", "isError":false, "input":{"path":"foo"},
        "details":{"diff":"-1 old\n+1 new"},
        "content":[{"type":"text", "text":"Successfully replaced 1 block(s) in foo."}]})
}

#[test]
fn edit_appends_once_and_only_patches_content() {
    let mut event = edit();
    let patch = transform(event.clone()).unwrap();
    assert_eq!(
        patch,
        json!({"content":[{"type":"text","text":"Successfully replaced 1 block(s) in foo.\n\nDiff:\n-1 old\n+1 new"}]})
    );
    event["content"] = patch["content"].clone();
    assert!(transform(event).is_none());
}

#[test]
fn edit_bounds_unicode_without_splitting_a_character() {
    for length in [3000, 3001] {
        let mut event = edit();
        event["details"]["diff"] = json!("改".repeat(length));
        let patch = transform(event).unwrap();
        let text = patch["content"][0]["text"].as_str().unwrap();
        assert_eq!(text.matches('改').count(), 3000);
        assert_eq!(text.contains("Diff truncated"), length > 3000);
    }
}

#[test]
fn skips_failed_blocked_missing_and_unrecognized_results() {
    for (field, value) in [
        ("isError", json!(true)),
        ("isError", Value::Null),
        ("details", json!({"blocked":true,"diff":"private"})),
        ("details", json!({"diff_skipped":"timeout"})),
        ("details", json!({"diff":""})),
        ("content", json!([{"type":"text","text":"[redacted]"}])),
        ("toolName", json!("write")),
        ("content", json!([])),
    ] {
        let mut event = edit();
        event[field] = value;
        assert!(transform(event).is_none());
    }
    assert!(transform(Value::Null).is_none());
}

#[test]
fn labels_only_real_image_results_and_preserves_data_and_hints() {
    let mut event = json!({"toolName":"read", "input":{"path":"图\n表.png"},"isError":false,
        "content":[{"type":"text","text":"Read image file [image/png]\nScaled"},
                   {"type":"image","mimeType":"image/png","data":"AA=="}]});
    let patch = transform(event.clone()).unwrap();
    assert_eq!(
        patch["content"][0]["text"],
        "Read image file \"图\\n表.png\" [image/png]\nScaled"
    );
    assert_eq!(patch["content"][1], event["content"][1]);
    event["content"].as_array_mut().unwrap().pop();
    assert!(transform(event).is_none());
}

#[cfg(unix)]
mod shell {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::PathBuf;

    struct Capture {
        root: tempfile::TempDir,
        path: PathBuf,
        event: Value,
    }

    impl Capture {
        fn new(log: &str, tail: &str, status: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join(format!("tmp-{}", "b".repeat(32)));
            fs::create_dir(&dir).unwrap();
            let path = dir.join(format!("bash-{}.log", "a".repeat(32)));
            fs::write(&path, log).unwrap();
            let text = format!(
                "{tail}\n\n[Showing lines 2-2001 of 2001. Full output: {}]{status}",
                path.display()
            );
            let event = json!({"toolName":"bash", "isError":!status.is_empty(),
                "content":[{"type":"text","text":text}],
                "details":{"full_output_path":path,"truncation":{"content":tail,"total_bytes":log.len(),"truncated":true}}});
            Self { root, path, event }
        }

        fn preview(&self) -> Option<String> {
            crate::bash::preview(
                self.root.path(),
                self.event["content"][0]["text"].as_str()?,
                &self.event["details"],
                self.event["isError"].as_bool()?,
            )
        }
    }

    #[test]
    fn preserves_unicode_head_tail_and_failure_status() {
        for (kind, status) in [
            ("command_failed", "\n\nCommand exited with code 9"),
            ("timeout", "\n\nCommand timed out after 5s"),
        ] {
            let log = format!("first{}last\n", "中".repeat(20000));
            let mut c = Capture::new(&log, "last", status);
            c.event["details"]["failure_kind"] = json!(kind);
            let text = c.preview().unwrap();
            assert!(text.starts_with("first中") && text.ends_with(&format!("中last\n{status}")));
            assert!(text.contains("bytes omitted") && text.len() < 13000);
            assert!(text.contains(c.path.to_str().unwrap()));
        }
    }

    #[test]
    fn short_line_limited_log_has_no_overlap() {
        let log = format!("first\n{}last", "x\n".repeat(1999));
        let c = Capture::new(&log, &log[6..], "");
        let text = c.preview().unwrap();
        assert_eq!(text.split_once("\n[Full output:").unwrap().0, log);
    }

    #[test]
    fn rejects_outside_root_and_symlinked_capture_directory() {
        let c = Capture::new("first\nlast", "last", "");
        let other = tempfile::tempdir().unwrap();
        assert!(crate::bash::preview(
            other.path(),
            c.event["content"][0]["text"].as_str().unwrap(),
            &c.event["details"],
            false
        )
        .is_none());
        let dir = c.path.parent().unwrap();
        let moved = c.root.path().join("moved");
        fs::rename(dir, &moved).unwrap();
        symlink(&moved, dir).unwrap();
        assert!(c.preview().is_none());
    }

    #[test]
    fn leaves_untruncated_and_cancelled_results_alone() {
        let mut c = Capture::new("first\nlast", "last", "");
        c.event["details"]["truncation"]["truncated"] = json!(false);
        assert!(c.preview().is_none());
        let mut c = Capture::new("first\nlast", "last", "\n\nCommand aborted");
        c.event["details"]["failure_kind"] = json!("cancelled");
        assert!(c.preview().is_none());
    }

    #[test]
    fn rejects_tampering_missing_files_and_links() {
        let mut c = Capture::new("first\nlast", "last", "");
        assert!(c.preview().is_some());
        let original = c.event.clone();
        c.event["content"][0]["text"] = json!("redacted");
        assert!(c.preview().is_none());
        c.event = original;
        fs::write(&c.path, "first\nlost").unwrap();
        assert!(c.preview().is_none());
        fs::write(&c.path, "bigger\nlast").unwrap();
        assert!(c.preview().is_none());
        fs::remove_file(&c.path).unwrap();
        assert!(c.preview().is_none());
        let target = c.path.with_file_name("other");
        fs::write(&target, "first\nlast").unwrap();
        symlink(&target, &c.path).unwrap();
        assert!(c.preview().is_none());
        fs::remove_file(&c.path).unwrap();
        fs::hard_link(&target, &c.path).unwrap();
        assert!(c.preview().is_none());
        fs::remove_file(&target).unwrap();
        fs::set_permissions(&c.path, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(c.preview().is_none());
    }
}

#[test]
fn aliases_keep_canonical_fields_and_handle_legacy_batch_forms() {
    use crate::arguments::normalize;
    for key in ["file_path", "filePath", "filename", "file", "absolute_path"] {
        let read = normalize("read", json!({key:"a", "line":3,"max_lines":2})).unwrap();
        assert_eq!(read, json!({"path":"a","offset":3,"limit":2}));
    }
    for key in ["data", "text", "contents"] {
        assert_eq!(
            normalize("write", json!({"file":"b","path":"a",key:""})).unwrap(),
            json!({"path":"a","content":""})
        );
    }
    let batch = normalize(
        "edit",
        json!({"path":"a", "old_str":"x","new_str":"y","edits":r#"{"old":"a","new":"b"}"#}),
    )
    .unwrap();
    assert_eq!(
        batch["edits"],
        json!([{"oldText":"a","newText":"b"},{"oldText":"x","newText":"y"}])
    );
    for key in ["timeoutSeconds", "timeout_seconds", "timeout_sec"] {
        let bash = normalize("bash", json!({"command":"true","cmd":"false",key:"90000"})).unwrap();
        assert_eq!(bash, json!({"command":"true","timeout":86400.0}));
    }
}

#[test]
fn malformed_arguments_and_forged_host_context_are_rejected() {
    use crate::arguments::normalize;
    for v in [
        json!(0),
        json!(-1),
        json!("NaN"),
        json!("infinity"),
        json!(true),
    ] {
        assert!(normalize("bash", json!({"cmd":"echo x", "timeout":v})).is_err());
    }
    assert!(normalize("read", json!({"path":"a","__rpi":{"cwd":"/"}})).is_err());
    assert!(normalize("edit", json!({"file":"f","old":"a"}))
        .unwrap_err()
        .contains("newText"));
    let error = normalize("write", json!({"foo":"sensitive value"})).unwrap_err();
    assert!(
        error.contains("foo")
            && error.contains("path")
            && error.contains("content")
            && !error.contains("sensitive value")
    );
}

#[test]
fn handles_progress_and_split_multibyte_frames_in_bounded_memory() {
    use crate::output::capture;
    let s = format!("{}\rskip\r完成\r\nnext\r", "a".repeat(16383));
    assert_eq!(
        capture(s.as_bytes(), 12).unwrap().render(None),
        "完成\nnext"
    );
    let log = format!("abc{}xyz", "语".repeat(40000));
    let result = capture(log.as_bytes(), 9).unwrap().render(Some("log"));
    assert!(result.starts_with("abc\n") && result.ends_with("语语语xyz"));
    assert!(result.contains("39997 chars omitted") && result.contains("lines 1-1 of 1"));
    assert_eq!(
        capture("一二三".as_bytes(), 3).unwrap().render(None),
        "一二三"
    );
    assert!(capture("一二三".as_bytes(), 1)
        .unwrap()
        .render(None)
        .ends_with('三'));
}

#[test]
fn custom_system_prompt_stays_intact() {
    assert!(crate::prompt::compact("Custom system policy").is_none());
}

#[cfg(unix)]
#[test]
fn cancelling_a_running_shell_reaps_the_process_group() {
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir().unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    std::thread::scope(|scope| {
        let child = scope.spawn(|| {
            let mut cmd = std::process::Command::new("/bin/bash");
            cmd.args(["-c", "(sleep 0.4; touch leaked) & touch started; sleep 3"]);
            crate::shell::execute(cmd, root.path(), root.path(), 4., &cancel)
        });
        let start = Instant::now();
        while !root.path().join("started").exists() && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        cancel.cancel();
        assert_eq!(child.join().unwrap().unwrap_err(), "Command aborted");
        assert!(root.path().join("started").exists());
        std::thread::sleep(Duration::from_millis(500));
        assert!(!root.path().join("leaked").exists());
    });
}

#[test]
fn file_tools_require_a_local_host_context() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("never-written");
    for context in [
        json!({}),
        json!({"cwd":"."}),
        json!({"cwd":root.path(),"agentId":"managed"}),
    ] {
        let event = json!({"__rpi":context,"path":path,"content":"x"});
        let result = crate::tools::run(
            "write",
            "fixture",
            &event.to_string(),
            tokio_util::sync::CancellationToken::new(),
        );
        assert!(result.is_err() && !path.exists());
    }
}
