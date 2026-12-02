"""device_check.py and the vectors' generator must agree with vectors/hmac.json."""

import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

import pytest
from device_check import Device

VECTORS = Path(__file__).resolve().parents[2] / "vectors"
CASES = json.loads((VECTORS / "hmac.json").read_text())
BODIES = {hashlib.sha256(b).hexdigest(): b for b in (b"", b"hello")}


def of_kind(kind):
    cases = [c for c in CASES if c["kind"] == kind]
    assert len(cases) >= 4
    return pytest.mark.parametrize("case", cases, ids=lambda c: c["description"])


def device(case):
    return Device("127.0.0.1", bytes.fromhex(case["token"].removeprefix("sw1_")))


def test_the_vectors_are_what_their_generator_prints():
    out = subprocess.run([sys.executable, "-B", VECTORS / "make_hmac_vectors.py"], capture_output=True, text=True, check=True)
    assert out.stdout == (VECTORS / "hmac.json").read_text()


@of_kind("request")
def test_device_check_sends_the_vectors_headers(case):
    got = device(case).headers(case["method"], case["path"], case["nonce"], BODIES[case["body_sha256"]],
                               cnonce=case["cnonce"])
    assert got == {
        "Content-Length": str(case["content_length"]),
        "X-SW-Nonce": case["nonce"],
        "X-SW-CNonce": case["cnonce"],
        "X-SW-Body-SHA256": case["body_sha256"],
        "X-SW-Auth": case["mac"],
    }


@of_kind("response")
def test_device_check_expects_the_vectors_reply_mac(case):
    got = device(case).reply_mac(case["nonce"], case["request_auth"], case["status"], case["body_sha256"])
    assert got == case["mac"]


def test_device_check_makes_a_new_cnonce_for_each_request():
    d = Device("127.0.0.1", bytes(32))
    made = [d.headers("GET", "/api/v1/status", "0" * 64, b"")["X-SW-CNonce"] for _ in range(100)]
    assert len(set(made)) == 100 and all(re.fullmatch(r"[0-9a-f]{32}", c) for c in made)
