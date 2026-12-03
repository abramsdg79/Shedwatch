"""device_check.py's client, against local servers. A board that refuses early answers at once, then closes."""

import hashlib
import hmac
import json
import re
import socket
import struct
import sys
import threading
import time

import pytest
from device_check import CHIPS, Device, SLOT_SIZE, check_oversized, check_status_reply, chip_of, other_chip_image, wrong_key_image

KEY = bytes(range(32))


class Board:
    """Answers nonces; gives POSTs to `post(self, conn, buffered, headers)`."""

    def __init__(self, post):
        self.post = post
        self.received = []  # body bytes per POST
        self.server = socket.socket()
        # small, so that a client can't hand over its whole body to buffers
        self.server.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
        self.server.bind(("127.0.0.1", 0))
        self.server.listen(8)
        self.address = "127.0.0.1:%d" % self.server.getsockname()[1]
        self.thread = threading.Thread(target=self.serve, daemon=True)
        self.thread.start()

    def serve(self):
        while True:
            try:
                conn, _ = self.server.accept()
            except OSError:
                return
            try:
                data = b""
                while b"\r\n\r\n" not in data and (got := conn.recv(4096)):
                    data += got
                head, _, rest = data.partition(b"\r\n\r\n")
                lines = head.decode().split("\r\n")
                headers = dict(x.split(": ", 1) for x in lines[1:])
                if lines[0].startswith("GET /api/v1/nonce"):
                    body = json.dumps({"nonce": "ab" * 32}).encode()
                    conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
                else:
                    self.post(self, conn, rest, headers)
            except OSError:
                pass  # the client went away
            finally:
                conn.close()

    def close(self):
        self.server.close()


def reply(conn, headers, status=413, code="too_large", signed=True, key=KEY):
    body = json.dumps({"error": code}).encode()
    text = f"SW1R\n{headers['X-SW-Nonce']}\n{headers['X-SW-Auth']}\n{status}\n{hashlib.sha256(body).hexdigest()}"
    auth = hmac.new(key, text.encode(), hashlib.sha256).hexdigest()
    conn.sendall(f"HTTP/1.1 {status} X\r\nContent-Length: {len(body)}\r\n".encode()
                 + (f"X-SW-Auth: {auth}\r\n".encode() if signed else b"") + b"\r\n" + body)


def reset(conn, after=0.5):
    """Closes with the body unread, as the board does after its linger."""
    time.sleep(after)
    conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("hh" if sys.platform == "win32" else "ii", 1, 0))


def early(**kw):
    def post(board, conn, rest, headers):
        reply(conn, headers, **kw)
        reset(conn)
    return post


def whole_body(board, conn, rest, headers):
    """As the simulator may: takes everything, then answers."""
    n = len(rest)
    while n < int(headers["Content-Length"]):
        n += len(got := conn.recv(65536))
        if not got:
            return
    board.received.append(n)
    reply(conn, headers)


@pytest.fixture
def board():
    boards = []

    def start(post):
        boards.append(Board(post))
        return boards[0], Device(boards[0].address, KEY)

    yield start
    for b in boards:
        b.close()


def test_a_refusal_sent_before_the_body_is_read_is_not_lost(board):
    _, d = board(early())
    began = time.monotonic()
    check_oversized(d)
    assert time.monotonic() - began < 10


def test_a_refusal_after_the_first_block_is_not_lost(board):
    def post(b, conn, rest, headers):
        conn.recv(4096)
        reply(conn, headers, 422, "bad_image")
        reset(conn)

    _, d = board(post)
    assert d.call("POST", "/api/v1/firmware", bytes(SLOT_SIZE)) == (422, {"error": "bad_image"})


def test_a_reply_after_the_whole_body_works_too(board):
    b, d = board(whole_body)
    check_oversized(d)
    assert b.received == [SLOT_SIZE + 1] * 2


@pytest.mark.parametrize("bad", [dict(signed=False), dict(key=bytes(32)), dict(status=422), dict(code="bad_image")])
def test_only_the_signed_refusal_passes(board, bad):
    _, d = board(early(**bad))
    with pytest.raises(AssertionError, match=re.compile("bad response MAC|expected 413")):
        check_oversized(d)


def test_sending_stops_at_the_reply_though_the_board_goes_on_reading(board):
    ended = threading.Event()

    def post(b, conn, rest, headers):
        reply(conn, headers, 422, "bad_image")
        n = len(rest)
        conn.settimeout(30)
        try:
            while got := conn.recv(65536):
                n += len(got)
        except OSError:
            pass  # the client may reset the connection when it closes
        b.received.append(n)
        ended.set()

    b, d = board(post)
    assert d.call("POST", "/api/v1/firmware", bytes(SLOT_SIZE)) == (422, {"error": "bad_image"})
    assert ended.wait(30)
    assert b.received[0] < SLOT_SIZE  # the rest wasn't sent


def test_a_reset_without_a_reply_fails(board):
    _, d = board(lambda b, conn, rest, headers: reset(conn))
    with pytest.raises(OSError):
        check_oversized(d)


def test_a_board_that_stops_reading_times_out(board):
    _, d = board(lambda b, conn, rest, headers: time.sleep(5))
    connect = d.connect
    d.connect = lambda: connect(timeout=1)
    began = time.monotonic()
    with pytest.raises(TimeoutError):
        d.call("POST", "/api/v1/firmware", bytes(SLOT_SIZE))
    assert time.monotonic() - began < 4


