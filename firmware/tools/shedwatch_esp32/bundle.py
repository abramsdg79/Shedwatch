"""Loads and checks a firmware bundle (a folder or ZIP made by firmware/build.py)."""

import hashlib
import json
import re
import stat
import struct
import zipfile
from dataclasses import dataclass
from pathlib import Path

from .chips import CHIPS
from .layouts import LAYOUTS, TABLE_SIZE, identify

SECTOR = 0x1000
FLASH_SIZE = 4 * 1024 * 1024
SLOT_SIZE = 0x180000
NVS_START, NVS_END = 0x9000, 0xF000  # Wi-Fi and token live here; flashing must never reach it
MANIFEST = "manifest.json"
MAX_MANIFEST = 64 * 1024
MAX_FILE = SLOT_SIZE
PROJECT = "shedwatch-esp32"
APP = "shedwatch-esp32.bin"
# Where each file belongs (see firmware/partitions.csv); the bootloader's depends on the chip
OFFSETS = {"bootloader.bin": 0x1000, "partition-table.bin": 0x8000, "ota_data_initial.bin": 0xF000, APP: 0x20000}
REQUIRED = tuple(OFFSETS)
TABLE = "partition-table.bin"  # the 4mb table
TABLE_OFFSET = OFFSETS[TABLE]
EXTRA_LAYOUTS = tuple(l.name for l in LAYOUTS if l.name != "4mb")
MAX_LAYOUTS = 16


def table_name(layout):
    return f"partition-table-{layout}.bin"


_SHA = re.compile(r"[0-9a-f]{64}")


class BundleError(Exception):
    pass


@dataclass(frozen=True)
class BundleFile:
    name: str
    offset: int
    sha256: str
    data: bytes

    @property
    def size(self):
        return len(self.data)

    @property
    def end(self):
        """Offsets are sector aligned, so this is also the end of the erased region."""
        return self.offset + len(self.data)


@dataclass(frozen=True)
class Bundle:
    project: str
    version: str
    build_id: str
    git: str
    chip: str
    files: tuple  # with the 4mb table
    layouts: dict  # layout name -> its partition table (BundleFile); always has 4mb

    def files_for(self, layout):
        """The files to write for a layout: `files`, with that layout's table."""
        table = self.layouts[layout]
        return tuple(table if f.name == TABLE else f for f in self.files)


def _text(manifest, key):
    value = manifest.get(key)
    if not isinstance(value, str):
        raise BundleError(f"The manifest has no valid {key!r}.")
    return value


def _read_dir(path):
    def read(name, limit):
        p = path / name
        try:
            st = p.lstat()
        except FileNotFoundError:
            raise BundleError(f"The bundle is missing {name}.") from None
        except OSError as e:
            raise BundleError(f"Can't read {name}: {e.strerror or 'error'}.") from None
        if not stat.S_ISREG(st.st_mode):
            raise BundleError(f"{name} isn't a regular file (links are refused).")
        if st.st_size > limit:
            raise BundleError(f"{name} is too large (size {st.st_size}).")
        try:
            with open(p, "rb") as f:
                data = f.read(limit + 1)
        except OSError as e:
            raise BundleError(f"Can't read {name}: {e.strerror or 'error'}.") from None
        if len(data) > limit:
            raise BundleError(f"{name} is too large.")
        return data

    return read, None


