/* Test-only HMAC-SHA256 (the device uses mbedtls). */
#ifndef SHA256_H
#define SHA256_H
#include <stddef.h>
#include <stdint.h>
void test_hmac(const uint8_t *key, size_t klen, const uint8_t *msg, size_t mlen, uint8_t out[32]);
#endif
