"""release.py, with throwaway keys and Git repositories in temporary folders."""

import functools
import hashlib
import importlib.util
import json
import os
import shutil
import struct
import subprocess
import sys
import zipfile
import zlib
from pathlib import Path

import pytest
from bundles import table
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, padding, rsa
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature

FIRMWARE = Path(__file__).resolve().parents[2]
VERSION = "1.2.3"
FILES = {"manifest.json", "bootloader.bin", "partition-table.bin", "partition-table-8mb.bin", "partition-table-16mb.bin",
         "ota_data_initial.bin", "shedwatch-esp32.bin"}
DISTS = {"esp32": "dist", "esp32s3": "dist-esp32s3"}


@pytest.fixture(scope="module")
def rel():
    saved = sys.dont_write_bytecode
    sys.dont_write_bytecode = True
    try:
        spec = importlib.util.spec_from_file_location("release", FIRMWARE / "release.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = saved
    return module


def new_key():
    return ec.generate_private_key(ec.SECP256R1())


def new_rsa(bits=3072, e=65537):
    return rsa.generate_private_key(e, bits)


@functools.lru_cache
def rsa_key(number):
    """Throwaway RSA-3072 keys; making one is slow, so tests share them."""
    return new_rsa()


def sign_v2(body, key):
    """The signature sector espsecure appends to an image padded to 4096 bytes."""
    digest = hashlib.sha256(body).digest()
    numbers = key.public_key().public_numbers()
    n = numbers.n
    size = key.key_size // 8
    sig = key.sign(body, padding.PSS(padding.MGF1(hashes.SHA256()), 32), hashes.SHA256())
    block = struct.pack("<BBxx32s384sI384sI384s", 0xE7, 2, digest, n.to_bytes(size, "little"), numbers.e,
                        ((1 << (2 * key.key_size)) % n).to_bytes(size, "little"), -pow(n, -1, 1 << 32) & 0xFFFFFFFF, sig[::-1])
    block += struct.pack("<I", zlib.crc32(block)) + bytes(16)
    return block.ljust(4096, b"\xff")


def private_pem(key, password=None):
    enc = serialization.BestAvailableEncryption(password) if password else serialization.NoEncryption()
    return key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.TraditionalOpenSSL, enc)


def public_pem(key):
    return key.public_key().public_bytes(serialization.Encoding.PEM, serialization.PublicFormat.SubjectPublicKeyInfo)


def raw(key):
    n = key.public_key().public_numbers()
    return n.x.to_bytes(32, "big") + n.y.to_bytes(32, "big")


def git(root, *args):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
    return subprocess.run(
        ["git", "-C", str(root), "-c", "user.name=test", "-c", "user.email=test@example.invalid",
         "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", *args],
        env=env, check=True, text=True, stdout=subprocess.PIPE,
    ).stdout.strip()


