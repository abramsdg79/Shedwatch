"""release.py, with throwaway keys and Git repositories in temporary folders."""

import hashlib
import importlib.util
import json
import os
import shutil
import struct
import subprocess
import sys
import zipfile
from pathlib import Path

import pytest
from bundles import table
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.utils import decode_dss_signature

FIRMWARE = Path(__file__).resolve().parents[2]
VERSION = "1.2.3"
FILES = {"manifest.json", "bootloader.bin", "partition-table.bin", "ota_data_initial.bin", "shedwatch-esp32.bin"}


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
    """A repository like this one, with its release key's public half committed."""

    def __init__(self, tmp):
        self.key = new_key()
        self.key_path = tmp / "outside" / "release.pem"
        self.key_path.parent.mkdir()
        self.key_path.write_bytes(private_pem(self.key))
        self.top = tmp / "repo"
        self.root = self.top / "firmware"
        (self.root / "keys").mkdir(parents=True)
        (self.root / "version.txt").write_text(VERSION + "\n")
        (self.root / "keys/release_public.pem").write_bytes(public_pem(self.key))
        shutil.copy(FIRMWARE.parent / ".gitignore", self.top)
        git(tmp, "init", "-q", str(self.top))
        self.commit()
        git(self.top, "tag", "v" + VERSION)
        self.builds = 0
        # What the pretend build makes
        self.sign_with = self.embed = self.key
        self.version = self.app_version = VERSION
        self.project = self.app_project = "shedwatch-esp32"
        self.git = None
        self.after = lambda dist: None

    def commit(self):
        git(self.top, "add", "-A")
        git(self.top, "commit", "-q", "-m", "x")

    def retag(self, tag="v" + VERSION):
        git(self.top, "tag", "-f", tag)

    def label(self):
        return git(self.root, "describe", "--always", "--dirty", "--abbrev=7", "--exclude", "*")

    def app(self, elf):
        head = bytearray(512)
        head[0] = 0xE9  # an app image header, for the classic chip (ID 0)
        struct.pack_into("<I12x32s32s64x32s", head, 32, 0xABCD5432, self.app_version.encode(),
                         self.app_project.encode(), elf)
        body = bytes(head) + raw(self.embed) + os.urandom(64)
        r, s = decode_dss_signature(self.sign_with.sign(body, ec.ECDSA(hashes.SHA256())))
        return body + bytes(4) + r.to_bytes(32, "big") + s.to_bytes(32, "big")

    def build(self, root, key):
        self.builds += 1
        assert root == self.root and key == self.key_path
        elf = os.urandom(32)
        self.write(root / "dist", {
            "bootloader.bin": (0x1000, b"\xe9" + bytes(299)), "partition-table.bin": (0x8000, table("4mb")),
            "ota_data_initial.bin": (0xF000, b"o" * 300), "shedwatch-esp32.bin": (0x20000, self.app(elf)),
        }, elf.hex())
        self.after(root / "dist")

    def write(self, dist, files, build_id):
        dist.mkdir()
        for name, (_, data) in files.items():
            (dist / name).write_bytes(data)
        (dist / "manifest.json").write_text(json.dumps({
            "project": self.project, "version": self.version, "build_id": build_id,
            "git": self.git or self.label(), "chip": "esp32",
            "files": [{"name": n, "offset": o, "size": len(d), "sha256": hashlib.sha256(d).hexdigest()}
                      for n, (o, d) in files.items()],
        }))


@pytest.fixture
def repo(tmp_path):
    return Repo(tmp_path)


def refused(rel, repo, text, built=False):
    with pytest.raises(rel.Refused, match=text):
        rel.release(repo.root, repo.key_path, repo.build)
    assert repo.builds == int(built)
    out = repo.root / "dist-release"
    assert not out.exists() or not list(out.iterdir())


def test_release_writes_a_flat_zip_and_prints_the_command(rel, repo, capsys):
    out = rel.release(repo.root, repo.key_path, repo.build)
    assert out == repo.root / "dist-release" / "shedwatch-esp32-1.2.3.zip"
    assert [p.name for p in out.parent.iterdir()] == [out.name]
    with zipfile.ZipFile(out) as z:
        assert len(z.namelist()) == 5 and set(z.namelist()) == FILES
        for name in FILES:
            assert z.read(name) == (repo.root / "dist" / name).read_bytes()
    assert rel.bundle.load(out).version == VERSION
    text = capsys.readouterr().out
    command = next(line for line in text.splitlines() if line.startswith("gh "))
    assert command.startswith("gh release create v1.2.3 ") and str(out) in command and "--verify-tag" in command
    assert "NOTICE" in command and "THIRD-PARTY-LICENSES.txt" in command
    assert str(repo.key_path) not in text and "PRIVATE" not in text
    assert git(repo.top, "status", "--porcelain", "--untracked-files=all") == ""


