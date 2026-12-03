/* Helpers shared inside the core. Not part of the public interface. */
#ifndef SW_INTERNAL_H
#define SW_INTERNAL_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* True iff s is non-NULL and is exactly n lowercase hex digits followed by NUL.
 * Never reads past the first NUL or past n+1 bytes. */
bool sw_is_hex_exact(const char *s, size_t n);
/* s must satisfy sw_is_hex_exact(s, 2 * n). */
void sw_hex_decode(const char *s, uint8_t *out, size_t n);
void sw_hex_encode(const uint8_t *in, size_t n, char *out); /* writes 2n chars, no NUL */
#endif