class Repo:
    """A repository like this one, with its release keys' public halves committed."""

    def __init__(self, tmp):
        self.key, self.s3_key = new_key(), rsa_key(1)
        self.key_path = tmp / "outside" / "release.pem"
        self.s3_path = tmp / "outside" / "release-s3.pem"
        self.key_path.parent.mkdir()
        self.key_path.write_bytes(private_pem(self.key))
        self.s3_path.write_bytes(private_pem(self.s3_key))
        self.top = tmp / "repo"
        self.root = self.top / "firmware"
        (self.root / "keys").mkdir(parents=True)
        (self.root / "version.txt").write_text(VERSION + "\n")
        (self.root / "keys/release_public.pem").write_bytes(public_pem(self.key))
        (self.root / "keys/release_public_esp32s3.pem").write_bytes(public_pem(self.s3_key))
        shutil.copy(FIRMWARE.parent / ".gitignore", self.top)
        git(tmp, "init", "-q", str(self.top))
        self.commit()
        git(self.top, "tag", "v" + VERSION)
        self.builds = []
        # What the pretend builds make
        self.sign_with = self.embed = self.key
        self.s3_sign_with = self.s3_key
        self.version = self.app_version = VERSION
        self.project = self.app_project = "shedwatch-esp32"
        self.git = None
        self.chip = None
        self.layouts = ("8mb", "16mb")
        self.after = self.after_s3 = lambda dist: None

    @property
    def keys(self):
        return {"esp32": self.key_path, "esp32s3": self.s3_path}

    def commit(self):
        git(self.top, "add", "-A")
        git(self.top, "commit", "-q", "-m", "x")

    def retag(self, tag="v" + VERSION):
        git(self.top, "tag", "-f", tag)

    def label(self):
        return git(self.root, "describe", "--always", "--dirty", "--abbrev=7", "--exclude", "*")

    def head(self, chip_id, elf):
        head = bytearray(512)
        head[0], head[12] = 0xE9, chip_id  # an app image header
        struct.pack_into("<I12x32s32s64x32s", head, 32, 0xABCD5432, self.app_version.encode(),
                         self.app_project.encode(), elf)
        return bytes(head)

    def app(self, elf):
        body = self.head(0, elf) + raw(self.embed) + os.urandom(64)
        r, s = decode_dss_signature(self.sign_with.sign(body, ec.ECDSA(hashes.SHA256())))
        return body + bytes(4) + r.to_bytes(32, "big") + s.to_bytes(32, "big")

    def app_s3(self, elf):
        body = (self.head(9, elf) + os.urandom(5000)).ljust(8192, b"\xff")
        return body + sign_v2(body, self.s3_sign_with)

    def build(self, root, chip, key):
        self.builds.append(chip)
        assert root == self.root and key == self.keys[chip]
        elf = os.urandom(32)
        s3 = chip == "esp32s3"
        dist = root / DISTS[chip]
        self.write(dist, {
            "bootloader.bin": (0 if s3 else 0x1000, b"\xe9" + bytes(11) + bytes([9 if s3 else 0]) + bytes(287)),
            "partition-table.bin": (0x8000, table("4mb")), "ota_data_initial.bin": (0xF000, b"o" * 300),
            "shedwatch-esp32.bin": (0x20000, self.app_s3(elf) if s3 else self.app(elf)),
        }, elf.hex(), self.chip or chip)
        (self.after_s3 if s3 else self.after)(dist)

    def write(self, dist, files, build_id, chip):
        dist.mkdir()
        for name, (_, data) in files.items():
            (dist / name).write_bytes(data)
        for layout in ("8mb", "16mb"):
            (dist / f"partition-table-{layout}.bin").write_bytes(table(layout))
        entry = lambda data: {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
        (dist / "manifest.json").write_text(json.dumps({
            "project": self.project, "version": self.version, "build_id": build_id,
            "git": self.git or self.label(), "chip": chip,
            "files": [{"name": n, "offset": o, **entry(d)} for n, (o, d) in files.items()],
            "layouts": [{"layout": n, "name": f"partition-table-{n}.bin", **entry(table(n))} for n in self.layouts],
        }))


@pytest.fixture
def repo(tmp_path):
    return Repo(tmp_path)


def refused(rel, repo, text, built=False):
    with pytest.raises(rel.Refused, match=text):
        rel.release(repo.root, repo.keys, repo.build)
    assert repo.builds == (["esp32", "esp32s3"] if built else [])
    out = repo.root / "dist-release"
    assert not out.exists() or not list(out.iterdir())


def test_release_writes_two_flat_zips_and_prints_the_command(rel, repo, capsys):
    outs = rel.release(repo.root, repo.keys, repo.build)
    folder = repo.root / "dist-release"
    assert outs == [folder / "shedwatch-esp32-1.2.3.zip", folder / "shedwatch-esp32s3-1.2.3.zip"]
    assert sorted(folder.iterdir()) == sorted(outs)
    for out, (chip, dist) in zip(outs, DISTS.items()):
        with zipfile.ZipFile(out) as z:
            assert len(z.namelist()) == 7 and set(z.namelist()) == FILES
            for name in FILES:
                assert z.read(name) == (repo.root / dist / name).read_bytes()
        b = rel.bundle.load(out)
        assert (b.version, b.chip, set(b.layouts)) == (VERSION, chip, {"4mb", "8mb", "16mb"})
    text = capsys.readouterr().out
    command = next(line for line in text.splitlines() if line.startswith("gh "))
    assert command.startswith("gh release create v1.2.3 ") and "--verify-tag" in command
    assert all(str(out) in command for out in outs)
    assert "NOTICE" in command and "THIRD-PARTY-LICENSES.txt" in command
    assert not any(str(path) in text for path in repo.keys.values()) and "PRIVATE" not in text
    assert git(repo.top, "status", "--porcelain", "--untracked-files=all") == ""


def test_an_annotated_tag_and_another_tag_are_fine(rel, repo):
    git(repo.top, "tag", "-d", "v" + VERSION)
    git(repo.top, "tag", "-a", "-m", "x", "v" + VERSION)
    git(repo.top, "tag", "other")
    assert all(p.is_file() for p in rel.release(repo.root, repo.keys, repo.build))


@pytest.mark.parametrize("change", ["modified", "staged", "untracked", "untracked outside firmware"])
def test_a_dirty_tree_is_refused(rel, repo, change):
    if change == "untracked":
        (repo.root / "new.c").write_text("x")
    elif change == "untracked outside firmware":
        (repo.top / "new.txt").write_text("x")
    else:
        (repo.top / ".gitignore").open("a").write("# x\n")
        if change == "staged":
            git(repo.top, "add", "-A")
    refused(rel, repo, "isn't clean")


def test_untracked_files_count_even_if_git_is_set_not_to_show_them(rel, repo):
    git(repo.top, "config", "status.showUntrackedFiles", "no")
    (repo.root / "new.c").write_text("x")
    refused(rel, repo, "isn't clean")


@pytest.mark.parametrize("flag", ["--assume-unchanged", "--skip-worktree"])
def test_a_change_hidden_from_git_is_refused(rel, repo, flag):
    git(repo.top, "update-index", flag, ".gitignore")
    (repo.top / ".gitignore").open("a").write("# x\n")
    refused(rel, repo, "told to ignore changes")


def test_git_environment_variables_cannot_name_another_repository(rel, repo, tmp_path, monkeypatch):
    (tmp_path / "b").mkdir()
    other = Repo(tmp_path / "b")
    monkeypatch.setenv("GIT_DIR", str(other.top / ".git"))
    monkeypatch.setenv("GIT_WORK_TREE", str(other.top))
    (repo.root / "new.c").write_text("x")
    refused(rel, repo, "isn't clean")


def test_no_tag_on_head_is_refused(rel, repo):
    (repo.top / "a").write_text("x")
    repo.commit()  # the tag is one commit behind
    refused(rel, repo, "HEAD has no tag")


@pytest.mark.parametrize("tag", ["v1.2.4", "1.2.3", "v1.2.3-rc1", "release"])
def test_a_tag_other_than_the_version_is_refused(rel, repo, tag):
    git(repo.top, "tag", "-d", "v" + VERSION)
    git(repo.top, "tag", tag)
    refused(rel, repo, "the tag must be v1.2.3")


@pytest.mark.parametrize("version", ["", "1.2", "1.2.3-dev", "../1.2.3", "1.2.3\nx"])
def test_an_odd_version_is_refused(rel, repo, version):
    (repo.root / "version.txt").write_text(version)
    repo.commit()
    repo.retag()
    refused(rel, repo, "not a version")


def test_a_missing_public_key_is_refused(rel, repo):
    (repo.root / "keys/release_public.pem").unlink()
    repo.commit()
    repo.retag()
    refused(rel, repo, "is missing")


@pytest.mark.parametrize("what", ["garbage", "wrong curve", "private key"])
def test_an_unusable_public_key_is_refused(rel, repo, what):
    data = {"garbage": b"x", "wrong curve": public_pem(ec.generate_private_key(ec.SECP384R1())),
            "private key": private_pem(repo.key)}[what]
    (repo.root / "keys/release_public.pem").write_bytes(data)
    repo.commit()
    repo.retag()
    refused(rel, repo, "isn't an ECDSA P-256" if what == "wrong curve" else "isn't a PEM public key")


def test_a_key_that_does_not_match_the_public_key_is_refused(rel, repo):
    repo.key_path.write_bytes(private_pem(new_key()))
    refused(rel, repo, "doesn't belong to")


def test_a_missing_private_key_is_refused_and_not_created(rel, repo):
    repo.key_path.unlink()
    refused(rel, repo, "no file at the --key path")
    assert not repo.key_path.exists()


def test_a_private_key_inside_the_repository_is_refused(rel, repo):
    inside = repo.root / "keys" / "private.pem"  # ignored, so the tree is still clean
    shutil.copy(repo.key_path, inside)
    repo.key_path = inside
    refused(rel, repo, "inside the repository")


@pytest.mark.parametrize("what", ["garbage", "encrypted", "wrong curve", "public"])
def test_an_unusable_private_key_is_refused_without_quoting_it(rel, repo, what):
    data = {"garbage": b"SECRETSECRET", "encrypted": private_pem(repo.key, b"pw"),
            "wrong curve": private_pem(ec.generate_private_key(ec.SECP384R1())), "public": public_pem(repo.key)}[what]
    repo.key_path.write_bytes(data)
    with pytest.raises(rel.Refused) as e:
        rel.release(repo.root, repo.keys, repo.build)
    assert ("P-256" if what == "wrong curve" else "unencrypted PEM") in str(e.value)
    assert "SECRET" not in str(e.value) and repo.builds == []


def test_a_build_signed_with_another_key_is_refused(rel, repo):
    repo.sign_with = new_key()
    refused(rel, repo, "signature doesn't verify", built=True)


def test_a_build_with_another_public_key_inside_is_refused(rel, repo):
    repo.embed = new_key()
    refused(rel, repo, "doesn't contain the key", built=True)


def test_an_unsigned_build_is_refused(rel, repo):
    real = repo.app
    repo.app = lambda elf: real(elf)[:-68]
    refused(rel, repo, "signature doesn't verify", built=True)


def test_another_signature_scheme_version_is_refused(rel, repo):
    real = repo.app

    def app(elf):
        image = bytearray(real(elf))
        image[-68] = 1
        return bytes(image)

    repo.app = app
    refused(rel, repo, "signature doesn't verify", built=True)


def test_a_failed_build_leaves_no_old_dist_to_release(rel, repo):
    rel.release(repo.root, repo.keys, repo.build)
    repo.builds = []

    def build(root, chip, key):
        repo.builds.append(chip)  # says it worked, writes nothing

    repo.build = build
    refused(rel, repo, "no dist folder", built=True)
    assert not (repo.root / "dist").exists()


def test_old_objects_are_not_reused(rel, repo):
    (repo.root / "build").mkdir()
    (repo.root / "build" / "old.o").write_text("x")
    repo.after = lambda dist: (_ for _ in ()).throw(AssertionError) if (dist.parent / "build").exists() else None
    rel.release(repo.root, repo.keys, repo.build)


def test_an_old_build_with_very_long_paths_is_deleted(rel, repo):
    prefix = "\\\\?\\" if os.name == "nt" else ""
    deep = prefix + os.path.join(str(repo.root.resolve()), "build", "a" * 100, "b" * 100, "c" * 100)
    os.makedirs(deep)
    with open(os.path.join(deep, "x.o"), "w"):
        pass
    rel.release(repo.root, repo.keys, repo.build)
    assert not (repo.root / "build").exists()


def test_a_build_that_cannot_be_deleted_is_refused(rel, repo, monkeypatch):
    (repo.root / "build").mkdir()

    def fail(path):
        raise PermissionError(13, "in use")

    monkeypatch.setattr(rel.shutil, "rmtree", fail)
    refused(rel, repo, "Can't delete")


def test_a_linked_build_folder_is_refused_not_followed(rel, repo, tmp_path):
    (tmp_path / "other").mkdir()
    (tmp_path / "other" / "file").write_text("x")
    try:
        (repo.root / "dist").symlink_to(tmp_path / "other", target_is_directory=True)
    except OSError:
        pytest.skip("can't make links here")
    (repo.top / ".gitignore").write_text("firmware/dist\n")
    repo.commit()
    repo.retag()
    refused(rel, repo, "is a link")
    assert (tmp_path / "other" / "file").exists()


def test_a_dist_of_another_commit_is_refused(rel, repo):
    repo.git = "abc1234"
    refused(rel, repo, "was built from git abc1234", built=True)


def test_a_dist_of_another_version_is_refused(rel, repo):
    repo.version = repo.app_version = "1.2.2"
    refused(rel, repo, "holds shedwatch-esp32 1.2.2", built=True)


def test_a_dist_of_another_project_is_refused(rel, repo):
    repo.project = repo.app_project = "other"
    refused(rel, repo, "holds 'other'", built=True)


@pytest.mark.parametrize("field", ["app_version", "app_project"])
def test_an_app_that_is_not_what_the_manifest_says_is_refused(rel, repo, field):
    setattr(repo, field, "9.9.9")
    refused(rel, repo, "isn't the one its manifest describes", built=True)


def test_an_app_without_a_descriptor_is_refused(rel, repo):
    repo.app = lambda elf: bytes([0xE9]) + bytes(999)  # an image header, but no descriptor
    refused(rel, repo, "no descriptor", built=True)


def test_a_damaged_dist_is_refused(rel, repo):
    repo.after = lambda dist: (dist / "bootloader.bin").write_bytes(b"c" * 300)
    refused(rel, repo, "SHA-256", built=True)


def test_an_extra_file_in_dist_is_refused(rel, repo):
    repo.after = lambda dist: (dist / "key.pem").write_text("x")
    refused(rel, repo, "must hold exactly", built=True)


def test_the_zip_itself_is_checked(rel, repo, monkeypatch):
    real = rel.write_zip

    def extra(dist, out):
        real(dist, out)
        with zipfile.ZipFile(out, "a") as z:
            z.writestr("extra/README.md", "x")

    monkeypatch.setattr(rel, "write_zip", extra)
    refused(rel, repo, "must hold exactly", built=True)


def test_the_zips_contents_are_checked(rel, repo, monkeypatch):
    real = rel.write_zip

    def damaged(dist, out):
        (dist / "bootloader.bin").write_bytes(b"c" * 300)
        real(dist, out)

    monkeypatch.setattr(rel, "write_zip", damaged)
    refused(rel, repo, "SHA-256", built=True)


def test_a_change_during_the_build_is_refused(rel, repo):
    repo.after = lambda dist: (repo.top / "new.txt").write_text("x")
    refused(rel, repo, "isn't clean", built=True)


def test_a_commit_during_the_build_is_refused(rel, repo):
    def after(dist):
        (repo.top / "new.txt").write_text("x")
        repo.commit()
        repo.retag()

    repo.after = after
    refused(rel, repo, "HEAD changed", built=True)


def test_an_old_zip_does_not_survive_a_refused_build(rel, repo):
    rel.release(repo.root, repo.keys, repo.build)
    repo.builds = []
    repo.sign_with = new_key()
    refused(rel, repo, "signature doesn't verify", built=True)


@pytest.mark.parametrize("chip, name", [("esp32", "release_public.pem"), ("esp32s3", "release_public_esp32s3.pem")])
def test_write_public_key(rel, repo, capsys, chip, name):
    out = repo.root / "keys" / name
    others = {p: p.read_bytes() for p in out.parent.iterdir() if p != out}
    committed = out.read_bytes()
    with pytest.raises(rel.Refused, match="already exists"):
        rel.write_public(repo.root, chip, repo.keys[chip])
    assert out.read_bytes() == committed
    out.unlink()
    rel.write_public(repo.root, chip, repo.keys[chip])
    assert out.read_bytes() == committed
    assert "PRIVATE" not in capsys.readouterr().out
    out.unlink()
    wrong = repo.keys["esp32s3" if chip == "esp32" else "esp32"]
    with pytest.raises(rel.Refused, match="isn't an? "):
        rel.write_public(repo.root, chip, wrong)
    repo.keys[chip].unlink()
    with pytest.raises(rel.Refused, match="never creates a key"):
        rel.write_public(repo.root, chip, repo.keys[chip])
    assert not out.exists() and not repo.keys[chip].exists()
    assert {p: p.read_bytes() for p in out.parent.iterdir()} == others


@pytest.mark.parametrize("chip", ["esp32", "esp32s3"])
def test_run_build_passes_only_chip_and_key_and_fails_with_the_build(rel, tmp_path, monkeypatch, chip):
    calls = []

    def run(cmd, **kw):
        calls.append(cmd)
        return subprocess.CompletedProcess(cmd, code)

    monkeypatch.setattr(rel.subprocess, "run", run)
    code = 0
    rel.run_build(tmp_path, chip, tmp_path / "k.pem")
    script = "build.ps1" if os.name == "nt" else "build.sh"
    assert calls[0][-5:] == [str(tmp_path / script), "--chip", chip, "--key", str(tmp_path / "k.pem")]  # never --generate-key
    code = 1
    with pytest.raises(rel.Refused, match=f"{chip} build failed"):
        rel.run_build(tmp_path, chip, tmp_path / "k.pem")


def test_a_refusal_exits_non_zero(rel, monkeypatch):
    monkeypatch.setattr(rel, "release", lambda *a: (_ for _ in ()).throw(rel.Refused("no")))
    with pytest.raises(SystemExit) as e:
        rel.main(["--key", "x", "--key-esp32s3", "y"])
    assert e.value.code == "Refused: no"


def test_each_key_option_is_for_its_chip(rel, monkeypatch):
    calls = []
    monkeypatch.setattr(rel, "release", lambda root, keys: calls.append(keys))
    rel.main(["--key-esp32s3", "s", "--key", "c"])
    assert calls == [{"esp32": Path(os.path.abspath("c")), "esp32s3": Path(os.path.abspath("s"))}]


@pytest.mark.parametrize("argv", [
    [], ["--key", "x"], ["--key-esp32s3", "x"], ["--write-public-key", "esp32"], ["--write-public-key", "esp32s3", "--key", "x"],
    ["--write-public-key", "esp32", "--key-esp32s3", "x"], ["--write-public-key", "esp32c3", "--key", "x"],
    ["--write-public-key", "--key", "x"],
])
def test_the_needed_keys_are_required(rel, monkeypatch, argv):
    for name in ("release", "write_public"):
        monkeypatch.setattr(rel, name, lambda *a: pytest.fail("ran"))
    with pytest.raises(SystemExit) as e:
        rel.main(argv)
    assert e.value.code == 2


@pytest.mark.parametrize("chip, option", [("esp32", "--key"), ("esp32s3", "--key-esp32s3")])
def test_writing_a_public_key_needs_only_that_chips_key(rel, monkeypatch, chip, option):
    calls = []
    monkeypatch.setattr(rel, "write_public", lambda root, c, key: calls.append((c, key)))
    rel.main(["--write-public-key", chip, option, "k"])
    assert calls == [(chip, Path(os.path.abspath("k")))]


# ---- the S3's key ----

def old_build(repo):
    """Refusals about keys come before anything is deleted."""
    old = repo.root / "dist-esp32s3" / "old"
    old.parent.mkdir()
    old.write_text("x")
    return old


def test_swapped_keys_are_refused(rel, repo):
    old = old_build(repo)
    repo.key_path, repo.s3_path = repo.s3_path, repo.key_path
    refused(rel, repo, "--key file isn't an ECDSA P-256")
    assert old.exists()


@pytest.mark.parametrize("chip", ["esp32", "esp32s3"])
def test_one_chips_key_for_both_is_refused(rel, repo, chip):
    repo.key_path = repo.s3_path = repo.keys[chip]
    refused(rel, repo, "isn't an? (ECDSA|RSA)")


def test_a_missing_s3_key_is_refused_and_not_created(rel, repo):
    old = old_build(repo)
    repo.s3_path.unlink()
    refused(rel, repo, "no file at the --key-esp32s3 path")
    assert old.exists() and not repo.s3_path.exists()


def test_an_s3_key_inside_the_repository_is_refused(rel, repo):
    inside = repo.root / "keys" / "private.pem"
    shutil.copy(repo.s3_path, inside)
    repo.s3_path = inside
    refused(rel, repo, "inside the repository")


@pytest.mark.parametrize("what", ["2048", "4096", "exponent", "ecdsa"])
def test_an_s3_key_that_is_not_rsa_3072_is_refused(rel, repo, what):
    key = {"2048": lambda: new_rsa(2048), "4096": lambda: new_rsa(4096), "exponent": lambda: new_rsa(e=3), "ecdsa": new_key}[what]()
    old = old_build(repo)
    repo.s3_path.write_bytes(private_pem(key))
    refused(rel, repo, "--key-esp32s3 file isn't an RSA-3072")
    repo.s3_path.write_bytes(private_pem(repo.s3_key))
    (repo.root / "keys/release_public_esp32s3.pem").write_bytes(public_pem(key))
    repo.commit()
    repo.retag()
    refused(rel, repo, "release_public_esp32s3.pem isn't an RSA-3072")
    assert old.exists()


def test_an_s3_key_that_does_not_match_its_public_key_is_refused(rel, repo):
    repo.s3_path.write_bytes(private_pem(rsa_key(2)))
    refused(rel, repo, "doesn't belong to firmware/keys/release_public_esp32s3.pem")


def test_a_missing_s3_public_key_is_refused(rel, repo):
    (repo.root / "keys/release_public_esp32s3.pem").unlink()
    repo.commit()
    repo.retag()
    refused(rel, repo, "release_public_esp32s3.pem is missing")


# ---- the S3's signature ----

BLOCK_PARTS = {"magic": 0, "version": 1, "reserved": 2, "digest": 4, "modulus": 36, "exponent": 420, "rinv": 424,
               "mprime": 808, "signature": 812, "crc": 1196, "block padding": 1200, "after the block": 1216, "end": 4095}


@pytest.mark.parametrize("at", [100, 600, 8191, *(8192 + n for n in BLOCK_PARTS.values())],
                         ids=["header", "image", "padding", *BLOCK_PARTS])
@pytest.mark.parametrize("fix_crc", [False, True])
def test_a_flipped_byte_in_an_s3_app_is_refused(rel, repo, at, fix_crc):
    body = (repo.head(9, bytes(32)) + os.urandom(5000)).ljust(8192, b"\xff")
    image = bytearray(body + sign_v2(body, repo.s3_key))
    rel.verify_signature_v2(bytes(image), repo.s3_key.public_key())
    image[at] ^= 1
    if fix_crc:
        if at == 8192 + 1196:
            pytest.skip("that would undo it")
        image[8192 + 1196:8192 + 1200] = struct.pack("<I", zlib.crc32(bytes(image[8192:8192 + 1196])))
    with pytest.raises(rel.Refused, match="signature doesn't verify"):
        rel.verify_signature_v2(bytes(image), repo.s3_key.public_key())


def test_a_wrong_length_s3_app_is_refused(rel, repo):
    body = os.urandom(4096)
    good = body + sign_v2(body, repo.s3_key)
    for image in (b"", body, good[:-1], good + b"\xff", good[:4096 + 1216], good[4096:], good + good[4096:]):
        with pytest.raises(rel.Refused, match="signature doesn't verify"):
            rel.verify_signature_v2(image, repo.s3_key.public_key())


def test_an_s3_app_with_a_second_signature_block_is_refused(rel, repo):
    body = os.urandom(4096)
    block = sign_v2(body, repo.s3_key)[:1216]
    other = sign_v2(body, rsa_key(2))[:1216]
    for blocks in (block + other, other + block, block + block):
        with pytest.raises(rel.Refused, match="signature doesn't verify"):
            rel.verify_signature_v2(body + blocks.ljust(4096, b"\xff"), repo.s3_key.public_key())


@pytest.mark.parametrize("salt", [0, 20, 222])
def test_an_s3_signature_with_another_salt_length_is_refused(rel, repo, salt):
    body = os.urandom(4096)
    sector = bytearray(sign_v2(body, repo.s3_key))
    sector[812:1196] = repo.s3_key.sign(body, padding.PSS(padding.MGF1(hashes.SHA256()), salt), hashes.SHA256())[::-1]
    sector[1196:1200] = struct.pack("<I", zlib.crc32(bytes(sector[:1196])))
    with pytest.raises(rel.Refused, match="signature doesn't verify"):
        rel.verify_signature_v2(body + bytes(sector), repo.s3_key.public_key())


def test_espsecure_and_the_release_check_agree(rel, repo, tmp_path):
    source, signed = tmp_path / "app.bin", tmp_path / "signed.bin"
    source.write_bytes(os.urandom(5000))
    subprocess.run([sys.executable, "-m", "espsecure", "sign-data", "--version", "2", "--keyfile", str(repo.s3_path),
                    "--output", str(signed), str(source)], check=True, stdout=subprocess.DEVNULL)
    rel.verify_signature_v2(signed.read_bytes(), repo.s3_key.public_key())


def test_an_s3_build_signed_with_another_key_is_refused(rel, repo):
    repo.s3_sign_with = rsa_key(2)  # valid by the block's own key
    refused(rel, repo, "signature doesn't verify against firmware/keys/release_public_esp32s3.pem", built=True)


def test_an_unsigned_s3_build_is_refused(rel, repo):
    real = repo.app_s3
    repo.app_s3 = lambda elf: real(elf)[:-4096]
    refused(rel, repo, "signature doesn't verify", built=True)


# ---- two chips, all or nothing ----

@pytest.mark.parametrize("fails", ["esp32", "esp32s3"])
def test_a_failing_build_leaves_no_zip(rel, repo, fails):
    rel.release(repo.root, repo.keys, repo.build)  # an earlier release
    real, repo.builds = repo.build, []

    def build(root, chip, key):
        real(root, chip, key)
        if chip == fails:
            raise rel.Refused("The build failed.")

    with pytest.raises(rel.Refused, match="build failed"):
        rel.release(repo.root, repo.keys, build)
    assert repo.builds == (["esp32"] if fails == "esp32" else ["esp32", "esp32s3"])
    assert not (repo.root / "dist-release").exists()


def test_a_failing_rename_leaves_no_zip(rel, repo, monkeypatch):
    real = Path.rename

    def rename(self, target):
        if "esp32s3" in Path(target).name:
            raise OSError("no")
        return real(self, target)

    monkeypatch.setattr(Path, "rename", rename)
    with pytest.raises(OSError):
        rel.release(repo.root, repo.keys, repo.build)
    assert list((repo.root / "dist-release").iterdir()) == []


def test_a_damaged_s3_dist_leaves_no_zip(rel, repo):
    repo.after_s3 = lambda dist: (dist / "bootloader.bin").write_bytes(b"c" * 300)
    refused(rel, repo, "SHA-256", built=True)


def test_an_s3_build_that_wrote_nothing_is_refused(rel, repo):
    repo.after_s3 = lambda dist: shutil.rmtree(dist)
    refused(rel, repo, "no dist-esp32s3 folder", built=True)


def test_each_dist_must_be_for_its_chip(rel, repo):
    def swap(dist):
        shutil.rmtree(dist)
        shutil.copytree(dist.parent / "dist", dist)

    repo.after_s3 = swap
    refused(rel, repo, "is for esp32, not esp32s3", built=True)


def test_a_bundle_that_does_not_list_all_layouts_is_refused(rel, repo):
    repo.layouts = ("8mb",)
    refused(rel, repo, "all the layouts", built=True)


@pytest.mark.parametrize("name", ["partition-table-8mb.bin", "partition-table-16mb.bin"])
def test_a_missing_table_is_refused(rel, repo, name):
    repo.after_s3 = lambda dist: (dist / name).unlink()
    refused(rel, repo, "must hold exactly", built=True)


def test_another_table_in_dist_is_refused(rel, repo):
    repo.after_s3 = lambda dist: (dist / "partition-table-32mb.bin").write_bytes(table("16mb"))
    refused(rel, repo, "must hold exactly", built=True)


def test_gitignore_hides_private_keys_but_not_the_public_one(tmp_path):
    shutil.copy(FIRMWARE.parent / ".gitignore", tmp_path)
    git(tmp_path, "init", "-q")
    keys = tmp_path / "firmware" / "keys"
    keys.mkdir(parents=True)
    for name in ("release_public.pem", "release_public_esp32s3.pem", "release_public_esp32.pem", "README.md", "release.pem", "release.key", "esp32-signing-key.pem"):
        (keys / name).write_text("x")
    (tmp_path / "firmware" / "esp32-signing-key.pem").write_text("x")
    (tmp_path / "other.pem").write_text("x")
    shown = git(tmp_path, "ls-files", "--others", "--exclude-standard").splitlines()
    assert shown == [".gitignore", "firmware/keys/README.md", "firmware/keys/release_public.pem",
                     "firmware/keys/release_public_esp32s3.pem"]


# ---- deleting old builds never reaches outside the repository ----

def link_dir(link, target):
    """A junction on Windows (no privilege needed), a symlink elsewhere."""
    if os.name == "nt":
        subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(target)], check=True, stdout=subprocess.DEVNULL)
    else:
        link.symlink_to(target, target_is_directory=True)