def test_an_annotated_tag_and_another_tag_are_fine(rel, repo):
    git(repo.top, "tag", "-d", "v" + VERSION)
    git(repo.top, "tag", "-a", "-m", "x", "v" + VERSION)
    git(repo.top, "tag", "other")
    assert rel.release(repo.root, repo.key_path, repo.build).is_file()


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
        rel.release(repo.root, repo.key_path, repo.build)
    assert ("P-256" if what == "wrong curve" else "unencrypted PEM") in str(e.value)
    assert "SECRET" not in str(e.value) and repo.builds == 0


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
    rel.release(repo.root, repo.key_path, repo.build)
    repo.builds = 0

    def build(root, key):
        repo.builds += 1  # says it worked, writes nothing

    repo.build = build
    refused(rel, repo, "no dist folder", built=True)
    assert not (repo.root / "dist").exists()


def test_old_objects_are_not_reused(rel, repo):
    (repo.root / "build").mkdir()
    (repo.root / "build" / "old.o").write_text("x")
    repo.after = lambda dist: (_ for _ in ()).throw(AssertionError) if (dist.parent / "build").exists() else None
    rel.release(repo.root, repo.key_path, repo.build)


def test_an_old_build_with_very_long_paths_is_deleted(rel, repo):
    prefix = "\\\\?\\" if os.name == "nt" else ""
    deep = prefix + os.path.join(str(repo.root.resolve()), "build", "a" * 100, "b" * 100, "c" * 100)
    os.makedirs(deep)
    with open(os.path.join(deep, "x.o"), "w"):
        pass
    rel.release(repo.root, repo.key_path, repo.build)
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
    rel.release(repo.root, repo.key_path, repo.build)
    repo.builds = 0
    repo.sign_with = new_key()
    refused(rel, repo, "signature doesn't verify", built=True)


def test_write_public_key(rel, repo, capsys):
    out = repo.root / "keys/release_public.pem"
    committed = out.read_bytes()
    with pytest.raises(rel.Refused, match="already exists"):
        rel.write_public(repo.root, repo.key_path)
    assert out.read_bytes() == committed
    out.unlink()
    rel.write_public(repo.root, repo.key_path)
    assert out.read_bytes() == committed
    assert "PRIVATE" not in capsys.readouterr().out
    out.unlink()
    repo.key_path.unlink()
    with pytest.raises(rel.Refused, match="never creates a key"):
        rel.write_public(repo.root, repo.key_path)
    assert not out.exists() and not repo.key_path.exists()


def test_run_build_passes_only_the_key_and_fails_with_the_build(rel, tmp_path, monkeypatch):
    calls = []

    def run(cmd, **kw):
        calls.append(cmd)
        return subprocess.CompletedProcess(cmd, code)

    monkeypatch.setattr(rel.subprocess, "run", run)
    code = 0
    rel.run_build(tmp_path, tmp_path / "k.pem")
    script = "build.ps1" if os.name == "nt" else "build.sh"
    assert calls[0][-3:] == [str(tmp_path / script), "--key", str(tmp_path / "k.pem")]  # never --generate-key
    code = 1
    with pytest.raises(rel.Refused, match="build failed"):
        rel.run_build(tmp_path, tmp_path / "k.pem")


def test_a_refusal_exits_non_zero(rel, monkeypatch):
    monkeypatch.setattr(rel, "release", lambda *a: (_ for _ in ()).throw(rel.Refused("no")))
    with pytest.raises(SystemExit) as e:
        rel.main(["--key", "x"])
    assert e.value.code == "Refused: no"


def test_the_key_is_required(rel):
    with pytest.raises(SystemExit) as e:
        rel.main([])
    assert e.value.code == 2


def test_gitignore_hides_private_keys_but_not_the_public_one(tmp_path):
    shutil.copy(FIRMWARE.parent / ".gitignore", tmp_path)
    git(tmp_path, "init", "-q")
    keys = tmp_path / "firmware" / "keys"
    keys.mkdir(parents=True)
    for name in ("release_public.pem", "README.md", "release.pem", "release.key", "esp32-signing-key.pem"):
        (keys / name).write_text("x")
    (tmp_path / "firmware" / "esp32-signing-key.pem").write_text("x")
    (tmp_path / "other.pem").write_text("x")
    shown = git(tmp_path, "ls-files", "--others", "--exclude-standard").splitlines()
    assert shown == [".gitignore", "firmware/keys/README.md", "firmware/keys/release_public.pem"]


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


