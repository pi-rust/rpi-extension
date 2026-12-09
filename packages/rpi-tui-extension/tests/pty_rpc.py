#!/usr/bin/env python3
"""Exercise the RPC terminal frontend against an unchanged native host."""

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
import sys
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
                self.process.terminate()
                try:
                    self.process.wait(timeout=10)
                except subprocess.TimeoutExpired:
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
        output = CONTROL.sub(b"", self.output).decode(errors="replace")
        raise AssertionError(f"missing {marker!r} (exit {self.process.poll()}): {output[-1800:]!r}")

    def quit(self):
        self.send(b"/quit\r")
        self.finish(0)
        assert PASTE_OFF in self.output, "bracketed paste was not restored"
        self.assert_restored()

    def assert_restored(self):
        restored = termios.tcgetattr(self.slave)
        original = self.original[:]
        if sys.platform == "darwin":
            # Darwin marks pending input for reprocessing when ICANON is restored.
            # PENDIN is kernel state and is cleared by the next terminal read.
            original[3] &= ~termios.PENDIN
            restored[3] &= ~termios.PENDIN
        assert restored == original, ("terminal mode was not restored", original, restored)

    def finish(self, expected):
        deadline = time.monotonic() + 40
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
                                                        "retry": {"enabled": False},
                                                        "defaultProvider": "fixture",
                                                        "defaultModel": "parity-model"}))
    # The fixture uses only its isolated agent resources. Decline workspace
    # resources so native startup does not scan the machine's ancestor folders.
    project = str((root / "project").resolve())
    (root / "agent/trust.json").write_text(json.dumps({project: {
        "path": project, "decision": "nottrusted",
    }}))
    return {
        "HOME": str(root / "home"), "PATH": os.environ.get("PATH", os.defpath),
        "RPI_CODING_AGENT_DIR": str(root / "agent"), "TERM": "xterm-256color",
        "LANG": "en_US.UTF-8", "RPI_KITTY_KEYBOARD": "0", "RPI_PROGRAM_STATUS": "1",
        "NO_PROXY": "127.0.0.1", "NO_COLOR": "1",
    }


def verify_transcript(terminal, server):
    terminal.wait_for(b"fixture/parity-model", timeout=90)
    terminal.resize(33, 100)
    terminal.send(b"\x1b[200~" + PROMPT.encode() + b"\x1b[201~\r")
    terminal.wait_for(QUESTION.encode(), timeout=60)
    terminal.send(b"1\r")
    terminal.wait_for(b"fixture streams this paragraph", timeout=60)
    assert TAIL.encode() not in terminal.output, "fixture tail displayed before release"
    server.finish_response.set()
    terminal.wait_for(TAIL.encode(), timeout=30)
    terminal.wait_for(b"ready", offset=terminal.output.find(TAIL.encode()), timeout=30)
    assert server.prompts == [PROMPT, PROMPT], server.prompts
    assert any("First fixture" in answer for answer in server.answers), server.answers


def verify_signal_cleanup(host, tui, root, env):
    wrapper = root / "record-native-pid"
    pid_file = root / "native.pid"
    wrapper.write_text('#!/bin/sh\nprintf "%s\\n" "$$" > "$TEST_RPC_PID"\nexec "$TEST_RPI" "$@"\n')
    wrapper.chmod(0o700)
    env = dict(env, TEST_RPC_PID=str(pid_file), TEST_RPI=str(host))
    with Terminal([tui, "--rpi", wrapper], root / "project", env) as terminal:
        terminal.wait_for(b"fixture/parity-model", timeout=60)
        pid = int(pid_file.read_text())
        terminal.process.send_signal(signal.SIGTERM)
        terminal.finish(0)
        terminal.assert_restored()
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return
    raise AssertionError(f"native RPC child {pid} survived frontend shutdown")


def verify_linux_host_area(host, tui, root, env):
    project = root / "project"
    area = "tui-fixture"
    endpoint = root / "agent" / "local-host-v1" / f"area-{area}" / "rpc.sock"
    with subprocess.Popen([host, "__rpi_local_host", area], cwd=project, env=env,
                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as daemon:
        try:
            deadline = time.monotonic() + 30
            while not endpoint.exists() and time.monotonic() < deadline and daemon.poll() is None:
                time.sleep(.02)
            assert endpoint.exists(), "native Host did not start"
            command = [tui, "--rpi", host, "--host-socket", endpoint,
                       "--session-dir", root / "sessions"]
            with Terminal(command, project, env) as terminal:
                terminal.wait_for(b"fixture/parity-model", timeout=60)
                terminal.quit()
            assert daemon.poll() is None, "TUI shutdown stopped the shared Host"
        finally:
            if daemon.poll() is None:
                daemon.terminate()
                daemon.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", required=True, type=Path)
    parser.add_argument("--tui", required=True, type=Path)
    parser.add_argument("--extension", required=True, type=Path)
    parser.add_argument("--ask-user", required=True, type=Path)
    args = parser.parse_args()
    host, tui, extension, ask_user = (value.resolve() for value in
                                     (args.host, args.tui, args.extension, args.ask_user))
    version = subprocess.check_output([host, "--version"], text=True).split()[-1]
    with tempfile.TemporaryDirectory(prefix="rpi-tui-rpc-") as directory:
        root = Path(directory)
        with ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
            server.daemon_threads = True
            server.finish_response = threading.Event()
            server.prompts = []
            server.answers = []
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                env = configure(root, server.server_port, version)
                extensions = root / "agent" / "extensions"
                extensions.mkdir()
                shutil.copyfile(ask_user, extensions / ask_user.name)
                # The RPC child discovers the frontend extension normally. It
                # must stay passive because the child did not receive --tui.
                shutil.copyfile(extension, extensions / extension.name)
                project = root / "project"
                (project / ".rpi" / "extensions").mkdir(parents=True)
                with Terminal([tui, "--rpi", host], project, env) as terminal:
                    verify_transcript(terminal, server)
                    terminal.quit()
                    assert ALT_ENTER in terminal.output and ALT_EXIT in terminal.output
                print("PASS standalone RPC input, resize, live answer, streaming and cleanup", flush=True)

                with Terminal([tui, "--rpi", host, "--resume", "--tui-mode", "regular"], project, env) as terminal:
                    terminal.wait_for(b"Resume a session", timeout=60)
                    terminal.send(b"1\r")
                    terminal.wait_for(TAIL.encode(), timeout=60)
                    terminal.quit()
                    assert ALT_ENTER not in terminal.output
                print("PASS saved session picker and native transcript reload in regular mode", flush=True)

                plugin = [host, "--local-only", "--extension", extension,
                          "--tui=resume", "--tui-screen=regular"]
                with Terminal(plugin, project, env) as terminal:
                    terminal.wait_for(b"Resume a session", timeout=60)
                    terminal.send(b"1\r")
                    terminal.wait_for(TAIL.encode(), timeout=60)
                    terminal.quit()
                    assert ALT_ENTER not in terminal.output
                print("PASS stock host plugin flags and shared saved-session index", flush=True)

                verify_signal_cleanup(host, tui, root, env)
                print("PASS SIGTERM restores the terminal and reaps the RPC child", flush=True)

                if sys.platform.startswith("linux"):
                    verify_linux_host_area(host, tui, root, env)
                    print("PASS Linux shared Host RPC attach and detach", flush=True)
            finally:
                server.finish_response.set()
                server.shutdown()
                worker.join()


if __name__ == "__main__":
    main()