@pytest.fixture
def victim(tmp_path):
    """A folder that must survive, outside the repository but inside this test's own folder."""
    target = tmp_path / "victim"
    (target / "sub").mkdir(parents=True)
    (target / "file").write_text("x")
    (target / "sub" / "file").write_text("x")
    return target


def survived(target):
    return (target / "file").read_text() == "x" and (target / "sub" / "file").read_text() == "x"


@pytest.mark.parametrize("name", ["build", "dist", "build-esp32s3", "dist-esp32s3", "dist-release"])
def test_a_link_in_place_of_a_folder_is_refused(rel, repo, victim, name):
    first = repo.root / "build" / "keep.o"
    if name != "build":
        first.parent.mkdir()
        first.write_text("x")
    link_dir(repo.root / name, victim)
    with pytest.raises(rel.Refused, match="is a link"):
        rel.release(repo.root, repo.keys, repo.build)
    assert survived(victim) and repo.builds == []
    assert name == "build" or first.exists()  # all are checked before any is deleted


def test_a_link_in_place_of_the_firmware_folder_is_refused(rel, repo, tmp_path):
    moved = tmp_path / "moved"
    repo.root.rename(moved)
    link_dir(repo.root, moved)
    (moved / "build").mkdir()
    (moved / "build" / "file").write_text("x")
    with pytest.raises(rel.Refused, match="is a link"):
        rel.release(repo.root, repo.keys, repo.build)
    with pytest.raises(rel.Refused, match="is a link"):
        rel.clean(repo.root, "build")
    assert (moved / "build" / "file").exists() and repo.builds == []


