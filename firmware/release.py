"""The steps behind release.sh and release.ps1: checks that this commit may be
released, builds and signs it with build.sh or build.ps1, checks the result and
writes dist-release/shedwatch-esp32-<version>.zip.

It only prints the command that publishes. It makes no network calls and never
creates, copies or prints a private key. Needs Python 3.10 or later, git, Docker
(or ESP-IDF, see build.sh) and the `cryptography` package, which the flash tool's
esptool installs."""

import argparse
import hashlib
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import zipfile
from pathlib import Path

try:
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.hazmat.primitives.asymmetric.utils import encode_dss_signature
except ImportError:
    sys.exit("The Python package `cryptography` is missing. Install the flash tool: "
             "python -m pip install ./firmware/tools")

ROOT = Path(os.path.abspath(__file__)).parent  # not resolved: see check_folder
sys.path.insert(0, str(ROOT / "tools"))
sys.dont_write_bytecode = True  # nothing new in the tree that was checked

from shedwatch_esp32 import bundle  # noqa: E402

PROJECT = "shedwatch-esp32"
APP = bundle.APP
FILES = (bundle.MANIFEST, *bundle.REQUIRED)
PUBLIC_KEY = "keys/release_public.pem"
CLEANED = ("build", "dist", "dist-release")
# What builds and tests leave in firmware/. None of it is read by a build: `build` and `dist` are deleted first,
# and build-key is written anew. Everything else that Git ignores there might be.
OUTPUTS = re.compile(
    r"(build|dist)(-[a-z0-9_]+)?/.*"
    r"|(.*/)?__pycache__/[^/]+\.pyc"
    r"|tools/(build|\.pytest_cache|shedwatch_esp32\.egg-info)/.*",
    re.DOTALL,
)
SIGNATURE_LEN = 68  # ECDSA v1: a zero version word, r, s


class Refused(Exception):
    pass


# ---- git ----

def git(root, *args):
    # GIT_DIR and the like could point at another repository
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
    p = subprocess.run(["git", "-C", str(root), *args], env=env, text=True, encoding="utf-8", errors="replace",
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, stdin=subprocess.DEVNULL)
    if p.returncode:
        raise Refused(f"git {args[0]} failed: {p.stderr.strip()}")
    return p.stdout.rstrip("\n")


def read_version(root):
    version = (root / "version.txt").read_text(encoding="utf-8").strip()
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise Refused(f"version.txt holds {version!r}, not a version such as 0.1.0.")
    return version


def check_tree(root):
    """(version, git label). The label is the one the build scripts use."""
    dirty = git(root, "status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none")
    if dirty:
        raise Refused("The working tree isn't clean; commit or remove these first:\n" + dirty)
    # Such a file can differ from the commit without `git status` showing it.
    hidden = [line[2:] for line in git(root, "ls-files", "-v", ":/").splitlines() if line[:1].islower() or line[:1] == "S"]
    if hidden:
        raise Refused("Git is told to ignore changes to: " + ", ".join(hidden))
    version = read_version(root)
    wanted = f"v{version}"
    tags = git(root, "tag", "--points-at", "HEAD").splitlines()
    if not tags:
        raise Refused(f"HEAD has no tag. version.txt says {version}, so tag this commit {wanted}.")
    if wanted not in tags:
        raise Refused(f"HEAD is tagged {', '.join(tags)}, but version.txt says {version}, so the tag must be {wanted}.")
    return version, git(root, "describe", "--always", "--dirty", "--abbrev=7", "--exclude", "*")


def check_ignored(root):
    """Git ignores some files, for more reasons than .gitignore, and so doesn't count them as changes."""
    out = git(root, "ls-files", "--others", "--ignored", "--exclude-standard", "-z", ".")
    odd = [name for name in out.split("\0") if name and not OUTPUTS.fullmatch(name)]
    if odd:
        raise Refused("Git ignores these files in the firmware folder, but a build might use them. Delete or move them:\n"
                      + "\n".join(odd))


# ---- keys ----

def raw_point(public):
    n = public.public_numbers()
    return n.x.to_bytes(32, "big") + n.y.to_bytes(32, "big")


def need_p256(key, what):
    if not isinstance(getattr(key, "curve", None), ec.SECP256R1):
        raise Refused(f"{what} isn't an ECDSA P-256 key.")
    return key


