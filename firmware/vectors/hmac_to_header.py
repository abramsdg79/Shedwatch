#!/usr/bin/env python3
"""Turn hmac.json into a C header for the host tests (run by CMake on every build)."""
import json, sys


def c(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


cases = json.load(open(sys.argv[1]))
out = ["/* Generated from vectors/hmac.json. Do not edit. */",
       "typedef struct { const char *description, *kind, *token, *method, *path, *nonce, *cnonce, *request_auth;",
       "                 unsigned long content_length; int status;",
       "                 const char *body_sha256, *canonical, *mac; } vec_case;",
       "static const vec_case VECS[] = {"]
for v in cases:
    out.append("  { %s, %s, %s, %s, %s, %s, %s, %s, %d, %d, %s, %s, %s }," % (
        c(v["description"]), c(v["kind"]), c(v["token"]), c(v.get("method", "")),
        c(v.get("path", "")), c(v["nonce"]), c(v.get("cnonce", "")),
        c(v.get("request_auth", "")), v.get("content_length", 0), v.get("status", 0),
        c(v["body_sha256"]), c(v["canonical"]), c(v["mac"])))
out.append("};")
open(sys.argv[2], "w").write("\n".join(out) + "\n")
