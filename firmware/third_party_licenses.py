"""Writes THIRD-PARTY-LICENSES.txt: the licences of the third-party code linked into the firmware.

Run it after Docker builds for both chips, in the same image (see keys/README.md). It needs no network. It reads the
link maps in build/ and build-esp32s3/ and the sources and licence files in the image, so the same inputs give the
same file. It stops if an archive it doesn't know is linked. NOTICE is written by hand."""

import json
import re
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent
COMPONENTS = Path("/opt/esp/idf/components")
TOOLCHAIN = Path("/opt/esp/tools/xtensa-esp-elf")
BUILDS = ("build", "build-esp32s3")
# ESP-IDF's own (Apache-2.0), Shedwatch's own, and those with a section below. Others stop the run.
APACHE = set("""app_update bootloader_support cxx efuse esp_app_format esp_bootloader_format esp_coex esp_common
    esp_driver_gpio esp_driver_uart esp_driver_usb_serial_jtag esp_event esp_hw_support esp_http_server esp_mm
    esp_partition esp_phy esp_ringbuf
    esp_rom esp_security esp_system esp_timer esp_vfs_console esp_wifi hal log newlib nvs_flash pthread soc spi_flash
    vfs espnow mesh net80211 phy pp rtc core""".split())
HANDLED = {"c", "gcc", "stdc++", "freertos", "heap", "http_parser", "lwip", "mbedcrypto", "mbedtls", "mbedx509", "esp_netif",
           "wpa_supplicant", "xtensa", "xt_hal", "main"}

BSD2 = """\
Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.
"""
BSD3 = BSD2 + """
3. Neither the name of the copyright holder nor the names of its contributors
   may be used to endorse or promote products derived from this software
   without specific prior written permission.
"""
DISCLAIMER = """
THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
"""


def read(path):
    return Path(path).read_text(encoding="utf-8", errors="replace")


def one(pattern, root=TOOLCHAIN):
    found = sorted(root.glob(pattern))
    if len(found) != 1:
        sys.exit(f"Expected one {pattern}, found {len(found)}.")
    return found[0]


def linked(build):
    """(archive, object) pairs that put something into the app or bootloader."""
    pairs = set()
    for name in ("shedwatch-esp32.map", "bootloader/bootloader.map"):
        path = ROOT / build / name
        if not path.is_file():
            sys.exit(f"{path} is missing. Build both chips first.")
        text = read(path)
        text = text[text.index("Linker script and memory map"):]
        for address, size, path, obj in re.findall(r"\s(0x[0-9a-f]+)\s+(0x[0-9a-f]+)\s+(\S+\.a)\(([^)]*)\)", text):
            # Below that is debug information, not in the image. The classic's memory starts at 0x3F400000, the S3's here.
            if int(address, 16) >= 0x3C000000 and int(size, 16):
                pairs.add((re.sub(r".*/lib(.*)\.a", r"\1", path), obj))
    return pairs


def sources(build, pairs):
    """Their source files, for those built from source."""
    by_object = defaultdict(set)
    for part in ("", "bootloader/"):
        for c in json.loads(read(ROOT / build / (part + "compile_commands.json"))):
            by_object[c["file"].split("/")[-1] + ".obj"].add(c["file"])
    files = set()
    for lib, obj in pairs:
        component = {"mbedcrypto": "mbedtls", "mbedx509": "mbedtls"}.get(lib, lib)
        files |= {f for f in by_object[obj] if f.startswith(f"{COMPONENTS}/{component}/")}
    return files


def header(path):
    text = read(path)
    m = re.search(r"/\*.*?\*/", text, re.DOTALL)
    if not m or "opyright" not in m.group(0):
        m = re.match(r"(//.*\n|\n)+", text)
    if not m or "opyright" not in m.group(0):
        sys.exit(f"{path} has no copyright header.")
    return m.group(0)