def load_public(root):
    try:
        data = (root / PUBLIC_KEY).read_bytes()
    except OSError:
        raise Refused(f"firmware/{PUBLIC_KEY} is missing. See firmware/keys/README.md.") from None
    try:
        key = serialization.load_pem_public_key(data)
    except Exception:
        raise Refused(f"firmware/{PUBLIC_KEY} isn't a PEM public key.") from None
    return need_p256(key, f"firmware/{PUBLIC_KEY}")


def load_private(root, path):
    """Its public half. The private key itself isn't kept."""
    if not path.is_file():
        raise Refused("There is no file at the --key path. This script never creates a key; "
                      "see firmware/keys/README.md.")
    top = Path(git(root, "rev-parse", "--show-toplevel")).resolve()
    if path.resolve().is_relative_to(top):
        raise Refused("The private key is inside the repository folder. Move it somewhere else.")
    try:
        key = serialization.load_pem_private_key(path.read_bytes(), password=None)
    except Exception:  # no details: they could quote the file
        raise Refused("The --key file isn't an unencrypted PEM private key.") from None
    return need_p256(key, "The --key file").public_key()


def check_key(root, key):
    public = load_public(root)
    if raw_point(load_private(root, key)) != raw_point(public):
        raise Refused(f"The private key doesn't belong to firmware/{PUBLIC_KEY}. Devices with release firmware would "
                      "refuse this build.")
    return public


def write_public(root, key):
    out = root / PUBLIC_KEY
    public = load_private(root, key)
    try:
        f = open(out, "xb")
    except FileExistsError:
        raise Refused(f"firmware/{PUBLIC_KEY} already exists. Replacing it would lock out devices that run release "
                      "firmware; see firmware/keys/README.md.") from None
    with f:
        f.write(public.public_bytes(serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo))
    print(f"Wrote firmware/{PUBLIC_KEY}. Commit it; keep the private key out of the repository.")


# ---- build and check ----

def run_build(root, key):
    if os.name == "nt":
        cmd = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(root / "build.ps1")]
    else:
        cmd = ["bash", str(root / "build.sh")]
    if subprocess.run([*cmd, "--key", str(key)]).returncode:
        raise Refused("The build failed.")


