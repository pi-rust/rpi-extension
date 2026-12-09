# rpi-tui-extension

`rpi --tui` selects the extension as the process-terminal driver. It supplies
raw mode, keyboard, mouse, resize, focus, bracketed paste, and terminal output.
Each entry point continues to use its native editor, slash commands, selectors,
dialogs, transcript, and renderer.
`--tui-mode regular|fullscreen`, `--tui-footer`, and `--theme` retain their
native meanings. The extension builds the host baseline's `ProcessTerminal`
from `pi-rust` commit `27e29002`.

Build the extension from this workspace and the companion `rpi` binary from the
`feat/native-tui-extension` host worktree. The companion host adds the
`rpi_plugin_process_terminal_v1` ABI. An installed host must support this ABI
before it can select the driver. A loaded extension vetoes the interactive
startup when an older host exposes `--tui` as an unknown flag.

```bash
cargo build --locked -p rpi-tui-extension
driver="$PWD/target/debug/librpi_tui_extension.dylib"
/path/to/companion/rpi "--tui=$driver"
```

Use `librpi_tui_extension.so` on Linux or `rpi_tui_extension.dll` on Windows.
The extension is source-only while the companion host ABI is under development.
The driver uses a real terminal on stdin and stdout. Pass `--tui=PATH` to
select it before startup and explicitly scope frontend library loading. This
form also works with `--resume`, `--host`, `--native-host` on macOS, and
`--connect`. The picker and the resumed session use the same handle.
Local interactive sessions can also select the single driver among agent
extensions by passing bare `--tui`. `/reload` refreshes session resources while
the active terminal instance stays attached. On Unix, the library image has a
process-lifetime reference for crossterm's `SIGWINCH` handler. A closed
terminal handle releases raw mode and the terminal instance.

## Verify with a pseudo-terminal

The Unix smoke test runs the two entry points against the same companion host
and a loopback-only fixture provider. It uses the workspace's real `ask_user`
extension for dialogs and separate temporary session stores. It checks
`--resume`, a loopback `--connect` peer, and a Unix-socket `--host` peer.
On macOS it also checks the `--native-host` session protocol using a local
fixture. Pass `--legacy-host /path/to/rpi-1.0.0` to exercise the startup veto.

```bash
cargo build --locked -p rpi-tui-extension -p rpi-ask-user
python3 packages/rpi-tui-extension/tests/pty_parity.py \
  --host /path/to/companion/rpi \
  --extension target/debug/librpi_tui_extension.dylib \
  --ask-user target/debug/librpi_ask_user.dylib
```