def main():
    pairs = {build: linked(build) for build in BUILDS}
    unknown = sorted({lib for found in pairs.values() for lib, _ in found} - APACHE - HANDLED)
    if unknown:
        sys.exit(f"Unknown archives are linked: {', '.join(unknown)}. Check their licences and add them here.")
    files = sorted(set().union(*(sources(build, found) for build, found in pairs.items())))
    of = lambda component: [f for f in files if f.startswith(f"{COMPONENTS}/{component}/")]
    out = ["Third-party code in the released ESP32 firmware (bootloader and app,\n"
           "classic ESP32 and ESP32-S3)\n\n"
           "Generated by third_party_licenses.py from the licence files and file headers in\n"
           "the espressif/idf:v5.5.1 image. See NOTICE in the Shedwatch repository.\n"]

    def section(title, body):
        line = "=" * 78
        out.append(f"{line}\n{title}\n{line}\n\n" + body.strip("\n") + "\n")

    section("ESP-IDF, including its Wi-Fi and PHY libraries, and Mbed TLS (used under\nApache-2.0). Copyright "
            "Espressif Systems; Mbed TLS: The Mbed TLS Contributors.", read(COMPONENTS.parent / "LICENSE"))
    section("FreeRTOS", read(COMPONENTS / "freertos/FreeRTOS-Kernel/LICENSE.md"))
    section("lwIP", read(COMPONENTS / "lwip/lwip/COPYING"))
    seen = set()
    for f in of("lwip"):
        text = read(f)
        if "SPDX-License-Identifier: Apache" in text[:2000]:
            continue
        for comment in re.findall(r"/\*.*?\*/", text[:9000], re.DOTALL):
            key = re.sub(r"\W+", " ", re.sub(r"^.*?(?=Copyright)", "", comment, flags=re.DOTALL))
            if "opyright" in comment and key not in seen:
                seen.add(key)
                section("lwIP: " + f.split("/")[-1], comment)
    text, end = read(COMPONENTS / "wpa_supplicant/README"), "POSSIBILITY OF SUCH DAMAGE."
    section("wpa_supplicant", text[:text.index(end) + len(end)])
    lines = {line.strip(" */") for f in of("wpa_supplicant") for line in read(f)[:3000].split("\n")
             if re.search(r"Copyright.*\(c\)", line, re.IGNORECASE)}
    section("wpa_supplicant: copyright lines in the linked files", "\n".join(sorted(lines)))
    for f in of("wpa_supplicant"):
        if "CC0-1.0" in read(f)[:2000]:
            section(f"{f.split('/')[-1]} (CC0-1.0, text below)", header(f))
    section("CC0-1.0", read("/usr/share/common-licenses/CC0-1.0"))
    section("Newlib (C library)", read(COMPONENTS / "newlib/COPYING.NEWLIB"))
    section("HTTP parser", read(COMPONENTS / "http_parser/LICENSE.txt"))
    section("TLSF allocator (BSD-3-Clause, text below)", header(COMPONENTS / "heap/tlsf/tlsf.c"))
    for f in of("esp_netif"):
        if "BSD-3-Clause" in read(f)[:2000]:
            section(f"ESP-NETIF: {f.split('/')[-1]} (BSD-3-Clause, text below)", header(f))
    section("BSD-3-Clause, the licence named above for TLSF and ESP-NETIF", BSD3 + DISCLAIMER)
    for f in of("esp_system"):
        if f.endswith("/ubsan.c"):
            section("UBSAN runtime", header(f))
    for f in of("xtensa"):
        if "Apache" not in read(f)[:600]:
            section("Xtensa: " + f.split("/")[-1], header(f))
    section("Xtensa HAL library", re.search(r"Copyright \(c\) 1999.*?\*/", read(COMPONENTS / "xtensa/include/xtensa/hal.h"),
                                            re.DOTALL).group(0))
    section("FreeBSD net80211 (in the Wi-Fi library)\nCopyright (c) 2004-2008 Sam Leffler, Errno Consulting",
            BSD2 + DISCLAIMER)
    gcc = one("*/xtensa-esp-elf/share/licenses/gcc/COPYING.RUNTIME")
    section("libgcc and libstdc++: GCC Runtime Library Exception", read(gcc))
    section("libgcc and libstdc++: GNU General Public License, version 3", read(gcc.parent / "COPYING3"))

    text = "\n".join(out)
    text = "\n".join(line.rstrip().replace("\t", "    ").replace("\f", "") for line in text.split("\n"))
    (ROOT / "THIRD-PARTY-LICENSES.txt").write_text(text.rstrip("\n") + "\n", encoding="utf-8", newline="\n")
    print(f"THIRD-PARTY-LICENSES.txt: {len(out) - 1} sections, {len(files)} linked source files")


if __name__ == "__main__":
    main()
