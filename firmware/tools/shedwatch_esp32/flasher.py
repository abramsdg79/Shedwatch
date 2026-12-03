"""Runs esptool as a separate process.

esptool is GPL-2.0-or-later. It's a dependency that the user installs (pip does,
for this tool), never bundled or copied, and it is only ever run through its
command line, with an argument list and no shell."""

import importlib.util
import os
import re
import subprocess
import sys
import tempfile

MIN_FLASH = 4 * 1024 * 1024
_CHIP = re.compile(r"Chip type:\s*(ESP\S+)")
_FLASH = re.compile(r"Detected flash size:\s*(\d+)\s*(KB|MB|GB)", re.IGNORECASE)
_OTHER_FAMILY = re.compile(r"ESP32-[SCHPE]\d")  # S2, S3, C3, C6, H2, P4 ... are not the classic ESP32
_S3 = re.compile(r"ESP32-S3(?![0-9A-Za-z])")  # not the S31
_FLASH_TYPE = re.compile(r"Flash type set in eFuse:\s*(\w+)")
_UNITS = {"KB": 1024, "MB": 1024 * 1024, "GB": 1024 * 1024 * 1024}


class Esptool:
    def available(self):
        return importlib.util.find_spec("esptool") is not None

    def run(self, args, capture=True):
        """(exit code, output). Without capture the output goes straight to the terminal.

        esptool reads configuration files and imports modules from its working
        folder, so it runs from a private empty folder, with Python's environment
        variables ignored (-E) and ESPTOOL_* variables removed. Callers pass absolute paths."""
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("ESPTOOL_")}
        cmd = [sys.executable, "-E", "-m", "esptool", *map(str, args)]
        with tempfile.TemporaryDirectory(prefix="shedwatch-esptool-") as cwd:
            if capture:
                p = subprocess.run(
                    cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                    text=True, encoding="utf-8", errors="replace", cwd=cwd, env=env,
                )
                return p.returncode, p.stdout
            p = subprocess.run(cmd, stdin=subprocess.DEVNULL, cwd=cwd, env=env)
            return p.returncode, ""


def parse_chip(text):
    m = _CHIP.search(text)
    return m.group(1) if m else None


def is_classic_esp32(chip):
    return bool(chip) and chip.startswith("ESP32") and not _OTHER_FAMILY.match(chip)


def chip_name(text):
    """The chip in esptool's output, if it's one that is supported."""
    chip = parse_chip(text)
    if is_classic_esp32(chip):
        return "esp32"
    return "esp32s3" if chip and _S3.match(chip) else None


def flash_type(text):
    """"quad" or "octal"; None if esptool doesn't show it (it doesn't for the classic ESP32)."""
    m = _FLASH_TYPE.search(text)
    return m.group(1) if m else None


def is_octal(text):
    return flash_type(text) == "octal"


def parse_flash_bytes(text):
    m = _FLASH.search(text)
    return int(m.group(1)) * _UNITS[m.group(2).upper()] if m else None