def _open_zip(path):
    try:
        z = zipfile.ZipFile(path)
        infos = z.infolist()
    except Exception:  # whatever the ZIP code raises on a damaged file
        raise BundleError(f"{path} is damaged or unreadable as a ZIP file; download it again.") from None
    allowed = set(REQUIRED) | {MANIFEST} | {table_name(n) for n in EXTRA_LAYOUTS}
    seen = set()
    if len(infos) > 16:
        raise BundleError("The ZIP has too many members.")
    for info in infos:
        name = info.filename
        if (
            not name or name.startswith(("/", "\\")) or "\\" in name or ":" in name or "/" in name
            or ".." in name.split("/") or name.endswith("/") or any(ord(c) < 32 for c in name)
        ):
            raise BundleError(f"The ZIP has an unsafe member name: {name!r}.")
        if name in seen:
            raise BundleError(f"The ZIP has {name!r} twice (duplicate member).")
        seen.add(name)
        mode = info.external_attr >> 16
        # Many tools, Python's writestr() among them, leave the file type out (0)
        if stat.S_IFMT(mode) not in (0, stat.S_IFREG) or info.is_dir():
            raise BundleError(f"The ZIP member {name!r} is a link or folder, not a file (links are refused).")
        if name not in allowed:
            raise BundleError(f"The ZIP has an unknown file: {name!r}.")

    def read(name, limit):
        try:
            info = z.getinfo(name)
        except KeyError:
            raise BundleError(f"The bundle is missing {name}.") from None
        if info.file_size > limit:
            raise BundleError(f"{name} is too large (size {info.file_size}).")
        try:
            with z.open(info) as f:
                data = f.read(limit + 1)  # the header's size isn't trusted
        except Exception:  # zlib.error, EOFError, LZMAError, BadZipFile, OSError, RecursionError ...
            raise BundleError(f"{name} is damaged or unreadable in the ZIP; download the bundle again.") from None
        if len(data) > limit:
            raise BundleError(f"{name} is too large.")
        return data

    return read, z


def load(path) -> Bundle:
    path = Path(path)
    closer = None
    try:
        if path.is_dir():
            read, closer = _read_dir(path)
        elif path.is_file():
            read, closer = _open_zip(path)
        else:
            raise BundleError(f"{path} isn't a folder or a ZIP file.")
        return _parse(read)
    finally:
        if closer:
            closer.close()


def _check_header(data, chip, what):
    """An image starts with 0xE9 and has the chip's ID at byte 12."""
    if len(data) < 14 or data[0] != 0xE9 or struct.unpack_from("<H", data, 12)[0] != chip.chip_id:
        raise BundleError(f"The {what} isn't an image for chip {chip.name}.")


def _check_signed(data):
    """An S3 app that isn't signed doesn't start. Only that there is an RSA (V2) signature sector is checked."""
    if len(data) % SECTOR or data[-SECTOR:][:2] != b"\xe7\x02":
        raise BundleError("The app isn't signed (no RSA signature sector at its end); an ESP32-S3 wouldn't start it.")


def _layouts(entries, read):
    """The extra partition tables (8mb, 16mb) the manifest lists, each checked to be the layout it claims."""
    if not isinstance(entries, list) or len(entries) > MAX_LAYOUTS:
        raise BundleError("The manifest's layouts aren't a list.")
    tables = {}
    for e in entries:
        if not isinstance(e, dict):
            raise BundleError("A manifest layout entry isn't an object.")
        layout, name, size, sha = e.get("layout"), e.get("name"), e.get("size"), e.get("sha256")
        if not isinstance(layout, str) or layout not in EXTRA_LAYOUTS:
            raise BundleError(f"The manifest lists an unknown layout: {str(layout)[:20]!r}.")
        if layout in tables:
            raise BundleError(f"The manifest lists the layout {layout} twice (duplicate).")
        if name != table_name(layout):
            raise BundleError(f"The layout {layout} must be in {table_name(layout)}.")
        if size != TABLE_SIZE or type(size) is not int:
            raise BundleError(f"{name} has an invalid size.")
        if not isinstance(sha, str) or not _SHA.fullmatch(sha):
            raise BundleError(f"{name} has an invalid SHA-256.")
        data = read(name, TABLE_SIZE)
        if len(data) != size:
            raise BundleError(f"{name} has the wrong size: {len(data)} bytes, the manifest says {size}.")
        if hashlib.sha256(data).hexdigest() != sha:
            raise BundleError(f"{name} doesn't match its SHA-256 in the manifest.")
        if identify(data) != layout:
            raise BundleError(f"{name} isn't the {layout} partition table.")
        tables[layout] = BundleFile(name, TABLE_OFFSET, sha, data)
    return tables


