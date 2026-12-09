# rpi-tui-extension

`rpi --tui` selects the extension as the process-terminal driver for the local
interactive session. It supplies raw mode, keyboard, mouse, resize, focus,
bracketed paste, and terminal output. The host runs the same editor, slash
commands, selectors, dialogs, transcript, and renderer in both entry points.
`--tui-mode regular|fullscreen`, `--tui-footer`, and `--theme` retain their
native meanings. The extension builds the host baseline's `ProcessTerminal`
from `pi-rust` commit `27e29002`.

Build the extension from this workspace and the companion `rpi` binary from the
`feat/native-tui-extension` host worktree. The companion host adds the
`rpi_plugin_process_terminal_v1` ABI. An installed host must support this ABI
before it can select the driver.

```bash
cargo build --locked -p rpi-tui-extension
/path/to/companion/rpi --local-only --extension "$PWD/target/debug/librpi_tui_extension.dylib" --tui
```

Use `librpi_tui_extension.so` on Linux or `rpi_tui_extension.dll` on Windows.
The extension is source-only while the companion host ABI is under development.
The local session uses a real terminal on both stdin and stdout. Shared Host
attachments (`--host`) and remote clients (`--connect`) have their own terminal
transport. Session selection before the local interactive session, such as
`--resume`'s picker, uses the host's startup UI. `/reload` refreshes session
resources while the selected terminal driver remains active until the session
closes.

## Verify with a pseudo-terminal

The Unix smoke test runs the two entry points against the same companion host
and a loopback-only fixture provider. It uses the workspace's real `ask_user`
extension for the dialog and separate temporary session stores for each run.

```bash
cargo build --locked -p rpi-tui-extension -p rpi-ask-user
python3 packages/rpi-tui-extension/tests/pty_parity.py \
  --host /path/to/companion/rpi \
  --extension target/debug/librpi_tui_extension.dylib \
  --ask-user target/debug/librpi_ask_user.dylib
```