def test_a_link_that_appears_after_the_check_is_not_followed(rel, repo, victim, monkeypatch):
    monkeypatch.setattr(rel, "check_folder", lambda root, name: root / name)
    link_dir(repo.root / "build", victim)
    with pytest.raises(rel.Refused, match="Can't delete"):
        rel.clean(repo.root, "build")
    assert survived(victim)


@pytest.mark.parametrize("deep", [False, True])
def test_links_inside_a_folder_are_removed_not_followed(rel, repo, victim, deep):
    inside = repo.root / "build" / "sub"
    inside.mkdir(parents=True)
    link_dir(inside / "link", victim)
    (repo.root / "build" / "normal").write_text("x")
    if deep:  # the link itself is past 260 characters
        prefix = "\\\\?\\" if os.name == "nt" else ""
        folder = prefix + os.path.join(str(inside), "a" * 100, "b" * 100, "c" * 100)
        os.makedirs(folder)
        os.rename(inside / "link", os.path.join(folder, "link"))
    rel.release(repo.root, repo.keys, repo.build)
    assert not (repo.root / "build").exists()
    assert survived(victim)


@pytest.mark.parametrize("to_dir", [False, True])
def test_symlinks_inside_a_folder_are_removed_not_followed(rel, repo, victim, to_dir):
    (repo.root / "build").mkdir()
    try:
        (repo.root / "build" / "link").symlink_to(victim if to_dir else victim / "file", target_is_directory=to_dir)
    except OSError:
        pytest.skip("can't make symlinks here")
    rel.release(repo.root, repo.keys, repo.build)
    assert not (repo.root / "build").exists()
    assert survived(victim)


