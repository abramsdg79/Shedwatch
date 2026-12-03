"""Checks a real device's HTTP API: device_check.py IP[:PORT]

The token comes from the environment variable SW_TOKEN and is never printed.
Needs a confirmed (not on trial) device, the built image in firmware/dist (or dist-esp32s3 for an S3), and
Python's `cryptography` package (installed with esptool).

It doesn't change the running firmware, but the refused uploads erase the spare
slot, so the crash fallback has nothing to fall back to until the next update.
Takes about four minutes.
"""

import argparse
import hashlib
import hmac
import http.client
import json
import os
import re
import select
import socket
import struct
import sys
import time
from collections import namedtuple
from pathlib import Path

SLOT_SIZE = 0x180000
# header chip ID, build folder, size of the signature at the end of the image, and how much to cut off to truncate it
Chip = namedtuple("Chip", "id dist signature_len cut")
CHIPS = {"esp32": Chip(0, "dist", 68, 4096), "esp32s3": Chip(9, "dist-esp32s3", 4096, 2048)}
DIST = Path(__file__).resolve().parents[2]
CONNECT_TIMEOUT, CONNECT_TRIES = 5, 3
FIRMWARE = "/api/v1/firmware"
DRY_RUN = FIRMWARE + "?dry_run=1"


class Device:
    def __init__(self, address, key):
        self.host, _, port = address.partition(":")
        self.port = int(port or 80)
        self.key = key
        self.chip = "esp32"  # until the status says which

    def mac(self, text, key=None):
        return hmac.new(key or self.key, text.encode(), hashlib.sha256).hexdigest()

    def connect(self, timeout=130):
        return http.client.HTTPConnection(self.host, self.port, timeout=timeout)

    def image_path(self):
        return DIST / CHIPS[self.chip].dist / "shedwatch-esp32.bin"

    def opened(self):
        """A connected connection. The board ignores a SYN from a local port that is still in its TIME_WAIT, so a
        connect that times out is tried again on a new port; nothing has been sent by then."""
        for tries in range(1, CONNECT_TRIES + 1):
            c = self.connect()
            timeout, c.timeout = c.timeout, CONNECT_TIMEOUT
            try:
                c.connect()
            except TimeoutError:
                c.close()
                if tries == CONNECT_TRIES:
                    raise
                print(f"    connect to {self.host}:{self.port} timed out; retrying on a new port ({tries}/{CONNECT_TRIES})")
            else:
                c.timeout = timeout
                c.sock.settimeout(timeout)
                return c

    def raw(self, method, path, body=b"", headers=None):
        """(status, headers, body). Only the first response is read, even if the
        device answers before the whole body is sent."""
        c = self.opened()
        try:
            c.putrequest(method, path, skip_accept_encoding=True)
            # a dict, or pairs where a header may come twice
            for k, v in headers.items() if isinstance(headers, dict) else headers or ():
                c.putheader(k, v)
            try:
                c.endheaders()
                self.send_until_answered(c.sock, body)
            except (ConnectionError, TimeoutError):
                pass  # it may have answered and closed
            r = c.getresponse()
            return r.status, r.headers, r.read()
        finally:
            c.close()

    @staticmethod
    def send_until_answered(sock, body):
        """Sends the body, but stops as soon as there is something to read. A device that refuses early answers
        at once and closes soon after with the body unread; that resets the connection, and a client that is
        still sending then loses the reply (Windows drops received data on a reset)."""
        timeout, body = sock.gettimeout(), memoryview(body)
        sock.setblocking(False)
        try:
            while body:
                readable, writable, _ = select.select([sock], [sock], [], timeout)
                if readable:
                    return
                if not writable:
                    raise TimeoutError("the device stopped reading")
                try:
                    body = body[sock.send(body[:4096]):]
                except BlockingIOError:
                    pass
        finally:
            sock.settimeout(timeout)

    def nonce(self):
        status, headers, body = self.raw("GET", "/api/v1/nonce")
        assert status == 200 and "X-SW-Auth" not in headers, (status, body)
        nonce = json.loads(body)["nonce"]
        assert re.fullmatch(r"[0-9a-f]{64}", nonce), nonce
        return nonce

    def headers(self, method, path, nonce, signed, length=None, key=None, cnonce=None):
        """For a body whose hash is that of `signed`."""
        sha = hashlib.sha256(signed).hexdigest()
        length = len(signed) if length is None else length
        cnonce = cnonce or os.urandom(16).hex()
        return {
            "Content-Length": str(length),
            "X-SW-Nonce": nonce,
            "X-SW-CNonce": cnonce,
            "X-SW-Body-SHA256": sha,
            "X-SW-Auth": self.mac(f"SW1\n{method}\n{path}\n{nonce}\n{cnonce}\n{length}\n{sha}", key),
        }

    def reply_mac(self, nonce, request_auth, status, body_sha):
        return self.mac(f"SW1R\n{nonce}\n{request_auth}\n{status}\n{body_sha}")

    def call(self, method, path, body=b"", signed=None, length=None):
        """An authenticated request whose response must be signed. `signed` is the
        body the signature covers, if not the one sent."""
        nonce = self.nonce()
        h = self.headers(method, path, nonce, body if signed is None else signed, length)
        status, headers, reply = self.raw(method, path, body, h)
        sha = hashlib.sha256(reply).hexdigest()
        want = self.reply_mac(nonce, h["X-SW-Auth"], status, sha)
        assert hmac.compare_digest(headers.get("X-SW-Auth", ""), want), f"{status} {reply!r}: bad response MAC"
        return status, json.loads(reply)

    def status(self):
        status, body = self.call("GET", "/api/v1/status")
        assert status == 200, (status, body)
        return body


