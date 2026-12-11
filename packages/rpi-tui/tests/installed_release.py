"""Install a local release through the native test binary's production archive installer."""
import hashlib
import json
import platform
import subprocess
import sys
import zipfile


def install(root, library, installer_tests, env):
    arch = platform.machine().lower()
    arch = {"arm64": "aarch64", "amd64": "x86_64"}.get(arch, arch)
    system = {"darwin": "apple-darwin", "win32": "pc-windows-msvc", "linux": "unknown-linux-gnu"}[sys.platform]
    target = f"{arch}-{system}"
    archive = root / "fixture.zip"
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED, compresslevel=1) as bundle:
        bundle.write(library, library.name)
    archive_hash = hashlib.sha256(archive.read_bytes()).hexdigest()
    repository = "https://github.com/pi-rust/rpi-extension"
    manifest = {"schema_version": 1, "name": "rpi-tui", "version": "0.23.0",
                "repository": repository, "tag": "rpi-tui-v0.23.0", "source_commit": "a" * 40,
                "sdk": {"version": "0.31.0", "plugin_abi": 4}, "targets": {target: {
                    "url": f"{repository}/releases/download/rpi-tui-v0.23.0/fixture.zip",
                    "format": "zip", "size": archive.stat().st_size, "sha256": archive_hash,
                    "library": {"path": library.name, "sha256": hashlib.sha256(library.read_bytes()).hexdigest()}}}}
    (root / "rpi-extension.json").write_text(json.dumps(manifest), encoding="utf-8")
    subprocess.run([installer_tests, "--ignored", "--exact", "prebuilt_extensions::tests::install_terminal_smoke_release"],
                   env=dict(env, RPI_TUI_TEST_RELEASE=str(root)), check=True, timeout=90)
    receipt, = json.loads((root / "agent/native-packages.json").read_text(encoding="utf-8"))
    assert receipt["name"] == "rpi-tui" and receipt["prebuilt"]["archive_sha256"] == archive_hash
    [name] = receipt["artifacts"]
    return root / "agent/extensions" / name


def uninstall(root, host, project, env):
    subprocess.run([host, "uninstall", "rpi-tui"], cwd=project, env=env, check=True, timeout=30)
    registry = root / "agent/native-packages.json"
    assert not registry.exists() or not json.loads(registry.read_text(encoding="utf-8"))