def test_a_file_in_place_of_a_folder_is_refused(rel, repo):
    (repo.top / ".git/info/exclude").write_text("build\n")
    (repo.root / "build").write_text("x")
    refused(rel, repo, "isn't a folder")


def test_only_the_repositorys_own_firmware_folder_is_cleaned(rel, repo):
    nested = repo.top / "copy" / "firmware"
    (nested / "build").mkdir(parents=True)
    with pytest.raises(rel.Refused, match="isn't this repository's firmware folder"):
        rel.clean(nested, "build")
    assert (nested / "build").exists()


def test_a_repository_reached_through_a_link_still_works(rel, repo, tmp_path):
    link_dir(tmp_path / "alias", repo.top)
    repo.root = tmp_path / "alias" / "firmware"
    (repo.root / "build").mkdir()
    rel.release(repo.root, repo.keys, repo.build)
    assert not (repo.root / "build").exists()


# ---- files Git doesn't show ----

@pytest.mark.parametrize("where", ["info/exclude", "core.excludesFile", ".gitignore"])
@pytest.mark.parametrize("name", ["sdkconfig.defaults.esp32", "main/extra.h", "components/x/CMakeLists.txt",
                                  "tools/json.py", "tools/shedwatch_esp32/extra.py", "sdkconfig", " build/x.c", "buildx/x.c", "build-a-b/x.c", "dist-esp32s3-a-b/x.c", "build-esp32c3-crash_boot/x.c", "main/build/x.c",
                                  "main/__pycache__/x.h"])