GOOD_STATUS = {"device_id": "a" * 12, "version": "0.1.0", "build_id": "b" * 64, "git": "abc", "slot": "ota_0",
               "state": "confirmed", "trial_remaining_s": 0, "dry_run_ok": False,
               "update": {"build_id": "", "result": "none"}, "uptime_s": 5, "reset_reason": "usb", "rssi": 0,
               "heap_free": 1000, "chip": "esp32s3", "flash_bytes": 8388608, "log_bytes": 0}


def test_status_reply_checked():
    check_status_reply(GOOD_STATUS)
    check_status_reply({**GOOD_STATUS, "chip": "esp32"})


@pytest.mark.parametrize("change", [dict(chip="esp8266"), dict(flash_bytes="8388608"), dict(log_bytes=-1),
                                    dict(flash_bytes=True), dict(extra=1)])
def test_status_reply_wrong(change):
    with pytest.raises(AssertionError):
        check_status_reply({**GOOD_STATUS, **change})


def test_status_reply_missing_key():
    with pytest.raises(AssertionError):
        check_status_reply({k: v for k, v in GOOD_STATUS.items() if k != "log_bytes"})


def fake_image(chip):
    """Content of two 4 KiB blocks, then the signature as the build leaves it."""
    content = bytes(range(256)) * 32
    if chip == "esp32s3":
        return content + b"\xe7\x02".ljust(4096, b"\xff")
    return content + bytes(68)


@pytest.mark.parametrize("chip", ["esp32", "esp32s3"])
def test_the_wrong_key_image_keeps_the_size_and_the_content(chip):
    image = fake_image(chip)
    wrong = wrong_key_image(chip, image)
    cut = len(image) - CHIPS[chip].signature_len
    assert len(wrong) == len(image) and wrong[:cut] == image[:cut] and wrong != image


def test_the_s3_wrong_key_image_is_a_valid_rsa_pss_block_of_another_key(monkeypatch):
    monkeypatch.setitem(sys.modules, "espsecure", None)  # its internals aren't used
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import padding, rsa, utils

    image = fake_image("esp32s3")
    content, sector = image[:-4096], wrong_key_image("esp32s3", image)[-4096:]
    assert sector[:2] == b"\xe7\x02" and set(sector[1216:]) == {0xFF}
    assert sector[4:36] == hashlib.sha256(content).digest()
    n = int.from_bytes(sector[36:420], "little")
    e = int.from_bytes(sector[420:424], "little")
    signature = int.from_bytes(sector[812:1196], "little").to_bytes(384, "big")
    rsa.RSAPublicNumbers(e, n).public_key().verify(
        signature, sector[4:36], padding.PSS(padding.MGF1(hashes.SHA256()), 32), utils.Prehashed(hashes.SHA256()))
    assert wrong_key_image("esp32s3", image)[-4096:] != sector  # a fresh key every time


@pytest.mark.parametrize("chip, other", [("esp32", 9), ("esp32s3", 0)])
def test_the_other_chips_header(chip, other):
    image = fake_image(chip)
    changed = other_chip_image(chip, image)
    assert int.from_bytes(changed[12:14], "little") == other
    assert changed[:12] == image[:12] and changed[14:] == image[14:]


def test_the_chip_comes_from_the_status():
    assert chip_of({"chip": "esp32s3"}) == "esp32s3"
    assert chip_of({"chip": "esp32"}) == "esp32"
    assert chip_of({}) == "esp32"
    with pytest.raises(SystemExit, match="esp8266"):
        chip_of({"chip": "esp8266"})


def test_each_chip_has_its_own_image():
    assert Device("x", KEY).image_path().parent.name == "dist"
    d = Device("x", KEY)
    d.chip = "esp32s3"
    assert d.image_path().parent.name == "dist-esp32s3"


def flaky(d, fails, error=TimeoutError):
    """The first `fails` connects fail with `error`; returns the timeouts they were given."""
    real, tries = d.connect, []

    def connect():
        c = real()
        real_connect = c.connect

        def attempt():
            tries.append(c.timeout)
            if len(tries) <= fails:
                raise error("no SYN-ACK")
            real_connect()
        c.connect = attempt
        return c
    d.connect = connect
    return tries


def test_a_connect_that_times_out_is_retried_on_a_new_port(board, capsys):
    _, d = board(lambda b, conn, rest, headers: None)
    tries = flaky(d, 2)
    assert d.nonce() == "ab" * 32
    assert tries == [5, 5, 5]
    assert capsys.readouterr().out.count("retrying") == 2
    c = d.opened()
    assert c.sock.gettimeout() == 130  # the full timeout is back
    c.close()


def test_three_timed_out_connects_fail_the_check(board):
    _, d = board(whole_body)
    tries = flaky(d, 3)
    with pytest.raises(TimeoutError):
        d.nonce()
    assert len(tries) == 3


def test_another_connect_error_is_not_retried(board):
    _, d = board(whole_body)
    tries = flaky(d, 1, ConnectionRefusedError)
    with pytest.raises(ConnectionRefusedError):
        d.nonce()
    assert len(tries) == 1
