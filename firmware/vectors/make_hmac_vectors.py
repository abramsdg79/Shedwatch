#!/usr/bin/env python3
"""Regenerate hmac.json with Python's hmac (independent of the C code).

Fields per case: description; kind ("request" or "response"); token
("sw1_" + 64 hex, key = the 32 decoded bytes); for requests method, path,
nonce, cnonce, content_length, body_sha256; for responses nonce and
request_auth (the request's own X-SW-Nonce and X-SW-Auth), status, body_sha256; canonical (the exact string that is MACed);
mac (lowercase hex HMAC-SHA256).
Run: python3 make_hmac_vectors.py > hmac.json
"""
import hashlib, hmac, json

TOK = "sw1_" + "".join("%02x" % (i * 7 + 3 & 255) for i in range(32))
TOK2 = "sw1_" + "".join("%02x" % (255 - i) for i in range(32))
N1 = "0000000000001f40" + "a1b2c3d4e5f60718" + "00112233445566778899aabbccddeeff"
N2 = "0000000000abcdef" + "0807060504030201" + "ffeeddccbbaa99887766554433221100"
C1 = "101112131415161718191a1b1c1d1e1f"
C2 = "f0e1d2c3b4a5968778695a4b3c2d1e0f"
EMPTY = hashlib.sha256(b"").hexdigest()
BODY = hashlib.sha256(b"hello").hexdigest()


def mac(tok, canon):
    return hmac.new(bytes.fromhex(tok[4:]), canon.encode(), hashlib.sha256).hexdigest()


def req(desc, tok, method, path, nonce, cnonce, length, sha):
    c = "SW1\n%s\n%s\n%s\n%s\n%d\n%s" % (method, path, nonce, cnonce, length, sha)
    return dict(description=desc, kind="request", token=tok, method=method, path=path,
                nonce=nonce, cnonce=cnonce, content_length=length, body_sha256=sha, canonical=c, mac=mac(tok, c))


def resp(desc, tok, to, status, sha):
    nonce, auth = to["nonce"], to["mac"]
    c = "SW1R\n%s\n%s\n%d\n%s" % (nonce, auth, status, sha)
    return dict(description=desc, kind="response", token=tok, nonce=nonce, request_auth=auth, status=status,
                body_sha256=sha, canonical=c, mac=mac(tok, c))


STATUS = req("GET status, empty body", TOK, "GET", "/api/v1/status", N1, C1, 0, EMPTY)
UPLOAD = req("POST firmware with a 5-byte body", TOK, "POST", "/api/v1/firmware", N2, C2, 5, BODY)
DRY_RUN = req("query string is part of the path", TOK, "POST", "/api/v1/firmware?dry_run=1", N1, C1, 5, BODY)
AGAIN = req("same inputs as the first case, different cnonce", TOK, "GET", "/api/v1/status", N1, C2, 0, EMPTY)

cases = [
    STATUS,
    UPLOAD,
    DRY_RUN,
    req("same inputs as the first case, different token", TOK2, "GET", "/api/v1/status", N1, C1, 0, EMPTY),
    AGAIN,
    resp("200 response to the first case", TOK, STATUS, 200, BODY),
    resp("409 response, empty body", TOK, UPLOAD, 409, EMPTY),
    resp("same response, but to the dry run", TOK, DRY_RUN, 200, BODY),
    resp("same response, but to the request with another cnonce", TOK, AGAIN, 200, BODY),
]
if __name__ == "__main__":
    print(json.dumps(cases, indent=2))
