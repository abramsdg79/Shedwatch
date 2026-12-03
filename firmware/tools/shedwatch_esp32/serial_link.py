"""The device's USB serial protocol: `@SW ` + one-line JSON + LF, at most 512 bytes.

The device starts each reply on a fresh line, but log lines, partial lines, boot
garbage and bytes that aren't UTF-8 surround it, so only whole lines that begin
with `@SW ` and hold a JSON object with a boolean "ok" count as replies."""

import json
import sys
import time
from dataclasses import dataclass

import serial
import serial.tools.list_ports

BAUD = 115200
PREFIX = b"@SW "
FRAME_MAX = 512  # "@SW ", the JSON and the line end together
_LINE_MAX = 4096  # longer received lines are noise
_POLL = 0.1
ESPRESSIF_VID = 0x303A


class LinkError(Exception):
    pass


class LinkTimeout(LinkError):
    pass


@dataclass(frozen=True)
class Port:
    device: str
    native: bool = False  # the chip's own USB, where the console isn't


def list_ports():
    return [Port(p.device, p.vid == ESPRESSIF_VID) for p in serial.tools.list_ports.comports()]


def _io_errors():
    """What a failing port raises. On Linux and macOS pyserial can also raise termios.error, which isn't an
    OSError; termios doesn't exist (and isn't imported) on Windows."""
    errors = (serial.SerialException, OSError)
    if sys.platform != "win32":
        try:
            import termios
            errors += (termios.error,)
        except ImportError:
            pass
    return errors


def safe_text(value, limit=120):
    """Text from the device, for a terminal: control, format and unassigned
    characters are escaped, and the length is capped."""
    text = value if isinstance(value, str) else repr(value)
    out = []
    for ch in text:
        if ch.isprintable():
            out.append(ch)
        elif ord(ch) < 0x100:
            out.append(f"\\x{ord(ch):02x}")
        elif ord(ch) < 0x10000:
            out.append(f"\\u{ord(ch):04x}")
        else:
            out.append(f"\\U{ord(ch):08x}")
    shown = "".join(out)
    return shown if len(shown) <= limit else shown[:limit] + "..."


def encode_frame(request) -> bytes:
    """UTF-8 is what the device decodes into, and is never longer than JSON escapes."""
    try:
        body = json.dumps(request, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    except (UnicodeEncodeError, TypeError, ValueError):
        # No detail: the message would quote the text, which may be a password.
        raise LinkError("The text can't be sent (it isn't valid Unicode).") from None
    frame = PREFIX + body + b"\n"
    if len(frame) > FRAME_MAX:
        raise LinkError(
            f"The message is {len(frame)} bytes, but the device accepts at most {FRAME_MAX}. "
            "Use a shorter Wi-Fi name or password, or fewer special characters."
        )
    return frame


def parse_reply(line: bytes):
    """The reply dict, or None for anything that isn't one."""
    if line.endswith(b"\r"):
        line = line[:-1]
    if not line.startswith(PREFIX):
        return None
    try:
        reply = json.loads(line[len(PREFIX):].decode("utf-8"))
    except (UnicodeDecodeError, ValueError, RecursionError):
        return None
    if not isinstance(reply, dict) or not isinstance(reply.get("ok"), bool):
        return None
    return reply


class Link:
    def __init__(self, port, *, factory=None, clock=time.monotonic, sleep=time.sleep):
        self.port = port
        self._clock, self._sleep = clock, sleep
        ser = (factory or (lambda p: serial.Serial()))(port)
        try:
            ser.port = port
            ser.baudrate = BAUD
            ser.timeout = _POLL
            ser.write_timeout = 5
            # Low before opening: on the usual boards DTR and RTS drive reset and boot mode.
            ser.dtr = False
            ser.rts = False
            ser.open()
        except (*_io_errors(), ValueError) as e:
            raise LinkError(f"Can't open {safe_text(str(port))}: {safe_text(str(e))}") from None
        self._ser = ser

    def close(self):
        try:
            self._ser.close()
        except _io_errors():
            pass

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def request(self, request, timeout):
        frame = encode_frame(request)
        try:
            self._ser.reset_input_buffer()  # nothing left over can pass as the reply
            self._ser.write(frame)
            self._ser.flush()
        except _io_errors() as e:
            raise LinkError(f"Can't write to {safe_text(str(self.port))}: {safe_text(str(e))}") from None
        # Only status is answered with a device_id. One that turns up for another request is a late reply to an
        # earlier status request, not the answer.
        return self._read_reply(timeout, stray_status=request.get("cmd") != "status")

    def _read_reply(self, timeout, stray_status=False):
        deadline = self._clock() + timeout
        buf = bytearray()
        skipping = False  # inside a line that was too long
        while True:
            try:
                chunk = self._ser.read(max(1, min(self._ser.in_waiting, _LINE_MAX)))
            except _io_errors() as e:
                raise LinkError(f"Can't read from {safe_text(str(self.port))}: {safe_text(str(e))}") from None
            if chunk:
                buf += chunk
                while True:
                    end = buf.find(b"\n")
                    if end < 0:
                        break
                    line = bytes(buf[:end])
                    del buf[:end + 1]
                    if skipping or len(line) > _LINE_MAX:
                        skipping = False
                        continue
                    reply = parse_reply(line)
                    if reply is not None and not (stray_status and "device_id" in reply):
                        return reply
                if len(buf) > _LINE_MAX:
                    buf.clear()
                    skipping = True
            else:
                self._sleep(0.02)
            if self._clock() >= deadline:
                raise LinkTimeout("The device sent no reply. Is the right port selected, and is the device flashed?")
