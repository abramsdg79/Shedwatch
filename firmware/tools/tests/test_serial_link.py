import json

import pytest
from conftest import Clock, Device, FakeSerial

from shedwatch_esp32 import serial_link
from shedwatch_esp32.serial_link import Link, LinkError, LinkTimeout


def make(device=None, **kw):
    log = []
    ser = FakeSerial(device or Device(), log)
    clock = Clock()
    link = Link("COM9", factory=lambda port: ser, clock=clock, sleep=clock.sleep, **kw)
    return link, ser, log, clock


def test_dtr_and_rts_are_low_before_open():
    link, ser, log, _ = make()
    kinds = [e[0] for e in log]
    assert kinds.index("dtr") < kinds.index("open") and kinds.index("rts") < kinds.index("open")
    assert ("dtr", False, False) in log and ("rts", False, False) in log
    assert [e for e in log if e[0] == "open"] == [("open", "COM9", False, False)]
    link.close()
    assert log[-1] == ("close",)


def test_status_through_noise():
    link, ser, _, _ = make()
    reply = link.request({"cmd": "status"}, 2)
    assert reply["ok"] is True and reply["device_id"] == "02005e10a1c4"
    assert ser.written == [b'@SW {"cmd":"status"}\n']


def test_skips_noise_variants():
    link, ser, _, _ = make(Device(silent=True))
    junk = (
        b"\xff\xfe\x80 not utf8\r\n"
        b"E (5) log: @SW {\"ok\":true,\"fake\":1}\r\n"      # not at the line start
        b"abcd{\"ok\":true,\"fake\":2}\n"                    # no prefix at all
        b"@SW not json\n"
        b"@SW [1,2]\n"                                      # not an object
        b"@SW {\"no_ok\":1}\n"
        b"@SW {\"ok\":\"yes\"}\n"                           # ok isn't a boolean
        b"@SW \xff\xfe\n"
        b"\n\n"
    )
    real = ser.write
    ser.write = lambda data: (real(data), ser.rx.extend(junk + b'@SW {"ok":true,"n":7}\n'))[0]
    assert link.request({"cmd": "status"}, 2) == {"ok": True, "n": 7}


def test_reply_split_across_reads_and_crlf():
    link, ser, _, _ = make(Device(silent=True))
    chunks = [b"I (1) x\r\n\n@SW {\"ok\":tr", b"ue,\"a\":1}\r", b"\n"]
    ser.read = lambda n=1: chunks.pop(0) if chunks else b""
    assert link.request({"cmd": "status"}, 2) == {"ok": True, "a": 1}


def test_partial_line_alone_times_out():
    link, ser, _, clock = make(Device(silent=True))
    ser.rx += b""
    chunks = [b"@SW {\"ok\":true"]
    ser.read = lambda n=1: chunks.pop(0) if chunks else b""
    with pytest.raises(LinkTimeout):
        link.request({"cmd": "status"}, 1.5)
    assert 1.5 <= clock.t < 3


def test_times_out_with_silence_after_the_timeout_not_before():
    link, ser, _, clock = make(Device(silent=True))
    with pytest.raises(LinkTimeout, match="(?i)no reply"):
        link.request({"cmd": "status"}, 3)
    assert 3 <= clock.t < 4


def test_stale_input_is_dropped_before_sending():
    link, ser, _, _ = make()
    ser.rx += b'\n@SW {"ok":true,"stale":true}\n'
    assert "stale" not in link.request({"cmd": "status"}, 2)


def test_unterminated_flood_is_dropped_and_the_next_line_still_works():
    link, ser, _, _ = make(Device(silent=True))
    chunks = [b"x" * 60000] * 5 + [b"tail\n", b'@SW {"ok":true,"after":1}\n']
    ser.read = lambda n=1: chunks.pop(0) if chunks else b""
    assert link.request({"cmd": "status"}, 1) == {"ok": True, "after": 1}


