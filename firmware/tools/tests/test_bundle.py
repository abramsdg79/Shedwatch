import hashlib
import json
import stat
import zipfile
from pathlib import Path

import pytest
from bundles import app_image, bootloader_image, make_files, make_manifest, table, write_dir, write_zip

from shedwatch_esp32 import bundle
from shedwatch_esp32.bundle import BundleError


def test_loads_dir_and_zip(tmp_path):
    for b in (bundle.load(write_dir(tmp_path / "d")), bundle.load(write_zip(tmp_path / "b.zip"))):
        assert b.version == "0.1.0" and b.chip == "esp32"
        assert b.files[1].data == table("4mb")
        assert [f.name for f in b.files] == [
            "bootloader.bin", "partition-table.bin", "ota_data_initial.bin", "shedwatch-esp32.bin"]
        assert [f.offset for f in b.files] == [0x1000, 0x8000, 0xF000, 0x20000]
        assert b.files[3].data == make_files()["shedwatch-esp32.bin"]


def bad_manifest(tmp_path, mutate):
    files = make_files()
    m = make_manifest(files)
    mutate(m)
    return write_dir(tmp_path / "d", files, m)


def test_bad_sha256(tmp_path):
    files = make_files()
    d = write_dir(tmp_path / "d", files)
    (d / "shedwatch-esp32.bin").write_bytes(b"\x09" * 50000)
    with pytest.raises(BundleError, match="SHA-256"):
        bundle.load(d)


def test_wrong_size(tmp_path):
    files = make_files()
    d = write_dir(tmp_path / "d", files)
    (d / "shedwatch-esp32.bin").write_bytes(files["shedwatch-esp32.bin"] + b"x")
    with pytest.raises(BundleError, match="size"):
        bundle.load(d)


@pytest.mark.parametrize("chip", ["ESP32", "esp32s2", "", None, "esp32c3"])
def test_wrong_chip(tmp_path, chip):
    d = bad_manifest(tmp_path, lambda m: m.__setitem__("chip", chip))
    with pytest.raises(BundleError, match="chip"):
        bundle.load(d)


def test_missing_file(tmp_path):
    d = write_dir(tmp_path / "d")
    (d / "ota_data_initial.bin").unlink()
    with pytest.raises(BundleError, match="ota_data_initial.bin"):
        bundle.load(d)


def test_manifest_lacks_a_required_file(tmp_path):
    d = bad_manifest(tmp_path, lambda m: m["files"].pop(2))
    with pytest.raises(BundleError, match="ota_data_initial.bin"):
        bundle.load(d)


def test_missing_manifest(tmp_path):
    (tmp_path / "d").mkdir()
    with pytest.raises(BundleError, match="manifest"):
        bundle.load(tmp_path / "d")
    with pytest.raises(BundleError):
        bundle.load(tmp_path / "nothing")


def test_manifest_not_json(tmp_path):
    d = write_dir(tmp_path / "d")
    (d / "manifest.json").write_text("{nope")
    with pytest.raises(BundleError, match="manifest"):
        bundle.load(d)


def test_overlapping_offsets(tmp_path):
    # the app moved onto the partition table's sector
    d = bad_manifest(tmp_path, lambda m: m["files"][3].__setitem__("offset", 0x8000))
    with pytest.raises(BundleError, match="overlap"):
        bundle.load(d)


def test_overlap_within_a_sector(tmp_path):
    # bootloader is 3000 bytes at 0x1000; erase is per 4 KiB sector
    d = bad_manifest(tmp_path, lambda m: m["files"][1].__setitem__("offset", 0x1000 + 3500))
    with pytest.raises(BundleError):
        bundle.load(d)


@pytest.mark.parametrize("offset", [0x9000, 0xE000, 0xB000])
def test_nvs_range_refused(tmp_path, offset):
    d = bad_manifest(tmp_path, lambda m: m["files"][0].__setitem__("offset", offset))
    with pytest.raises(BundleError, match="(?i)wi-fi|nvs|settings"):
        bundle.load(d)


