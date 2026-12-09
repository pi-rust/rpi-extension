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
project or `--session-id ID` to open one directly. `--registry` overrides the
separate TUI registry at `~/.rpi-tui/sessions.json`. `--session-dir` overrides
the native transcript directory. Use `--tui-mode regular` for terminal
scrollback, or `fullscreen` for the default scrollable viewport.

On Unix, `--host-socket /absolute/path/to/rpc.sock --session-dir /absolute/path`
uses a running local Host through the existing private socket transport. On
macOS, `--host-area NAME` uses the detached native Host area RPC bridge.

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
select regular mode. It needs a terminal on stdin and stdout.

Enter submits. `/models` lists models, `/model [provider/]id` switches models,
`/thinking LEVEL` sets the reasoning level, and `/quit` exits. Ctrl+C cancels
an active run or exits an idle session. User questions render inline with
numbered choices and free-text input where the question permits it.

The stock `rpi --connect`, `--host`, and macOS `--native-host` entry points
remain available for their native clients. The standalone frontend targets
local native RPC and shared Host area RPC. Native-only features such as `/reload`
and the original native session-tree UI remain available from the built-in TUI.

## Verify with a pseudo-terminal

The fixture runs against an unchanged native host and a loopback-only model.
It covers Unicode paste, resize, a real `ask_user` dialog, streaming before
settlement, saved-session resume, the standard plugin entrypoint and terminal
restoration on exit and SIGTERM. The Linux run also checks that a frontend can
open and close an RPC session on a shared Host without stopping the daemon.

```sh
cargo build --locked -p rpi-tui-extension -p rpi-ask-user
python3 packages/rpi-tui-extension/tests/pty_rpc.py \
  --host /path/to/rpi \
  --tui target/debug/rpi-tui \
  --extension target/debug/librpi_tui_extension.dylib \
  --ask-user target/debug/librpi_ask_user.dylib
```

Use `.so` library paths for the same Unix test on Linux.
