#include "sw_core.h"
#include "internal.h"
#include <string.h>
#include <strings.h>

#define METHOD_MAX 16
#define PATH_MAX_LEN 1024
#define NONCE_LEN 64
#define CNONCE_LEN 32
#define HASH_LEN 64 /* a SHA-256 or an HMAC, in hex */
#define U32_DIGITS 10
#define CANON_MAX 1280
/* The longest of each part, and a newline after all but the last. */
#define REQUEST_MAX (4 + METHOD_MAX + 1 + PATH_MAX_LEN + 1 + NONCE_LEN + 1 + CNONCE_LEN + 1 + U32_DIGITS + 1 + HASH_LEN)
#define RESPONSE_MAX (5 + NONCE_LEN + 1 + HASH_LEN + 1 + U32_DIGITS + 1 + HASH_LEN)
_Static_assert(REQUEST_MAX <= CANON_MAX && RESPONSE_MAX <= CANON_MAX, "a message must fit canon.b");

typedef struct {
    char b[CANON_MAX];
    size_t n;
} canon;

static void put(canon *c, const char *s) {
    size_t l = strlen(s);
    memcpy(c->b + c->n, s, l); /* callers have bounded every part: see the assert */
    c->n += l;
}

static void put_u32(canon *c, uint32_t v) {
    char t[U32_DIGITS];
    size_t i = sizeof t;
    do { t[--i] = (char)('0' + v % 10); v /= 10; } while (v);
    memcpy(c->b + c->n, t + i, sizeof t - i);
    c->n += sizeof t - i;
}

/* 1..max printable ASCII characters, no space or control characters. */
static bool token_ok(const char *s, size_t max) {
    if (!s) return false;
    size_t n = 0;
    for (; s[n]; n++)
        if (n >= max || (unsigned char)s[n] < 0x21 || (unsigned char)s[n] > 0x7e) return false;
    return n > 0;
}

static bool finish(sw_hmac_fn hmac, const uint8_t key[32], const canon *c, char out_hex[65]) {
    uint8_t m[32];
    hmac(key, 32, (const uint8_t *)c->b, c->n, m);
    sw_hex_encode(m, 32, out_hex);
    out_hex[64] = 0;
    return true;
}

bool sw_request_mac(sw_hmac_fn hmac, const uint8_t key[32], const char *method, const char *path, const char *nonce,
                    const char *cnonce, uint32_t len, const char *body_sha, char out_hex[65]) {
    if (!out_hex) return false;
    out_hex[0] = 0;
    if (!hmac || !key || !token_ok(method, METHOD_MAX) || !token_ok(path, PATH_MAX_LEN)) return false;
    if (!sw_is_hex_exact(nonce, NONCE_LEN) || !sw_is_hex_exact(cnonce, CNONCE_LEN) ||
        !sw_is_hex_exact(body_sha, HASH_LEN))
        return false;
    canon c = {.n = 0};
    put(&c, "SW1\n"); put(&c, method); put(&c, "\n"); put(&c, path); put(&c, "\n");
    put(&c, nonce); put(&c, "\n"); put(&c, cnonce); put(&c, "\n"); put_u32(&c, len); put(&c, "\n"); put(&c, body_sha);
    return finish(hmac, key, &c, out_hex);
}

bool sw_response_mac(sw_hmac_fn hmac, const uint8_t key[32], const char *nonce, const char *request_auth, int status,
                     const char *body_sha, char out_hex[65]) {
    if (!out_hex) return false;
    out_hex[0] = 0;
    if (!hmac || !key || status < 100 || status > 599) return false;
    if (!sw_is_hex_exact(nonce, NONCE_LEN) || !sw_is_hex_exact(request_auth, HASH_LEN) ||
        !sw_is_hex_exact(body_sha, HASH_LEN))
        return false;
    canon c = {.n = 0};
    put(&c, "SW1R\n"); put(&c, nonce); put(&c, "\n"); put(&c, request_auth); put(&c, "\n");
    put_u32(&c, (uint32_t)status); put(&c, "\n"); put(&c, body_sha);
    return finish(hmac, key, &c, out_hex);
}

bool sw_parse_length(const char *s, uint32_t *out) {
    if (!s || !out) return false;
    uint64_t v = 0;
    size_t n = 0;
    for (; s[n]; n++) {
        if (n == 10 || s[n] < '0' || s[n] > '9') return false;
        v = v * 10 + (uint64_t)(s[n] - '0');
    }
    if (n == 0 || v > UINT32_MAX) return false;
    *out = (uint32_t)v;
    return true;
}

size_t sw_count_header(const char *buf, size_t size, size_t count, const char *name) {
    if (!buf || !name) return 0;
    size_t len = strlen(name), found = 0;
    for (const char *p = buf, *end = buf + size; count > 0 && p < end; count--) {
        size_t n = 0;
        while (p + n < end && p[n] != 0) n++;
        if (n > len && p[len] == ':' && strncasecmp(p, name, len) == 0) found++;
        p += n;
        while (p < end && *p == 0) p++;
    }
    return found;
}