def test_file_running_into_nvs_refused(tmp_path):
    files = make_files()
    files["bootloader.bin"] = b"\x01" * 0x8100  # from 0x1000 reaches 0x9100
    m = make_manifest(files)
    m["files"][1]["offset"] = 0x20000  # keep the others clear of it
    m["files"][2]["offset"] = 0x30000
    m["files"][3]["offset"] = 0x40000
    d = write_dir(tmp_path / "d", files, m)
    with pytest.raises(BundleError, match="(?i)wi-fi|nvs|settings"):
        bundle.load(d)


def test_past_flash_end_refused(tmp_path):
    d = bad_manifest(tmp_path, lambda m: m["files"][3].__setitem__("offset", 0x3FF000))
    with pytest.raises(BundleError, match="4 MB|flash"):
        bundle.load(d)


@pytest.mark.parametrize("offset", [0x1001, -4096, "0x1000", 1.5, True])
def test_bad_offset(tmp_path, offset):
    d = bad_manifest(tmp_path, lambda m: m["files"][0].__setitem__("offset", offset))
    with pytest.raises(BundleError):
        bundle.load(d)


@pytest.mark.parametrize("file, offset", [
    (0, 0x0), (0, 0x2000), (1, 0x12000), (2, 0x10000), (2, 0x11000), (3, 0x30000), (3, 0x21000), (3, 0x1A0000)])
@pytest.mark.parametrize("write", [write_dir, write_zip])
def test_a_file_at_another_offset_is_refused(tmp_path, write, file, offset):
    files = make_files()
    m = make_manifest(files)
    m["files"][file]["offset"] = offset
    with pytest.raises(BundleError, match="belongs at|invalid flash offset"):
        bundle.load(write(tmp_path / "b", files, m))


def test_two_files_that_swapped_places_are_refused(tmp_path):
    def swap(m):
        m["files"][1]["offset"], m["files"][3]["offset"] = 0x20000, 0x8000

    files = {**make_files(), "shedwatch-esp32.bin": bytes(3072)}  # so that neither overlaps anything
    m = make_manifest(files)
    swap(m)
    with pytest.raises(BundleError, match="belongs at"):
        bundle.load(write_dir(tmp_path / "d", files, m))


@pytest.mark.parametrize("project", ["", "other", "shedwatch-esp32 ", "Shedwatch-ESP32", "shedwatch-esp32\x00"])
@pytest.mark.parametrize("write", [write_dir, write_zip])
def test_another_project_is_refused(tmp_path, write, project):
    files = make_files()
    with pytest.raises(BundleError, match="not shedwatch-esp32"):
        bundle.load(write(tmp_path / "b", files, make_manifest(files, project=project)))


def test_the_offsets_are_those_of_the_build():
    """As in partitions.csv; the bootloader's and the table's are ESP-IDF's."""
    firmware = Path(__file__).resolve().parents[2]
    rows = [[c.strip() for c in l.split(",")] for l in (firmware / "partitions.csv").read_text().splitlines() if l and l[0] != "#"]
    at = {r[0]: int(r[3], 16) for r in rows}
    assert bundle.OFFSETS == {
        "bootloader.bin": 0x1000, "partition-table.bin": 0x8000,
        "ota_data_initial.bin": at["otadata"], "shedwatch-esp32.bin": at["ota_0"]}


@pytest.mark.parametrize("name", ["../bootloader.bin", "/etc/passwd", "C:\\x.bin", "a/b.bin", "..", "evil.bin", "", 5])
def test_bad_names_in_manifest(tmp_path, name):
    d = bad_manifest(tmp_path, lambda m: m["files"][0].__setitem__("name", name))
    with pytest.raises(BundleError):
        bundle.load(d)


def test_duplicate_manifest_entries(tmp_path):
    d = bad_manifest(tmp_path, lambda m: m["files"].append(dict(m["files"][0])))
    with pytest.raises(BundleError, match="(?i)duplicate|twice"):
        bundle.load(d)


def test_oversized_app(tmp_path):
    files = make_files()
    files["shedwatch-esp32.bin"] = b"\x00" * (0x180000 + 1)
    with pytest.raises(BundleError, match="(?i)large|size"):
        bundle.load(write_dir(tmp_path / "d", files))


def test_zero_size_file(tmp_path):
    files = make_files()
    files["bootloader.bin"] = b""
    with pytest.raises(BundleError):
        bundle.load(write_dir(tmp_path / "d", files))