@pytest.mark.parametrize("name", ["build", "dist", "dist-release"])
def test_a_link_in_place_of_a_folder_is_refused(rel, repo, victim, name):
    first = repo.root / "build" / "keep.o"
    if name != "build":
        first.parent.mkdir()
        first.write_text("x")
    link_dir(repo.root / name, victim)
    with pytest.raises(rel.Refused, match="is a link"):
        rel.release(repo.root, repo.key_path, repo.build)
    assert survived(victim) and repo.builds == 0
    assert name == "build" or first.exists()  # all are checked before any is deleted


def test_a_link_in_place_of_the_firmware_folder_is_refused(rel, repo, tmp_path):
    moved = tmp_path / "moved"
    repo.root.rename(moved)
    link_dir(repo.root, moved)
    (moved / "build").mkdir()
    (moved / "build" / "file").write_text("x")
    with pytest.raises(rel.Refused, match="is a link"):
        rel.release(repo.root, repo.key_path, repo.build)
    with pytest.raises(rel.Refused, match="is a link"):
        rel.clean(repo.root, "build")
    assert (moved / "build" / "file").exists() and repo.builds == 0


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
    rel.release(repo.root, repo.key_path, repo.build)
    assert not (repo.root / "build").exists()
    assert survived(victim)


@pytest.mark.parametrize("to_dir", [False, True])
def test_symlinks_inside_a_folder_are_removed_not_followed(rel, repo, victim, to_dir):
    (repo.root / "build").mkdir()
    try:
        (repo.root / "build" / "link").symlink_to(victim if to_dir else victim / "file", target_is_directory=to_dir)
    except OSError:
        pytest.skip("can't make symlinks here")
    rel.release(repo.root, repo.key_path, repo.build)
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
    rel.release(repo.root, repo.key_path, repo.build)
    assert not (repo.root / "build").exists()


# ---- files Git doesn't show ----

@pytest.mark.parametrize("where", ["info/exclude", "core.excludesFile", ".gitignore"])
@pytest.mark.parametrize("name", ["sdkconfig.defaults.esp32", "main/extra.h", "components/x/CMakeLists.txt",
                                  "tools/json.py", "tools/shedwatch_esp32/extra.py", "sdkconfig", " build/x.c", "buildx/x.c", "main/build/x.c",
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
                 "dist-release/x.zip", "__pycache__/release.cpython-313.pyc",
                 "tools/shedwatch_esp32/__pycache__/bundle.cpython-313.pyc", "tools/build/lib/x.py",
                 "tools/shedwatch_esp32.egg-info/PKG-INFO", "tools/.pytest_cache/README.md"):
        (repo.root / name).parent.mkdir(parents=True, exist_ok=True)
        (repo.root / name).write_text("x")
    (repo.top / ".git/info/exclude").write_text("/firmware/**\n")
    (repo.top / "outside.pem").write_text("x")  # ignored, and not read by the build
    assert rel.release(repo.root, repo.key_path, repo.build).is_file()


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
            str(top / "NOTICE"), str(root / "THIRD-PARTY-LICENSES.txt"), "--verify-tag",
            "--title", "ESP32 firmware 1.2.3", "--notes"]


@pytest.mark.parametrize("parse", [parse_sh, parse_powershell], ids=["sh", "powershell"])
@pytest.mark.parametrize("folder", ["plain", "with spaces", "a $HOME b", "a;b&c (d) `e %PATH% #!", "d'Arc"])
def test_the_printed_command_means_what_it_says(rel, tmp_path, capsys, parse, folder):
    if "'" in folder and (parse is parse_sh) == (os.name == "nt"):
        pytest.skip("a quote in a path is written for this system's own shell")
    (tmp_path / folder).mkdir()
    repo = Repo(tmp_path / folder)
    rel.release(repo.root, repo.key_path, repo.build)
    line = next(x for x in capsys.readouterr().out.splitlines() if x.startswith("gh "))
    argv = parse(line, tmp_path)
    assert argv[:-1] == wanted_argv(repo.top)
    assert argv[-1].strip() and not argv[-1].startswith("-")  # a note
    assert all(argv)


def test_the_output_says_where_to_run_the_command(rel, repo, capsys):
    rel.release(repo.root, repo.key_path, repo.build)
    assert "from inside the repository" in capsys.readouterr().out


def test_windows_may_run_the_build_script(rel, tmp_path, monkeypatch):
    calls = []
    monkeypatch.setattr(rel.subprocess, "run", lambda cmd: calls.append(cmd) or subprocess.CompletedProcess(cmd, 0))
    monkeypatch.setattr(rel.os, "name", "nt")
    rel.run_build(tmp_path, "k.pem")
    assert calls[0][:6] == ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(tmp_path / "build.ps1")]
