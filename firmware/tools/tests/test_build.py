"""The checks in build.py that need no ESP-IDF."""

import importlib.util
import struct
import sys
from pathlib import Path

import pytest
from bundles import table

LAYOUTS = ("4mb", "8mb", "16mb")


@pytest.fixture(scope="module")
def build():
    saved = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec = importlib.util.spec_from_file_location("firmware_build", Path(__file__).resolve().parents[2] / "build.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = saved
    return module


def entry(offset=0x400000, name=b"more"):
    return struct.pack("<2sBBII16sI", b"\xaa\x50", 1, 0x41, offset, 0x1000, name, 0)


def test_the_real_tables_pass(build):
    build.check_tables({name: table(name) for name in LAYOUTS})


@pytest.mark.parametrize("layout", LAYOUTS)
def test_an_entry_after_log_is_refused(build, layout):
    tables = {name: table(name) for name in LAYOUTS}
    t = tables[layout]
    for bad in (t[:224] + entry() + t[224:-32],  # between log and the MD5 row
                t[:256] + entry() + t[288:],  # after the MD5 row
                t[:224] + entry() + t[256:],  # instead of it
                t[:224]):
        with pytest.raises(SystemExit, match=f"{layout} table"):
            build.check_tables({**tables, layout: bad})


@pytest.mark.parametrize("at", [192, 195, 196, 201])  # magic, subtype, offset, size of log
def test_another_log_partition_is_refused(build, at):
    bad = bytearray(table("8mb"))
    bad[at] ^= 1
    with pytest.raises(SystemExit, match="Unexpected log partition in the 8mb table"):
        build.check_tables({"4mb": table(), "8mb": bytes(bad)})


@pytest.mark.parametrize("at", [0, 5, 100, 191])
def test_a_table_that_differs_before_log_is_refused(build, at):
    bad = bytearray(table("16mb"))
    bad[at] ^= 1
    with pytest.raises(SystemExit, match="differs before the log"):
        build.check_tables({"4mb": table(), "16mb": bytes(bad)})


@pytest.mark.parametrize("line, refused", [
    ("# CONFIG_SPI_FLASH_SIZE_OVERRIDE is not set", False), ("CONFIG_SPI_FLASH_SIZE_OVERRIDE=y", True)])
def test_the_flash_size_override_must_be_off(build, tmp_path, line, refused):
    """One app serves every layout because the flash size comes from the bootloader's header."""
    defaults = (build.ROOT / "sdkconfig.defaults").read_text()
    others = "".join(f"{d}\n" for d in defaults.splitlines() if "FLASH_SIZE_OVERRIDE" not in d)
    sdkconfig = tmp_path / "sdkconfig"
    sdkconfig.write_text(others + line + "\n")
    if refused:
        with pytest.raises(SystemExit, match="CONFIG_SPI_FLASH_SIZE_OVERRIDE=n did not take effect"):
            build.check_config(defaults, sdkconfig)
    else:
        build.check_config(defaults, sdkconfig)


def sector(*blocks):
    return b"".join(blocks).ljust(4096, b"\xff")


BLOCK = b"\xe7\x02" + bytes(1214)


def test_one_rsa_block_passes(build):
    build.check_signature_v2(bytes(4096) + sector(BLOCK))


@pytest.mark.parametrize("image", [
    bytes(8192), bytes(4000) + sector(BLOCK), bytes(4096) + sector(BLOCK)[:-1],
    bytes(4096) + sector(b"\xe7\x03" + BLOCK[2:]), bytes(4096) + sector(b"\xe6" + BLOCK[1:]), b"",
], ids=["unsigned", "unaligned", "short", "ecdsa", "magic", "empty"])
def test_an_app_without_an_rsa_sector_is_refused(build, image):
    with pytest.raises(SystemExit, match="no RSA signature sector"):
        build.check_signature_v2(image)


@pytest.mark.parametrize("image", [sector(BLOCK, BLOCK), sector(BLOCK)[:-1] + b"\x00"], ids=["second", "trailing"])
def test_more_than_one_block_is_refused(build, image):
    with pytest.raises(SystemExit, match="more than one"):
        build.check_signature_v2(bytes(4096) + image)
