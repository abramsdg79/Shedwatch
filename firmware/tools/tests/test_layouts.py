import hashlib

import pytest
from bundles import table

from shedwatch_esp32 import chips, layouts

MB = 1024 * 1024


def test_the_chips():
    assert list(chips.CHIPS) == ["esp32", "esp32s3"]
    c, s = chips.CHIPS["esp32"], chips.CHIPS["esp32s3"]
    assert (c.name, c.label, c.chip_id, c.bootloader_offset) == ("esp32", "ESP32", 0, 0x1000)
    assert (s.name, s.label, s.chip_id, s.bootloader_offset) == ("esp32s3", "ESP32-S3", 9, 0x0)


def test_md5_works_where_it_is_barred_for_security(monkeypatch):
    md5 = hashlib.md5
    monkeypatch.setattr(layouts.hashlib, "md5", lambda data, *, usedforsecurity: md5(data, usedforsecurity=usedforsecurity)
                        if not usedforsecurity else pytest.fail("barred"))
    assert layouts._expected(layouts.BY_NAME["4mb"]) == table()


def test_the_layouts_smallest_first():
    assert [(l.name, l.flash_bytes, l.log_bytes, l.days_text) for l in layouts.LAYOUTS] == [
        ("4mb", 4 * MB, 0xE0000, "about 1.4 days"),
        ("8mb", 8 * MB, 0x4E0000, "about 8 days"),
        ("16mb", 16 * MB, 0xCE0000, "about 21 days"),
    ]


@pytest.mark.parametrize("name", ["4mb", "8mb", "16mb"])
def test_each_real_table_is_identified(name):
    assert layouts.identify(table(name)) == name


def rehash(t):
    """A table with a changed entry and an MD5 row that matches it."""
    t = bytearray(t)
    t[224 + 16:224 + 32] = hashlib.md5(bytes(t[:224])).digest()
    return bytes(t)


def changed(name, at, value):
    t = bytearray(table(name))
    t[at] = value
    return bytes(t)


# entry 4 (ota_0) is at 128: type 2, subtype 3, offset 4-7, size 8-11, label 12-27; the log entry is at 192
@pytest.mark.parametrize("make", [
    lambda: changed("4mb", 128 + 6, 0x03),          # an offset
    lambda: changed("4mb", 128 + 10, 0x20),         # a size
    lambda: changed("4mb", 192 + 8, 0xE1),          # the log's size
    lambda: changed("4mb", 192 + 12, ord("x")),     # a label
    lambda: changed("4mb", 128 + 2, 1),             # a type
    lambda: changed("4mb", 128 + 3, 0x20),          # a subtype
    lambda: changed("4mb", 128 + 28, 1),            # flags
    lambda: changed("4mb", 224 + 20, 0x00),         # the MD5
    lambda: changed("4mb", 224 + 2, 0x00),          # the MD5 row's marker
    lambda: changed("4mb", 2000, 0x00),             # a byte after the table
    lambda: table("4mb")[:-1],                      # truncated
    lambda: table("4mb")[:256],
    lambda: table("4mb") + b"\xff",
    lambda: b"\xff" * 3072,
    lambda: b"",
    lambda: rehash(changed("4mb", 128 + 6, 0x03)),  # changed, with a valid MD5
    lambda: rehash(changed("8mb", 192 + 9, 0x4F)),  # a log size of no layout
    lambda: rehash(changed("16mb", 0, 0x00)),
])
def test_anything_else_is_not_identified(make):
    assert layouts.identify(make()) is None


@pytest.mark.parametrize("flash, count", [(4 * MB, 1), (8 * MB, 2), (16 * MB, 3), (2 * MB, 0), (32 * MB, 3), (0, 0)])
def test_fitting(flash, count):
    got = layouts.fitting(["4mb", "8mb", "16mb"], flash)
    assert [l.name for l in got] == ["4mb", "8mb", "16mb"][:count]


def test_fitting_only_offers_what_the_bundle_has():
    assert [l.name for l in layouts.fitting(["4mb"], 16 * MB)] == ["4mb"]
    assert [l.name for l in layouts.fitting(["16mb", "4mb"], 8 * MB)] == ["4mb"]
    assert layouts.fitting([], 16 * MB) == []
