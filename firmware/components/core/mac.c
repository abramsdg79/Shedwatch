#include "sw_core.h"
#include "internal.h"
#include <string.h>

#define METHOD_MAX 16
#define PATH_MAX_LEN 1024
#define CANON_MAX 1280

typedef struct {
    char b[CANON_MAX];
    size_t n;
} canon;

static void put(canon *c, const char *s) {
    size_t l = strlen(s);
    memcpy(c->b + c->n, s, l); /* callers have bounded every input, so this fits */
    c->n += l;
}

static void put_u32(canon *c, uint32_t v) {
    char t[11];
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
                    uint32_t len, const char *body_sha, char out_hex[65]) {
    if (!out_hex) return false;
    out_hex[0] = 0;
    if (!hmac || !key || !token_ok(method, METHOD_MAX) || !token_ok(path, PATH_MAX_LEN)) return false;
    if (!sw_is_hex_exact(nonce, 64) || !sw_is_hex_exact(body_sha, 64)) return false;
    canon c = {.n = 0};
    put(&c, "SW1\n"); put(&c, method); put(&c, "\n"); put(&c, path); put(&c, "\n");
    put(&c, nonce); put(&c, "\n"); put_u32(&c, len); put(&c, "\n"); put(&c, body_sha);
    return finish(hmac, key, &c, out_hex);
}

bool sw_response_mac(sw_hmac_fn hmac, const uint8_t key[32], const char *nonce, int status, const char *body_sha,
                     char out_hex[65]) {
    if (!out_hex) return false;
    out_hex[0] = 0;
    if (!hmac || !key || status < 100 || status > 599) return false;
    if (!sw_is_hex_exact(nonce, 64) || !sw_is_hex_exact(body_sha, 64)) return false;
    canon c = {.n = 0};
    put(&c, "SW1R\n"); put(&c, nonce); put(&c, "\n");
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
