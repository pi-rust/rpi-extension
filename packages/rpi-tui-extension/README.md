# rpi-tui-extension

`rpi --tui` selects the extension as the process-terminal driver. It supplies
raw mode, keyboard, mouse, resize, focus, bracketed paste, and terminal output.
Each entry point continues to use its native editor, slash commands, selectors,
dialogs, transcript, and renderer.
`--tui-mode regular|fullscreen`, `--tui-footer`, and `--theme` retain their
native meanings. The extension builds the host baseline's `ProcessTerminal`
from `pi-rust` commit `27e29002`.

Build the extension from this workspace. In the `feat/native-tui-extension`
host worktree, run `cargo build --locked -p rpi-cli --bin rpi` to build the
companion binary. The host calls `rpi_plugin_process_terminal(version)` to
select an ABI table. The extension returns a pointer to the requested table
or null for an unsupported version. Both currently support version 1. A loaded
extension vetoes interactive startup when an older host exposes `--tui` as an
unknown flag.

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
`--connect`. The picker and the resumed session use the same handle. In these
frontend entry points, bare `--tui` checks the explicit `--extension` files,
then the active global `rpi-tui-extension` package. Scope flags that disable
global discovery also disable the installed-driver lookup. Ordinary local
interactive sessions select the single driver among loaded agent extensions
with bare `--tui`. `/reload` refreshes session resources while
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
The separate Unix ABI test checks version negotiation, mouse, focus, key
release, Unicode paste, resize, and safe `SIGWINCH` delivery after closing
the driver's loader handle.
Both suites passed on macOS arm64 and Linux arm64. On Windows x64, the
extension, plugin SDK and companion loader passed cross-compilation checks.
Windows console behavior still requires a native ConPTY run. Use `.so` library
paths in the commands below on Linux.

```bash
cargo build --locked -p rpi-tui-extension -p rpi-ask-user
python3 packages/rpi-tui-extension/tests/pty_parity.py \
  --host /path/to/companion/rpi \
  --extension target/debug/librpi_tui_extension.dylib \
  --ask-user target/debug/librpi_ask_user.dylib
python3 packages/rpi-tui-extension/tests/unix_driver_abi.py target/debug/librpi_tui_extension.dylib
```