def refused(got, status, code):
    assert got == (status, {"error": code}), f"expected {status} {code}, got {got}"


def unsigned(got, status, code):
    assert got[0] == status and "X-SW-Auth" not in got[1] and json.loads(got[2]) == {"error": code}, \
        f"expected unsigned {status} {code}, got {got[0]} {got[2]!r}"


def chip_of(status):
    chip = status.get("chip", "esp32")  # the first firmware had no chip
    if chip not in CHIPS:
        sys.exit(f"Unknown chip {chip!r}; this tool knows {', '.join(CHIPS)}.")
    return chip


def wrong_key_image(chip, image):
    """The image with a valid signature from a key the device doesn't trust."""
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import ec, padding, rsa, utils

    content = image[:-CHIPS[chip].signature_len]
    if chip == "esp32s3":
        sys.path.insert(0, str(DIST))
        from release import signature_block

        key = rsa.generate_private_key(65537, 3072)
        signature = key.sign(content, padding.PSS(padding.MGF1(hashes.SHA256()), 32), hashes.SHA256())
        block = signature_block(hashlib.sha256(content).digest(), key.public_key(), signature[::-1])
        return content + block.ljust(4096, b"\xff")
    r, s = utils.decode_dss_signature(
        ec.generate_private_key(ec.SECP256R1()).sign(content, ec.ECDSA(hashes.SHA256())))
    return content + bytes(4) + r.to_bytes(32, "big") + s.to_bytes(32, "big")


def other_chip_image(chip, image):
    """The image with the header of the other chip."""
    other = next(c for c in CHIPS.values() if c is not CHIPS[chip])
    return image[:12] + struct.pack("<H", other.id) + image[14:]


def check_status_reply(s):
    assert set(s) == {"device_id", "version", "build_id", "git", "slot", "state", "trial_remaining_s", "dry_run_ok",
                      "update", "uptime_s", "reset_reason", "rssi", "heap_free", "chip", "flash_bytes",
                      "log_bytes"}, sorted(s)
    assert s["chip"] in ("esp32", "esp32s3"), s["chip"]
    for name in ("flash_bytes", "log_bytes"):
        assert type(s[name]) is int and s[name] >= 0, (name, s[name])
    assert s["state"] == "confirmed", "the device is on trial"


def check_status(d):
    s = d.status()
    check_status_reply(s)
    print("   ", s)


def check_wrong_token(d):
    n = d.nonce()
    unsigned(d.raw("GET", "/api/v1/status", headers=d.headers("GET", "/api/v1/status", n, b"", key=os.urandom(32))),
             401, "unauthorized")
    unsigned(d.raw("GET", "/api/v1/status"), 401, "unauthorized")
    unsigned(d.raw("POST", FIRMWARE, b"x" * 5000, {"Content-Length": "5000"}), 401, "unauthorized")


