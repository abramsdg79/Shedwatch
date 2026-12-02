#include "sw_core.h"
#include "internal.h"
#include <string.h>

#define NONCE_LEN 64
#define USED_N (sizeof(((sw_nonces *)0)->used) / sizeof(((sw_nonces *)0)->used[0]))

static void tag(const sw_nonces *s, const uint8_t head[16], char out_hex32[33]) {
    uint8_t m[32];
    s->hmac(s->key, 32, head, 16, m);
    sw_hex_encode(m, 16, out_hex32);
    out_hex32[32] = 0;
}

void sw_nonce_issue(sw_nonces *s, uint64_t now_ms, const uint8_t rnd[8], char out[65]) {
    uint8_t head[16];
    for (int i = 0; i < 8; i++) head[i] = (uint8_t)(now_ms >> (56 - 8 * i));
    memcpy(head + 8, rnd, 8);
    sw_hex_encode(head, 16, out);
    tag(s, head, out + 32); /* also writes the NUL */
}

/* Sets *exp_ms to the first millisecond a valid nonce is no longer valid. */
static sw_refusal verify(const sw_nonces *s, uint64_t now_ms, const char *nonce, uint64_t *exp_ms) {
    if (!s || !s->hmac || !sw_is_hex_exact(nonce, NONCE_LEN)) return SW_REFUSE_NOT_AUTHENTIC;
    uint8_t head[16];
    char want[33];
    sw_hex_decode(nonce, head, 16);
    tag(s, head, want);
    bool ok = sw_hex_eq_ct(want, nonce + 32, 32);
    uint64_t ts = 0;
    for (int i = 0; i < 8; i++) ts = ts << 8 | head[i];
    if (!ok) return SW_REFUSE_NOT_AUTHENTIC;
    if (now_ms < ts) return SW_REFUSE_FUTURE;
    if (now_ms - ts >= SW_NONCE_TTL_MS) return SW_REFUSE_EXPIRED;
    if (exp_ms) *exp_ms = ts > UINT64_MAX - SW_NONCE_TTL_MS ? UINT64_MAX : ts + SW_NONCE_TTL_MS;
    return SW_REFUSE_NONE;
}

sw_refusal sw_nonce_inspect(const sw_nonces *s, uint64_t now_ms, const char *nonce) {
    return verify(s, now_ms, nonce, NULL);
}

bool sw_nonce_check(sw_nonces *s, uint64_t now_ms, const char *nonce) {
    return verify(s, now_ms, nonce, NULL) == SW_REFUSE_NONE;
}

sw_nonce_result sw_nonce_consume(sw_nonces *s, uint64_t now_ms, const char *nonce) {
    uint64_t exp;
    if (verify(s, now_ms, nonce, &exp) != SW_REFUSE_NONE) return SW_NONCE_BAD;
    size_t free_slot = USED_N;
    for (size_t i = 0; i < USED_N; i++) {
        if (s->used[i].nonce[0] == 0 || s->used[i].exp_ms <= now_ms) {
            if (free_slot == USED_N) free_slot = i;
        } else if (memcmp(s->used[i].nonce, nonce, NONCE_LEN) == 0) {
            return SW_NONCE_BAD;
        }
    }
    if (free_slot == USED_N) return SW_NONCE_FULL;
    memcpy(s->used[free_slot].nonce, nonce, NONCE_LEN + 1);
    s->used[free_slot].exp_ms = exp;
    return SW_NONCE_OK;
}
