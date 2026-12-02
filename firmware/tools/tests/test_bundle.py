import hashlib
import json
import stat
import zipfile

import pytest
from bundles import make_files, make_manifest, write_dir, write_zip

from shedwatch_esp32 import bundle
from shedwatch_esp32.bundle import BundleError


def test_loads_dir_and_zip(tmp_path):
    for b in (bundle.load(write_dir(tmp_path / "d")), bundle.load(write_zip(tmp_path / "b.zip"))):
        assert b.version == "0.1.0" and b.chip == "esp32"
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


@pytest.mark.parametrize("chip", ["esp32s3", "ESP32", "", None, "esp32c3"])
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
    with pytest.raises(BundleError, match="too large|can.t be read"):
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
