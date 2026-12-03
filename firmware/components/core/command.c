#include "sw_core.h"
#include <string.h>

typedef struct {
    char *p, *end;
} in;

static void space(in *i) {
    while (i->p < i->end && (*i->p == ' ' || *i->p == '\t' || *i->p == '\r' || *i->p == '\n')) i->p++;
}

static bool take(in *i, char c) {
    space(i);
    if (i->p >= i->end || *i->p != c) return false;
    i->p++;
    return true;
}

static bool hex4(in *i, uint32_t *out) {
    if (i->end - i->p < 4) return false;
    uint32_t v = 0;
    for (int k = 0; k < 4; k++) {
        char c = *i->p++;
        uint32_t d;
        if (c >= '0' && c <= '9') d = (uint32_t)(c - '0');
        else if (c >= 'a' && c <= 'f') d = (uint32_t)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') d = (uint32_t)(c - 'A' + 10);
        else return false;
        v = v << 4 | d;
    }
    *out = v;
    return true;
}

/* The escape is at least as long as its UTF-8, so decoding in place is safe. */
static char *put_utf8(char *w, uint32_t c) {
    if (c < 0x80) {
        *w++ = (char)c;
    } else if (c < 0x800) {
        *w++ = (char)(0xC0 | c >> 6);
        *w++ = (char)(0x80 | (c & 63));
    } else if (c < 0x10000) {
        *w++ = (char)(0xE0 | c >> 12);
        *w++ = (char)(0x80 | (c >> 6 & 63));
        *w++ = (char)(0x80 | (c & 63));
    } else {
        *w++ = (char)(0xF0 | c >> 18);
        *w++ = (char)(0x80 | (c >> 12 & 63));
        *w++ = (char)(0x80 | (c >> 6 & 63));
        *w++ = (char)(0x80 | (c & 63));
    }
    return w;
}

static bool unicode(in *i, char **w) {
    uint32_t c, lo;
    if (!hex4(i, &c)) return false;
    if (c >= 0xDC00 && c <= 0xDFFF) return false;
    if (c >= 0xD800 && c <= 0xDBFF) {
        if (i->end - i->p < 2 || i->p[0] != '\\' || i->p[1] != 'u') return false;
        i->p += 2;
        if (!hex4(i, &lo) || lo < 0xDC00 || lo > 0xDFFF) return false;
        c = 0x10000 + ((c - 0xD800) << 10) + (lo - 0xDC00);
    }
    *w = put_utf8(*w, c);
    return true;
}

static bool string(in *i, const char **out, size_t *len) {
    if (!take(i, '"')) return false;
    char *start = i->p, *w = i->p;
    while (i->p < i->end) {
        char c = *i->p++;
        if (c == '"') {
            *w = 0;
            *out = start;
            *len = (size_t)(w - start);
            return true;
        }
        if ((unsigned char)c < 0x20) return false;
        if (c != '\\') {
            *w++ = c;
            continue;
        }
        if (i->p >= i->end) return false;
        switch (*i->p++) {
        case '"': *w++ = '"'; break;
        case '\\': *w++ = '\\'; break;
        case '/': *w++ = '/'; break;
        case 'b': *w++ = '\b'; break;
        case 'f': *w++ = '\f'; break;
        case 'n': *w++ = '\n'; break;
        case 'r': *w++ = '\r'; break;
        case 't': *w++ = '\t'; break;
        case 'u':
            if (!unicode(i, &w)) return false;
            break;
        default: return false;
        }
    }
    return false;
}

static bool is(const char *s, size_t len, const char *want) { return len == strlen(want) && memcmp(s, want, len) == 0; }

sw_cmd_type sw_cmd_parse(char *json, size_t len, sw_cmd *c) {
    if (!json || !c) return SW_CMD_BAD;
    memset(c, 0, sizeof *c);
    in i = {json, json + len};
    const char *cmd = NULL;
    size_t cmd_len = 0;
    if (!take(&i, '{')) return SW_CMD_BAD;
    do {
        const char *key, *val;
        size_t klen, vlen;
        if (!string(&i, &key, &klen) || !take(&i, ':') || !string(&i, &val, &vlen)) return SW_CMD_BAD;
        const char **dst;
        size_t *dlen;
        if (is(key, klen, "cmd")) dst = &cmd, dlen = &cmd_len;
        else if (is(key, klen, "ssid")) dst = &c->ssid, dlen = &c->ssid_len;
        else if (is(key, klen, "password")) dst = &c->password, dlen = &c->password_len;
        else if (is(key, klen, "token")) dst = &c->token, dlen = &c->token_len;
        else return SW_CMD_BAD;
        if (*dst) return SW_CMD_BAD; /* duplicate */
        *dst = val;
        *dlen = vlen;
    } while (take(&i, ','));
    if (!take(&i, '}')) return SW_CMD_BAD;
    space(&i);
    if (i.p != i.end || !cmd) return SW_CMD_BAD;
    if (is(cmd, cmd_len, "status") && !c->ssid && !c->password && !c->token) return SW_CMD_STATUS;
    if (is(cmd, cmd_len, "set_wifi") && c->ssid && c->password && !c->token) return SW_CMD_SET_WIFI;
    if (is(cmd, cmd_len, "set_token") && c->token && !c->ssid && !c->password) return SW_CMD_SET_TOKEN;
    return SW_CMD_BAD;
}