def test_overlong_line_arriving_in_pieces_is_ignored():
    link, ser, _, _ = make(Device(silent=True))
    chunks = [b'@SW {"ok":true,"junk":"' + b"a" * 10000, b"a" * 10000, b'"}\n', b'@SW {"ok":true,"n":1}\n']
    ser.read = lambda n=1: chunks.pop(0) if chunks else b""
    assert link.request({"cmd": "status"}, 2) == {"ok": True, "n": 1}


def test_oversized_reply_line_ignored():
    link, ser, _, _ = make(Device(silent=True))
    big = b"@SW {\"ok\":true,\"pad\":\"" + b"a" * 20000 + b"\"}\n"
    real = ser.write
    ser.write = lambda d: (real(d), ser.rx.extend(big + b'@SW {"ok":true,"small":1}\n'))[0]
    assert link.request({"cmd": "status"}, 2) == {"ok": True, "small": 1}


def test_frame_limit_is_512_including_prefix_and_newline():
    link, ser, _, _ = make()
    base = len(json.dumps({"cmd": "status", "p": ""}, separators=(",", ":")))
    exact = {"cmd": "status", "p": "a" * (512 - 5 - base)}
    link.request(exact, 2)
    assert len(ser.written[-1]) == 512
    n = len(ser.written)
    with pytest.raises(LinkError, match="512"):
        link.request({"cmd": "status", "p": "a" * (512 - 5 - base + 1)}, 2)
    assert len(ser.written) == n  # nothing was sent


def test_too_long_message_never_echoes_the_content():
    link, ser, _, _ = make()
    with pytest.raises(LinkError) as e:
        link.request({"cmd": "set_wifi", "ssid": "s", "password": "SECRETSECRET" * 60}, 2)
    assert "SECRET" not in str(e.value) and "SECRET" not in repr(e.value)
    assert ser.written == []


@pytest.mark.parametrize("ssid,pw", [
    ('quo"te\\back', 'pa"ss\\w\'ord/1'),
    ("Caf\u00e9 \u2603 \u65e5\u672c\u8a9e", "p\u00e4ssw\u00f6rd\u2603\u2603"),
    ("emoji \U0001f600", "\U0001f600\U0001f600\U0001f600"),
    ("tab\there", "line\nbreak\r\n!!"),
    ("x\u2028y", "\u0085\u0085\u0085\u0085\u0085\u0085"),
])
def test_round_trip_special_characters(ssid, pw):
    dev = Device()
    link, ser, _, _ = make(dev)
    assert link.request({"cmd": "set_wifi", "ssid": ssid, "password": pw}, 2)["ok"] is True
    assert (dev.ssid, dev.password) == (ssid, pw)
    # one physical line, with only the final newline
    assert ser.written[-1].count(b"\n") == 1 and ser.written[-1].endswith(b"\n")
    assert b"\r" not in ser.written[-1]


def test_sends_utf8_not_escapes_when_shorter():
    link, ser, _, _ = make()
    link.request({"cmd": "set_wifi", "ssid": "\u65e5\u672c", "password": ""}, 2)
    assert "\u65e5\u672c".encode() in ser.written[-1]  # the device decodes both forms


def test_unencodable_text_gives_a_message_without_the_text():
    link, ser, _, _ = make()
    with pytest.raises(LinkError) as e:
        link.request({"cmd": "set_wifi", "ssid": "ab\ud800cd", "password": ""}, 2)
    assert "ab" not in str(e.value) and "ud800" not in str(e.value).lower()
    assert e.value.__cause__ is None and e.value.__suppress_context__


def test_cannot_open_port():
    def boom(port):
        class S(FakeSerial):
            def open(self):
                import serial
                raise serial.SerialException("could not open port 'COM9': PermissionError(13)")
        return S(Device(), [])

    with pytest.raises(LinkError, match="COM9"):
        Link("COM9", factory=boom)


