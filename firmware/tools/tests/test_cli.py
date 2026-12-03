import io
import re
import sys

import pytest
from bundles import make_files, make_manifest, table, write_dir, write_zip
from conftest import BLANK, ESP32_OK, S3_OK, Clock, Device, FakeEsptool, FakeSerial

from shedwatch_esp32 import cli, flasher, layouts, serial_link
from shedwatch_esp32.serial_link import Link, Port

PASSWORD = "hunter2-correct-horse"
TOKEN_RE = re.compile(r"sw1_[0-9a-f]{64}")


def make_bundle(path, chip="esp32", extra=("8mb", "16mb")):
    files = make_files(chip, extra)
    return write_dir(path, files, make_manifest(files, chip))


class Harness:
    def __init__(self, tmp_path, device=None, esptool=None, ports=("COM7",), inputs=(), password=PASSWORD, reflash=False,
                 boot_s=3.0, reset_on_open=False, token_answer="yes", interactive=True,
                 chip="esp32", bundle_layouts=("8mb", "16mb"), layout_answer=None):
        self.layout_answer = layout_answer  # asked before the token
        self.token_answer = token_answer
        self.reflash = reflash
        self.device = device or Device()
        self.log = []
        self.clock = Clock()
        self.device.clock = self.clock
        self.ser = FakeSerial(self.device, self.log, clock=self.clock, boot_s=boot_s, reset_on_open=reset_on_open)
        self.out, self.err = io.StringIO(), io.StringIO()
        self.esptool = esptool or FakeEsptool()
        self.esptool.on_reset = self.ser.reboot
        self.inputs = list(inputs)
        self.prompts = []
        self.password = password
        self.getpass_calls = []
        self.opened = []
        self.ports = list(ports)
        self.bundle = make_bundle(tmp_path / "bundle", chip, bundle_layouts)

        def ask(prompt=""):
            self.prompts.append(prompt)
            if not self.inputs:
                raise AssertionError(f"unexpected prompt: {prompt!r}")
            return self.inputs.pop(0)

        def getpass(prompt=""):
            self.getpass_calls.append(prompt)
            return self.password

        def open_link(port):
            self.opened.append(port)
            return Link(port, factory=lambda p: self.ser, clock=self.clock, sleep=self.clock.sleep)

        self.env = cli.Env(
            stdout=self.out, stderr=self.err, input=ask, getpass=getpass, clock=self.clock,
            sleep=self.clock.sleep, list_ports=lambda: [p if isinstance(p, Port) else Port(p) for p in self.ports], open_link=open_link,
            esptool=self.esptool, can_ask=lambda: interactive,
        )

    def run(self, *argv):
        if argv[0] == "flash" and not self.reflash:
            # a first flash: no Shedwatch firmware answers until esptool has written one
            self.device.silent = True
            if self.token_answer is not None:  # "can't tell what the board had: create a token?"
                self.inputs.insert(0, self.token_answer)
            if self.layout_answer is not None:
                self.inputs.insert(0, self.layout_answer)
            inner = self.esptool.on_write
            self.esptool.on_write = lambda: (setattr(self.device, "silent", False), inner and inner())
        return cli.main(list(argv), env=self.env)

    @property
    def text(self):
        return self.out.getvalue() + self.err.getvalue()

    def sent(self):
        return [w for w in self.ser.written]


@pytest.fixture
def h(tmp_path):
    return Harness(tmp_path)


# ---------------- flash ----------------

def flash_args(h, *extra):
    return ["flash", "--bundle", str(h.bundle), "--port", "COM7", *extra]


def test_flash_new_device_sets_up_and_prints_token_once(tmp_path):
    h = Harness(tmp_path, inputs=["Home Net"])
    assert h.run(*flash_args(h)) == 0
    tokens = TOKEN_RE.findall(h.text)
    assert len(tokens) == 1 and tokens[0] == h.device.token
    assert "Save the token now: it can't be shown again." in h.out.getvalue()
    assert "192.168.1.50" in h.out.getvalue() and "02005e10a1c4" in h.out.getvalue()
    assert (h.device.ssid, h.device.password) == ("Home Net", PASSWORD)
    assert PASSWORD not in h.text
    assert len(h.getpass_calls) == 1


