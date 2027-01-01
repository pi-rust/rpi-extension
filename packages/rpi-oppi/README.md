# rpi-oppi

[简体中文](README.zh-CN.md)

This native extension adapts [Hugging Face Oppi](https://github.com/huggingface/oppi/tree/69332e8895509ca4c76d756fbe5dcd53316d23c3). The default mode enhances results. For unattended local CLI tasks, explicitly enable full mode to replace `bash`, `read`, `edit` and `write`. RPI manages the model, reasoning history, compaction and sessions.

## Usage

Build from the `rpi-extension` workspace root. Examples use macOS. Linux uses `librpi_oppi.so` and Windows uses `rpi_oppi.dll`.

```sh
cargo build --locked -p rpi-oppi
plugin="$PWD/target/debug/librpi_oppi.dylib"
# Result previews
rpi --extension "$plugin"
# Full mode with installed permission extensions still available
OPPI_MODE=full rpi --extension "$plugin" --tools read,bash,edit,write -p 'Fix the failing tests and verify'
```

- `OPPI_MODE=preview` is the default. The `tool_result` hook adds diffs, image labels and write statistics to host tools. On Unix it attempts to recover up to 4,000 leading and 8,000 trailing bytes from local Bash logs already truncated by the host. It checks names, directory, permissions, ownership, links, length and visible tail. Failed checks and Windows keep the original Bash output. Tested with RPI 1.2.0 and 1.6.1.
- `OPPI_MODE=full` requires a host supporting SDK 1.5.0's `prepare_arguments` hook. Tested with RPI 1.6.1. Registration fails if the hook is unavailable. Only a recognized default four-tool prompt gets the unattended instructions. The working directory, appended rules, project and skill context stay in place. Other tool lists and custom system prompts keep the host prompt. Avoid other extensions that replace the same tools.
- Full mode uses the local filesystem and process environment. Use it only in CLI sessions where these four tools may access the local machine directly. Shared-host calls with `agentId` are rejected. Use previews for remote or delegated file I/O. The model and session history receive the enhanced text, including nearby lines in diffs. Register any result redactor after this extension.

## Full mode

| Tool | Behavior |
| --- | --- |
| `read` | Up to 2,000 lines or 50 KB per call. Adds a quoted path to image labels and preserves attachments and resize hints. |
| `edit` | Unique, non-overlapping replacements against one original snapshot. Appends up to 3,000 Unicode characters of diff and preserves structured details. |
| `write` | Creates parents and creates or overwrites a file. Reports the path, lines and UTF-8 bytes. |
| `bash` | Fresh shell with combined stdout and stderr. Collapses carriage-return progress frames and omits incremental tool updates. Keeps about one third from the start and two thirds from the end, favoring whole lines. Shows omitted characters, line range, log path and `grep` / `sed` hints. Nonzero exits and timeouts retain error status. Long commands report elapsed time after 30 seconds. |

Full mode reuses `rpi-tools` for file operations and image processing. The SDK normalizes arguments for this extension's own tools before host validation and approval. Canonical fields take precedence. Models may not supply `__rpi`. Missing argument errors explain the fields without echoing their values.

| Canonical field | Aliases |
| --- | --- |
| `path` | `file_path`, `filePath`, `filename`, `file`, `absolute_path` |
| `offset` / `limit` | `start_line`, `line` / `lines`, `max_lines` |
| `content` | `contents`, `text`, `data` |
| `oldText` / `newText` | `old_string`, `old_str`, `old` / `new_string`, `new_str`, `new` at the top level or in `edits` |
| `command` / `timeout` | `cmd`, `script` / `timeout_seconds`, `timeoutSeconds`, `timeout_sec`, including numeric strings |

| Environment | Defaults and limits |
| --- | --- |
| `OPPI_BASH_TIMEOUT` | 300 seconds. Per-call `timeout` overrides it. Positive values capped at 86,400 seconds. |
| `OPPI_MAX_OUTPUT_CHARS` | 12,000 Unicode characters, capped at 120,000. Notices are extra. |
| `OPPI_OUTPUT_DIR` | `oppi-output` under the system temp directory. Overrides must be absolute. Unix rejects symlink directories and directories writable by others. |

Bash checks global `settings.json` for `shellPath` and `shellCommandPrefix`. Otherwise it uses `RPI_BASH_PATH` or `/bin/bash`, defaulting to `bash.exe` on Windows. Long outputs leave separate raw snapshots. These may contain sensitive data, so remove them when finished. Preview scanning and snapshot copying check cancellation between chunks and share a 15-second budget after command execution. A failed scan or snapshot produces a notice.

On Unix, file-backed output lets services survive a normal return. A timeout sends SIGINT to the process group. Background jobs ignoring that signal usually survive. If the foreground still runs after two seconds, the extension forcibly stops the group to prevent runaway processes. Explicit cancellation stops the group immediately. Windows uses a job object and cannot guarantee background survival. Redirect service logs, check readiness and stop services when done.

## Checks and comparison

Run from the workspace root. Offline tests use a local scripted provider and temporary workspace. `--compare` runs baseline and full mode. `--gate` verifies that missing approval UI blocks aliased calls. These tests ran on macOS ARM64. Linux and Windows remain untested.

```sh
cargo test --locked -p rpi-oppi
cargo build --locked -p rpi-oppi -p rpi-permission-gate
python3 packages/rpi-oppi/tests/native_smoke.py --rpi "$(command -v rpi)" \
  --extension target/debug/librpi_oppi.dylib --compare --gate target/debug/librpi_permission_gate.dylib
```

At 100 ms the baseline sometimes finished the background write during the host’s pipe drain interval. Moving the write to 350 ms yielded consistent results across three paired runs. In the scripted run, alias successes rose from 0 to 4 and completed background jobs from 0 to 2 across normal return and timeout. Only the final progress frame remained. System prompt plus tool definitions fell from 4,696 to 2,646 characters. The long error response fell from 51,436 to 12,239 characters and streaming tool updates from 12 to 0.

[Individual model runs](tests/comparison.jsonl) used RPI 1.6.1 and DeepSeek-V4.1-Flash at `max`, three trials per task and mode, alternating the order. The final JSON was checked against the expected object. Token totals include cache reads and generation. This run used a development build. Shell settings and argument edge cases were subsequently refined and checked with the offline comparison.

| Task | Baseline passed | Full passed | Baseline total tokens | Full total tokens |
| --- | ---: | ---: | ---: | ---: |
| Edit configuration | 3/3 | 3/3 | 23931 | 27411 |
| Extract long log errors | 3/3 | 3/3 | 34743 | 65435 |
| Extract progress results | 3/3 | 3/3 | 41533 | 16404 |
| Total | 9/9 | 9/9 | 100207 | 109250 |

Mean first-request input fell from 1,371 to 950 tokens. Tool calls rose from 32 to 36 and elapsed time from 137.81 to 158.63 seconds. This small sample of simple tasks cannot establish general solve rates, costs or leaderboard performance. Terminal-Bench and DeepSWE were not run.

The optional command below calls the selected live provider and can incur charges. It isolates extensions with `--local-only` and grants the model four local tools in a temporary workspace. A temp directory provides no security sandbox. Use an environment suitable for model-generated commands.

```sh
python3 packages/rpi-oppi/tests/live_compare.py --rpi "$(command -v rpi)" \
  --extension target/debug/librpi_oppi.dylib --provider "$PROVIDER" --model "$MODEL" --thinking max --repeats 3
```
