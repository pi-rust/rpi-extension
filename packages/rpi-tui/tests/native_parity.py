"""Compare fullscreen cells and cursor placement with the built-in TUI."""

import argparse
from pathlib import Path
import subprocess
import tempfile
import time
import threading
from http.server import ThreadingHTTPServer

from pty_rpc import Model, Terminal, configure
from tui_screen import screen


def capture(command, root, env, size):
    frames = {}
    with Terminal(command, root / "project", env) as terminal:
        terminal.resize(*size)
        for name, keys, marker in [
            ("welcome", b"", "(fixture) parity-model"),
            ("completion", b"/m", "Choose a model"),
            ("models", b"odel\r", "Select model"),
            ("filter", b"alternate", "> alternate"),
            ("editor", b"\x1b", "─" * size[1]),
            ("settings", b"/settings\r", "Cycle scope"),
            ("thinking", b"\x03/think\r", "No reasoning"),
            ("themes", b"\x03/theme\r", "Monochrome"),
            ("images", b"\x03/images\r", "Placeholder only"),
            ("tools", b"\x03/tools\r", "[x] read"),
            ("scope", b"\x03/scoped-models\r", "Enter toggles"),
            ("usage", b"\x03/usage\r", "cache hit ratio"),
            ("tree", b"/tree\r", "no entries to navigate"),
            ("context", b"\x03/context\r", "Prompt templates:"),
            ("draft", b"\x03tree fixture hello", "tree fixture hello"),
            ("reply", b"\r", "Native branch response tree fixture hello"),
        ]:
            if keys:
                terminal.send(keys)
            deadline = time.monotonic() + 10
            previous = None
            while True:
                terminal.receive(.08)
                lines, cursor = screen(terminal.output, *size)
                if name == "editor":
                    ready = lines[-4] == "" and lines[-5] == marker and "Select model" not in lines
                else:
                    ready = any(marker in line for line in lines)
                if name == "reply":
                    ready = ready and "↑10 ↓5" in lines[-1] and "Working" not in lines[-5]
                complete = terminal.output.rfind(b"\x1b[?2026l") > terminal.output.rfind(b"\x1b[?2026h")
                if ready and previous == (lines, cursor) and complete:
                    break
                previous = (lines, cursor)
                assert time.monotonic() < deadline, (name, marker, lines)
            frames[name] = lines, cursor, screen(terminal.output, *size, styles=True)
        terminal.quit()
    return frames


def compare(host, frontend, size, port):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        version = subprocess.check_output([host, "--version"], text=True).split()[-1]
        env = configure(root, port, version)
        env.pop("NO_COLOR", None)
        (root / "agent/.setup_done").touch()
        native = capture([host, "--native-tui", "--tui-mode", "fullscreen"], root, env, size)
        extension = capture(frontend, root, env, size)
        # Only older installed builds use the standalone 12-row gear and a
        # removal warning. On those, compare shared blocks and the active dock.
        legacy = any("built-in TUI no longer" in line for line in native["welcome"][0])
        for name, depth in dict(welcome=5, completion=10, models=10, filter=9,
                                editor=5, settings=13, thinking=5, themes=5, images=5, tools=8, scope=10,
                                usage=5, tree=5, context=13, draft=5, reply=5).items():
            expected, cursor, native_styles = native[name]
            actual, position, extension_styles = extension[name]
            if not legacy:
                depth = size[0]
            elif name == "welcome":
                first = next(i for i, line in enumerate(expected) if "interactive TUI ·" in line)
                assert expected[first:first+5] == actual[8:13], (expected[:17], actual[:13])
                assert native_styles[first:first+5] == extension_styles[8:13]
            # Terminal history is top-aligned until the viewport fills. The
            # legacy deprecation warning shifts notices but not their contents.
            blocks = {
                "usage": (" Usage", 13),
                "tree": ("no entries to navigate", 1),
                "reply": (" tree fixture hello", 5),
            }
            if legacy and name in blocks:
                marker, length = blocks[name]
                ref = next(i for i, line in enumerate(expected) if marker in line)
                got = next(i for i, line in enumerate(actual) if marker in line)
                assert expected[ref:ref+length] == actual[got:got+length], name
                assert native_styles[ref:ref+length] == extension_styles[got:got+length], name
            assert actual[-depth:] == expected[-depth:], (name, expected[-depth:], actual[-depth:])
            if name in ("welcome", "completion", "models", "filter", "editor", "draft", "reply"):
                assert position == cursor, (name, cursor, position)
            rows = list(range(size[0] - depth, size[0]))
            differences = [(row, col, native_styles[row][col], extension_styles[row][col])
                           for row in rows for col in range(size[1])
                           if native_styles[row][col] != extension_styles[row][col]]
            assert not differences, (name, "style", differences[:4])
            print("PASS", size, name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--tui", type=Path)
    mode.add_argument("--extension", type=Path)
    args = parser.parse_args()
    host = args.host.resolve()
    if args.extension:
        frontend = [host, "--extension", args.extension.resolve(), "--tui", "--tui-screen=fullscreen"]
    else:
        frontend = [args.tui.resolve(), "--rpi", host, "--tui-mode", "fullscreen"]
    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        server.prompts = []
        server.tree_requests = []
        server.finish_response = threading.Event()
        server.prompt_reply_release = threading.Event()
        server.finish_response.set()
        server.prompt_reply_release.set()
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            for dimensions in ((38, 116), (32, 80), (24, 80)):
                compare(host, frontend, dimensions, server.server_port)
        finally:
            server.shutdown()
            worker.join()
