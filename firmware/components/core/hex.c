#include "internal.h"

static int nibble(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    return -1;
}

bool sw_is_hex_exact(const char *s, size_t n) {
    if (!s) return false;
    for (size_t i = 0; i < n; i++)
        if (nibble(s[i]) < 0) return false; /* stops at a NUL, which is not hex */
    return s[n] == 0;
}

void sw_hex_decode(const char *s, uint8_t *out, size_t n) {
    for (size_t i = 0; i < n; i++) out[i] = (uint8_t)(nibble(s[2 * i]) << 4 | nibble(s[2 * i + 1]));
}

void sw_hex_encode(const uint8_t *in, size_t n, char *out) {
    static const char d[] = "0123456789abcdef";
    for (size_t i = 0; i < n; i++) {
        out[2 * i] = d[in[i] >> 4];
        out[2 * i + 1] = d[in[i] & 15];
    }
}
