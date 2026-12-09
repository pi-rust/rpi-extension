#!/usr/bin/env python3
"""Compare the built-in and extension terminal paths on the same Unix host build."""

import argparse
import errno
import fcntl
import json
import os
import pty
from pathlib import Path
import re
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


ALT_ENTER = b"\x1b[?1049h"
ALT_EXIT = b"\x1b[?1049l"
PASTE_ON = b"\x1b[?2004h"
PASTE_OFF = b"\x1b[?2004l"
PROMPT = "parity 输入"
TAIL = "with the fixture end marker"
REPLY = f"Parity answer {TAIL}"
QUESTION = "Choose the parity option"
CONTROL = re.compile(rb"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]")


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        messages = request["messages"]
        user = next(message for message in reversed(messages) if message["role"] == "user")
        content = user["content"]
        if isinstance(content, list):
            content = "".join(part.get("text", "") for part in content)
        self.server.prompts.append(content)

        if messages[-1]["role"] == "tool":
            self.server.answers.append(messages[-1]["content"])
            # Exceed the native provider's 64-byte batch before gating the tail.
            prefix = "The terminal fixture streams this paragraph before settling.\n\nParity answer "
            deltas = [{"content": prefix}, {"content": TAIL}]
            reason = "stop"
        else:
            arguments = {"question": QUESTION, "options": ["First fixture", "Second fixture"]}
            deltas = [{"tool_calls": [{"index": 0, "id": "parity-tool", "type": "function",
                        "function": {"name": "ask_user", "arguments": json.dumps(arguments)}}]}]
            reason = "tool_calls"

        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for index, delta in enumerate(deltas):
            self.send_frame({"choices": [{"index": 0, "delta": delta, "finish_reason": None}]})
            if reason == "stop" and index == 0 and not self.server.finish_response.wait(20):
                return
        self.send_frame({"choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
                         "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}})
        self.wfile.write(b"data: [DONE]\n\n")

    def send_frame(self, frame):
        self.wfile.write(f"data: {json.dumps(frame)}\n\n".encode())
        self.wfile.flush()


class Terminal:
    def __init__(self, argv, cwd, env):
        self.master, self.slave = pty.openpty()
        self.output = bytearray()
        self.original = termios.tcgetattr(self.slave)
        try:
            self.resize(38, 116)
            self.process = subprocess.Popen(argv, cwd=cwd, env=env, stdin=self.slave,
                                            stdout=self.slave, stderr=self.slave,
                                            start_new_session=True)
        except BaseException:
            os.close(self.master)
            os.close(self.slave)
            raise

    def __enter__(self):
        return self

    def __exit__(self, *_exc):
        try:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait(timeout=5)
        finally:
            os.close(self.master)
            os.close(self.slave)

    def resize(self, rows, columns):
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))
        if hasattr(self, "process"):
            self.process.send_signal(signal.SIGWINCH)

    def send(self, data):
        assert os.write(self.master, data) == len(data)

    def receive(self, timeout):
        if select.select([self.master], [], [], timeout)[0]:
            try:
                self.output.extend(os.read(self.master, 65536))
            except OSError as error:
                if error.errno != errno.EIO:
                    raise

    def wait_for(self, marker, *, offset=0, visible=True, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            output = self.output[offset:]
            if marker in (CONTROL.sub(b"", output) if visible else output):
                return
            if self.process.poll() is not None:
                break
            self.receive(0.1)
        raise AssertionError(f"missing {marker!r} (exit {self.process.poll()}): {self.output[-5000:]!r}")

    def quit(self):
        self.send(b"/quit\r")
        self.finish(0)
        assert PASTE_OFF in self.output, "bracketed paste was not restored"
        assert termios.tcgetattr(self.slave) == self.original, "terminal mode was not restored"

    def finish(self, expected):
        deadline = time.monotonic() + 12
        while self.process.poll() is None and time.monotonic() < deadline:
            self.receive(0.1)
        self.receive(0.1)
        assert self.process.poll() == expected, (self.process.poll(), self.output[-5000:])


def configure(root, port, version):
    for directory in ("agent", "home", "project", "sessions"):
        (root / directory).mkdir(parents=True)
    (root / "agent/models.json").write_text(json.dumps({"providers": {"fixture": {
        "api": "openai-completions", "baseUrl": f"http://127.0.0.1:{port}/v1",
        "apiKey": "local-fixture", "models": [{"id": "parity-model", "contextWindow": 32768,
                                               "maxTokens": 256}],
    }}}))
    (root / "agent/settings.json").write_text(json.dumps({"lastRpiChangelogVersion": version,
                                                        "retry": {"enabled": False}}))
    return {
        "HOME": str(root / "home"), "PATH": os.environ.get("PATH", os.defpath),
        "RPI_CODING_AGENT_DIR": str(root / "agent"), "TERM": "xterm-256color",
        "LANG": "en_US.UTF-8", "RPI_KITTY_KEYBOARD": "0", "RPI_PROGRAM_STATUS": "1",
        "NO_PROXY": "127.0.0.1", "NO_COLOR": "1",
    }


def trace(argv, root, env, mode, finish_response):
    finish_response.clear()
    with Terminal(argv, root / "project", env) as terminal:
        terminal.wait_for(PASTE_ON, visible=False, timeout=90)
        terminal.wait_for(b"\x1b]7501;state=idle", visible=False)
        terminal.wait_for(b"parity-model")
        reload_offset = len(terminal.output)
        terminal.send(b"/reload\r")
        terminal.wait_for(b"Reloaded ", offset=reload_offset, timeout=90)
        terminal.send(b"/model\r")
        terminal.wait_for(b"Select model")
        terminal.send(b"\r")
        terminal.wait_for(b"Model set to fixture/parity-model")
        resize_offset = len(terminal.output)
        terminal.resize(32, 94)
        terminal.wait_for(b"Enter send", offset=resize_offset)
        terminal.send(b"\x1b[200~" + PROMPT.encode() + b"\x1b[201~\r")
        terminal.wait_for(QUESTION.encode())
        terminal.wait_for(b"Second fixture")
        terminal.send(b"\x1b[B\r")
        terminal.wait_for(b"Parity answer")
        delta_offset = len(terminal.output)
        finish_response.set()
        # Fullscreen patches the changed cells, so a live frame can write
        # just the suffix. The resumed transcript below checks the full line.
        terminal.wait_for(TAIL.encode(), offset=delta_offset)
        terminal.wait_for(b"\x1b]7501;state=done", visible=False)
        terminal.quit()
        assert b"\x1b]7501;state=clear" in terminal.output
        assert (ALT_ENTER in terminal.output) == (mode == "fullscreen")
        assert (ALT_EXIT in terminal.output) == (mode == "fullscreen")

    with Terminal([*argv, "--continue"], root / "project", env) as terminal:
        terminal.wait_for(PASTE_ON, visible=False, timeout=90)
        terminal.wait_for(REPLY.encode())
        terminal.quit()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--extension", type=Path, required=True)
    parser.add_argument("--ask-user", type=Path, required=True)
    args = parser.parse_args()
    host, extension, ask_user = (path.resolve(strict=True) for path in
                                 (args.host, args.extension, args.ask_user))
    version = subprocess.check_output([host, "--version"], text=True).split()[1]

    with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server, tempfile.TemporaryDirectory() as tmp:
        server.prompts, server.answers = [], []
        server.finish_response = threading.Event()
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            for mode in ("regular", "fullscreen"):
                for entry in ("extension", "builtin"):
                    print(f"RUN {mode} {entry}", flush=True)
                    root = Path(tmp) / mode / entry
                    env = configure(root, server.server_port, version)
                    base = [host, "--local-only", "--offline", "--provider", "fixture", "--model",
                            "parity-model", "--session-dir", root / "sessions", "--no-approve",
                            "--no-themes", "--tui-mode", mode, "--extension", ask_user]
                    launch = [*base, "--extension", extension]
                    if entry == "extension":
                        launch.append("--tui")
                    trace(launch, root, env, mode, server.finish_response)
                    print(f"PASS {mode} {entry}: selector, resize, reload, paste, dialog, streaming, "
                          "resume, OSC status, cleanup", flush=True)
            assert server.prompts == [PROMPT] * 8, server.prompts
            assert len(server.answers) == 4, server.answers
            assert all("Second fixture" in str(answer) for answer in server.answers), server.answers

            duplicate = root / f"duplicate{extension.suffix}"
            shutil.copyfile(extension, duplicate)
            for flags, error in (
                ([], b"--tui requires a loaded process-terminal extension"),
                (["--extension", extension, "--extension", duplicate],
                 b"--tui found multiple process-terminal extensions"),
            ):
                with Terminal([*base, "--tui", *flags], root / "project", env) as terminal:
                    terminal.wait_for(error)
                    terminal.finish(2)
                    assert PASTE_ON not in terminal.output
            result = subprocess.run([*base, "--tui", "--extension", extension], cwd=root / "project",
                                    env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
            assert result.returncode == 2 and b"local interactive terminal" in result.stderr, result
            print("PASS explicit activation rejects missing or duplicate drivers and redirected streams")
        finally:
            server.finish_response.set()
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
