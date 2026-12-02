import re

from shedwatch_esp32 import token


def test_format():
    for _ in range(20):
        assert re.fullmatch(r"sw1_[0-9a-f]{64}", token.generate())


def test_unique():
    assert len({token.generate() for _ in range(200)}) == 200


def test_comes_from_the_secrets_module(monkeypatch):
    monkeypatch.setattr(token.secrets, "token_hex", lambda n: "ab" * n)
    assert token.generate() == "sw1_" + "ab" * 32  # 32 random bytes, hex encoded


def test_is_valid():
    assert token.is_valid("sw1_" + "0" * 64)
    for bad in ["sw1_" + "0" * 63, "sw1_" + "G" * 64, "sw1_" + "A" * 64, "x" + "sw1_" + "0" * 64, None, 5]:
        assert not token.is_valid(bad)