def _parse(read):
    try:
        raw = read(MANIFEST, MAX_MANIFEST)
    except BundleError as e:
        raise BundleError(f"The manifest is unusable: {e}") from None
    try:
        manifest = json.loads(raw.decode("utf-8"))
    except (ValueError, RecursionError):
        raise BundleError("The manifest isn't valid JSON.") from None
    if not isinstance(manifest, dict):
        raise BundleError("The manifest isn't a JSON object.")
    chip = CHIPS.get(manifest.get("chip")) if isinstance(manifest.get("chip"), str) else None
    if chip is None:
        raise BundleError(f"The bundle is for chip {str(manifest.get('chip'))[:20]!r}, not {' or '.join(CHIPS)}.")
    entries = manifest.get("files")
    if not isinstance(entries, list):
        raise BundleError("The manifest has no file list.")

    files, names = [], set()
    for e in entries:
        if not isinstance(e, dict):
            raise BundleError("A manifest file entry isn't an object.")
        name, offset, size, sha = e.get("name"), e.get("offset"), e.get("size"), e.get("sha256")
        if not isinstance(name, str) or name not in REQUIRED:
            raise BundleError(f"The manifest lists an unexpected file: {str(name)[:40]!r}.")
        if name in names:
            raise BundleError(f"The manifest lists {name} twice (duplicate).")
        names.add(name)
        if type(offset) is not int or offset < 0 or offset % SECTOR:
            raise BundleError(f"{name} has an invalid flash offset.")
        if type(size) is not int or not 0 < size <= MAX_FILE:
            raise BundleError(f"{name} has an invalid size.")
        if not isinstance(sha, str) or not _SHA.fullmatch(sha):
            raise BundleError(f"{name} has an invalid SHA-256.")
        data = read(name, MAX_FILE)
        if len(data) != size:
            raise BundleError(f"{name} has the wrong size: {len(data)} bytes, the manifest says {size}.")
        if hashlib.sha256(data).hexdigest() != sha:
            raise BundleError(f"{name} doesn't match its SHA-256 in the manifest.")
        files.append(BundleFile(name, offset, sha, data))

    missing = [n for n in REQUIRED if n not in names]
    if missing:
        raise BundleError(f"The manifest doesn't list {', '.join(missing)}.")

    by_offset = sorted(files, key=lambda f: f.offset)
    for a, b in zip(by_offset, by_offset[1:]):
        if b.offset < a.end:
            raise BundleError(f"{a.name} and {b.name} overlap in flash.")
    for f in files:
        if f.end > FLASH_SIZE:
            raise BundleError(f"{f.name} would reach past the first 4 MB of flash.")
        if f.offset < NVS_END and f.end > NVS_START:
            raise BundleError(f"{f.name} would overwrite the settings area (Wi-Fi and token) at 0x9000-0xEFFF.")

    belongs = {**OFFSETS, "bootloader.bin": chip.bootloader_offset}
    for f in files:
        if f.offset != belongs[f.name]:
            raise BundleError(f"{f.name} is for flash offset {f.offset:#x}, but belongs at {belongs[f.name]:#x}.")

    project = _text(manifest, "project")
    if project != PROJECT:
        raise BundleError(f"The bundle holds {project[:40]!r}, not {PROJECT}.")

    ordered = tuple(sorted(files, key=lambda f: REQUIRED.index(f.name)))
    by_name = {f.name: f for f in ordered}
    if identify(by_name[TABLE].data) != "4mb":
        raise BundleError(f"{TABLE} isn't the 4mb partition table.")
    _check_header(by_name["bootloader.bin"].data, chip, "bootloader")
    _check_header(by_name[APP].data, chip, "app")
    if chip.name == "esp32s3":
        _check_signed(by_name[APP].data)

    tables = {"4mb": by_name[TABLE]}
    tables.update(_layouts(manifest.get("layouts", []), read))
    return Bundle(
        project=project, version=_text(manifest, "version"),
        build_id=_text(manifest, "build_id"), git=_text(manifest, "git"), chip=chip.name, files=ordered, layouts=tables,
    )
