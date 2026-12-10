#!/usr/bin/env python3
"""Expose desktop credential management in the pinned EasyTier FFI build."""
from pathlib import Path
import shutil
import sys


def replace(path, original, updated):
    text = path.read_text(encoding="utf-8")
    if text.count(original) != 1:
        raise SystemExit(f"Unexpected pinned EasyTier source: {path}")
    path.write_text(text.replace(original, updated), encoding="utf-8")


root = Path(sys.argv[1])
ffi = root / "easytier-contrib/easytier-ffi"
shutil.copyfile(Path(__file__).with_name("easytier-credentials.rs"), ffi / "src/workrpi_credentials.rs")
with (ffi / "src/lib.rs").open("a", encoding="utf-8") as source:
    source.write("\nmod workrpi_credentials;\n")
with (ffi / "Cargo.toml").open("a", encoding="utf-8") as manifest:
    manifest.write('\ntokio = { version = "1", features = ["rt"] }\n')
replace(root / "Cargo.lock", 'name = "easytier-ffi"\nversion = "0.1.0"\ndependencies = [\n "dashmap",\n "easytier",\n "once_cell",\n "serde",\n "serde_json",\n "uuid",', 'name = "easytier-ffi"\nversion = "0.1.0"\ndependencies = [\n "dashmap",\n "easytier",\n "once_cell",\n "serde",\n "serde_json",\n "tokio",\n "uuid",')
