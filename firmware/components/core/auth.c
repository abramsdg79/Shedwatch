#include "sw_core.h"
#include "internal.h"
#include <string.h>

const char *sw_refusal_name(sw_refusal r) {
    switch (r) {
    case SW_REFUSE_NONE: return "nothing";
    case SW_REFUSE_NO_TOKEN: return "no token";
    case SW_REFUSE_STORAGE: return "token unreadable";
    case SW_REFUSE_HMAC: return "HMAC failed";
    case SW_REFUSE_NO_HEADERS: return "headers absent";
    case SW_REFUSE_MALFORMED: return "headers malformed";
    case SW_REFUSE_NOT_AUTHENTIC: return "nonce not authentic";
    case SW_REFUSE_EXPIRED: return "nonce expired";
    case SW_REFUSE_FUTURE: return "nonce from the future";
    case SW_REFUSE_MAC: return "MAC";
    case SW_REFUSE_USED: return "nonce already used";
    case SW_REFUSE_FULL: return "nonce table full";
    default: return "unknown";
    }
}

int sw_refusal_status(sw_refusal r) {
    switch (r) {
    case SW_REFUSE_NONE: return 0;
    case SW_REFUSE_MALFORMED: return 400;
    case SW_REFUSE_NO_TOKEN:
    case SW_REFUSE_NO_HEADERS:
    case SW_REFUSE_NOT_AUTHENTIC:
    case SW_REFUSE_EXPIRED:
    case SW_REFUSE_FUTURE:
    case SW_REFUSE_MAC:
    case SW_REFUSE_USED: return 401;
    case SW_REFUSE_FULL: return 429;
    default: return 500;
    }
}

sw_refusal sw_auth_check(sw_nonces *s, uint64_t now_ms, const uint8_t key[32], const char *method, const char *path,
                         const char *nonce, const char *cnonce, uint32_t len, const char *body_sha,
                         const char *given_mac) {
    if (!sw_is_hex_exact(cnonce, 32)) return SW_REFUSE_MALFORMED;
    sw_refusal r = sw_nonce_inspect(s, now_ms, nonce);
    if (r != SW_REFUSE_NONE) return r;
    char want[65];
    bool ok = sw_request_mac(s->hmac, key, method, path, nonce, cnonce, len, body_sha, want) &&
              sw_hex_eq_ct(given_mac, want, 64);
    for (volatile char *p = want; p < want + sizeof want; p++) *p = 0;
    if (!ok) return SW_REFUSE_MAC;
    switch (sw_nonce_consume(s, now_ms, nonce)) {
    case SW_NONCE_OK: return SW_REFUSE_NONE;
    case SW_NONCE_FULL: return SW_REFUSE_FULL;
    default: return SW_REFUSE_USED; /* it has just been found valid */
    }
}

bool sw_log_allow(sw_log_limit *l, sw_refusal r, uint64_t now_ms, uint32_t *skipped) {
    if (!l || !skipped || (unsigned)r >= SW_REFUSE_COUNT) return false;
    if (now_ms < l->next_ms[r]) {
        if (l->skipped[r] < UINT32_MAX) l->skipped[r]++;
        return false;
    }
    *skipped = l->skipped[r];
    l->skipped[r] = 0;
    l->next_ms[r] = now_ms + SW_LOG_INTERVAL_MS;
    return true;
}
