"""The storage layouts: partition tables that differ only in the size of the last partition, `log`."""

import hashlib
import struct
from dataclasses import dataclass

MB = 1024 * 1024
TABLE_SIZE = 3072  # ESP-IDF's partition table: entries, then 0xFF


@dataclass(frozen=True)
class Layout:
    name: str
    flash_bytes: int  # the flash the layout needs
    log_bytes: int
    days_text: str


LAYOUTS = (
    Layout("4mb", 4 * MB, 0xE0000, "about 1.4 days"),
    Layout("8mb", 8 * MB, 0x4E0000, "about 8 days"),
    Layout("16mb", 16 * MB, 0xCE0000, "about 21 days"),
)
BY_NAME = {layout.name: layout for layout in LAYOUTS}

# name, type, subtype, offset, size (see firmware/partitions.csv); the log's size is the layout's
_COMMON = (
    ("nvs", 1, 0x02, 0x9000, 0x6000),
    ("otadata", 1, 0x00, 0xF000, 0x2000),
    ("phy_init", 1, 0x01, 0x11000, 0x1000),
    ("spare", 1, 0x41, 0x12000, 0xE000),
    ("ota_0", 0, 0x10, 0x20000, 0x180000),
    ("ota_1", 0, 0x11, 0x1A0000, 0x180000),
)
_LOG_AT = 0x320000


def _expected(layout):
    """The whole table of a layout."""
    rows = _COMMON + (("log", 1, 0x40, _LOG_AT, layout.log_bytes),)
    entries = b"".join(
        struct.pack("<2sBBII16sI", b"\xaa\x50", typ, sub, off, size, name.encode(), 0)
        for name, typ, sub, off, size in rows
    )
    md5 = b"\xeb\xeb" + b"\xff" * 14 + hashlib.md5(entries, usedforsecurity=False).digest()
    return (entries + md5).ljust(TABLE_SIZE, b"\xff")


_TABLES = {_expected(layout): layout.name for layout in LAYOUTS}


def identify(table: bytes):
    """The layout a partition table is, or None. Everything must match: the seven entries, the MD5 row and the 0xFF."""
    return _TABLES.get(bytes(table)) if isinstance(table, (bytes, bytearray)) else None


def fitting(names, flash_bytes):
    """The layouts among `names` that fit in the flash, smallest first."""
    return [layout for layout in LAYOUTS if layout.name in names and layout.flash_bytes <= flash_bytes]
