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
    with Terminal([*command, "--tui-mode", "fullscreen"], root / "project", env) as terminal:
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
                if ready and previous == (lines, cursor) and terminal.output.rfind(b"\x1b[?2026l") > terminal.output.rfind(b"\x1b[?2026h"):
                    break
                previous = (lines, cursor)
                assert time.monotonic() < deadline, (name, marker, lines)
            frames[name] = lines, cursor, screen(terminal.output, *size, styles=True)
        terminal.quit()
    return frames


def compare(host, tui, size, port):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        version = subprocess.check_output([host, "--version"], text=True).split()[-1]
        env = configure(root, port, version)
        env.pop("NO_COLOR", None)
        (root / "agent/.setup_done").touch()
        native = capture([host, "--native-tui"], root, env, size)
        extension = capture([tui, "--rpi", host], root, env, size)
        # The legacy host displays a removal warning in the transcript. Compare
        # the shared welcome rows and the entire active dock independently.
        for name, depth in dict(welcome=5, completion=10, models=10, filter=9,
                                editor=5, settings=13, thinking=5, themes=5, images=5, tools=8, scope=10,
                                usage=20, tree=7, context=13, draft=5, reply=11).items():
            expected, cursor, native_styles = native[name]
            actual, position, extension_styles = extension[name]
            if name == "welcome":
                # Older installed hosts draw a 12-line standalone gear. The
                # responsive host and extension share the new 8-line lockup.
                legacy = expected[0].strip() == "▄▄  █▀▀█  ▄▄"
                offset = 4 if legacy else 0
                start = 8 if legacy else 0
                assert expected[start + offset:13 + offset] == actual[start:13], (expected[:17], actual[:13])
                assert native_styles[start + offset:13 + offset] == extension_styles[start:13]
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
    parser.add_argument("--tui", type=Path, required=True)
    args = parser.parse_args()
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
            for dimensions in ((38, 116), (32, 80)):
                compare(args.host.resolve(), args.tui.resolve(), dimensions, server.server_port)
        finally:
            server.shutdown()
            worker.join()