def test_an_ignored_file_among_the_sources_is_refused(rel, repo, tmp_path, where, name):
    if where == "info/exclude":
        (repo.top / ".git/info/exclude").write_text("/firmware/**\n")
    elif where == "core.excludesFile":
        (tmp_path / "ignore").write_text("/firmware/**\n")
        git(repo.top, "config", "core.excludesFile", str(tmp_path / "ignore"))
    else:
        (repo.top / ".gitignore").write_text("/firmware/**\n")
        repo.commit()
        repo.retag()
    path = repo.root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("x")
    assert git(repo.top, "status", "--porcelain", "--untracked-files=all") == ""
    refused(rel, repo, "ignores")


def test_an_ignored_file_that_appears_during_the_build_is_refused(rel, repo):
    (repo.top / ".git/info/exclude").write_text("extra.h\n")
    repo.after = lambda dist: (repo.root / "extra.h").write_text("x")
    refused(rel, repo, "ignores", built=True)


def test_build_outputs_are_not_mistaken_for_sources(rel, repo):
    for name in ("build/x.o", "build-crash_boot/x.o", "build-key/public.bin", "dist/x", "dist-no_wifi/x",
                 "dist-release/x.zip", "build-esp32s3/x.o", "dist-esp32s3-crash_boot/x", "build-esp32s3-no_wifi/x.o", "__pycache__/release.cpython-313.pyc",
                 "tools/shedwatch_esp32/__pycache__/bundle.cpython-313.pyc", "tools/build/lib/x.py",
                 "tools/shedwatch_esp32.egg-info/PKG-INFO", "tools/.pytest_cache/README.md"):
        (repo.root / name).parent.mkdir(parents=True, exist_ok=True)
        (repo.root / name).write_text("x")
    (repo.top / ".git/info/exclude").write_text("/firmware/**\n")
    (repo.top / "outside.pem").write_text("x")  # ignored, and not read by the build
    assert all(p.is_file() for p in rel.release(repo.root, repo.keys, repo.build))