def test_dir_symlink_refused(tmp_path):
    d = write_dir(tmp_path / "d")
    target = tmp_path / "real.bin"
    target.write_bytes((d / "bootloader.bin").read_bytes())
    (d / "bootloader.bin").unlink()
    try:
        (d / "bootloader.bin").symlink_to(target)
    except (OSError, NotImplementedError):
        pytest.skip("symlinks unavailable")
    with pytest.raises(BundleError, match="(?i)link|regular"):
        bundle.load(d)


def test_unknown_fields_in_manifest_tolerated(tmp_path):
    d = bad_manifest(tmp_path, lambda m: m.__setitem__("future", 1))
    assert bundle.load(d).version == "0.1.0"


# ---- ZIP ----

@pytest.mark.parametrize("name", [
    "../evil.bin", "sub/../../evil.bin", "/abs.bin", "\\abs.bin", "C:/x.bin", "C:x.bin", "a\\b.bin", "dir/", "x/y.bin",
])
def test_zip_bad_member_names(tmp_path, name):
    z = write_zip(tmp_path / "b.zip", extra=[(name, b"data")])
    with pytest.raises(BundleError, match="unsafe"):
        bundle.load(z)


def test_zip_unknown_member(tmp_path):
    z = write_zip(tmp_path / "b.zip", extra=[("readme.txt", b"hi")])
    with pytest.raises(BundleError, match="readme.txt"):
        bundle.load(z)


def test_zip_duplicate_members(tmp_path):
    with pytest.warns(UserWarning):
        z = write_zip(tmp_path / "b.zip", extra=[("bootloader.bin", b"other")])
    with pytest.raises(BundleError, match="(?i)duplicate|twice"):
        bundle.load(z)


def test_zip_symlink_member(tmp_path):
    path = tmp_path / "b.zip"
    write_zip(path)
    with zipfile.ZipFile(path, "a") as z:
        info = zipfile.ZipInfo("link.bin")
        info.create_system = 3
        info.external_attr = (stat.S_IFLNK | 0o777) << 16
        z.writestr(info, "bootloader.bin")
    with pytest.raises(BundleError):
        bundle.load(path)


def test_zip_symlink_replacing_a_listed_file(tmp_path):
    files = make_files()
    path = tmp_path / "b.zip"
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("manifest.json", json.dumps(make_manifest(files)))
        for n, data in files.items():
            info = zipfile.ZipInfo(n)
            info.create_system = 3
            if n == "bootloader.bin":
                info.external_attr = (stat.S_IFLNK | 0o777) << 16
            z.writestr(info, data)
    with pytest.raises(BundleError, match="(?i)link"):
        bundle.load(path)


def zip_with_mode(path, mode, system, name="bootloader.bin"):
    """Every member's attributes are explicit: what writestr() picks depends on the OS. They are set after
    writing, because writestr() replaces 0."""
    files = make_files()
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("manifest.json", json.dumps(make_manifest(files)))
        for n, data in files.items():
            z.writestr(n, data)
        for info in z.infolist():
            info.create_system = 3
            info.external_attr = (stat.S_IFREG | 0o644) << 16
        z.getinfo(name).create_system = system
        z.getinfo(name).external_attr = mode << 16
    with zipfile.ZipFile(path) as z:  # the file holds what the test means it to
        assert (z.getinfo(name).external_attr >> 16, z.getinfo(name).create_system) == (mode, system)
    return path


@pytest.mark.parametrize("system", [0, 3, 19], ids=["dos", "unix", "macos"])
@pytest.mark.parametrize("mode", [0, 0o600, 0o644, 0o4755, stat.S_IFREG, stat.S_IFREG | 0o600, stat.S_IFREG | 0o755],
                         ids=oct)
@pytest.mark.parametrize("name", ["manifest.json", "bootloader.bin"])
def test_zip_member_with_no_file_type_or_a_regular_one_is_accepted(tmp_path, name, mode, system):
    assert bundle.load(zip_with_mode(tmp_path / "b.zip", mode, system, name)).version == "0.1.0"