def test_reply_error_is_returned_not_raised():
    link, *_ = make(Device(trial=True))
    assert link.request({"cmd": "set_token", "token": "sw1_" + "0" * 64}, 2) == {"ok": False, "error": "on_trial"}


def test_context_manager_closes():
    log = []
    ser = FakeSerial(Device(), log)
    with Link("COM9", factory=lambda p: ser):
        pass
    assert ("close",) in log


def test_default_factory_does_not_open_by_itself(monkeypatch):
    seen = {}

    class S:
        def __init__(self):
            seen["order"] = []

        def __setattr__(self, k, v):
            if k != "__dict__":
                seen.setdefault("order", []).append(k)
            object.__setattr__(self, k, v)

        def open(self):
            seen["order"].append("open")
            raise OSError("no such port")

    monkeypatch.setattr(serial_link.serial, "Serial", S)
    with pytest.raises(LinkError):
        Link("COM404")
    order = seen["order"]
    assert order.index("dtr") < order.index("open") and order.index("rts") < order.index("open")
    assert "port" in order and order.index("port") < order.index("open")


# ---- round 2 ----

def test_a_stray_status_reply_is_skipped_while_waiting_for_a_set_reply():
    link, ser, _, _ = make(Device(silent=True))
    stray = b'@SW {"ok":true,"device_id":"02005e10a1c4","version":"0.1.0"}\n'
    real = ser.write
    ser.write = lambda d: (real(d), ser.rx.extend(stray + b'@SW {"ok":true}\n'))[0]
    assert link.request({"cmd": "set_token", "token": "sw1_" + "0" * 64}, 2) == {"ok": True}
    assert link.request({"cmd": "set_wifi", "ssid": "a", "password": ""}, 2) == {"ok": True}


def test_only_a_stray_status_reply_is_a_timeout_for_set_commands():
    link, ser, _, _ = make(Device(silent=True))
    stray = b'@SW {"ok":true,"device_id":"02005e10a1c4"}\n'
    real = ser.write
    ser.write = lambda d: (real(d), ser.rx.extend(stray))[0]
    with pytest.raises(LinkTimeout):
        link.request({"cmd": "set_token", "token": "sw1_" + "0" * 64}, 1)


def test_status_replies_are_accepted_for_status():
    link, *_ = make()
    assert "device_id" in link.request({"cmd": "status"}, 2)


class FakeTermiosError(Exception):
    """Stands in for termios.error, which isn't an OSError."""


def fake_termios(monkeypatch, platform):
    import sys
    import types
    mod = types.ModuleType("termios")
    mod.error = FakeTermiosError
    monkeypatch.setitem(sys.modules, "termios", mod)
    monkeypatch.setattr(sys, "platform", platform)


@pytest.mark.parametrize("step", ["flush", "write", "reset_input_buffer", "read"])
def test_termios_errors_become_link_errors_on_unix(monkeypatch, step):
    fake_termios(monkeypatch, "linux")
    link, ser, _, _ = make()
    setattr(ser, step, lambda *a: (_ for _ in ()).throw(FakeTermiosError(25, "inappropriate ioctl")))
    with pytest.raises(LinkError):
        link.request({"cmd": "status"}, 1)


def test_termios_is_not_imported_on_windows(monkeypatch):
    import builtins
    import sys
    fake_termios(monkeypatch, "win32")
    asked = []
    real = builtins.__import__
    monkeypatch.setattr(builtins, "__import__", lambda name, *a, **k: (asked.append(name), real(name, *a, **k))[1])
    assert FakeTermiosError not in serial_link._io_errors()
    assert "termios" not in asked
    link, ser, _, _ = make()
    ser.flush = lambda: (_ for _ in ()).throw(FakeTermiosError("x"))
    with pytest.raises(FakeTermiosError):  # not an I/O error here, so it is not hidden
        link.request({"cmd": "status"}, 1)
