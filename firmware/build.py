"""The steps behind build.sh and build.ps1. Runs with ESP-IDF's Python, in the
Docker image or natively. Only `keygen`, `pubkey` and `sign` see the private key."""

import argparse
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path

IDF_VERSION = "5.5.1"
SLOT_SIZE = 0x180000
SECTOR = 4096
TABLE_OFFSET = 0x8000
OTADATA_OFFSET = 0xF000
APP_OFFSET = 0x20000
LOG_OFFSET = 0x320000
LOG_SIZES = {"4mb": 0xE0000, "8mb": 0x4E0000, "16mb": 0xCE0000}
EXTRA_LAYOUTS = ("8mb", "16mb")  # the 4mb table comes from the ESP-IDF build
BOOTLOADER_OFFSETS = {"esp32": 0x1000, "esp32s3": 0x0}
APP = "shedwatch-esp32.bin"
NAMES = {
    "bootloader/bootloader.bin": "bootloader.bin",
    "partition_table/partition-table.bin": "partition-table.bin",
    "ota_data_initial.bin": "ota_data_initial.bin",
    APP: APP,
}

ROOT = Path(__file__).resolve().parent
# The classic's is compiled in, so its path is in sdkconfig.defaults.esp32 too.
PUBLIC_KEYS = {
    "esp32": ROOT / "build-key" / "public.bin",
    "esp32s3": ROOT / "build-key" / "public-esp32s3.pem",
}
# Signature version and scheme: ECDSA (V1) on the classic, RSA (V2) on the S3.
SIGNING = {"esp32": ("1", "ecdsa256"), "esp32s3": ("2", "rsa3072")}


def run(*args):
    subprocess.run([sys.executable, *map(str, args)], cwd=ROOT, check=True)


def espsecure(*args):
    run("-m", "espsecure", *args)


def check_idf():
    text = (Path(os.environ["IDF_PATH"]) / "tools/cmake/version.cmake").read_text()
    found = ".".join(re.findall(r"set\(IDF_VERSION_(?:MAJOR|MINOR|PATCH) (\d+)\)", text))
    if found != IDF_VERSION:
        sys.exit(f"ESP-IDF {IDF_VERSION} is required, but IDF_PATH has {found}.")


def keygen(args):
    os.umask(0o077)
    espsecure("generate_signing_key", "--version", args.sig_version, "--scheme", args.scheme, args.key)


def pubkey(args):
    if args.dist_dir.exists():  # a failed build must not leave an old image here
        shutil.rmtree(args.dist_dir)
    args.public_key.parent.mkdir(exist_ok=True)
    args.public_key.unlink(missing_ok=True)
    espsecure("extract_public_key", "--version", args.sig_version, "--keyfile", args.key, args.public_key)


def check_config(wanted, sdkconfig):
    """Kconfig drops unknown or unmet options with only a warning."""
    actual = set(sdkconfig.read_text().splitlines())
    for line in wanted.splitlines():
        name, _, value = line.partition("=")
        if not name.startswith("CONFIG_"):
            continue
        ok = f"{name}=y" not in actual if value == "n" else line in actual
        if not ok:
            sys.exit(f"{line} did not take effect in {sdkconfig}.")


def build(args):
    check_idf()
    args.build_dir.mkdir(exist_ok=True)
    image = f"CONFIG_SW_TEST_IMAGE_{args.test_image}=y\n"
    extra = args.build_dir / "test-image.defaults"
    extra.write_text(image)
    defaults = [ROOT / "sdkconfig.defaults", ROOT / f"sdkconfig.defaults.{args.chip}"]
    sdkconfig = args.build_dir / "sdkconfig"
    sdkconfig.unlink(missing_ok=True)  # otherwise changed defaults are ignored
    run(
        Path(os.environ["IDF_PATH"]) / "tools/idf.py",
        "-B", args.build_dir,
        "-D", f"SW_GIT={args.git}",
        "-D", f"SDKCONFIG={sdkconfig.as_posix()}",
        "-D", "SDKCONFIG_DEFAULTS=" + ";".join(d.as_posix() for d in [*defaults, extra]),
        "build",
    )
    check_config("".join(d.read_text() for d in defaults) + image, sdkconfig)
    for layout in EXTRA_LAYOUTS:
        run(
            Path(os.environ["IDF_PATH"]) / "components/partition_table/gen_esp32part.py",
            "--quiet", "--offset", hex(TABLE_OFFSET),
            "--primary-bootloader-offset", hex(BOOTLOADER_OFFSETS[args.chip]),
            "--flash-size", layout.upper(),
            ROOT / f"partitions-{layout}.csv", args.build_dir / table_name(layout),
        )


def app_description(image):
    """Project, version and ELF SHA-256 from the app descriptor."""
    magic, version, project, elf_sha = struct.unpack_from("<I12x32s32s64x32s", image, 32)
    if magic != 0xABCD5432:
        sys.exit("The app has no descriptor.")
    text = lambda b: b.split(b"\0")[0].decode()
    return text(project), text(version), elf_sha.hex()


def table_name(layout):
    return f"partition-table-{layout}.bin"


