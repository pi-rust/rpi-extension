#!/usr/bin/env python3
"""Exercise the actual Unix driver ABI in a fresh process with an owned PTY."""

import argparse
import ctypes as ffi
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import sys
import termios
import tty
from _ctypes import dlclose


class Text(ffi.Structure):
    _fields_ = [("ptr", ffi.c_void_p), ("length", ffi.c_size_t)]


class Driver(ffi.Structure):
    _fields_ = [
        ("create", ffi.CFUNCTYPE(ffi.c_void_p)),
        ("destroy", ffi.CFUNCTYPE(None, ffi.c_void_p)),
        ("call", ffi.CFUNCTYPE(ffi.c_int, ffi.c_void_p, ffi.c_uint32, Text,
                               ffi.c_uint32, ffi.c_uint32, ffi.POINTER(Text))),
        ("free_string", ffi.CFUNCTYPE(None, Text)),
    ]


def read_event(driver, handle, timeout_ms):
    out = Text()
    # READ is operation 18 in the process-terminal v1 contract.
    status = driver.call(handle, 18, Text(), timeout_ms, 0, ffi.byref(out))
    try:
        text = ffi.string_at(out.ptr, out.length)
        assert status == 0, text
        return json.loads(text)
    finally:
        driver.free_string(out)


def exercise_driver(library_path):
    library = ffi.CDLL(str(library_path))
    export = library.rpi_plugin_process_terminal
    export.argtypes = [ffi.c_uint32]
    export.restype = ffi.c_void_p
    assert export(0) is None and export(0xFFFFFFFF) is None, "unsupported ABI accepted"
    table = export(1)
    assert table, "terminal ABI version 1 is unavailable"
    driver = ffi.cast(table, ffi.POINTER(Driver)).contents
    handle = driver.create()
    assert handle, "could not create the process terminal"
    original = termios.tcgetattr(0)
    tty.setraw(0)
    try:
        assert read_event(driver, handle, 0) is None
        print("READY", file=sys.stderr, flush=True)
        events = [read_event(driver, handle, 5000) for _ in range(6)]
        assert events[:2] == ["FocusGained", "FocusLost"], events
        assert events[2]["Mouse"]["kind"] == {"Down": "Left"}, events
        assert events[3]["Mouse"]["kind"] == {"Up": "Left"}, events
        assert events[4]["Key"]["kind"] == "Release", events
        assert events[5] == {"Paste": "中文粘贴"}, events
        print("INPUT_OK", file=sys.stderr, flush=True)
        assert read_event(driver, handle, 5000) == {"Resize": [94, 32]}
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)
        driver.destroy(handle)
    dlclose(library._handle)
    # The driver's reference must keep the process-wide resize callback valid.
    os.kill(os.getpid(), signal.SIGWINCH)
    print("PASS version negotiation, driver input, resize and signal delivery after external dlclose", file=sys.stderr)


def expect(stream, marker):
    assert select.select([stream], [], [], 20)[0], f"timed out waiting for {marker!r}"
    line = stream.readline().strip()
    assert line == marker, (marker, line)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("extension", type=Path)
    parser.add_argument("--child", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    extension = args.extension.resolve(strict=True)
    if args.child:
        exercise_driver(extension)
        return
    master, slave = pty.openpty()
    try:
        command = [sys.executable, __file__, str(extension), "--child"]
        with subprocess.Popen(command, stdin=slave, stdout=slave, stderr=subprocess.PIPE) as proc:
            try:
                expect(proc.stderr, b"READY")
                mouse = b"\x1b[<0;20;10;M\x1b[<0;20;10;m"
                payload = b"\x1b[I\x1b[O" + mouse + b"\x1b[97;1:3u\x1b[200~" + "中文粘贴".encode() + b"\x1b[201~"
                os.write(master, payload)
                expect(proc.stderr, b"INPUT_OK")
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 94, 0, 0))
                proc.send_signal(signal.SIGWINCH)
                _, diagnostic = proc.communicate(timeout=20)
                print(diagnostic.decode().strip())
                assert proc.returncode == 0
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
    finally:
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    main()
