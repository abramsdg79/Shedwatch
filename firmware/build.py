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
APP = "shedwatch-esp32.bin"
NAMES = {
    "bootloader/bootloader.bin": "bootloader.bin",
    "partition_table/partition-table.bin": "partition-table.bin",
    "ota_data_initial.bin": "ota_data_initial.bin",
    APP: APP,
}

ROOT = Path(__file__).resolve().parent
PUBLIC_KEY = ROOT / "build-key" / "public.bin"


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
    espsecure("generate_signing_key", "--version", "1", "--scheme", "ecdsa256", args.key)


def pubkey(args):
    if args.dist_dir.exists():  # a failed build must not leave an old image here
        shutil.rmtree(args.dist_dir)
    PUBLIC_KEY.parent.mkdir(exist_ok=True)
    PUBLIC_KEY.unlink(missing_ok=True)
    espsecure("extract_public_key", "--version", "1", "--keyfile", args.key, PUBLIC_KEY)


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
    defaults = ROOT / "sdkconfig.defaults"
    sdkconfig = args.build_dir / "sdkconfig"
    sdkconfig.unlink(missing_ok=True)  # otherwise changed defaults are ignored
    run(
        Path(os.environ["IDF_PATH"]) / "tools/idf.py",
        "-B", args.build_dir,
        "-D", f"SW_GIT={args.git}",
        "-D", f"SDKCONFIG={sdkconfig.as_posix()}",
        "-D", f"SDKCONFIG_DEFAULTS={defaults.as_posix()};{extra.as_posix()}",
        "build",
    )
    check_config(defaults.read_text() + image, sdkconfig)


def app_description(image):
    """Project, version and ELF SHA-256 from the app descriptor."""
    magic, version, project, elf_sha = struct.unpack_from("<I12x32s32s64x32s", image, 32)
    if magic != 0xABCD5432:
        sys.exit("The app has no descriptor.")
    text = lambda b: b.split(b"\0")[0].decode()
    return text(project), text(version), elf_sha.hex()


def sign(args):
    unsigned = args.build_dir / APP
    signed = args.build_dir / "signed.bin"
    signed.unlink(missing_ok=True)
    espsecure("sign_data", "--version", "1", "--keyfile", args.key, "--output", signed, unsigned)
    # Against the public key the app was built with, not the one just used.
    espsecure("verify_signature", "--version", "1", "--keyfile", PUBLIC_KEY, signed)
    image = signed.read_bytes()
    if PUBLIC_KEY.read_bytes() not in image:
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
    if {f["name"] for f in files} != set(NAMES.values()):
        sys.exit(f"Unexpected flash files: {sorted(flash_files.values())}")

    project, version, build_id = app_description(image)
    manifest = {
        "project": project,
        "version": version,
        "build_id": build_id,
        "git": args.git,
        "chip": "esp32",
        "files": files,
    }
    (args.dist_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"{args.dist_dir.name}: {project} {version}, app {len(image)} of {SLOT_SIZE} bytes")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("step", choices=["keygen", "pubkey", "build", "sign"])
    parser.add_argument("--key")
    parser.add_argument("--git", default="unknown")
    parser.add_argument("--test-image", default="NONE")
    args = parser.parse_args()

    choices = re.findall(r"config SW_TEST_IMAGE_(\w+)", (ROOT / "main/Kconfig.projbuild").read_text())
    if not re.fullmatch(r"[0-9a-z-]+", args.git):  # compiled in
        sys.exit(f"Unexpected --git value {args.git!r}.")
    if args.test_image not in choices:
        sys.exit(f"Unknown test image {args.test_image}; choose from {', '.join(choices)}.")
    # Test images never share a directory with normal firmware.
    suffix = "" if args.test_image == "NONE" else "-" + args.test_image.lower()
    args.build_dir = ROOT / f"build{suffix}"
    args.dist_dir = ROOT / f"dist{suffix}"

    try:
        {"keygen": keygen, "pubkey": pubkey, "build": build, "sign": sign}[args.step](args)
    except subprocess.CalledProcessError as e:
        sys.exit(e.returncode)


if __name__ == "__main__":
    main()