def check_tables(tables):
    """The layouts may differ in nothing but the size of `log`, the last partition."""
    common = None
    for layout, data in tables.items():
        entries, log = data[:6 * 32], data[6 * 32:7 * 32]
        if log[:12] != struct.pack("<HBBII", 0x50AA, 1, 0x40, LOG_OFFSET, LOG_SIZES[layout]):
            sys.exit(f"Unexpected log partition in the {layout} table.")
        if data[7 * 32:7 * 32 + 2] != b"\xeb\xeb" or data[8 * 32:].strip(b"\xff"):  # the MD5 row, then nothing
            sys.exit(f"Unexpected entry after the log partition in the {layout} table.")
        if common not in (None, entries):
            sys.exit(f"The {layout} table differs before the log partition.")
        common = entries


def check_signature_v2(image):
    """One RSA block only: devices trust the key of the first one."""
    sector = image[-SECTOR:]
    if len(image) % SECTOR or sector[:2] != b"\xe7\x02":  # magic, RSA
        sys.exit("The app has no RSA signature sector; is this key RSA-3072?")
    if sector[1216:].strip(b"\xff"):
        sys.exit("The app has more than one signature block.")


def sign(args):
    unsigned = args.build_dir / APP
    signed = args.build_dir / "signed.bin"
    signed.unlink(missing_ok=True)
    espsecure("sign_data", "--version", args.sig_version, "--keyfile", args.key, "--output", signed, unsigned)
    # Against the public key the app was built with, not the one just used.
    espsecure("verify_signature", "--version", args.sig_version, "--keyfile", args.public_key, signed)
    image = signed.read_bytes()
    if args.chip == "esp32s3":
        check_signature_v2(image)
    elif args.public_key.read_bytes() not in image:
        sys.exit("The app doesn't contain the public key.")
    if len(image) > SLOT_SIZE:
        sys.exit(f"The signed app is {len(image)} bytes; a slot holds {SLOT_SIZE}.")

    flash_files = json.loads((args.build_dir / "flasher_args.json").read_text())["flash_files"]
    args.dist_dir.mkdir(exist_ok=True)
    files = []
    for offset, path in sorted(flash_files.items(), key=lambda f: int(f[0], 0)):
        out = args.dist_dir / NAMES[path]
        shutil.copyfile(signed if path == APP else args.build_dir / path, out)
        data = out.read_bytes()
        files.append({
            "name": out.name,
            "offset": int(offset, 0),
            "size": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
        })
    expected = {
        "bootloader.bin": BOOTLOADER_OFFSETS[args.chip],
        "partition-table.bin": TABLE_OFFSET,
        "ota_data_initial.bin": OTADATA_OFFSET,
        APP: APP_OFFSET,
    }
    if {f["name"]: f["offset"] for f in files} != expected:
        sys.exit(f"Unexpected flash files: {sorted(flash_files.items())}")

    tables = {"4mb": (args.dist_dir / "partition-table.bin").read_bytes()}
    layouts = []
    for layout in EXTRA_LAYOUTS:
        data = tables[layout] = (args.build_dir / table_name(layout)).read_bytes()
        (args.dist_dir / table_name(layout)).write_bytes(data)
        layouts.append({
            "layout": layout,
            "name": table_name(layout),
            "size": len(data),
            "sha256": hashlib.sha256(data).hexdigest(),
        })
    check_tables(tables)

    project, version, build_id = app_description(image)
    manifest = {
        "project": project,
        "version": version,
        "build_id": build_id,
        "git": args.git,
        "chip": args.chip,
        "files": files,
        "layouts": layouts,
    }
    (args.dist_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"{args.dist_dir.name}: {project} {version}, app {len(image)} of {SLOT_SIZE} bytes")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("step", choices=["keygen", "pubkey", "build", "sign"])
    parser.add_argument("--chip", choices=list(SIGNING), default="esp32")
    parser.add_argument("--key")
    parser.add_argument("--git", default="unknown")
    parser.add_argument("--test-image", default="NONE")
    args = parser.parse_args()

    choices = re.findall(r"config SW_TEST_IMAGE_(\w+)", (ROOT / "main/Kconfig.projbuild").read_text())
    if not re.fullmatch(r"[0-9a-z-]+", args.git):  # compiled in
        sys.exit(f"Unexpected --git value {args.git!r}.")
    if args.test_image not in choices:
        sys.exit(f"Unknown test image {args.test_image}; choose from {', '.join(choices)}.")
    args.sig_version, args.scheme = SIGNING[args.chip]
    args.public_key = PUBLIC_KEYS[args.chip]
    # Chips and test images never share a directory.
    suffix = "" if args.chip == "esp32" else "-" + args.chip
    suffix += "" if args.test_image == "NONE" else "-" + args.test_image.lower()
    args.build_dir = ROOT / f"build{suffix}"
    args.dist_dir = ROOT / f"dist{suffix}"

    try:
        {"keygen": keygen, "pubkey": pubkey, "build": build, "sign": sign}[args.step](args)
    except subprocess.CalledProcessError as e:
        sys.exit(e.returncode)


if __name__ == "__main__":
    main()
