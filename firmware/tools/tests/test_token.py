import re

from shedwatch_esp32 import token


def test_format():
    for _ in range(20):
        assert re.fullmatch(r"sw1_[0-9a-f]{64}", token.generate())


def test_unique():
    assert len({token.generate() for _ in range(200)}) == 200


def test_not_constant_entropy():
    # 32 random bytes: all-zero or repeated output would mean a broken source
    assert token.generate()[4:] != "0" * 64
