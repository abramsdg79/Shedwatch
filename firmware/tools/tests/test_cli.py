import io
import re

import pytest
from bundles import write_dir, write_zip
from conftest import ESP32_OK, Clock, Device, FakeEsptool, FakeSerial

from shedwatch_esp32 import cli
from shedwatch_esp32.serial_link import Link

PASSWORD = "hunter2-correct-horse"
TOKEN_RE = re.compile(r"sw1_[0-9a-f]{64}")


class Harness:
    def __init__(self, tmp_path, device=None, esptool=None, ports=("COM7",), inputs=(), password=PASSWORD, reflash=False):
        self.reflash = reflash
        self.device = device or Device()
        self.log = []
        self.ser = FakeSerial(self.device, self.log)
        self.clock = Clock()
        self.out, self.err = io.StringIO(), io.StringIO()
        self.esptool = esptool or FakeEsptool()
        self.inputs = list(inputs)
        self.prompts = []
        self.password = password
        self.getpass_calls = []
        self.opened = []
        self.ports = list(ports)
        self.bundle = write_dir(tmp_path / "bundle")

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
            sleep=self.clock.sleep, list_ports=lambda: list(self.ports), open_link=open_link,
            esptool=self.esptool,
        )

    def run(self, *argv):
        if argv[0] == "flash" and not self.reflash:
            # a first flash: no Shedwatch firmware answers until esptool has written one
            self.device.silent = True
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