def test_flash_never_touches_nvs(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    h.run(*flash_args(h))
    (call,) = h.esptool.writes()
    assert "--erase-all" not in call and "-e" not in call and "--no-compress" not in call
    rest = call[call.index("write-flash") + 1:]
    pairs = [(a, b) for a, b in zip(rest, rest[1:]) if a.startswith("0x")]
    assert len(pairs) == 4  # includes ota_data_initial.bin
    assert any(b.endswith("ota_data_initial.bin") for _, b in pairs)
    for off, path in pairs:
        start = int(off, 16)
        end = start + ((h.esptool.sizes[path] + 0xFFF) & ~0xFFF)
        assert end <= 0x9000 or start >= 0xF000, (off, path)


def test_flash_runs_nothing_but_the_expected_commands(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    h.run(*flash_args(h))
    for call in h.esptool.calls:
        assert not any("efuse" in a.lower() for a in call)
        assert "erase-flash" not in call and "erase_flash" not in call
        assert any(a in ("flash-id", "read-flash", "write-flash") for a in call)
        if "flash-id" not in call:
            assert call[call.index("--chip") + 1] == "esp32"


def test_flash_temp_files_removed(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    h.run(*flash_args(h))
    import os
    (call,) = h.esptool.writes()
    path = next(a for a in call if a.endswith("bootloader.bin"))
    assert not os.path.exists(path) and not os.path.exists(os.path.dirname(path))


def test_flash_removes_temp_even_when_esptool_fails(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(flash_rc=2))
    h.run(*flash_args(h))
    import os
    (call,) = h.esptool.writes()
    path = next(a for a in call if a.endswith("bootloader.bin"))
    assert not os.path.exists(os.path.dirname(path))


def test_reflash_keeps_wifi_and_token(tmp_path):
    dev = Device(ssid="Old", password="oldpassword", token="sw1_" + "ab" * 32, wifi="connected", ip="10.0.0.5")
    h = Harness(tmp_path, device=dev, reflash=True)
    assert h.run(*flash_args(h)) == 0
    assert dev.token == "sw1_" + "ab" * 32 and (dev.ssid, dev.password) == ("Old", "oldpassword")
    assert not any(b'"set_' in w for w in h.sent())
    assert h.prompts == [] and h.getpass_calls == []
    assert not TOKEN_RE.search(h.text) and "10.0.0.5" in h.out.getvalue()
    assert "kept" in h.out.getvalue().lower()


def test_reflash_with_storage_read_error_asks_before_a_new_token(tmp_path):
    dev = Device(ssid="Old", password="oldpassword", token="sw1_" + "ab" * 32, wifi="connected", ip="10.0.0.5")
    h = Harness(tmp_path, device=dev, reflash=True, esptool=FakeEsptool(on_write=lambda: setattr(dev, "hide_config", True)),
                inputs=["no", "no"])
    h.run(*flash_args(h))
    assert dev.token == "sw1_" + "ab" * 32 and dev.ssid == "Old"
    assert not any(b'"set_' in w for w in h.sent())
    assert any("token" in p.lower() for p in h.prompts)
    assert any("wi-fi" in p.lower() for p in h.prompts)
    assert not TOKEN_RE.search(h.text)


def test_first_flash_asks_once_about_the_token_and_not_about_wifi(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    h.run(*flash_args(h))
    assert len(h.prompts) == 2
    assert "new board" in h.prompts[0] and h.prompts[1] == "Wi-Fi name (SSID): "
    assert h.device.token


def test_reflash_of_an_unconfigured_device_asks_first(tmp_path):
    # it answered before the flash, and has nothing saved: that can be a read error too
    h = Harness(tmp_path, device=Device(), reflash=True, inputs=["no", "no"])
    h.run(*flash_args(h))
    assert h.device.token is None and h.device.ssid is None
    assert len(h.prompts) == 2 and not TOKEN_RE.search(h.text)
    h2 = Harness(tmp_path / "2", device=Device(), reflash=True, inputs=["yes", "yes", "Home"])
    h2.run(*flash_args(h2))
    assert h2.device.token and h2.device.ssid == "Home"


def test_new_token_when_unreadable_before_but_confirmed(tmp_path):
    dev = Device(ssid="Old", password="oldpassword", token="sw1_" + "ab" * 32, wifi="connected", ip="10.0.0.5")
    h = Harness(tmp_path, device=dev, reflash=True, esptool=FakeEsptool(on_write=lambda: setattr(dev, "hide_config", True)),
                inputs=["yes", "no"])
    h.run(*flash_args(h))
    assert dev.token != "sw1_" + "ab" * 32  # replaced only after an explicit yes
    assert dev.ssid == "Old"  # the Wi-Fi answer was no


@pytest.mark.parametrize("state,expect", [
    ("auth_failed", "Probably the wrong password (or a weak signal)."),
    ("not_found", "network wasn't found"),
    ("no_ip", "no IP address"),
    ("connecting", "didn't connect"),
])
def test_each_wifi_failure_has_its_own_message(tmp_path, state, expect):
    h = Harness(tmp_path, device=Device(after_set_wifi=(state, "")), inputs=["Home"])
    h.run(*flash_args(h))
    messages = ["Probably the wrong password", "network wasn't found", "no IP address", "didn't connect within"]
    shown = [m for m in messages if m in h.text]
    assert len(shown) == 1 and expect.split(".")[0] in h.text


@pytest.mark.parametrize("info,msg", [
    ("Chip type:          ESP32-S31 (revision v0.1)\nDetected flash size: 8MB\n", "ESP32-S31"),
    ("Chip type:          ESP32-C3 (revision v0.4)\nDetected flash size: 4MB\n", "ESP32-C3"),
    ("Chip type:          ESP32-S2\nDetected flash size: 4MB\n", "ESP32-S2"),
    ("Chip type:          ESP32-H2\nDetected flash size: 4MB\n", "ESP32-H2"),
    ("Chip type:          ESP32-C6 (revision v0.1)\nDetected flash size: 4MB\n", "ESP32-C6"),
    ("Chip type:          ESP32-P4 (revision v1.0)\nDetected flash size: 16MB\n", "ESP32-P4"),
    ("something unexpected\nDetected flash size: 4MB\n", "chip type"),
    ("", "chip type"),
])
def test_flash_refuses_other_chips(tmp_path, info, msg):
    h = Harness(tmp_path, esptool=FakeEsptool(info=info))
    assert h.run(*flash_args(h)) != 0
    assert h.esptool.writes() == [] and msg in h.text


@pytest.mark.parametrize("chip", ["ESP32", "ESP32-D0WD-V3", "ESP32-D0WDQ6", "ESP32-D2WD", "ESP32-PICO-D4", "ESP32-U4WDH"])
def test_flash_accepts_classic_esp32_variants(tmp_path, chip):
    h = Harness(tmp_path, esptool=FakeEsptool(info=f"Chip type: {chip} (revision v3.1)\nDetected flash size: 4MB\n"),
                inputs=["Home"])
    assert h.run(*flash_args(h)) == 0 and len(h.esptool.writes()) == 1


@pytest.mark.parametrize("size", ["2MB", "1MB", "512KB", "Unknown"])
def test_flash_refuses_small_flash(tmp_path, size):
    h = Harness(tmp_path, esptool=FakeEsptool(info=f"Chip type: ESP32-D0WD-V3\nDetected flash size: {size}\n"))
    assert h.run(*flash_args(h)) != 0
    assert h.esptool.writes() == [] and "4 MB" in h.text


@pytest.mark.parametrize("size, answer", [("4MB", None), ("8MB", ""), ("16MB", "")])
def test_flash_accepts_4mb_and_up(tmp_path, size, answer):
    h = Harness(tmp_path, esptool=FakeEsptool(info=f"Chip type: ESP32-D0WD-V3\nDetected flash size: {size}\n"),
                inputs=["Home"], layout_answer=answer)
    assert h.run(*flash_args(h)) == 0


def test_esptool_missing(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(available=False))
    assert h.run(*flash_args(h)) != 0
    assert "esptool" in h.text and "pip install" in h.text
    assert h.opened == [] and h.esptool.calls == []


def test_failed_flash_message(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(flash_rc=2))
    assert h.run(*flash_args(h)) != 0
    low = h.text.lower()
    assert "unbootable" in low and "can simply be repeated" in low
    assert not TOKEN_RE.search(h.text)
    assert not any(b'"set_' in w for w in h.sent())


def test_flash_bad_bundle_writes_nothing(tmp_path):
    h = Harness(tmp_path)
    (h.bundle / "shedwatch-esp32.bin").write_bytes(b"corrupt")
    assert h.run(*flash_args(h)) != 0
    assert h.esptool.calls == [] and h.opened == []
    assert "SHA-256" in h.text or "wrong size" in h.text  # which check trips first is not the point


def test_flash_from_zip(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    z = write_zip(tmp_path / "b.zip")
    assert h.run("flash", "--bundle", str(z), "--port", "COM7") == 0
    assert len(h.esptool.writes()) == 1


def test_flash_default_bundle_is_dist(tmp_path, monkeypatch):
    h = Harness(tmp_path, inputs=["Home"])
    monkeypatch.setattr(cli, "default_bundles", lambda *a: {"esp32": h.bundle})
    assert h.run("flash", "--port", "COM7") == 0


def test_flash_waits_the_full_60s_for_an_ip_and_still_shows_the_token(tmp_path):
    h = Harness(tmp_path, device=Device(after_set_wifi=("connecting", "")), inputs=["Home"])
    assert h.run(*flash_args(h)) == 1
    waited = h.clock.t - h.device.wifi_set_at
    assert 60 <= waited <= 66
    assert "didn't connect within 60 seconds" in h.text
    assert len(TOKEN_RE.findall(h.text)) == 1  # the device did store it


def test_flash_shows_the_token_only_after_the_device_stored_it(tmp_path):
    h = Harness(tmp_path, device=Device(storage_error=True), inputs=["Home"])
    h.run(*flash_args(h))
    assert not TOKEN_RE.search(h.text)
    assert "No token was set" in h.text and "run erase and then flash" in h.text


@pytest.mark.parametrize("state", ["auth_failed", "not_found"])
def test_wifi_failure_keeps_waiting_full_time_and_shows_the_state(tmp_path, state):
    h = Harness(tmp_path, device=Device(after_set_wifi=(state, "")), inputs=["Home"])
    h.run(*flash_args(h))
    assert h.clock.t - h.device.wifi_set_at >= 60
    assert f"Wi-Fi: {state}" in h.out.getvalue()


def test_several_ports_listed_and_asked(tmp_path):
    h = Harness(tmp_path, ports=["COM3", "COM7", "COM9"], inputs=["2", "yes", "Home"],
                token_answer=None)
    assert h.run("flash", "--bundle", str(h.bundle)) == 0
    assert h.opened and set(h.opened) == {"COM7"}
    for p in ("COM3", "COM7", "COM9"):
        assert p in h.out.getvalue()
    assert all("COM7" in " ".join(c) for c in h.esptool.calls)


@pytest.mark.parametrize("answer", ["9", "0", "-1", "x", "", "3"])
def test_several_ports_bad_answer(tmp_path, answer):
    h = Harness(tmp_path, ports=["COM3", "COM7"], inputs=[answer])
    assert h.run("flash", "--bundle", str(h.bundle)) != 0
    assert "isn't one of the listed ports" in h.text and "Unexpected" not in h.text
    assert h.esptool.calls == [] and h.opened == []


def test_board_not_answering_is_reported(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(info="A fatal error occurred: Failed to connect to ESP32\n", info_rc=2))
    assert h.run(*flash_args(h)) != 0
    assert "Can't talk to the board" in h.text and "Failed to connect" in h.text
    assert h.esptool.writes() == []


def test_single_port_used_without_asking(tmp_path):
    h = Harness(tmp_path, ports=["COM4"], inputs=["Home"])
    assert h.run("flash", "--bundle", str(h.bundle)) == 0
    assert set(h.opened) == {"COM4"}
    assert not any("port" in p.lower() for p in h.prompts)


def test_no_ports(tmp_path):
    h = Harness(tmp_path, ports=[])
    assert h.run("flash", "--bundle", str(h.bundle)) != 0
    assert "--port" in h.text and h.esptool.calls == []


def test_port_cannot_look_like_an_option(tmp_path):
    h = Harness(tmp_path)
    with pytest.raises(SystemExit):  # argparse itself refuses it
        h.run("flash", "--bundle", str(h.bundle), "--port", "--after")
    assert h.run("flash", "--bundle", str(h.bundle), "--port=--after") != 0
    assert h.esptool.calls == []


def test_password_is_never_a_flag(tmp_path, capsys):
    h = Harness(tmp_path)
    with pytest.raises(SystemExit):
        cli.main(["flash", "--bundle", str(h.bundle), "--port", "COM7", "--password", "x"], env=h.env)
    with pytest.raises(SystemExit):
        cli.main(["configure", "--port", "COM7", "--ssid", "x", "--password", "y"], env=h.env)
    with pytest.raises(SystemExit):
        cli.main(["rotate-token", "--token", "x"], env=h.env)


def test_open_wifi_has_empty_password(tmp_path):
    h = Harness(tmp_path, inputs=["Cafe"], password="")
    h.run(*flash_args(h))
    assert h.device.ssid == "Cafe" and h.device.password == ""


@pytest.mark.parametrize("ssid,pw", [
    ("x" * 33, PASSWORD), ("", PASSWORD), ("ok", "short"), ("ok", "p" * 64), ("a\x00b", PASSWORD),
    ("ok", "pass\x00word1"),
])
def test_invalid_wifi_input_is_refused_locally(tmp_path, ssid, pw):
    h = Harness(tmp_path, inputs=[ssid], password=pw)
    assert h.run("configure", "--port", "COM7") == 1
    assert h.device.ssid is None
    assert not any(b"set_wifi" in w for w in h.sent())  # refused before anything was sent
    assert pw not in h.text


def test_unicode_limits_are_in_bytes(tmp_path):
    h = Harness(tmp_path)
    cfg = h.device
    # 11 three-byte characters is 33 bytes: too long, although only 11 characters
    h.inputs = ["\u65e5" * 11]
    h.password = PASSWORD
    h.run("configure", "--port", "COM7")
    assert cfg.ssid is None and not any(b"set_wifi" in w for w in h.sent())
    h.inputs = ["\u65e5" * 10]
    h.run("configure", "--port", "COM7")
    assert cfg.ssid == "\u65e5" * 10


def test_message_over_512_bytes_is_refused_clearly(tmp_path):
    h = Harness(tmp_path, inputs=["\x01" * 32], password="\x02" * 63)
    assert h.run("configure", "--port", "COM7") == 1
    assert "512" in h.text and "\x02" not in h.text
    assert not any(b"set_wifi" in w for w in h.sent())


# ---------------- configure ----------------

def test_configure(tmp_path):
    h = Harness(tmp_path, device=Device(ssid="Old", password="oldpassword", token="sw1_" + "cd" * 32), inputs=["New Net"])
    assert h.run("configure", "--port", "COM7") == 0
    assert (h.device.ssid, h.device.password) == ("New Net", PASSWORD)
    assert h.device.token == "sw1_" + "cd" * 32
    assert "192.168.1.50" in h.out.getvalue() and PASSWORD not in h.text
    assert not TOKEN_RE.search(h.text)


def test_configure_on_trial_tells_the_user(tmp_path):
    h = Harness(tmp_path, device=Device(trial=True))
    assert h.run("configure", "--port", "COM7") != 0
    assert "10 minutes" in h.text and "new firmware" in h.text and "later" in h.text
    assert h.inputs == [] and h.getpass_calls == []  # no questions asked first
    assert h.device.ssid is None


def test_configure_device_says_on_trial(tmp_path):
    # the trial began between the status and the write
    dev = Device()
    h = Harness(tmp_path, device=dev, inputs=["Home"])
    real = dev.handle

    def late(line):
        if b"set_wifi" in line:
            dev.trial = True
        return real(line)

    dev.handle = late
    assert h.run("configure", "--port", "COM7") != 0
    assert "10 minutes" in h.text


def test_configure_storage_error(tmp_path):
    h = Harness(tmp_path, device=Device(storage_error=True), inputs=["Home"])
    assert h.run("configure", "--port", "COM7") != 0
    assert "save" in h.text.lower()


def test_configure_no_answer(tmp_path):
    h = Harness(tmp_path, device=Device(silent=True))
    assert h.run("configure", "--port", "COM7") != 0
    assert "reply" in h.text.lower()


# ---------------- rotate-token ----------------

@pytest.mark.parametrize("answer", ["", "y", "no", "YES!", "yes please", "Yes"])
def test_rotate_requires_explicit_yes(tmp_path, answer):
    old = "sw1_" + "cd" * 32
    h = Harness(tmp_path, device=Device(token=old), inputs=[answer])
    assert h.run("rotate-token", "--port", "COM7") == 1
    assert h.device.token == old
    assert not any(b"set_token" in w for w in h.sent())
    assert not TOKEN_RE.search(h.text)


def test_rotate_token_prints_new_token_once(tmp_path):
    old = "sw1_" + "cd" * 32
    h = Harness(tmp_path, device=Device(token=old), inputs=["yes"])
    assert h.run("rotate-token", "--port", "COM7") == 0
    found = TOKEN_RE.findall(h.text)
    assert found == [h.device.token] and h.device.token != old
    assert "Shedwatch" in " ".join(h.prompts) and "update" in " ".join(h.prompts).lower()
    assert "Save the token now: it can't be shown again." in h.out.getvalue()
    assert old not in h.text


@pytest.mark.parametrize("kw,expect", [({"trial": True}, "10 minutes"), ({"storage_error": True}, "save")])
def test_rotate_token_not_printed_when_device_refuses(tmp_path, kw, expect):
    old = "sw1_" + "cd" * 32
    dev = Device(token=old, **kw)
    h = Harness(tmp_path, device=dev, inputs=["yes"])
    assert h.run("rotate-token", "--port", "COM7") == 1
    assert expect in h.text
    assert not TOKEN_RE.search(h.text) and dev.token == old



def test_rotate_trial_checked_before_asking(tmp_path):
    h = Harness(tmp_path, device=Device(trial=True, token="sw1_" + "cd" * 32))
    assert h.run("rotate-token", "--port", "COM7") != 0
    assert h.prompts == []


# ---------------- info ----------------

def test_info(tmp_path):
    dev = Device(ssid="Home", password="supersecret1", token="sw1_" + "ef" * 32, wifi="connected", ip="192.168.1.50")
    h = Harness(tmp_path, device=dev)
    assert h.run("info", "--port", "COM7") == 0
    out = h.out.getvalue()
    for want in ("02005e10a1c4", "0.1.0", "192.168.1.50", "connected"):
        assert want in out
    assert "On trial:     no" in out
    assert "supersecret1" not in h.text and "ef" * 32 not in h.text and "Home" not in out


def test_info_on_trial_warns_about_resets(tmp_path):
    h = Harness(tmp_path, device=Device(trial=True))
    assert h.run("info", "--port", "COM7") == 0
    low = h.out.getvalue().lower()
    assert "10 minutes" in low and "reset" in low and "roll" in low


def test_info_escapes_control_characters_from_the_device(tmp_path):
    dev = Device(device_id="\x1b[31mevil\x07", version="1.0\r\nFAKE: line", wifi="con\x00nected\u202e")
    h = Harness(tmp_path, device=dev, reflash=True)
    h.run("info", "--port", "COM7")
    text = h.text
    for bad in ("\x1b", "\x07", "\x00", "\u202e", "\r"):
        assert bad not in text
    assert "\\x1b" in text
    assert "FAKE: line" in text and "\nFAKE" not in text


def test_info_never_prints_unknown_secret_looking_fields(tmp_path):
    dev = Device(ssid="Home", password="supersecret1", token="sw1_" + "ef" * 32)
    h = Harness(tmp_path, device=dev, reflash=True)
    real = dev.handle

    def leaky(line):
        r = real(line)
        r.update({"token": "sw1_" + "ef" * 32, "password": "supersecret1"})
        return r

    dev.handle = leaky
    h.run("info", "--port", "COM7")
    assert "supersecret1" not in h.text and "ef" * 32 not in h.text


def test_info_bad_reply_types(tmp_path):
    dev = Device()
    h = Harness(tmp_path, device=dev, reflash=True)
    real = dev.handle
    dev.handle = lambda line: {**real(line), "trial": "yes", "ip": ["x"], "device_id": 5}
    assert h.run("info", "--port", "COM7") == 0
    assert "Unexpected error" not in h.text and "unknown" in h.text


def test_info_no_reply(tmp_path):
    h = Harness(tmp_path, device=Device(silent=True))
    assert h.run("info", "--port", "COM7") != 0
    assert "reply" in h.text.lower()


# ---------------- erase ----------------

@pytest.mark.parametrize("answer", ["", "ERASE", "erase ", "yes", "y", "Erase"])
def test_erase_needs_exact_word(tmp_path, answer):
    h = Harness(tmp_path, inputs=[answer])
    assert h.run("erase", "--port", "COM7") == 1
    assert not any("erase-flash" in c for c in h.esptool.calls)


def test_erase_runs_after_exact_word(tmp_path):
    h = Harness(tmp_path, inputs=["erase"])
    assert h.run("erase", "--port", "COM7") == 0
    assert any("erase-flash" in c for c in h.esptool.calls)
    assert "Wi-Fi" in " ".join(h.prompts) + h.text and "token" in " ".join(h.prompts) + h.text
    assert not any("efuse" in a for c in h.esptool.calls for a in c)


def test_erase_refuses_other_chip(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(info="Chip type: ESP32-C3\nDetected flash size: 8MB\n"), inputs=["erase"])
    assert h.run("erase", "--port", "COM7") != 0
    assert not any("erase-flash" in c for c in h.esptool.calls)


def test_erase_esptool_missing(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(available=False), inputs=["erase"])
    assert h.run("erase", "--port", "COM7") != 0 and "esptool" in h.text


# ---------------- general ----------------

def test_unexpected_error_shows_no_traceback_or_secrets(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])

    def boom(port):
        raise RuntimeError(f"boom with {PASSWORD}")

    h.env.open_link = boom
    assert h.run("configure", "--port", "COM7") != 0
    assert PASSWORD not in h.text and "Traceback" not in h.text and "RuntimeError" in h.text


def test_keyboard_interrupt_is_clean(tmp_path):
    h = Harness(tmp_path)
    h.env.open_link = lambda port: (_ for _ in ()).throw(KeyboardInterrupt())
    assert h.run("info", "--port", "COM7") == 130
    assert "Cancelled" in h.err.getvalue() and "Traceback" not in h.text


def test_no_command_prints_usage(capsys):
    with pytest.raises(SystemExit):
        cli.main([])


def test_help_lists_commands(capsys):
    with pytest.raises(SystemExit):
        cli.main(["--help"])
    text = capsys.readouterr().out
    for c in ("flash", "configure", "info", "rotate-token", "erase"):
        assert c in text


# ================= fix round 1 =================

SEEN_BEFORE = dict(ssid="Old", password="oldpassword", token="sw1_" + "ab" * 32, wifi="connected", ip="10.0.0.5")


def status_writes(h):
    return [w for w in h.sent() if b'"status"' in w]


# ---- I2: boards that are still booting ----

def test_probe_resends_status_while_the_board_boots(tmp_path):
    # the board resets when the port opens and is deaf for 3 s: a single request would be lost, the earlier state
    # would be unknown, and the tool could not tell "had a token that is now unreadable" from "new board"
    dev = Device(**SEEN_BEFORE)
    h = Harness(tmp_path, device=dev, reflash=True, reset_on_open=True, inputs=["no", "no"],
                esptool=FakeEsptool(on_write=lambda: setattr(dev, "hide_config", True)))
    h.run(*flash_args(h))
    assert "had a token before this flash" in h.prompts[0]
    assert dev.token == SEEN_BEFORE["token"] and not TOKEN_RE.search(h.text)
    assert h.ser.lost >= 1  # the early requests really were lost


def test_probe_that_is_answered_late_keeps_a_configured_device_quiet(tmp_path):
    dev = Device(**SEEN_BEFORE)
    h = Harness(tmp_path, device=dev, reflash=True, reset_on_open=True)
    assert h.run(*flash_args(h)) == 0
    assert h.prompts == [] and dev.token == SEEN_BEFORE["token"]


def test_probe_comes_before_flash_id_and_the_port_is_open_once_afterwards(tmp_path):
    dev = Device(**SEEN_BEFORE)
    h = Harness(tmp_path, device=dev, reflash=True, reset_on_open=True)
    real = h.esptool.run

    def logging_run(args, capture=True):
        h.log.append(("esptool", next(a for a in args if a in ("flash-id", "read-flash", "write-flash"))))
        return real(args, capture)

    h.esptool.run = logging_run
    h.run(*flash_args(h))
    kinds = [e[0] if e[0] != "esptool" else e[1] for e in h.log if e[0] in ("open", "close", "esptool")]
    assert kinds[:6] == ["open", "close", "flash-id", "read-flash", "read-flash", "write-flash"]
    after = kinds[kinds.index("write-flash") + 1:]
    assert after == ["open", "close"]  # one open for the whole rest of the flow, no reopening


def test_after_flashing_requests_lost_in_boot_are_resent(tmp_path):
    h = Harness(tmp_path, inputs=["Home"], boot_s=8.0)
    assert h.run(*flash_args(h)) == 0
    assert h.ser.lost >= 3 and h.device.token


@pytest.mark.parametrize("cmd,inputs", [("info", []), ("configure", ["Home"]), ("rotate-token", ["yes"])])
def test_commands_work_on_boards_that_reset_when_the_port_opens(tmp_path, cmd, inputs):
    h = Harness(tmp_path, device=Device(**SEEN_BEFORE), inputs=inputs, reset_on_open=True)
    assert h.run(cmd, "--port", "COM7") == 0
    assert h.ser.lost >= 1
    assert len(h.log) and sum(1 for e in h.log if e[0] == "open") == 1


def test_only_status_is_ever_resent(tmp_path):
    dev = Device(**SEEN_BEFORE)
    h = Harness(tmp_path, device=dev, inputs=["Home"])
    real = dev.handle
    dev.handle = lambda line: None if b"set_wifi" in line else real(line)
    assert h.run("configure", "--port", "COM7") == 1
    assert sum(b"set_wifi" in w for w in h.sent()) == 1
    ok = Harness(tmp_path / "ok", device=Device(**SEEN_BEFORE), inputs=["Home"], boot_s=0.0)
    assert ok.run("configure", "--port", "COM7") == 0
    assert sum(b"set_wifi" in w for w in ok.sent()) == 1
    ok2 = Harness(tmp_path / "ok2", device=Device(**SEEN_BEFORE), inputs=["yes"])
    assert ok2.run("rotate-token", "--port", "COM7") == 0
    assert sum(b"set_token" in w for w in ok2.sent()) == 1

    h2 = Harness(tmp_path / "2", device=Device(token=SEEN_BEFORE["token"]), inputs=["yes"])
    real2 = h2.device.handle
    h2.device.handle = lambda line: None if b"set_token" in line else real2(line)
    assert h2.run("rotate-token", "--port", "COM7") == 1
    assert sum(b"set_token" in w for w in h2.sent()) == 1


def test_silent_device_is_asked_for_a_while_and_the_wait_is_said(tmp_path):
    h = Harness(tmp_path, device=Device(silent=True))
    assert h.run("info", "--port", "COM7") == 1
    assert len(status_writes(h)) >= 4 and 10 <= h.clock.t <= 20
    assert "10 seconds" in h.text


def test_first_flash_with_unknown_earlier_state_asks_before_a_token(tmp_path):
    h = Harness(tmp_path, inputs=["no"], token_answer=None)
    h.run("flash", "--bundle", str(h.bundle), "--port", "COM7")
    assert h.device.token is None and not any(b"set_token" in w for w in h.sent())
    assert "new board" in h.prompts[0] and "yes" in h.prompts[0].lower()
    assert "rotate-token" in h.text


# ---- I3: unknown outcomes ----

def hang_on(dev, what):
    real = dev.handle
    dev.handle = lambda line: None if what in line else real(line)


def test_rotate_timeout_prints_the_token_as_unconfirmed(tmp_path):
    dev = Device(token="sw1_" + "cd" * 32)
    h = Harness(tmp_path, device=dev, inputs=["yes"])
    hang_on(dev, b"set_token")
    assert h.run("rotate-token", "--port", "COM7") == 1
    found = TOKEN_RE.findall(h.text)
    assert len(found) == 1 and found[0] != dev.token
    assert "may or may not" in h.text and "rotate-token" in h.text


def test_rotate_read_failure_after_the_write_prints_the_token(tmp_path):
    dev = Device(token="sw1_" + "cd" * 32)
    h = Harness(tmp_path, device=dev, inputs=["yes"])
    real = h.ser.write

    def write_then_break(data):
        n = real(data)
        if b"set_token" in data:
            h.ser.read = lambda n=1: (_ for _ in ()).throw(OSError("device unplugged"))
        return n

    h.ser.write = write_then_break
    assert h.run("rotate-token", "--port", "COM7") == 1
    assert len(TOKEN_RE.findall(h.text)) == 1 and "may or may not" in h.text


def test_rotate_ctrl_c_after_sending_prints_the_token(tmp_path):
    dev = Device(token="sw1_" + "cd" * 32)
    h = Harness(tmp_path, device=dev, inputs=["yes"])
    real = dev.handle

    def interrupt(line):
        if b"set_token" in line:
            raise KeyboardInterrupt
        return real(line)

    dev.handle = interrupt
    assert h.run("rotate-token", "--port", "COM7") == 130
    assert len(TOKEN_RE.findall(h.text)) == 1 and "may or may not" in h.text


def test_flash_set_token_timeout_does_not_claim_nothing_happened(tmp_path):
    h = Harness(tmp_path)
    hang_on(h.device, b"set_token")
    assert h.run(*flash_args(h)) == 1
    assert len(TOKEN_RE.findall(h.text)) == 1 and "may or may not" in h.text
    assert "No token was set" not in h.text


def test_flash_ctrl_c_after_sending_the_token_prints_it(tmp_path):
    h = Harness(tmp_path)
    real = h.device.handle

    def interrupt(line):
        if b"set_token" in line:
            raise KeyboardInterrupt
        return real(line)

    h.device.handle = interrupt
    assert h.run(*flash_args(h)) == 130
    assert len(TOKEN_RE.findall(h.text)) == 1


def test_flash_definite_refusal_says_no_token_was_set(tmp_path):
    h = Harness(tmp_path, device=Device(storage_error=True), inputs=["Home"])
    h.run(*flash_args(h))
    assert "No token was set" in h.text and not TOKEN_RE.search(h.text)


def test_flash_wifi_without_confirmation_is_not_reported_as_not_set(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    hang_on(h.device, b"set_wifi")
    assert h.run(*flash_args(h)) == 1
    assert "may or may not" in h.text and "Wi-Fi was not set" not in h.text
    assert len(TOKEN_RE.findall(h.text)) == 1  # the token was stored and is still shown


def test_ctrl_c_while_writing_flash_keeps_the_advice(tmp_path):
    h = Harness(tmp_path)
    real = h.esptool.run

    def run(args, capture=True):
        if "write-flash" in args:
            raise KeyboardInterrupt
        return real(args, capture)

    h.esptool.run = run
    assert h.run(*flash_args(h)) == 130
    low = h.err.getvalue().lower()
    assert "unbootable" in low and "repeated" in low


def test_ctrl_c_while_erasing_keeps_the_advice(tmp_path):
    h = Harness(tmp_path, inputs=["erase"])
    real = h.esptool.run
    h.esptool.run = lambda args, capture=True: (_ for _ in ()).throw(KeyboardInterrupt) if "erase-flash" in args else real(args, capture)
    assert h.run("erase", "--port", "COM7") == 130
    assert "erase again" in h.err.getvalue().lower()


# ---- I4 ----

def test_storage_error_advice_is_erase_not_flash_again(tmp_path):
    h = Harness(tmp_path, device=Device(storage_error=True), inputs=["Home"])
    assert h.run("configure", "--port", "COM7") == 1
    assert "erase" in h.text and "removes the Wi-Fi settings and token" in h.text
    assert "flash it again" not in h.text


# ---- I5 ----

def test_info_always_says_opening_the_port_can_reset(tmp_path):
    h = Harness(tmp_path, device=Device(trial=False))
    h.run("info", "--port", "COM7")
    low = h.out.getvalue().lower()
    assert "opening the usb port can reset" in low and "rolled back" in low


# ---- I6 ----

def wifi_lines(h):
    return [x for x in h.out.getvalue().splitlines() if x.startswith("Wi-Fi: ")]


def test_configure_does_not_report_the_old_connection(tmp_path):
    dev = Device(**SEEN_BEFORE, after_set_wifi=("auth_failed", ""))
    h = Harness(tmp_path, device=dev, inputs=["Other"])
    assert h.run("configure", "--port", "COM7") == 1
    assert "10.0.0.5" not in h.out.getvalue()
    assert "Probably the wrong password" in h.text


def test_configure_reports_the_new_address_after_the_change(tmp_path):
    dev = Device(**SEEN_BEFORE)
    h = Harness(tmp_path, device=dev, inputs=["Other"])
    assert h.run("configure", "--port", "COM7") == 0
    assert "192.168.1.50" in h.out.getvalue() and "10.0.0.5" not in h.out.getvalue()
    assert h.clock.t - dev.wifi_set_at < cli.WIFI_SETTLE_S  # seeing the state leave and return is enough


def test_configure_same_network_where_the_drop_is_never_seen(tmp_path):
    dev = Device(**SEEN_BEFORE, wifi_delay=0.2, wifi_connect=0.0, after_set_wifi=("connected", "10.0.0.5"))
    h = Harness(tmp_path, device=dev, inputs=["Old"])
    assert h.run("configure", "--port", "COM7") == 0
    assert h.clock.t - dev.wifi_set_at >= cli.WIFI_SETTLE_S  # waited out the device's change first
    assert "10.0.0.5" in h.out.getvalue()
    assert wifi_lines(h) == ["Wi-Fi: connected"]


@pytest.mark.parametrize("after, lines", [
    (("connected", "192.168.1.50"), ["Wi-Fi: connecting", "Wi-Fi: connected"]),
    (("auth_failed", ""), ["Wi-Fi: connecting", "Wi-Fi: auth_failed"]),
])
def test_configure_does_not_show_the_old_connected_state(tmp_path, after, lines):
    h = Harness(tmp_path, device=Device(**SEEN_BEFORE, after_set_wifi=after), inputs=["Other"])
    h.run("configure", "--port", "COM7")
    assert wifi_lines(h) == lines


def test_connected_without_an_address_is_shown_once_it_is_not_the_old_one(tmp_path):
    dev = Device(**SEEN_BEFORE, wifi_delay=0.2, wifi_connect=0.0, after_set_wifi=("connected", ""))
    h = Harness(tmp_path, device=dev, inputs=["Other"])
    assert h.run("configure", "--port", "COM7") == 1
    assert wifi_lines(h) == ["Wi-Fi: connected"]


# ---- I7 ----

@pytest.mark.parametrize("value", [
    "fe80::1%\x1b[31mevil", "fe80::1%eth0", "::1", "0.0.0.0", "256.1.1.1", " 1.2.3.4", "1.2.3.4 ", "1.2.3.4%x", 5, ["x"], None, "",
])
def test_valid_ip_only_accepts_plain_ipv4(value):
    assert cli.valid_ip(value) is None


def test_valid_ip_accepts_ipv4():
    assert cli.valid_ip("192.168.1.5") == "192.168.1.5"


def test_info_does_not_print_an_escape_sent_as_the_ip(tmp_path):
    h = Harness(tmp_path, device=Device(ip="fe80::1%\x1b[31mevil"))
    h.run("info", "--port", "COM7")
    assert "\x1b" not in h.text and "IP address:   none" in h.out.getvalue()


# ---- M4, M5, M6 ----

def test_esptool_runs_isolated_from_the_current_folder(tmp_path, monkeypatch):
    import os
    import subprocess
    import sys

    from shedwatch_esp32 import flasher
    seen = {}

    def fake_run(cmd, **kw):
        seen["cmd"], seen["kw"] = cmd, kw
        seen["cwd_existed"] = os.path.isdir(kw["cwd"]) and os.listdir(kw["cwd"]) == []
        return subprocess.CompletedProcess(cmd, 0, stdout="ok")

    monkeypatch.setenv("ESPTOOL_PORT", "COM99")
    monkeypatch.setattr(flasher.subprocess, "run", fake_run)
    monkeypatch.chdir(tmp_path)
    for capture in (True, False):
        flasher.Esptool().run(["--port", "COM7", "flash-id"], capture=capture)
        cmd, kw = seen["cmd"], seen["kw"]
        assert cmd[:4] == [sys.executable, "-E", "-m", "esptool"] and cmd[4:] == ["--port", "COM7", "flash-id"]
        assert not kw.get("shell") and os.path.abspath(kw["cwd"]) != str(tmp_path)
        assert seen["cwd_existed"] and not os.path.exists(kw["cwd"])  # private, empty, then removed
        assert "ESPTOOL_PORT" not in kw["env"]


def test_write_flash_paths_are_absolute(tmp_path):
    import os
    h = Harness(tmp_path, inputs=["Home"])
    h.run(*flash_args(h))
    (call,) = h.esptool.writes()
    assert all(os.path.isabs(a) for a in call if a.endswith(".bin"))


def test_getpass_warning_is_an_error_never_echoed_input(tmp_path):
    import getpass
    import warnings
    h = Harness(tmp_path, device=Device(), inputs=["Home"])

    def echoing_getpass(prompt=""):
        warnings.warn("Can not control echo on the terminal.", getpass.GetPassWarning)
        return PASSWORD

    h.env.getpass = echoing_getpass
    assert h.run("configure", "--port", "COM7") == 1
    assert h.device.ssid is None and "terminal" in h.err.getvalue() and PASSWORD not in h.text


def test_default_bundle_only_inside_a_source_checkout(tmp_path):
    repo = tmp_path / "firmware"
    (repo / "tools" / "shedwatch_esp32").mkdir(parents=True)
    (repo / "dist").mkdir()
    (repo / "build.py").write_text("")
    module = repo / "tools" / "shedwatch_esp32" / "cli.py"
    assert cli.default_bundles(module) == {"esp32": repo / "dist"}
    (repo / "dist-esp32s3").mkdir()
    assert cli.default_bundles(module) == {"esp32": repo / "dist", "esp32s3": repo / "dist-esp32s3"}
    (repo / "dist").rmdir()
    assert cli.default_bundles(module) == {"esp32s3": repo / "dist-esp32s3"}
    (repo / "dist-esp32s3").rmdir()
    assert cli.default_bundles(module) == {"esp32": repo / "dist"}  # for the "isn't a folder" message
    site = tmp_path / "venv" / "Lib" / "site-packages" / "shedwatch_esp32"
    site.mkdir(parents=True)
    (tmp_path / "venv" / "Lib" / "dist").mkdir()
    assert cli.default_bundles(site / "cli.py") == {}


def test_flash_without_bundle_outside_a_checkout_says_so(tmp_path, monkeypatch):
    h = Harness(tmp_path)
    monkeypatch.setattr(cli, "default_bundles", lambda *a: {})
    assert h.run("flash", "--port", "COM7") == 1
    assert "--bundle" in h.text and h.esptool.calls == []


# ================= fix round 2 =================

def old_token():
    return "sw1_" + "cd" * 32


def test_rotate_ctrl_c_while_the_port_closes_still_shows_the_accepted_token(tmp_path):
    h = Harness(tmp_path, device=Device(token=old_token()), inputs=["yes"])
    h.ser.close = lambda: (_ for _ in ()).throw(KeyboardInterrupt())
    assert h.run("rotate-token", "--port", "COM7") == 130
    assert TOKEN_RE.findall(h.text) == [h.device.token]
    assert "Save the token now" in h.out.getvalue()


def test_flash_ctrl_c_while_the_port_closes_still_shows_the_accepted_token(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    closes = []
    real = h.ser.close

    def close():
        closes.append(1)
        if len(closes) >= 2:  # the probe's close first, then the post-flash link's
            raise KeyboardInterrupt
        real()

    h.ser.close = close
    assert h.run(*flash_args(h)) == 130
    assert TOKEN_RE.findall(h.text) == [h.device.token]


def test_token_is_shown_before_the_wifi_wait_so_a_ctrl_c_there_cannot_lose_it(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    real = h.clock.sleep
    h.env.sleep = lambda s: (_ for _ in ()).throw(KeyboardInterrupt()) if h.device.wifi_set_at is not None else real(s)
    assert h.run(*flash_args(h)) == 130
    assert TOKEN_RE.findall(h.text) == [h.device.token]


class InterruptedOnce:
    """A stdout where the first write of the token line is hit by Ctrl+C."""

    def __init__(self, inner):
        self.inner, self.fired = inner, False

    def write(self, text):
        if "sw1_" in text and not self.fired:
            self.fired = True
            raise KeyboardInterrupt
        return self.inner.write(text)

    def flush(self):
        pass


@pytest.mark.parametrize("command", ["rotate-token", "flash"])
def test_a_second_ctrl_c_during_the_token_print_does_not_lose_it(tmp_path, command):
    dev = Device(token=old_token()) if command == "rotate-token" else Device()
    h = Harness(tmp_path, device=dev, inputs=["yes"] if command == "rotate-token" else ["Home"])
    h.env.stdout = InterruptedOnce(h.out)
    args = ["rotate-token", "--port", "COM7"] if command == "rotate-token" else flash_args(h)
    assert h.run(*args) == 130  # the interrupt is not swallowed ...
    assert TOKEN_RE.findall(h.text) == [h.device.token]  # ... but the token was printed in full


@pytest.mark.parametrize("exc", [RuntimeError("x"), ValueError("x"), AttributeError("x"), TypeError("x")])
def test_any_failure_after_sending_the_token_counts_as_unknown(tmp_path, exc):
    # e.g. termios.error from flush on Linux/macOS, which is not an OSError
    h = Harness(tmp_path, device=Device(token=old_token()), inputs=["yes"])
    real = h.ser.flush

    def flush():
        if h.ser.written and b"set_token" in h.ser.written[-1]:
            raise exc
        real()

    h.ser.flush = flush
    assert h.run("rotate-token", "--port", "COM7") != 0
    assert len(TOKEN_RE.findall(h.text)) == 1 and "may or may not" in h.text
    assert f"Unexpected error ({type(exc).__name__})" in h.err.getvalue()  # only the type, as always


def test_definite_refusal_is_still_not_an_unknown_outcome(tmp_path):
    h = Harness(tmp_path, device=Device(token=old_token(), storage_error=True), inputs=["yes"])
    assert h.run("rotate-token", "--port", "COM7") == 1
    assert not TOKEN_RE.search(h.text) and "may or may not" not in h.text


def test_ctrl_c_with_set_wifi_outstanding_says_it_may_have_been_saved(tmp_path):
    dev = Device(**SEEN_BEFORE)
    h = Harness(tmp_path, device=dev, inputs=["Home"])
    real = dev.handle

    def interrupt(line):
        if b"set_wifi" in line:
            raise KeyboardInterrupt
        return real(line)

    dev.handle = interrupt
    assert h.run("configure", "--port", "COM7") == 130
    assert "may or may not have been saved" in h.err.getvalue()


def test_ctrl_c_with_set_wifi_outstanding_during_flash_says_it_too(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    real = h.device.handle

    def interrupt(line):
        if b"set_wifi" in line:
            raise KeyboardInterrupt
        return real(line)

    h.device.handle = interrupt
    assert h.run(*flash_args(h)) == 130
    assert "may or may not have been saved" in h.err.getvalue()
    assert TOKEN_RE.findall(h.text) == [h.device.token]


def test_advice_after_an_unconfirmed_change_does_not_point_at_info_for_what_info_cannot_show(tmp_path):
    # info shows only whether a token / Wi-Fi is saved, not which one
    dev = Device(token=old_token())
    h = Harness(tmp_path, device=dev, inputs=["yes"])
    hang_on(dev, b"set_token")
    h.run("rotate-token", "--port", "COM7")
    assert "Check with: shedwatch-esp32 info" not in h.text and "rotate-token" in h.text
    h2 = Harness(tmp_path / "w", device=Device(**SEEN_BEFORE), inputs=["Home"])
    hang_on(h2.device, b"set_wifi")
    h2.run("configure", "--port", "COM7")
    assert "Check with: shedwatch-esp32 info" not in h2.text
    assert "run configure again" in h2.text.lower() and "not which" in h2.text


def test_a_stray_status_reply_is_not_taken_for_the_answer_to_set_token(tmp_path):
    # a late reply to an earlier status request arrives while set_token is outstanding
    dev = Device(token=old_token(), storage_error=True)
    h = Harness(tmp_path, device=dev, inputs=["yes"])
    real = h.ser.write

    def write(data):
        n = real(data)
        if b"set_token" in data:
            stray = b'\n@SW {"ok":true,"device_id":"02005e10a1c4","version":"0.1.0","trial":false}\n'
            h.ser.rx[:0] = stray  # the stray one comes before the real (refusing) reply
        return n

    h.ser.write = write
    assert h.run("rotate-token", "--port", "COM7") == 1
    assert not TOKEN_RE.search(h.text)  # refused, and not shown as accepted


# ================= ESP32-S3 and layouts =================

S3_16 = S3_OK
S3_8 = S3_OK.replace("16MB", "8MB")
CLASSIC_16 = ESP32_OK.replace("4MB", "16MB")


def s3(tmp_path, esptool=None, **kw):
    return Harness(tmp_path, chip="esp32s3", esptool=esptool or FakeEsptool(info=S3_16), **kw)


def option(call, name):
    return call[call.index(name) + 1]


def refused(h, text, *argv):
    assert h.run(*(argv or flash_args(h))) == 1
    assert h.esptool.writes() == [] and text in h.text
    assert "Unexpected" not in h.text
    assert not any(b'"set_' in w for w in h.sent())


# ---- chips ----

@pytest.mark.parametrize("chip, name", [
    ("ESP32-D0WD-V3", "esp32"), ("ESP32", "esp32"), ("ESP32-S3 (QFN56)", "esp32s3"), ("ESP32-S3", "esp32s3"),
    ("ESP32-S3-PICO-1 (LGA56)", "esp32s3"), ("ESP32-S31", None), ("ESP32-S3X", None), ("ESP32-S2", None),
    ("ESP32-C3", None), ("ESP8266EX", None), ("", None)])
def test_chip_name(chip, name):
    assert flasher.chip_name(f"esptool v5.0\nChip type:          {chip} (revision v0.2)\n") == name


def test_is_octal():
    assert flasher.is_octal("Flash type set in eFuse: octal (8 data lines)\n") is True
    assert flasher.is_octal(S3_OK) is False and flasher.is_octal(ESP32_OK) is False and flasher.is_octal("") is False


def test_an_s3_bundle_on_a_classic_board_is_refused(tmp_path):
    h = s3(tmp_path, esptool=FakeEsptool())
    refused(h, "The bundle is for the ESP32-S3, but this board is an ESP32.")


def test_a_classic_bundle_on_an_s3_is_refused(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(info=S3_16))
    refused(h, "The bundle is for the ESP32, but this board is an ESP32-S3.")


@pytest.mark.parametrize("chip", ["esp32", "esp32s3"])
def test_a_c3_is_refused(tmp_path, chip):
    h = Harness(tmp_path, chip=chip, esptool=FakeEsptool(info="Chip type: ESP32-C3\nDetected flash size: 4MB\n"))
    refused(h, "ESP32-C3")


def test_an_octal_s3_is_refused(tmp_path):
    h = s3(tmp_path, esptool=FakeEsptool(info=S3_16.replace("quad (4", "octal (8")))
    refused(h, "octal")


def test_an_s3_whose_flash_type_is_not_shown_is_refused(tmp_path):
    h = s3(tmp_path, esptool=FakeEsptool(info=S3_16.split("Flash type")[0], info_rc=2))
    refused(h, "flash type")


def test_an_s3_with_2mb_is_refused(tmp_path):
    refused(s3(tmp_path, esptool=FakeEsptool(info=S3_OK.replace("16MB", "2MB"))), "at least 4 MB")


def test_s3_flash_command(tmp_path):
    h = s3(tmp_path, inputs=["Home"], layout_answer="")
    assert h.run(*flash_args(h)) == 0
    (call,) = h.esptool.writes()
    assert option(call, "--chip") == "esp32s3" and option(call, "--flash-size") == "16MB"
    assert option(call, "--flash-mode") == "dio" and option(call, "--flash-freq") == "80m"
    assert sorted(h.esptool.contents) == [0x0, 0x8000, 0xF000, 0x20000]
    assert option(call, "0x0").endswith("bootloader.bin")
    assert h.esptool.contents[0x8000] == table("16mb")


@pytest.mark.parametrize("chip, info, start", [("esp32", CLASSIC_16, 0x1000), ("esp32s3", S3_16, 0x0)])
@pytest.mark.parametrize("layout, size", [("4mb", "4MB"), ("8mb", "8MB"), ("16mb", "16MB")])
def test_every_chip_and_layout_leaves_nvs_alone(tmp_path, chip, info, start, layout, size):
    h = Harness(tmp_path, chip=chip, esptool=FakeEsptool(info=info), inputs=["Home"])
    assert h.run(*flash_args(h, "--layout", layout)) == 0
    (call,) = h.esptool.writes()
    assert option(call, "--chip") == chip and option(call, "--flash-size") == size
    assert h.esptool.contents[0x8000] == table(layout)
    assert start in h.esptool.contents and len(h.esptool.contents) == 4
    for at, data in h.esptool.contents.items():
        end = at + ((len(data) + 0xFFF) & ~0xFFF)
        assert end <= 0x9000 or at >= 0xF000, hex(at)


# ---- reading the table ----

@pytest.mark.parametrize("data, want", [
    (table("4mb"), ("known", "4mb")), (table("8mb"), ("known", "8mb")), (table("16mb"), ("known", "16mb")),
    (BLANK, ("blank", None)), (bytes(3072), ("other", None)), (b"\xff" * 3071 + b"\x00", ("other", None))])
def test_read_layout(tmp_path, data, want):
    import os
    h = Harness(tmp_path, esptool=FakeEsptool(table=data))
    assert cli.read_layout(h.env, "COM7", "esp32s3") == want
    paths = h.esptool.read_paths
    assert len(paths) == len(set(paths)) == (1 if want[0] == "known" else 2)
    assert h.esptool.calls == [
        ["--port", "COM7", "--chip", "esp32s3", "--no-stub", "read-flash", "0x8000", "0xC00", p] for p in paths]
    assert not any(os.path.exists(p) or os.path.exists(os.path.dirname(p)) for p in paths)


@pytest.mark.parametrize("chip, info", [("esp32", ESP32_OK), ("esp32s3", S3_16)])
def test_only_the_table_is_read_without_the_stub(tmp_path, chip, info):
    h = Harness(tmp_path, chip=chip, esptool=FakeEsptool(info=info), inputs=["Home"],
                layout_answer="" if chip == "esp32s3" else None)
    assert h.run(*flash_args(h)) == 0
    flash_id, *reads, write = h.esptool.calls
    assert len(reads) == 2
    for read in reads:
        assert read[:-1] == ["--port", "COM7", "--chip", chip, "--no-stub", "read-flash", "0x8000", "0xC00"]
    assert "flash-id" in flash_id and "--no-stub" not in flash_id
    assert "write-flash" in write and "--no-stub" not in write


@pytest.mark.parametrize("kw", [
    {"read_rc": 2}, {"read_rc": 2, "table": table("4mb")}, {"table": None}, {"table": b""}, {"table": BLANK[:-1]},
    {"table": BLANK + b"\xff"}])
def test_an_unreadable_table_is_refused(tmp_path, kw):
    import os
    h = s3(tmp_path, esptool=FakeEsptool(info=S3_16, **kw))
    refused(h, "Can't read the board's partition table")
    (path,) = h.esptool.read_paths
    assert not os.path.exists(os.path.dirname(path))


FLIPPED = b"\xab" + table("8mb")[1:]  # a read error in a known table


@pytest.mark.parametrize("extra", [(), ("--layout", "16mb")])
@pytest.mark.parametrize("kw", [
    {"table": [FLIPPED, table("8mb")]}, {"table": [BLANK, table("8mb")]}, {"table": [BLANK, FLIPPED]},
    {"table": [FLIPPED, BLANK]}, {"read_rc": [0, 2]}, {"table": [FLIPPED, FLIPPED], "read_rc": [0, 2]},
    {"table": [BLANK, None]}, {"table": [BLANK, BLANK[:-1]]}])
def test_an_unknown_table_must_be_read_the_same_twice(tmp_path, kw, extra):
    import os
    # copies: the fake uses the lists up
    kw = {k: list(v) for k, v in kw.items()}
    h = s3(tmp_path, esptool=FakeEsptool(info=S3_16, **kw))
    refused(h, "Can't read the board's partition table", *flash_args(h, *extra))
    assert "Nothing was written" in h.text and len(h.esptool.read_paths) == 2
    assert not any(os.path.exists(os.path.dirname(p)) for p in h.esptool.read_paths)


def test_layout_option_does_not_skip_an_unreadable_table(tmp_path):
    h = s3(tmp_path, esptool=FakeEsptool(info=S3_16, read_rc=2))
    refused(h, "Can't read the board's partition table", *flash_args(h, "--layout", "16mb"))


# ---- choosing a layout ----

PROMPT = """ESP32-S3, 16 MB flash. Storage layout:
  1) 4mb     about 1.4 days
  2) 8mb     about 8 days
  3) 16mb    about 21 days  (suggested)
"""


@pytest.mark.parametrize("chip, info", [("esp32", ESP32_OK), ("esp32s3", S3_OK.replace("16MB", "4MB"))])
@pytest.mark.parametrize("data", [BLANK, bytes(3072)])
def test_a_4mb_board_is_not_asked(tmp_path, chip, info, data):
    h = Harness(tmp_path, chip=chip, esptool=FakeEsptool(info=info, table=data), inputs=["Home"])
    assert h.run(*flash_args(h)) == 0
    assert h.esptool.contents[0x8000] == table("4mb")
    assert option(h.esptool.writes()[0], "--flash-size") == "4MB"
    assert "Choice" not in "".join(h.prompts)


@pytest.mark.parametrize("data", [BLANK, bytes(3072)])
@pytest.mark.parametrize("answer, layout", [("", "16mb"), ("1", "4mb"), ("2", "8mb"), (" 3 ", "16mb")])
def test_a_16mb_board_is_asked(tmp_path, data, answer, layout):
    h = s3(tmp_path, esptool=FakeEsptool(info=S3_16, table=data), inputs=["Home"], layout_answer=answer)
    assert h.run(*flash_args(h)) == 0
    assert PROMPT in h.out.getvalue() and h.prompts[0] == "Choice [3]: "
    assert h.esptool.contents[0x8000] == table(layout)
    assert option(h.esptool.writes()[0], "--flash-size") == layout.upper()


@pytest.mark.parametrize("answer", ["9", "x", "0", "-1", "4", "16mb", "\u00b2", "\u0663", "1 2"])
def test_a_wrong_layout_answer_is_refused(tmp_path, answer):
    refused(s3(tmp_path, layout_answer=answer), "That isn't one of the listed layouts.")


def test_no_layout_answer_is_refused(tmp_path):
    h = s3(tmp_path)
    h.env.input = lambda prompt="": (_ for _ in ()).throw(EOFError())
    refused(h, "No answer was given")


def test_an_8mb_board_is_offered_two(tmp_path):
    h = s3(tmp_path, esptool=FakeEsptool(info=S3_8), inputs=["Home"], layout_answer="")
    assert h.run(*flash_args(h)) == 0
    assert "8 MB flash" in h.text and "16mb" not in h.text
    assert "  2) 8mb     about 8 days  (suggested)" in h.text and h.prompts[0] == "Choice [2]: "
    assert h.esptool.contents[0x8000] == table("8mb")


def test_a_bundle_with_only_4mb_does_not_ask_on_a_larger_board(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(info=CLASSIC_16), bundle_layouts=(), inputs=["Home"])
    assert h.run(*flash_args(h)) == 0
    assert option(h.esptool.writes()[0], "--flash-size") == "4MB"


def test_a_known_layout_is_kept_without_a_question(tmp_path):
    h = s3(tmp_path, device=Device(**SEEN_BEFORE), reflash=True, interactive=False,
           esptool=FakeEsptool(info=S3_16, table=table("8mb")))
    assert h.run(*flash_args(h)) == 0
    assert h.prompts == [] and h.esptool.contents[0x8000] == table("8mb")
    assert option(h.esptool.writes()[0], "--flash-size") == "8MB"  # the layout's, not the detected size


def test_the_boards_own_layout_as_option_asks_nothing(tmp_path):
    h = s3(tmp_path, device=Device(**SEEN_BEFORE), reflash=True, esptool=FakeEsptool(info=S3_16, table=table("8mb")))
    assert h.run(*flash_args(h, "--layout", "8mb")) == 0
    assert h.prompts == [] and "lost" not in h.text


def change(tmp_path, **kw):
    return s3(tmp_path, device=Device(**SEEN_BEFORE), reflash=True,
              esptool=FakeEsptool(info=S3_16, table=table("4mb")), **kw)


def test_a_layout_change_asks_for_yes(tmp_path):
    h = change(tmp_path, inputs=["yes"])
    assert h.run(*flash_args(h, "--layout", "16mb")) == 0
    assert "Stored readings will be lost. Wi-Fi settings and token are kept." in h.out.getvalue()
    assert h.esptool.contents[0x8000] == table("16mb") and len(h.prompts) == 1
    assert h.device.token == SEEN_BEFORE["token"] and h.device.ssid == "Old"


@pytest.mark.parametrize("answer", ["", "y", "no", "YES", "yes please"])
def test_a_layout_change_is_cancelled_by_anything_else(tmp_path, answer):
    h = change(tmp_path, inputs=[answer])
    refused(h, "Cancelled", *flash_args(h, "--layout", "16mb"))


def test_a_layout_change_without_a_console_is_refused(tmp_path):
    h = change(tmp_path, interactive=False)
    refused(h, "questions can't be asked here", *flash_args(h, "--layout", "16mb"))
    assert "Nothing was written" in h.text and h.prompts == []


def test_a_question_without_a_console_is_refused(tmp_path):
    h = s3(tmp_path, device=Device(**SEEN_BEFORE), reflash=True, interactive=False)
    refused(h, "--layout")
    assert h.prompts == []


def test_a_layout_that_does_not_fit_is_refused(tmp_path):
    h = Harness(tmp_path)
    refused(h, "needs 16 MB of flash", *flash_args(h, "--layout", "16mb"))


@pytest.mark.parametrize("extra", [(), ("--layout", "16mb")])
def test_a_kept_layout_the_bundle_lacks_is_refused(tmp_path, extra):
    h = Harness(tmp_path, esptool=FakeEsptool(info=CLASSIC_16, table=table("16mb")), bundle_layouts=())
    refused(h, "16mb", *flash_args(h, *extra))
    assert "doesn't have the 16mb layout" in h.text


@pytest.mark.parametrize("extra", [(), ("--layout", "4mb"), ("--layout", "16mb")])
def test_a_known_layout_larger_than_the_flash_is_refused(tmp_path, extra):
    h = Harness(tmp_path, esptool=FakeEsptool(table=table("16mb")))
    refused(h, "needs 16 MB of flash", *flash_args(h, *extra))


def test_an_unknown_layout_option(tmp_path):
    h = Harness(tmp_path)
    with pytest.raises(SystemExit):
        h.run(*flash_args(h, "--layout", "32mb"))
    assert h.esptool.calls == []


# ---- the default bundle ----

@pytest.mark.parametrize("info, chip", [(ESP32_OK, "esp32"), (S3_OK.replace("16MB", "4MB"), "esp32s3")])
def test_with_two_default_bundles_the_boards_chip_decides(tmp_path, monkeypatch, info, chip):
    h = Harness(tmp_path, esptool=FakeEsptool(info=info), inputs=["Home"])
    both = {c: make_bundle(tmp_path / c, c) for c in ("esp32", "esp32s3")}
    monkeypatch.setattr(cli, "default_bundles", lambda *a: both)
    real, seen = cli.bundle_mod.load, []
    monkeypatch.setattr(cli.bundle_mod, "load", lambda p: (seen.append((p, len(h.esptool.calls))), real(p))[1])
    assert h.run("flash", "--port", "COM7") == 0
    assert seen == [(both[chip], 1)]  # after flash-id, before anything else
    assert option(h.esptool.writes()[0], "--chip") == chip


def test_with_two_default_bundles_the_wrong_one_in_the_folder_is_refused(tmp_path, monkeypatch):
    h = Harness(tmp_path, esptool=FakeEsptool(info=S3_16))
    both = {c: make_bundle(tmp_path / c, "esp32") for c in ("esp32", "esp32s3")}
    monkeypatch.setattr(cli, "default_bundles", lambda *a: both)
    refused(h, "The bundle is for the ESP32", "flash", "--port", "COM7")


def test_one_default_bundle_is_loaded_before_the_board_is_touched(tmp_path, monkeypatch):
    h = Harness(tmp_path)
    bad = make_bundle(tmp_path / "bad", "esp32s3")
    (bad / "bootloader.bin").write_bytes(b"corrupt")
    monkeypatch.setattr(cli, "default_bundles", lambda *a: {"esp32s3": bad})
    refused(h, "bootloader.bin", "flash", "--port", "COM7")
    assert h.esptool.calls == [] and h.opened == []


# ---- ports ----

NATIVE = "This is the board's USB port. Use the one marked COM."


@pytest.mark.parametrize("command", ["flash", "configure", "rotate-token", "info", "erase"])
@pytest.mark.parametrize("given", [(), ("--port", "COM8"), ("--port", "com8")])
def test_the_native_usb_port_is_refused(tmp_path, command, given):
    h = s3(tmp_path, ports=[Port("COM8", native=True)])
    extra = ("--bundle", str(h.bundle)) if command == "flash" else ()
    assert h.run(command, *extra, *given) == 1
    assert NATIVE in h.text and h.opened == [] and h.esptool.calls == []


@pytest.mark.skipif(sys.platform != "win32", reason="Windows port names")
@pytest.mark.parametrize("given", [r"\\.\COM8", r"\\.\com8", "//./COM8", r"\\?\COM8", "COM8:"])
def test_another_name_of_the_native_usb_port_is_refused_on_windows(tmp_path, given):
    h = s3(tmp_path, ports=["COM18", Port("COM8", native=True)])
    assert h.run("info", "--port", given) == 1
    assert NATIVE in h.text and h.opened == [] and h.esptool.calls == []


def test_a_link_to_the_native_usb_port_is_refused(h, monkeypatch):
    link = "/dev/serial/by-id/usb-Espressif"
    monkeypatch.setattr(cli.sys, "platform", "linux")
    monkeypatch.setattr(cli.os.path, "realpath", lambda p: "/dev/ttyACM0" if p == link else p)
    h.ports = [Port("/dev/ttyACM0", native=True), "/dev/ttyUSB0"]
    for given in (link, "/dev/ttyACM0"):
        with pytest.raises(cli.ToolError, match="board's USB port"):
            cli.choose_port(h.env, given)
    assert cli.choose_port(h.env, "/dev/ttyUSB0") == "/dev/ttyUSB0"


@pytest.mark.parametrize("given", ["COM7", "\\\\.\\COM7"])
def test_a_given_port_is_used_when_the_ports_cant_be_listed(h, given):
    def fail():
        raise OSError("no such device")

    h.env.list_ports = fail
    assert cli.choose_port(h.env, given) == given


def test_the_native_usb_port_is_marked_in_the_list(tmp_path):
    h = s3(tmp_path, ports=["COM3", Port("COM8", native=True)], inputs=["2"], token_answer=None)
    assert h.run("flash", "--bundle", str(h.bundle)) == 1
    lines = h.out.getvalue().splitlines()
    assert "  1. COM3" in lines and "  2. COM8 (native USB; not supported)" in lines
    assert NATIVE in h.text and h.opened == [] and h.esptool.calls == []


def test_ports_are_listed_with_the_native_one_known_by_its_vendor(monkeypatch):
    from types import SimpleNamespace as N
    found = [N(device="COM3", vid=0x1A86), N(device="COM8", vid=0x303A), N(device="COM1", vid=None)]
    monkeypatch.setattr(serial_link.serial.tools.list_ports, "comports", lambda: found)
    assert serial_link.list_ports() == [Port("COM3"), Port("COM8", native=True), Port("COM1")]


# ---- erase and info ----

@pytest.mark.parametrize("info, chip", [(ESP32_OK, "esp32"), (S3_16, "esp32s3")])
def test_erase_uses_the_detected_chip(tmp_path, info, chip):
    h = Harness(tmp_path, esptool=FakeEsptool(info=info), inputs=["erase"])
    assert h.run("erase", "--port", "COM7") == 0
    (call,) = [c for c in h.esptool.calls if "erase-flash" in c]
    assert option(call, "--chip") == chip


def info_lines(h):
    assert h.run("info", "--port", "COM7") == 0
    assert "Unexpected" not in h.text
    return dict(re.split(r":\s+", line, maxsplit=1) for line in h.out.getvalue().splitlines() if line.startswith(
        ("Chip:", "Flash:", "Layout:")))


@pytest.mark.parametrize("layout", layouts.LAYOUTS)
def test_info_shows_chip_flash_and_layout(tmp_path, layout):
    dev = Device(chip="esp32s3", flash_bytes=16 * 1024 * 1024, log_bytes=layout.log_bytes)
    assert info_lines(Harness(tmp_path, device=dev)) == {"Chip": "ESP32-S3", "Flash": "16 MB", "Layout": layout.name}


def test_info_from_old_firmware(tmp_path):
    dev = Device(chip=None, flash_bytes=None, log_bytes=None)
    assert info_lines(Harness(tmp_path, device=dev)) == dict.fromkeys(("Chip", "Flash", "Layout"), "unknown")


@pytest.mark.parametrize("value", [["x"], {"a": 1}, True, False, 1.5, float("nan"), -1, 0, 10 ** 400, ""])
def test_info_odd_types(tmp_path, value):
    dev = Device(chip=value, flash_bytes=value, log_bytes=value)
    assert info_lines(Harness(tmp_path, device=dev)) == dict.fromkeys(("Chip", "Flash", "Layout"), "unknown")


def test_info_escapes_an_unknown_chip(tmp_path):
    got = info_lines(Harness(tmp_path, device=Device(chip="esp\x1b[31m", flash_bytes=0xE0000, log_bytes=5)))
    assert got == {"Chip": "esp\\x1b[31m", "Flash": "0.875 MB", "Layout": "unknown"}