def is_link(path):
    """A symlink or, on Windows, a junction or any other reparse point. False if there is nothing there."""
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return False
    return stat.S_ISLNK(st.st_mode) or bool(getattr(st, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


def check_folder(root, name):
    """firmware/<name>, if it's safe to delete: in this repository, with no link on the way to it. It is never
    resolved, as that would follow a link."""
    folder = root / name
    for path in (root, folder):
        if is_link(path):
            raise Refused(f"{path} is a link. Remove it and try again.")
    top = os.path.realpath(git(root, "rev-parse", "--show-toplevel"))
    expected = os.path.join(top, "firmware", name)
    if os.path.normcase(os.path.realpath(folder)) != os.path.normcase(expected):
        raise Refused(f"{root} isn't this repository's firmware folder.")
    if folder.exists() and not folder.is_dir():
        raise Refused(f"{folder} isn't a folder. Remove it and try again.")
    return folder


def clean(root, name):
    folder = check_folder(root, name)
    if not folder.exists():
        return
    path = os.path.abspath(folder)
    if os.name == "nt":  # or the paths of build files can be too long to delete
        path = "\\\\?\\UNC" + path[1:] if path.startswith("\\\\") else "\\\\?\\" + path
    try:
        shutil.rmtree(path)  # removes links inside, without following them
    except OSError as e:
        raise Refused(f"Can't delete {folder}: {e.strerror}. Delete it by hand and try again.") from None


def verify_signature(image, public):
    body, block = image[:-SIGNATURE_LEN], image[-SIGNATURE_LEN:]
    try:
        if len(block) != SIGNATURE_LEN or block[:4] != bytes(4):
            raise InvalidSignature
        r, s = int.from_bytes(block[4:36], "big"), int.from_bytes(block[36:], "big")
        public.verify(encode_dss_signature(r, s), body, ec.ECDSA(hashes.SHA256()))
    except InvalidSignature:
        raise Refused(f"The app's signature doesn't verify against firmware/{PUBLIC_KEY}.") from None
    # What a device checks its next update against
    if raw_point(public) not in body:
        raise Refused(f"The app doesn't contain the key in firmware/{PUBLIC_KEY}.")


def describe_app(image):
    """Project, version and build ID, from the app descriptor."""
    if len(image) < 208:
        raise Refused("The app has no descriptor.")
    magic, version, project, elf_sha = struct.unpack_from("<I12x32s32s64x32s", image, 32)
    if magic != 0xABCD5432:
        raise Refused("The app has no descriptor.")
    text = lambda b: b.split(b"\0")[0].decode("ascii", "replace")
    return text(project), text(version), elf_sha.hex()


def check_bundle(path, public, version, label):
    """The checks the flash tool makes, and that this is the build of this commit."""
    try:
        b = bundle.load(path)
    except bundle.BundleError as e:
        raise Refused(f"{path.name}: {e}") from None
    if (b.project, b.version) != (PROJECT, version):
        raise Refused(f"{path.name} holds {b.project} {b.version}, not {PROJECT} {version}.")
    if b.git != label:
        raise Refused(f"{path.name} was built from git {b.git}, but HEAD is {label}.")
    image = next(f.data for f in b.files if f.name == APP)
    if describe_app(image) != (b.project, b.version, b.build_id):
        raise Refused(f"{path.name}: the app isn't the one its manifest describes.")
    verify_signature(image, public)
    return b


def write_zip(dist, out):
    names = sorted(p.name for p in dist.iterdir())
    if names != sorted(FILES):
        raise Refused(f"{dist.name} must hold exactly {', '.join(sorted(FILES))}; it holds {', '.join(names)}.")
    with zipfile.ZipFile(out, "x", zipfile.ZIP_DEFLATED) as z:
        for name in FILES:
            info = zipfile.ZipInfo(name)  # a fixed date, so equal files give an equal ZIP
            info.create_system = 3
            info.external_attr = (stat.S_IFREG | 0o644) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            z.writestr(info, (dist / name).read_bytes())


def check_zip(path, public, version, label):
    with zipfile.ZipFile(path) as z:
        names = z.namelist()
    if sorted(names) != sorted(FILES):
        raise Refused(f"{path.name} must hold exactly {', '.join(sorted(FILES))}; it holds {', '.join(names)}.")
    return check_bundle(path, public, version, label)


def quote(text):
    """For a POSIX shell or, on Windows, PowerShell (which also takes curly quotes as quotes)."""
    text = str(text)
    if os.name == "nt":
        text = re.sub("(['\u2018\u2019\u201a\u201b])", r"\1\1", text)
    else:
        text = text.replace("'", "'\\''")
    return f"'{text}'"


def publish_command(root, version, out):
    # No empty argument: Windows PowerShell drops it
    return " ".join([
        "gh release create", f"v{version}", *map(quote, (out, root.parent / "NOTICE", root / "THIRD-PARTY-LICENSES.txt")),
        "--verify-tag", "--title", quote(f"ESP32 firmware {version}"),
        "--notes", quote("Firmware for classic ESP32 boards. See docs/esp32.md."),
    ])


def release(root, key, build=run_build):
    for name in CLEANED:  # all of them, before anything is deleted
        check_folder(root, name)
    version, label = check_tree(root)
    public = check_key(root, key)
    check_ignored(root)

    # Nothing from an earlier build may end up in a release.
    for name in CLEANED:
        clean(root, name)
    dist, out_dir = root / "dist", root / "dist-release"
    build(root, key)

    if check_tree(root) != (version, label):
        raise Refused("HEAD changed during the build.")
    check_ignored(root)
    if not dist.is_dir():
        raise Refused("The build left no dist folder.")
    out_dir.mkdir()
    part = out_dir / "unchecked.zip"
    try:
        write_zip(dist, part)
        b = check_zip(part, public, version, label)
    except BaseException:
        part.unlink(missing_ok=True)
        raise
    out = out_dir / f"{PROJECT}-{version}.zip"
    part.rename(out)

    print(f"\nWrote {out}")
    print(f"build {b.build_id}, git {label}")
    print(f"ZIP SHA-256 {hashlib.sha256(out.read_bytes()).hexdigest()}")
    print("\nNothing has been published. To publish, push the tag, then run this from inside the repository:\n")
    print(publish_command(root, version, out))
    return out


def main(argv=None):
    p = argparse.ArgumentParser(prog="release", allow_abbrev=False, description="Build a firmware release.")
    p.add_argument("--key", required=True, type=Path, help="the private release key, outside the repository")
    p.add_argument("--write-public-key", action="store_true",
                   help=f"only write firmware/{PUBLIC_KEY} from the private key, if it doesn't exist")
    args = p.parse_args(argv)
    key = Path(os.path.abspath(args.key.expanduser()))
    try:
        write_public(ROOT, key) if args.write_public_key else release(ROOT, key)
    except Refused as e:
        sys.exit(f"Refused: {e}")


if __name__ == "__main__":
    main()