@pytest.mark.parametrize("system", [0, 3, 19], ids=["dos", "unix", "macos"])
@pytest.mark.parametrize("perms", [0, 0o644])
@pytest.mark.parametrize("kind", [stat.S_IFLNK, stat.S_IFDIR, stat.S_IFCHR, stat.S_IFBLK, stat.S_IFIFO, stat.S_IFSOCK],
                         ids=["symlink", "directory", "char device", "block device", "fifo", "socket"])
@pytest.mark.parametrize("name", ["manifest.json", "bootloader.bin"])
def test_zip_member_of_another_type_is_refused(tmp_path, name, kind, perms, system):
    with pytest.raises(BundleError, match="link or folder"):
        bundle.load(zip_with_mode(tmp_path / "b.zip", kind | perms, system, name))


@pytest.mark.parametrize("mode", [0, 0o755, stat.S_IFREG | 0o644, stat.S_IFDIR | 0o755], ids=oct)
@pytest.mark.parametrize("name", ["dir/", "bootloader.bin/"])
def test_zip_directory_name_is_refused_whatever_its_mode(tmp_path, name, mode):
    path = write_zip(tmp_path / "b.zip")
    with zipfile.ZipFile(path, "a") as z:
        z.writestr(name, b"")
        for info in z.infolist():
            info.create_system = 3
            info.external_attr = (stat.S_IFREG | 0o644) << 16
        z.getinfo(name).external_attr = mode << 16
    with pytest.raises(BundleError, match="unsafe|folder"):
        bundle.load(path)


def test_zip_oversized_member(tmp_path):
    files = make_files()
    files["shedwatch-esp32.bin"] = b"\x00" * (0x180000 + 5)
    m = make_manifest(files)
    z = write_zip(tmp_path / "b.zip", files, m)
    with pytest.raises(BundleError, match="(?i)large|size"):
        bundle.load(z)


def test_zip_member_lies_about_its_size(tmp_path, monkeypatch):
    # a header that claims little but inflates to a lot: the read is capped
    files = make_files()
    path = write_zip(tmp_path / "b.zip", files)
    real = zipfile.ZipFile.getinfo

    def lying(self, name):
        info = real(self, name)
        if name == "shedwatch-esp32.bin":
            info.file_size = 10
        return info

    big = {**files, "shedwatch-esp32.bin": b"\x00" * 0x180100}
    path2 = write_zip(tmp_path / "c.zip", big, make_manifest(files))
    monkeypatch.setattr(zipfile.ZipFile, "getinfo", lying)
    with pytest.raises(BundleError, match="too large|damaged"):
        bundle.load(path2)


def test_zip_oversized_manifest(tmp_path):
    files = make_files()
    m = make_manifest(files, padding="x" * 200000)
    with pytest.raises(BundleError, match="(?i)large|size"):
        bundle.load(write_zip(tmp_path / "b.zip", files, m))


def test_zip_not_a_zip(tmp_path):
    p = tmp_path / "b.zip"
    p.write_bytes(b"not a zip")
    with pytest.raises(BundleError, match="(?i)zip"):
        bundle.load(p)


def test_zip_bad_sha(tmp_path):
    files = make_files()
    m = make_manifest(files)
    m["files"][3]["sha256"] = hashlib.sha256(b"x").hexdigest()
    with pytest.raises(BundleError, match="SHA-256"):
        bundle.load(write_zip(tmp_path / "b.zip", files, m))


def test_zip_extraction_never_touches_disk(tmp_path, monkeypatch):
    import tempfile
    monkeypatch.setattr(tempfile, "mkdtemp", lambda *a, **k: pytest.fail("temp dir used"))
    monkeypatch.setattr(zipfile.ZipFile, "extract", lambda *a, **k: pytest.fail("extract used"))
    monkeypatch.setattr(zipfile.ZipFile, "extractall", lambda *a, **k: pytest.fail("extractall used"))
    assert bundle.load(write_zip(tmp_path / "b.zip")).version == "0.1.0"


# ---- damaged downloads ----

