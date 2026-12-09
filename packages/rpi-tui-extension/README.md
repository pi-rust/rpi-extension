# rpi-tui-extension

A terminal frontend for `rpi --mode rpc`. The frontend owns the editor, input
loop and rendering. It uses the same `rpi-extcore` session, event and transcript
services as Web and ACP. The native RPC host owns the agent, tools and saved
transcripts. The standalone binary uses pipes to its local RPC child.

## Run from source

```sh
cargo build --locked -p rpi-tui-extension
./target/debug/rpi-tui --rpi /path/to/rpi
```

Run from the project directory with a model configured in rpi. `--rpi` defaults
to `rpi` on `PATH`. Use `--resume` to choose a saved session in the current
project. Enter `n` or `p` to page. `--session-id ID` opens a native transcript
in the current project, including one created outside the TUI index. `--session-dir`
overrides the native transcript directory. `--registry` overrides the TUI index at
`~/.rpi-tui/sessions.json`. The default index has one writer. Another local window
can run with a private temporary index, and its transcripts remain discoverable
in native storage. Explicitly configured index paths require one writer each.
Use `--tui-mode regular` for terminal scrollback or `fullscreen` for the default
scrollable viewport.

In a locally owned session, `/session` opens the saved-session picker and
`/resume ID` opens a known session directly. `/new` starts a session and keeps
the previous transcript. `/clone` duplicates the current branch and `/fork ID`
starts a new session at the specified entry. `/name TITLE` names the current
session in the local index.

On Unix, `--host-socket /absolute/path/to/rpc.sock --session-dir /absolute/path`
uses a running local Host through the existing private socket transport. On
macOS, `--host-area NAME` uses the detached native Host area RPC bridge. Grant
`ask_user` in the named Host tool profile to use its question mailbox.
For TCP clients, `rpi-tui --connect HOST:PORT` starts and owns one session on
`rpi-server`. Supply `RPI_SERVER_TOKEN` or `--token` for authentication. Startup
settings for remote sessions come from the server. The client requests session
cleanup on exit. If the connection is lost, the server can retain the session.

To start the same frontend as an extension, load its library with the standard
plugin loader:

```sh
rpi --extension /path/to/librpi_tui_extension.dylib --tui
rpi --extension /path/to/librpi_tui_extension.dylib --tui=resume
```

Use `.so` on Linux or `.dll` on Windows. The plugin uses the existing SDK CLI
flag and stdio lifecycle. It runs the same frontend as the standalone command
and starts RPC with the executable that loaded it. The plugin takes optional
`--tui=resume` or `--tui=help` values and uses `--tui-screen=regular` to
select regular mode. It needs a terminal on stdin and stdout. The launcher
forwards native model, provider, session directory and resource discovery flags
including `--local-only` and `--project-only` to its RPC child.

Enter submits. During a run, Enter queues steering and Alt+Enter queues a
follow-up on hosts that support it. A rejected prompt keeps the draft available.
`/queue` lists pending messages. With a host that advertises draft recovery,
`/dequeue` recalls them without interrupting the current run. Ctrl+C, Esc and
`/abort` cancel an active run and recover unconsumed prompts. Recovered prompts
retain their individual text and attachments. The next recovered draft loads
when the current draft is sent, or use `/draft-next` when the editor is empty.
`/compact` summarizes a conversation, with optional guidance after the command.
`/resume-pending` continues an interrupted native run when one is available.
`/model`, `/provider`, `/thinking`, and `/tools` open searchable native selectors.
`/models` lists models and `/model [provider/]id` selects one directly.
`/thinking LEVEL` sets the reasoning level directly. `/quit` exits. Ctrl+C cancels
an active run or exits an idle session. Use Page Up or `/history older` for earlier messages. `/history newer` moves
toward the newest page and `/history latest` jumps to the latest view.
`/usage` reads the native session's token totals. `/context` browses loaded
context files, skills, and prompt templates. `/skills NAME` invokes a loaded
skill with optional instructions, while `/skill:NAME` uses native live-file
behavior when the resource is not pinned. `/prompts` lists templates, and
`/template:NAME` or `/NAME` invokes one with native quoted-argument parsing. `/copy` copies the last assistant reply. `/commands` lists host extension commands. Commands that return a
selector or editor can continue through the TUI. User questions use a separate
editor, preserving the current chat draft. Paste a PNG or JPEG path to stage an
image prompt, or use Ctrl+V when the system clipboard contains a bitmap. Use `/detach-images` to remove staged images. Fullscreen selection
can copy to the local clipboard or through OSC 52. Click reasoning to expand or collapse it. Images and command
support depend on the native model and transport capabilities.

`/version` displays the frontend and native host versions. `/changelog [all]`
shows the notes bundled with the native host. `/hotkeys` lists terminal shortcuts.

`/name NAME` saves a display name in the native transcript. `/export [md|html|jsonl]`
writes the native export into the frontend's working directory. `/share` copies
Markdown to the clipboard. `/share gist` invokes the local `gh` CLI to publish
the transcript as a gist. `/import PATH` validates and copies a native session
file into the current project's session directory, then opens it. It is
available on local connections that can switch sessions.

With a host that advertises tree RPC, `/tree` opens the current session tree.
Use `n` and `p` to page through entries across branches. Enter a row number to
move to that entry, or press Esc to close the chooser. Continuing from an older
entry creates a new branch. `/reload` asks a supporting native RPC session to
reload extensions, skills, prompts and settings in place. Frozen named Host
profiles and exact resource selections require a host-side restart or rebind.

## Verify with a pseudo-terminal

The fixture runs against a native host and a loopback-only model.
It covers Unicode paste, resize, a real `ask_user` dialog, streaming before
settlement, saved-session discovery, command continuations, draft preservation,
concurrent windows, plugin startup options and terminal restoration. The Linux
run checks that closing an RPC session leaves a shared Host running. Pass
`--server-extension` with a built `rpi-server` library for the TCP fixture.
On macOS, pass `--macos-host-area` with a host built with the area RPC changes
to exercise a detached Host, model switching, and an explicitly granted question.
Pass `--tree-reload` with a host that supports session tree and resource reload RPC
to verify branch navigation and an edited system prompt in the same session. Pass
`--queue` to verify steering, follow-ups, rejected drafts, large-image queue
recovery and manual compaction.
Pass `--session-switch` to verify session switching, name, clone and idle child reaping.

```sh
cargo build --locked -p rpi-tui-extension -p rpi-ask-user
python3 packages/rpi-tui-extension/tests/pty_rpc.py \
  --host /path/to/rpi \
  --tui target/debug/rpi-tui \
  --extension target/debug/librpi_tui_extension.dylib \
  --ask-user target/debug/librpi_ask_user.dylib
```

Use `.so` library paths for the same Unix test on Linux.

On Windows, run the ConPTY smoke fixture with an installed `pywinpty` and native
Windows builds. It runs both entry points against a loopback model and checks
Unicode input, resizing, alternate-screen restoration and RPC child exit.

```powershell
python packages/rpi-tui-extension/tests/conpty_rpc.py `
  --host C:\path\to\rpi.exe --tui target\debug\rpi-tui.exe `
  --extension target\debug\rpi_tui_extension.dll
```
