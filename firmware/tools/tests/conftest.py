"""Shared fakes: a serial port that behaves like the device, and an esptool runner.

Nothing here opens a real port, runs esptool or uses the network."""

import json
import os
from types import SimpleNamespace

import pytest
import serial
import serial.tools.list_ports

from shedwatch_esp32 import flasher

# device_check.py talks to a real device; it is run by hand, never by pytest.
collect_ignore = ["device_check.py"]

ESP32_OK = "Chip type:          ESP32-D0WD-V3 (revision v3.1)\nDetected flash size: 4MB\n"
S3_OK = ("Chip type:          ESP32-S3 (QFN56) (revision v0.2)\nDetected flash size: 16MB\n"
         "Flash type set in eFuse: quad (4 data lines)\n")
BLANK = b"\xff" * 3072


@pytest.fixture(autouse=True)
def no_hardware(monkeypatch):
    """Real boards may be attached: a test that forgets a fake must fail, not reach one."""
    def refuse(*a, **k):
        raise AssertionError("a test tried to reach real hardware")

    monkeypatch.setattr(serial.Serial, "open", refuse)
    monkeypatch.setattr(serial.tools.list_ports, "comports", refuse)
    real = flasher.subprocess
    monkeypatch.setattr(flasher, "subprocess", SimpleNamespace(
        run=refuse, DEVNULL=real.DEVNULL, PIPE=real.PIPE, STDOUT=real.STDOUT))


class Device:
    """What the firmware's console keeps and answers (see console.c, command.c)."""

    def __init__(self, **kw):
        self.device_id = "02005e10a1c4"
        self.version = "0.1.0"
        self.ip = ""
        self.wifi = "unconfigured"
        self.ssid = None
        self.password = None
        self.token = None
        self.trial = False
        # None for all three: firmware from before these fields
        self.chip, self.flash_bytes, self.log_bytes = "esp32", 4 * 1024 * 1024, 0xE0000
        self.storage_error = False  # writes fail with "storage"
        self.hide_config = False  # a read error shows has_wifi/has_token as false
        self.after_set_wifi = ("connected", "192.168.1.50")
        # Like wifi.c: set_wifi is answered after queueing; the Wi-Fi task changes state a moment later
        self.clock = lambda: 0.0
        self.wifi_delay = 1.0  # seconds until the old connection is dropped
        self.wifi_connect = 2.0  # seconds spent connecting before the new state
        self._pending = None
        self.wifi_set_at = None
        self.silent = False
        self.polls = 0
        self.__dict__.update(kw)

    def _advance(self):
        if self._pending:
            now = self.clock()
            dropped, done = self._pending
            if now >= done:
                self.wifi, self.ip = self.after_set_wifi
                self._pending = None
            elif now >= dropped:
                self.wifi, self.ip = "connecting", ""

    def handle(self, line):
        """Returns the reply dict for one received line, or None if it's ignored."""
        if len(line) > 512 or not line.startswith(b"@SW ") or not line.endswith(b"\n"):
            return {"ok": False, "error": "bad_request"}
        try:
            msg = json.loads(line[4:-1].decode("utf-8"))
        except ValueError:
            return {"ok": False, "error": "bad_request"}
        cmd = msg.get("cmd")
        if cmd == "status":
            self.polls += 1
            self._advance()
            hardware = {"chip": self.chip, "flash_bytes": self.flash_bytes, "log_bytes": self.log_bytes}
            return {
                "ok": True,
                "device_id": self.device_id,
                "version": self.version,
                "ip": self.ip or "0.0.0.0",
                "wifi": self.wifi,
                "has_wifi": self.ssid is not None and not self.hide_config,
                "has_token": self.token is not None and not self.hide_config,
                "trial": self.trial,
                **{k: v for k, v in hardware.items() if v is not None},
            }
        if cmd == "set_wifi":
            ssid, pw = msg["ssid"].encode(), msg["password"].encode()
            if not 1 <= len(ssid) <= 32 or (pw and not 8 <= len(pw) <= 63):
                return {"ok": False, "error": "bad_request"}
            if self.trial:
                return {"ok": False, "error": "on_trial"}
            if self.storage_error:
                return {"ok": False, "error": "storage"}
            self.ssid, self.password = msg["ssid"], msg["password"]
            now = self.clock()
            self.wifi_set_at = now
            self._pending = (now + self.wifi_delay, now + self.wifi_delay + self.wifi_connect)
            return {"ok": True}
        if cmd == "set_token":
            if self.trial:
                return {"ok": False, "error": "on_trial"}
            if self.storage_error:
                return {"ok": False, "error": "storage"}
            self.token = msg["token"]
            return {"ok": True}
        return {"ok": False, "error": "bad_request"}


