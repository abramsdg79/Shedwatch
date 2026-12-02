"""Builds bundles like firmware/build.py's, in memory."""

import hashlib
import io
import json
import zipfile

NAMES = [
    ("bootloader.bin", 0x1000, 3000),
    ("partition-table.bin", 0x8000, 3072),
    ("ota_data_initial.bin", 0xF000, 8192),
    ("shedwatch-esp32.bin", 0x20000, 50000),
]


def make_files():
    return {n: bytes([i + 1]) * size for i, (n, _, size) in enumerate(NAMES)}


def make_manifest(files, **over):
    m = {
        "project": "shedwatch-esp32",
        "version": "0.1.0",
        "build_id": "ab" * 32,
        "git": "abc1234",
        "chip": "esp32",
        "files": [
            {"name": n, "offset": off, "size": len(files[n]), "sha256": hashlib.sha256(files[n]).hexdigest()}
            for n, off, _ in NAMES
            if n in files
        ],
    }
    m.update(over)
    return m


def write_dir(path, files=None, manifest=None):
    files = make_files() if files is None else files
    manifest = make_manifest(files) if manifest is None else manifest
    path.mkdir(parents=True, exist_ok=True)
    for n, data in files.items():
        (path / n).write_bytes(data)
    (path / "manifest.json").write_text(json.dumps(manifest))
    return path


def write_zip(path, files=None, manifest=None, extra=()):
    files = make_files() if files is None else files
    manifest = make_manifest(files) if manifest is None else manifest
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("manifest.json", json.dumps(manifest))
        for n, data in files.items():
            z.writestr(n, data)
        for item in extra:
            z.writestr(item[0], item[1])
    return path
