/* HTTP API on port 80. */
#pragma once
#include <stdbool.h>
#include <stdint.h>

/* nonce_key is random for each boot. */
bool http_api_start(const uint8_t nonce_key[32]);