# ---- the printed command ----

def parse_sh(line, tmp_path):
    sh = shutil.which("sh")
    if not sh:
        pytest.skip("no sh here")
    return run_printer([sh, "-c"], line, "'{}' '{}' ", tmp_path)


def parse_powershell(line, tmp_path):
    if os.name != "nt":
        pytest.skip("Windows PowerShell only")
    return run_printer(["powershell", "-NoProfile", "-Command", "-"], line, "& '{}' '{}' ", tmp_path)


def run_printer(shell, line, call, tmp_path):
    """Runs the line with `gh` replaced by a program that only prints its arguments."""
    assert line.startswith("gh ")
    printer = tmp_path / "printer.py"
    printer.write_text("import json, sys\nprint(json.dumps(sys.argv[1:]))\n")
    line = call.format(sys.executable, printer) + line[3:]
    stdin = line + "\n" if shell[-1] == "-" else None
    p = subprocess.run(shell if stdin else [*shell, line], input=stdin, check=True, text=True, stdout=subprocess.PIPE)
    return json.loads(p.stdout)


def wanted_argv(top):
    root = top / "firmware"
    return ["release", "create", "v1.2.3", str(root / "dist-release" / "shedwatch-esp32-1.2.3.zip"),
            str(root / "dist-release" / "shedwatch-esp32s3-1.2.3.zip"), str(top / "NOTICE"), str(root / "THIRD-PARTY-LICENSES.txt"), "--verify-tag",
            "--title", "ESP32 firmware 1.2.3", "--notes"]