class FakeSerial:
    """A pyserial-like port connected to a Device, with log noise around replies."""

    def __init__(self, device, log, clock=None, boot_s=0.0, reset_on_open=False):
        self.device = device
        self.clock = clock
        self.boot_s = boot_s
        self.reset_on_open = reset_on_open
        self.booting_until = 0.0
        self.lost = 0  # requests that arrived while the board was booting
        self.log = log  # shared list of events
        self.rx = bytearray()
        self.is_open = False
        self.written = []
        self._dtr = self._rts = None
        self.noise = True

    @property
    def dtr(self):
        return self._dtr

    @dtr.setter
    def dtr(self, v):
        self.log.append(("dtr", v, self.is_open))
        self._dtr = v

    @property
    def rts(self):
        return self._rts

    @rts.setter
    def rts(self, v):
        self.log.append(("rts", v, self.is_open))
        self._rts = v

    def reboot(self):
        """A reset: requests sent before the firmware is up are lost."""
        if self.clock:
            self.booting_until = self.clock() + self.boot_s

    def open(self):
        self.log.append(("open", self.port, self._dtr, self._rts))
        self.is_open = True
        if self.reset_on_open:
            self.reboot()

    def close(self):
        self.is_open = False
        self.log.append(("close",))

    def reset_input_buffer(self):
        self.rx.clear()

    @property
    def in_waiting(self):
        return len(self.rx)

    def flush(self):
        pass

    def read(self, n=1):
        out = bytes(self.rx[:n])
        del self.rx[:n]
        return out

    def write(self, data):
        self.written.append(bytes(data))
        if self.device.silent:
            return len(data)
        if self.clock and self.clock() < self.booting_until:
            self.lost += 1
            return len(data)
        reply = self.device.handle(bytes(data))
        if reply is not None:
            body = json.dumps(reply, separators=(",", ":")).encode()
            if self.noise:
                self.rx += b"\xff\xfeboot garbage\x00\r\nI (1234) wifi: scanning\r\nI (99) half"
            self.rx += b"\n@SW " + body + b"\n"
            if self.noise:
                self.rx += b"W (1300) sw: later log line\r\n"
        return len(data)


class Clock:
    def __init__(self):
        self.t = 0.0

    def __call__(self):
        return self.t

    def sleep(self, s):
        self.t += s


class FakeEsptool:
    def __init__(self, info=ESP32_OK, flash_rc=0, available=True, on_write=None, info_rc=0, on_reset=None,
                 table=BLANK, read_rc=0):
        # What is at 0x8000; None: read-flash writes no file. A list: one for each read; the same for read_rc
        self.table = table
        self.read_rc = read_rc
        self.read_paths = []
        self.contents = {}  # offset -> data of the last write-flash
        self.on_reset = on_reset
        self.info_rc = info_rc
        self.info = info
        self.flash_rc = flash_rc
        self._available = available
        self.on_write = on_write
        self.calls = []
        self.sizes = {}  # file sizes when write-flash ran; the files are removed afterwards

    def available(self):
        return self._available

    def run(self, args, capture=True):
        self.calls.append(list(args))
        sub = next((a for a in args if a in ("flash-id", "read-flash", "write-flash", "erase-flash")), None)
        if self.on_reset and sub:
            self.on_reset()  # esptool resets the board into the bootloader and back
        if sub == "flash-id":
            return self.info_rc, self.info
        if sub == "read-flash":
            assert args[-4:-1] == ["read-flash", "0x8000", "0xC00"] and os.path.isabs(args[-1])
            self.read_paths.append(args[-1])
            table, rc = (v.pop(0) if isinstance(v, list) else v for v in (self.table, self.read_rc))
            if table is not None:
                with open(args[-1], "wb") as f:
                    f.write(table)
            return rc, "A fatal error occurred: read failed" if rc else ""
        if sub == "write-flash":
            rest = args[args.index("write-flash") + 1:]
            for at, path in zip(rest, rest[1:]):
                if at.startswith("0x"):
                    with open(path, "rb") as f:
                        self.contents[int(at, 16)] = f.read()
            self.sizes = {a: os.path.getsize(a) for a in args if os.path.isfile(a)}
            if self.flash_rc == 0 and self.on_write:
                self.on_write()
            return self.flash_rc, "A fatal error occurred: something"
        return 0, ""

    def writes(self):
        return [c for c in self.calls if "write-flash" in c]


@pytest.fixture
def clock():
    return Clock()
