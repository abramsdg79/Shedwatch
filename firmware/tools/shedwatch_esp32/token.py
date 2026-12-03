"""Device tokens: `sw1_` and 64 lowercase hex digits (32 random bytes)."""

import re
import secrets

_FORMAT = re.compile(r"sw1_[0-9a-f]{64}")


def generate() -> str:
    return "sw1_" + secrets.token_hex(32)


def is_valid(text) -> bool:
    return isinstance(text, str) and _FORMAT.fullmatch(text) is not None