@pytest.mark.parametrize("parse", [parse_sh, parse_powershell], ids=["sh", "powershell"])
@pytest.mark.parametrize("folder", ["plain", "with spaces", "a $HOME b", "a;b&c (d) `e %PATH% #!", "d'Arc"])
def test_the_printed_command_means_what_it_says(rel, tmp_path, capsys, parse, folder):
    if "'" in folder and (parse is parse_sh) == (os.name == "nt"):
        pytest.skip("a quote in a path is written for this system's own shell")
    (tmp_path / folder).mkdir()
    repo = Repo(tmp_path / folder)
    rel.release(repo.root, repo.keys, repo.build)
    line = next(x for x in capsys.readouterr().out.splitlines() if x.startswith("gh "))
    argv = parse(line, tmp_path)
    assert argv[:-1] == wanted_argv(repo.top)
    assert argv[-1].strip() and not argv[-1].startswith("-")  # a note
    assert all(argv)


def test_the_output_says_where_to_run_the_command(rel, repo, capsys):
    rel.release(repo.root, repo.keys, repo.build)
    assert "from inside the repository" in capsys.readouterr().out


def test_windows_may_run_the_build_script(rel, tmp_path, monkeypatch):
    calls = []
    monkeypatch.setattr(rel.subprocess, "run", lambda cmd: calls.append(cmd) or subprocess.CompletedProcess(cmd, 0))
    monkeypatch.setattr(rel.os, "name", "nt")
    rel.run_build(tmp_path, "esp32s3", "k.pem")
    assert calls[0][:6] == ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(tmp_path / "build.ps1")]