def _deflated_zip(path):
    import random
    rnd = random.Random(7)
    words = [bytes(rnd.randrange(256) for _ in range(6)) for _ in range(12)]
    random_bytes = lambda size: b"".join(rnd.choice(words) for _ in range(size // 6))
    files = {**make_files(layouts=()), "bootloader.bin": bootloader_image()[:24] + random_bytes(3000), "ota_data_initial.bin": random_bytes(8190),
             "shedwatch-esp32.bin": app_image()[:24] + random_bytes(6000)}
    # the sizes differ from bundles.make_files, so build the manifest from these
    manifest = make_manifest(files)
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("manifest.json", json.dumps(manifest))
        for n, data in files.items():
            z.writestr(n, data)
    return path


def test_every_damaged_byte_is_a_bundle_error_never_anything_else(tmp_path):
    good = _deflated_zip(tmp_path / "good.zip").read_bytes()
    assert bundle.load(tmp_path / "good.zip").version == "0.1.0"
    with zipfile.ZipFile(tmp_path / "good.zip") as z:
        info = z.getinfo("shedwatch-esp32.bin")
    first = info.header_offset
    last = first + 30 + len(info.filename) + info.compress_size  # local header and compressed data
    assert info.compress_type == zipfile.ZIP_DEFLATED and last - first > 100
    bad = tmp_path / "bad.zip"
    outcomes = set()
    for i in range(first, last):
        data = bytearray(good)
        data[i] ^= 0xFF
        bad.write_bytes(bytes(data))
        try:
            bundle.load(bad)
            outcomes.add("loaded")
        except BundleError as e:
            outcomes.add("refused")
            assert str(e)
    assert "refused" in outcomes


def test_corrupt_deflate_stream_names_a_damaged_download(tmp_path):
    good = _deflated_zip(tmp_path / "good.zip").read_bytes()
    start = good.index(b"bootloader.bin") + len("bootloader.bin") + 10
    seen = set()
    bad = tmp_path / "bad.zip"
    for i in range(start, start + 400):
        data = bytearray(good)
        data[i] ^= 0xA5
        bad.write_bytes(bytes(data))
        try:
            bundle.load(bad)
        except BundleError as e:
            seen.add(str(e))
    assert any("damaged" in m for m in seen)


@pytest.mark.parametrize("exc", [
    __import__("zlib").error("x"), EOFError("x"), __import__("lzma").LZMAError("x"), OSError("x"),
    RecursionError("x"), NotImplementedError("x"), RuntimeError("x"), ValueError("x"),
])
def test_reading_a_member_can_fail_in_any_way(tmp_path, monkeypatch, exc):
    path = write_zip(tmp_path / "b.zip")

    def boom(self, *a, **k):
        raise exc

    monkeypatch.setattr(zipfile.ZipFile, "open", boom)
    with pytest.raises(BundleError, match="damaged"):
        bundle.load(path)


@pytest.mark.parametrize("exc", [OSError("x"), EOFError("x"), ValueError("x"), RecursionError("x"), zipfile.LargeZipFile("x")])
def test_opening_the_zip_can_fail_in_any_way(tmp_path, monkeypatch, exc):
    path = write_zip(tmp_path / "b.zip")
    real = zipfile.ZipFile.__init__

    def boom(self, *a, **k):
        raise exc

    monkeypatch.setattr(zipfile.ZipFile, "__init__", boom)
    with pytest.raises(BundleError, match="damaged|unreadable"):
        bundle.load(path)


def test_deeply_nested_manifest(tmp_path):
    d = write_dir(tmp_path / "d")
    (d / "manifest.json").write_text("[" * 60000)  # under the 64 KiB cap, far over the parser's depth
    with pytest.raises(BundleError, match="isn't valid JSON"):
        bundle.load(d)


def test_unreadable_file_in_a_folder(tmp_path, monkeypatch):
    d = write_dir(tmp_path / "d")
    import builtins
    real = builtins.open

    def deny(file, *a, **k):
        if str(file).endswith("bootloader.bin"):
            raise PermissionError(13, "denied")
        return real(file, *a, **k)

    monkeypatch.setattr(builtins, "open", deny)
    with pytest.raises(BundleError, match="bootloader.bin"):
        bundle.load(d)


# ---- chips and layouts ----

def load_s3(tmp_path, mutate=None, app=None, **kw):
    files = make_files("esp32s3", **kw)
    if app is not None:
        files["shedwatch-esp32.bin"] = app
    m = make_manifest(files, "esp32s3")
    if mutate:
        mutate(m, files)
    return bundle.load(write_dir(tmp_path / "d", files, m))


def test_an_old_classic_manifest_without_layouts_loads_as_4mb_only(tmp_path):
    files = make_files(layouts=())
    m = make_manifest(files)
    assert "layouts" not in m
    b = bundle.load(write_dir(tmp_path / "d", files, m))
    assert list(b.layouts) == ["4mb"] and b.layouts["4mb"].name == "partition-table.bin"
    assert b.files_for("4mb") == b.files


def test_a_bundle_with_all_three_layouts(tmp_path):
    b = bundle.load(write_zip(tmp_path / "b.zip"))
    assert list(b.layouts) == ["4mb", "8mb", "16mb"]
    assert [b.layouts[k].data for k in b.layouts] == [table("4mb"), table("8mb"), table("16mb")]
    assert {f.offset for f in b.layouts.values()} == {0x8000}
    files = b.files_for("16mb")
    assert [f.name for f in files] == [
        "bootloader.bin", "partition-table-16mb.bin", "ota_data_initial.bin", "shedwatch-esp32.bin"]
    assert files[1].data == table("16mb") and files[0] == b.files[0] and files[3] == b.files[3]
    with pytest.raises(KeyError):
        b.files_for("2mb")


def test_s3_loads_with_its_bootloader_at_zero(tmp_path):
    b = load_s3(tmp_path)
    assert b.chip == "esp32s3" and [f.offset for f in b.files] == [0x0, 0x8000, 0xF000, 0x20000]
    assert list(b.layouts) == ["4mb", "8mb", "16mb"]


def test_s3_with_the_bootloader_at_0x1000_is_refused(tmp_path):
    with pytest.raises(BundleError, match="belongs at 0x0"):
        load_s3(tmp_path, lambda m, f: m["files"][0].__setitem__("offset", 0x1000))


def test_classic_with_the_bootloader_at_zero_is_refused(tmp_path):
    files = make_files()
    m = make_manifest(files)
    m["files"][0]["offset"] = 0
    with pytest.raises(BundleError, match="belongs at 0x1000"):
        bundle.load(write_dir(tmp_path / "d", files, m))


@pytest.mark.parametrize("chip", ["esp32c3", "esp32s2", "esp32s3 "])
def test_other_chips_are_refused(tmp_path, chip):
    files = make_files()
    with pytest.raises(BundleError, match="chip"):
        bundle.load(write_dir(tmp_path / "d", files, make_manifest(files, **{"chip": chip})))


def test_s3_bootloader_reaching_the_table_is_refused(tmp_path):
    def grow(m, files):
        files["bootloader.bin"] = b"\x01" * 0x8001
        m["files"][0].update(size=0x8001, sha256=hashlib.sha256(files["bootloader.bin"]).hexdigest())

    with pytest.raises(BundleError, match="overlap"):
        load_s3(tmp_path, grow)


def test_a_table_that_isnt_the_layout_it_claims_is_refused(tmp_path):
    def swap(m, files):
        files["partition-table-8mb.bin"] = table("16mb")
        entry = next(e for e in m["layouts"] if e["layout"] == "8mb")
        entry["sha256"] = hashlib.sha256(table("16mb")).hexdigest()

    with pytest.raises(BundleError, match="8mb"):
        load_s3(tmp_path, swap)


def test_the_main_table_must_be_the_4mb_one(tmp_path):
    files = make_files(layouts=())
    files["partition-table.bin"] = table("8mb")
    with pytest.raises(BundleError, match="4mb"):
        bundle.load(write_dir(tmp_path / "d", files))


def test_duplicate_unknown_and_4mb_layouts_are_refused(tmp_path):
    for mutate in (
        lambda m: m["layouts"].append(dict(m["layouts"][0])),
        lambda m: m["layouts"][0].__setitem__("layout", "32mb"),
        lambda m: m["layouts"][0].update(layout="4mb", name="partition-table.bin"),
        lambda m: m["layouts"][0].__setitem__("name", "partition-table-16mb.bin"),
        lambda m: m.__setitem__("layouts", {}),
        lambda m: m["layouts"].append("8mb"),
    ):
        files = make_files()
        m = make_manifest(files)
        mutate(m)
        with pytest.raises(BundleError):
            bundle.load(write_dir(tmp_path / "d", files, m))


def test_a_layout_with_a_wrong_sha256_is_refused(tmp_path):
    files = make_files()
    d = write_dir(tmp_path / "d", files)
    (d / "partition-table-8mb.bin").write_bytes(table("8mb")[:-1] + b"\x00")
    with pytest.raises(BundleError, match="SHA-256|size"):
        bundle.load(d)
    m = make_manifest(files)
    m["layouts"][0]["sha256"] = "0" * 64
    with pytest.raises(BundleError, match="SHA-256"):
        bundle.load(write_dir(tmp_path / "e", files, m))


def test_a_listed_layout_file_that_is_missing_is_refused(tmp_path):
    d = write_dir(tmp_path / "d")
    (d / "partition-table-16mb.bin").unlink()
    with pytest.raises(BundleError, match="partition-table-16mb.bin"):
        bundle.load(d)


@pytest.mark.parametrize("chip, other", [("esp32", "esp32s3"), ("esp32s3", "esp32")])
def test_an_app_for_another_chip_than_the_manifest_is_refused(tmp_path, chip, other):
    files = {**make_files(chip), "shedwatch-esp32.bin": app_image(other)}
    with pytest.raises(BundleError, match="app"):
        bundle.load(write_dir(tmp_path / "d", files, make_manifest(files, chip)))


@pytest.mark.parametrize("chip, other", [("esp32", "esp32s3"), ("esp32s3", "esp32")])
def test_a_bootloader_for_another_chip_than_the_manifest_is_refused(tmp_path, chip, other):
    files = {**make_files(chip), "bootloader.bin": bootloader_image(other)}
    with pytest.raises(BundleError, match="bootloader isn't an image for chip"):
        bundle.load(write_dir(tmp_path / "d", files, make_manifest(files, chip)))


SIGNED = app_image("esp32s3")


@pytest.mark.parametrize("app", [
    SIGNED[:-4096], SIGNED[:-1], SIGNED + b"\xff", SIGNED[:-4096] + b"\xe6" + SIGNED[-4095:],
    SIGNED[:-4095] + b"\x03" + SIGNED[-4094:], SIGNED[:4096],
], ids=["unsigned", "short", "long", "magic", "version", "one sector"])
def test_an_s3_app_without_a_signature_sector_is_refused(tmp_path, app):
    with pytest.raises(BundleError, match="app isn't signed"):
        load_s3(tmp_path, app=app)


def test_the_built_s3_bundle_loads():
    dist = Path(__file__).resolve().parents[2] / "dist-esp32s3"
    if not (dist / "manifest.json").is_file():
        pytest.skip("not built")
    assert bundle.load(dist).chip == "esp32s3"


@pytest.mark.parametrize("data", [b"\xe9" + bytes(5), b"\x00" + bytes(40), b"\xff" * 3000])
def test_a_bootloader_without_a_header_is_refused(tmp_path, data):
    files = {**make_files(), "bootloader.bin": data}
    with pytest.raises(BundleError, match="bootloader isn't an image"):
        bundle.load(write_dir(tmp_path / "d", files))


@pytest.mark.parametrize("app", [b"", b"\xe9" + bytes(5), b"\x00" + bytes(40)])
def test_an_app_without_a_header_is_refused(tmp_path, app):
    files = {**make_files(), "shedwatch-esp32.bin": app}
    with pytest.raises(BundleError):
        bundle.load(write_dir(tmp_path / "d", files))


def test_the_zip_allows_the_layout_tables_and_nothing_else_new(tmp_path):
    assert bundle.load(write_zip(tmp_path / "ok.zip")).version == "0.1.0"
    for name in ("partition-table-4mb.bin", "partition-table-32mb.bin", "partition-table-8mb.bin.bak"):
        z = write_zip(tmp_path / "b.zip", extra=[(name, b"data")])
        with pytest.raises(BundleError, match=name):
            bundle.load(z)
        (tmp_path / "b.zip").unlink()
