"""Builds bundles like firmware/build.py's, in memory."""

import hashlib
import io
import json
import zipfile

# The first 256 bytes of the partition tables firmware/build.py wrote (real build output); the rest is 0xFF
TABLES = {
    "4mb": (
        "aa50010200900000006000006e76730000000000000000000000000000000000aa50010000f00000002000006f74616461746100000000000000000000000000aa50010100100100001000007068795f696e6974000000000000000000000000aa5001410020010000e000007370617265000000000000000000000000000000"
        "aa50001000000200000018006f74615f30000000000000000000000000000000aa50001100001a00000018006f74615f31000000000000000000000000000000aa5001400000320000000e006c6f670000000000000000000000000000000000ebebffffffffffffffffffffffffffff1a9975c2e30bc9c35324651938c085fc"
    ),
    "8mb": (
        "aa50010200900000006000006e76730000000000000000000000000000000000aa50010000f00000002000006f74616461746100000000000000000000000000aa50010100100100001000007068795f696e6974000000000000000000000000aa5001410020010000e000007370617265000000000000000000000000000000"
        "aa50001000000200000018006f74615f30000000000000000000000000000000aa50001100001a00000018006f74615f31000000000000000000000000000000aa5001400000320000004e006c6f670000000000000000000000000000000000ebebffffffffffffffffffffffffffffdf23aa6c60875127b65cceb7b017b4cf"
    ),
    "16mb": (
        "aa50010200900000006000006e76730000000000000000000000000000000000aa50010000f00000002000006f74616461746100000000000000000000000000aa50010100100100001000007068795f696e6974000000000000000000000000aa5001410020010000e000007370617265000000000000000000000000000000"
        "aa50001000000200000018006f74615f30000000000000000000000000000000aa50001100001a00000018006f74615f31000000000000000000000000000000aa500140000032000000ce006c6f670000000000000000000000000000000000ebebffffffffffffffffffffffffffff09d41d4d12655a595615710aa71097eb"
    ),
}
CHIP_IDS = {"esp32": 0, "esp32s3": 9}
BOOT_AT = {"esp32": 0x1000, "esp32s3": 0x0}


def table(layout="4mb"):
    return bytes.fromhex(TABLES[layout]).ljust(3072, b"\xff")


def image(chip, size):
    """A header (magic, then the chip ID at byte 12) and filler."""
    head = bytearray(b"\xe9" + bytes(23))
    head[12:14] = CHIP_IDS[chip].to_bytes(2, "little")
    return bytes(head).ljust(size, b"\x04")


def app_image(chip="esp32"):
    """The S3's has padding to a whole sector and a signature sector (its start only)."""
    if chip == "esp32s3":
        return image(chip, 13 * 4096) + b"\xe7\x02".ljust(4096, b"\xff")
    return image(chip, 50000)


def bootloader_image(chip="esp32", size=3000):
    """The same header as an app's."""
    return image(chip, size)


NAMES = [
    ("bootloader.bin", 0x1000, 3000),
    ("partition-table.bin", 0x8000, 3072),
    ("ota_data_initial.bin", 0xF000, 8192),
    ("shedwatch-esp32.bin", 0x20000, 50000),
]


def make_files(chip="esp32", layouts=("8mb", "16mb")):
    files = {
        "bootloader.bin": bootloader_image(chip),
        "partition-table.bin": table("4mb"),
        "ota_data_initial.bin": bytes([3]) * 8192,
        "shedwatch-esp32.bin": app_image(chip),
    }
    for layout in layouts:
        files[f"partition-table-{layout}.bin"] = table(layout)
    return files


def make_manifest(files, chip="esp32", **over):
    m = {
        "project": "shedwatch-esp32",
        "version": "0.1.0",
        "build_id": "ab" * 32,
        "git": "abc1234",
        "chip": chip,
        "files": [
            {"name": n, "offset": BOOT_AT.get(chip, 0x1000) if n == "bootloader.bin" else off, "size": len(files[n]),
             "sha256": hashlib.sha256(files[n]).hexdigest()}
            for n, off, _ in NAMES
            if n in files
        ],
    }
    layouts = [n for n in files if n.startswith("partition-table-")]
    if layouts:
        m["layouts"] = [
            {"layout": n[len("partition-table-"):-4], "name": n, "size": len(files[n]),
             "sha256": hashlib.sha256(files[n]).hexdigest()}
            for n in layouts
        ]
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