def check_replay(d):
    h = d.headers("GET", "/api/v1/status", d.nonce(), b"")
    assert d.raw("GET", "/api/v1/status", headers=h)[0] == 200
    unsigned(d.raw("GET", "/api/v1/status", headers=h), 401, "unauthorized")


def check_request_is_bound(d):
    """The MAC covers the method, path, query and length."""
    body = b"x" * 100
    h = d.headers("POST", DRY_RUN, d.nonce(), body)
    unsigned(d.raw("POST", FIRMWARE, body, h), 401, "unauthorized")
    unsigned(d.raw("POST", "/api/v1/reboot", body, h), 401, "unauthorized")
    unsigned(d.raw("POST", DRY_RUN, body[:99], {**h, "Content-Length": "99"}), 401, "unauthorized")
    for cnonce in (os.urandom(16).hex(), "0" * 32):
        unsigned(d.raw("POST", DRY_RUN, body, {**h, "X-SW-CNonce": cnonce}), 401, "unauthorized")
    # unused, so the original still works
    assert d.raw("POST", DRY_RUN, body, h)[0] == 200


def check_malformed(d):
    h = d.headers("POST", DRY_RUN, d.nonce(), b"x")
    for name in ("X-SW-Nonce", "X-SW-CNonce", "X-SW-Body-SHA256", "X-SW-Auth"):
        unsigned(d.raw("POST", DRY_RUN, b"x", {**h, name: h[name].upper() + "0"}), 400, "bad_request")
        unsigned(d.raw("POST", DRY_RUN, b"x", {k: v for k, v in h.items() if k != name}), 400, "bad_request")
        for second in (h[name], "0" * len(h[name])):
            for twice in ([(name, second), *h.items()], [*h.items(), (name.lower(), second)]):
                unsigned(d.raw("POST", DRY_RUN, b"x", twice), 400, "bad_request")
    unsigned(d.raw("POST", DRY_RUN, b"x", {**h, "X-SW-CNonce": h["X-SW-CNonce"][:-1]}), 400, "bad_request")
    old = {k: v for k, v in h.items() if k != "X-SW-CNonce"}  # the first version of the protocol
    old["X-SW-Auth"] = d.mac(f"SW1\nPOST\n{DRY_RUN}\n{h['X-SW-Nonce']}\n1\n{h['X-SW-Body-SHA256']}")
    unsigned(d.raw("POST", DRY_RUN, b"x", old), 400, "bad_request")
    no_length = {k: v for k, v in h.items() if k != "Content-Length"}
    unsigned(d.raw("POST", DRY_RUN, b"", no_length), 400, "bad_request")
    unsigned(d.raw("POST", DRY_RUN, b"1\r\nx\r\n0\r\n\r\n", {**no_length, "Transfer-Encoding": "chunked"}),
             400, "bad_request")
    for path in (FIRMWARE + "?dry_run=0", FIRMWARE + "?", DRY_RUN + "&x=1", "/api/v1/status?x"):
        refused(d.call("GET" if "status" in path else "POST", path), 400, "bad_request")
    refused(d.call("POST", "/api/v1/reboot", b"x"), 400, "bad_request")
    assert d.raw("GET", "/")[0] == 404
    assert d.raw("GET", FIRMWARE)[0] == 405


