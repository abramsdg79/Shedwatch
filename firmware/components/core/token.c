#include "sw_core.h"
#include "internal.h"
#include <string.h>

bool sw_token_decode(const char *text, uint8_t key[32]) {
    if (!text || !key || strncmp(text, "sw1_", 4) != 0) return false;
    if (!sw_is_hex_exact(text + 4, 64)) return false;
    sw_hex_decode(text + 4, key, 32);
    return true;
}

bool sw_hex_eq_ct(const char *a, const char *b, size_t n) {
    if (!a || !b) return false;
    unsigned diff = 0;
    bool a_end = false, b_end = false;
    for (size_t i = 0; i < n; i++) {
        unsigned ca = a_end ? 0 : (unsigned char)a[i];
        unsigned cb = b_end ? 0 : (unsigned char)b[i];
        a_end = a_end || ca == 0;
        b_end = b_end || cb == 0;
        diff |= ca ^ cb;
        diff |= (unsigned)(ca == 0) | (unsigned)(cb == 0); /* shorter than n */
    }
    /* both must end exactly at n; a_end/b_end are only true here if they ended early */
    diff |= a_end ? 1u : (unsigned char)a[n];
    diff |= b_end ? 1u : (unsigned char)b[n];
    return diff == 0;
}