def test_flash_runs_nothing_but_the_three_commands(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    h.run(*flash_args(h))
    for call in h.esptool.calls:
        assert not any("efuse" in a.lower() for a in call)
        assert "erase-flash" not in call and "erase_flash" not in call
        assert any(a in ("flash-id", "write-flash") for a in call)
        if any(a in ("write-flash", "erase-flash") for a in call):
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


def test_first_flash_of_a_blank_board_does_not_ask(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    h.run(*flash_args(h))
    assert h.prompts == ["Wi-Fi name (SSID): "]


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


@pytest.mark.parametrize("info,msg", [
    ("Chip type:          ESP32-S3 (QFN56) (revision v0.2)\nDetected flash size: 8MB\n", "ESP32-S3"),
    ("Chip type:          ESP32-C3 (revision v0.4)\nDetected flash size: 4MB\n", "ESP32-C3"),
    ("Chip type:          ESP32-S2\nDetected flash size: 4MB\n", "ESP32-S2"),
    ("Chip type:          ESP32-H2\nDetected flash size: 4MB\n", "ESP32-H2"),
    ("something unexpected\n", "chip"),
])
def test_flash_refuses_other_chips(tmp_path, info, msg):
    h = Harness(tmp_path, esptool=FakeEsptool(info=info))
    assert h.run(*flash_args(h)) != 0
    assert h.esptool.writes() == [] and msg in h.text


@pytest.mark.parametrize("size", ["2MB", "1MB", "512KB", "Unknown"])
def test_flash_refuses_small_flash(tmp_path, size):
    h = Harness(tmp_path, esptool=FakeEsptool(info=f"Chip type: ESP32-D0WD-V3\nDetected flash size: {size}\n"))
    assert h.run(*flash_args(h)) != 0
    assert h.esptool.writes() == [] and "4 MB" in h.text


@pytest.mark.parametrize("size", ["4MB", "8MB", "16MB"])
def test_flash_accepts_4mb_and_up(tmp_path, size):
    h = Harness(tmp_path, esptool=FakeEsptool(info=f"Chip type: ESP32-D0WD-V3\nDetected flash size: {size}\n"),
                inputs=["Home"])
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
    assert "unbootable" in low or "may not boot" in low
    assert "repeat" in low or "again" in low
    assert not TOKEN_RE.search(h.text)
    assert not any(b'"set_' in w for w in h.sent())


def test_flash_bad_bundle_writes_nothing(tmp_path):
    h = Harness(tmp_path)
    (h.bundle / "shedwatch-esp32.bin").write_bytes(b"corrupt")
    assert h.run(*flash_args(h)) != 0
    assert h.esptool.calls == [] and "SHA-256" in h.text or "size" in h.text


def test_flash_from_zip(tmp_path):
    h = Harness(tmp_path, inputs=["Home"])
    z = write_zip(tmp_path / "b.zip")
    assert h.run("flash", "--bundle", str(z), "--port", "COM7") == 0
    assert len(h.esptool.writes()) == 1


def test_flash_default_bundle_is_dist(tmp_path, monkeypatch):
    h = Harness(tmp_path, inputs=["Home"])
    monkeypatch.setattr(cli, "DEFAULT_BUNDLE", h.bundle)
    assert h.run("flash", "--port", "COM7") == 0


def test_flash_waits_up_to_60s_for_an_ip(tmp_path):
    h = Harness(tmp_path, device=Device(after_set_wifi=("connecting", "")), inputs=["Home"])
    h.run(*flash_args(h))
    assert 55 <= h.clock.t <= 90
    assert "60" in h.text or "no IP" in h.text.lower() or "didn't" in h.text.lower()
    # the token is still shown: the device did store it
    assert len(TOKEN_RE.findall(h.text)) == 1


def test_flash_shows_the_token_only_after_the_device_stored_it(tmp_path):
    h = Harness(tmp_path, device=Device(storage_error=True), inputs=["Home"])
    h.run(*flash_args(h))
    assert not TOKEN_RE.search(h.text)
    assert "flash" in h.text.lower()  # tells the user what to do


@pytest.mark.parametrize("state,expect", [
    ("auth_failed", "Probably the wrong password (or a weak signal)."),
    ("not_found", "network wasn't found"),
    ("no_ip", "no IP address"),
    ("connecting", "didn't connect"),
])
def test_each_wifi_failure_has_its_own_message(tmp_path, state, expect):
    h = Harness(tmp_path, device=Device(after_set_wifi=(state, "")), inputs=["Home"])
    h.run(*flash_args(h))
    assert expect in h.text
    others = {"Probably the wrong password", "network wasn't found", "no IP address"} - {expect[:30]}
    shown = [m for m in ("Probably the wrong password", "network wasn't found", "no IP address") if m in h.text]
    assert len(shown) <= 1


def test_wifi_failure_gives_up_early_when_the_state_holds(tmp_path):
    h = Harness(tmp_path, device=Device(after_set_wifi=("auth_failed", "")), inputs=["Home"])
    h.run(*flash_args(h))
    assert h.clock.t < 40


def test_several_ports_listed_and_asked(tmp_path):
    h = Harness(tmp_path, ports=["COM3", "COM7", "COM9"], inputs=["2", "Home"])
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
    assert set(h.opened) == {"COM4"} and "Home" not in h.prompts[:0]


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


def test_invalid_wifi_input_is_refused_locally(tmp_path):
    for ssid, pw in [("x" * 33, PASSWORD), ("", PASSWORD), ("ok", "short"), ("ok", "p" * 64), ("a\x00b", PASSWORD),
                     ("ok", "pass\x00word1")]:
        h = Harness(tmp_path / ssid[:3].replace("\x00", "n"), device=Device(), inputs=[ssid], password=pw)
        (tmp_path / ssid[:3].replace("\x00", "n")).mkdir(exist_ok=True)
        h.bundle = write_dir(tmp_path / ssid[:3].replace("\x00", "n") / "b")
        h.run("flash", "--bundle", str(h.bundle), "--port", "COM7")
        assert h.device.ssid is None, (ssid, pw)
        assert not any(b"set_wifi" in w for w in h.sent()), (ssid, pw)  # refused before it was sent
        assert pw not in h.text or pw == ""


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
    code = h.run("configure", "--port", "COM7")
    assert code != 0 and "512" in h.text
    assert h.sent() == [b'@SW {"cmd":"status"}\n'] or all(b"set_wifi" not in w for w in h.sent())
    assert "\x02" not in h.text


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

def test_rotate_requires_explicit_yes(tmp_path):
    old = "sw1_" + "cd" * 32
    for answer in ["", "y", "no", "YES!", "yes please"]:
        h = Harness(tmp_path / (answer or "empty").replace("!", "x").replace(" ", "_"), device=Device(token=old), inputs=[answer])
        assert h.run("rotate-token", "--port", "COM7") != 0
        assert h.device.token == old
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


def test_rotate_token_not_printed_when_device_refuses(tmp_path):
    for dev, expect in [(Device(token="sw1_" + "cd" * 32, trial=True), "10 minutes"),
                        (Device(token="sw1_" + "cd" * 32, storage_error=True), "save")]:
        h = Harness(tmp_path / expect.replace(" ", ""), device=dev, inputs=["yes"])
        assert h.run("rotate-token", "--port", "COM7") != 0
        assert expect in h.text.lower() or expect in h.text
        assert not TOKEN_RE.search(h.text)
        assert dev.token == "sw1_" + "cd" * 32


def test_rotate_token_no_reply_does_not_print(tmp_path):
    dev = Device(token="sw1_" + "cd" * 32)
    h = Harness(tmp_path, device=dev, inputs=["yes"])
    real = dev.handle

    def mute(line):
        return None if b"set_token" in line else real(line)

    dev.handle = mute
    assert h.run("rotate-token", "--port", "COM7") != 0
    assert not TOKEN_RE.search(h.text) and "again" in h.text.lower()


def test_rotate_trial_checked_before_asking(tmp_path):
    h = Harness(tmp_path, device=Device(trial=True, token="sw1_" + "cd" * 32))
    assert h.run("rotate-token", "--port", "COM7") != 0
    assert h.prompts == []


# ---------------- info ----------------

def test_info(tmp_path):
    dev = Device(ssid="Home", password="supersecret1", token="sw1_" + "ef" * 32, wifi="connected", ip="192.168.1.50")
    h = Harness(tmp_path, device=dev, reflash=True)
    assert h.run("info", "--port", "COM7") == 0
    out = h.out.getvalue()
    for want in ("02005e10a1c4", "0.1.0", "192.168.1.50", "connected"):
        assert want in out
    assert "trial" in out.lower()
    assert "supersecret1" not in h.text and "ef" * 32 not in h.text and "Home" not in out
    assert "reset" not in out.lower()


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

def test_erase_needs_exact_word(tmp_path):
    for answer in ["", "ERASE", "erase ", "yes", "y", "Erase"]:
        h = Harness(tmp_path / ("a" + str(abs(hash(answer)))), inputs=[answer])
        assert h.run("erase", "--port", "COM7") != 0
        assert not any("erase-flash" in c for c in h.esptool.calls)


def test_erase_runs_after_exact_word(tmp_path):
    h = Harness(tmp_path, inputs=["erase"])
    assert h.run("erase", "--port", "COM7") == 0
    assert any("erase-flash" in c for c in h.esptool.calls)
    assert "Wi-Fi" in " ".join(h.prompts) + h.text and "token" in " ".join(h.prompts) + h.text
    assert not any("efuse" in a for c in h.esptool.calls for a in c)


def test_erase_refuses_other_chip(tmp_path):
    h = Harness(tmp_path, esptool=FakeEsptool(info="Chip type: ESP32-S3\nDetected flash size: 8MB\n"), inputs=["erase"])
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
    h.env.input = lambda p="": (_ for _ in ()).throw(KeyboardInterrupt())
    h.env.open_link = lambda port: (_ for _ in ()).throw(KeyboardInterrupt())
    assert h.run("info", "--port", "COM7") != 0


def test_no_command_prints_usage(capsys):
    with pytest.raises(SystemExit):
        cli.main([])


def test_help_lists_commands(capsys):
    with pytest.raises(SystemExit):
        cli.main(["--help"])
    text = capsys.readouterr().out
    for c in ("flash", "configure", "info", "rotate-token", "erase"):
        assert c in text