def check_altered(d):
    body = os.urandom(20000)
    refused(d.call("POST", DRY_RUN, body, signed=body[:-1] + bytes([body[-1] ^ 1])), 422, "bad_hash")
    image = d.image_path().read_bytes()
    altered = bytearray(image)
    altered[len(image) // 2] ^= 1
    refused(d.call("POST", FIRMWARE, bytes(altered), signed=image), 422, "bad_hash")


def check_oversized(d):
    body = bytes(SLOT_SIZE + 1)
    refused(d.call("POST", FIRMWARE, body), 413, "too_large")
    refused(d.call("POST", DRY_RUN, body), 413, "too_large")


def check_bad_images(d):
    chip = CHIPS[d.chip]
    image = d.image_path().read_bytes()
    content = image[:-chip.signature_len]
    tampered = bytearray(image)
    tampered[len(image) // 2] ^= 1
    refused(d.call("POST", FIRMWARE, wrong_key_image(d.chip, image)), 422, "bad_signature")
    refused(d.call("POST", FIRMWARE, content), 422, "bad_image")  # unsigned
    refused(d.call("POST", FIRMWARE, image[:-chip.cut]), 422, "bad_image")
    refused(d.call("POST", FIRMWARE, image[:len(image) // 2]), 422, "bad_image")
    refused(d.call("POST", FIRMWARE, image + b"\0"), 422, "bad_image")
    refused(d.call("POST", FIRMWARE, other_chip_image(d.chip, image)), 422, "bad_image")
    refused(d.call("POST", FIRMWARE, bytes(tampered)), 422, "bad_image")
    refused(d.call("POST", FIRMWARE, b"not an image" * 1000), 422, "bad_image")
    refused(d.call("POST", FIRMWARE, b""), 422, "bad_image")


def check_stalled(d):
    image = d.image_path().read_bytes()
    h = d.headers("POST", FIRMWARE, d.nonce(), image)
    c = d.opened()
    c.putrequest("POST", FIRMWARE, skip_accept_encoding=True)
    for k, v in h.items():
        c.putheader(k, v)
    c.endheaders()
    c.send(image[:8192])  # half the image takes the S3 9 s to write, and with the 10 s drop is over the limit
    began = time.monotonic()
    d.status()  # waits for the stalled upload to be dropped
    took = time.monotonic() - began
    c.close()
    assert took < 20, f"a stalled upload held the device for {took:.0f} s"


def check_slow_headers(d):
    """Headers arriving a byte at a time must not hold the device past 10 s."""
    s = socket.create_connection((d.host, d.port), timeout=5)
    s.sendall(b"GET /api/v1/nonce HTTP/1.1\r\nX-Slow: ")
    began = time.monotonic()
    closed = None
    try:
        while closed is None and time.monotonic() - began < 25:
            s.sendall(b"x")
            end = time.monotonic() + 1
            while closed is None and (left := end - time.monotonic()) > 0:
                # A 408 may come first; only the end of the connection counts.
                if select.select([s], [], [], left)[0] and not s.recv(256):
                    closed = time.monotonic() - began
    except ConnectionError:
        closed = time.monotonic() - began
    finally:
        s.close()
    assert closed is not None, "the device never closed the connection"
    assert closed < 15, f"slow headers held the device for {closed:.0f} s"
    d.status()


def check_dry_run(d):
    assert d.call("POST", DRY_RUN, os.urandom(SLOT_SIZE)) == (200, {"dry_run": True})


def check_nonces(d):
    assert len({d.nonce() for _ in range(200)}) == 200
    d.status()


def check_soak(d):
    """Every valid request is accepted (the device allows 64 a minute)."""
    for _ in range(100):
        d.status()
        time.sleep(1.1)


def main():
    p = argparse.ArgumentParser(description="Checks a device's HTTP API. The token comes from SW_TOKEN.")
    p.add_argument("ip", help="address, optionally with a port")
    args = p.parse_args()
    token = os.environ.get("SW_TOKEN", "")
    if not re.fullmatch(r"sw1_[0-9a-f]{64}", token):
        sys.exit("SW_TOKEN is not set to a device token.")
    d = Device(args.ip, bytes.fromhex(token[4:]))

    status = d.status()
    d.chip = chip_of(status)
    if not d.image_path().exists():
        sys.exit(f"No image at {d.image_path()}; build the firmware first.")
    before = status["build_id"]
    failed = 0
    for check in (check_status, check_wrong_token, check_replay, check_request_is_bound, check_malformed,
                  check_altered, check_oversized, check_bad_images, check_stalled, check_dry_run,
                  check_slow_headers, check_nonces, check_soak):
        try:
            check(d)
            print("pass", check.__name__)
        except (AssertionError, OSError, http.client.HTTPException, ValueError) as e:
            failed += 1
            print("FAIL", check.__name__, f"{type(e).__name__}: {e}")
    after = d.status()
    if after["build_id"] != before or after["uptime_s"] < 20:
        failed += 1
        print("FAIL the device restarted or changed firmware")
    print(f"{failed} failed" if failed else "all passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
