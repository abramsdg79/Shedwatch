/* Shedwatch device core: pure C11, no ESP-IDF headers. See wire.md for the protocol. */
#ifndef SW_CORE_H
#define SW_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* HMAC-SHA256 supplied by the caller (mbedtls on the device). */
typedef void (*sw_hmac_fn)(const uint8_t *key, size_t klen, const uint8_t *msg, size_t mlen, uint8_t out[32]);

/* "sw1_" + 64 lowercase hex, nothing else. key is untouched on failure. */
bool sw_token_decode(const char *text, uint8_t key[32]);

/* nonce and body_sha must be exactly 64 lowercase hex; method and path must be
 * non-empty without control characters (path at most 1024 bytes, method 16);
 * status 100..599. Any violation returns false and leaves out_hex empty. */
bool sw_request_mac(sw_hmac_fn, const uint8_t key[32], const char *method, const char *path, const char *nonce,
                    uint32_t len, const char *body_sha, char out_hex[65]);
bool sw_response_mac(sw_hmac_fn, const uint8_t key[32], const char *nonce, int status, const char *body_sha,
                     char out_hex[65]);

/* True only if a and b are both NUL-terminated after exactly n bytes and equal.
 * Always examines n bytes (never past a NUL), with no early exit. */
bool sw_hex_eq_ct(const char *a, const char *b, size_t n);

/* Nonce: 64 hex = 8-byte big-endian uptime ms, 8 random bytes, first 16 bytes of
 * HMAC(per-boot key, preceding 16). Valid while 0 <= age < 60000 ms. */
#define SW_NONCE_TTL_MS 60000u
typedef struct {
    uint8_t key[32];
    sw_hmac_fn hmac;
    struct {
        char nonce[65];
        uint64_t exp_ms;
    } used[64];
} sw_nonces;
/* Stores nothing. */
void sw_nonce_issue(sw_nonces *, uint64_t now_ms, const uint8_t rnd[8], char out[65]);
typedef enum { SW_NONCE_OK, SW_NONCE_BAD, SW_NONCE_FULL } sw_nonce_result;
/* Authentic and unexpired (not from the future). Writes no state, and does not
 * look at the used table. */
bool sw_nonce_check(sw_nonces *, uint64_t now_ms, const char *nonce);
/* After the request MAC passes: BAD if not valid or already used, FULL if all 64
 * entries are unexpired, otherwise records it and returns OK. Expired entries are reused. */
sw_nonce_result sw_nonce_consume(sw_nonces *, uint64_t now_ms, const char *nonce);

/* Update trial. The owner sets trial, start_ms and init_ok; the rest is driven by
 * the calls below. */
#define SW_TRIAL_WIFI_MS 180000u
#define SW_TRIAL_DEADLINE_MS 600000u
typedef struct {
    bool trial, dry_run_ok, status_ok, init_ok;
    uint64_t start_ms, wifi_since_ms;
    bool wifi;
} sw_trial;
typedef enum { SW_TRIAL_WAIT, SW_TRIAL_CONFIRM, SW_TRIAL_REVERT } sw_trial_action;
/* A drop clears wifi and status_ok, so the 180 s start again on the next link-up. */
void sw_trial_wifi(sw_trial *, uint64_t now_ms, bool up);
/* Authenticated /status: counts only after 180 s continuous Wi-Fi. */
void sw_trial_status_request(sw_trial *, uint64_t now_ms);
/* REVERT from 600 s after start_ms, always, even if everything else is met. Before that,
 * CONFIRM needs dry_run_ok, status_ok, init_ok and 180 s of continuous Wi-Fi now;
 * otherwise WAIT (also when not on trial). */
sw_trial_action sw_trial_step(sw_trial *, uint64_t now_ms);

/* Crash fallback: 5 abnormal resets in a row switch slots once. switched is
 * cleared by the owner when a new update is confirmed. */
#define SW_CRASH_LIMIT 5
typedef struct {
    uint8_t count;
    bool switched;
} sw_crash;
bool sw_crash_boot(sw_crash *, bool abnormal); /* true: switch slots now; sets switched */
void sw_crash_stable(sw_crash *);              /* at 600 s uptime: count = 0 */

/* ssid 1..32 bytes; pass 0 or 8..63; no NUL bytes in either (stored as C strings). */
bool sw_wifi_valid(const char *ssid, size_t ssid_len, const char *pass, size_t pass_len);
/* Serial frame parser: feed UART bytes one at a time. A frame is a line that
 * starts with "@SW "; the whole message, prefix and line end (LF or CRLF)
 * included, is at most 512 bytes. Other lines, and frames containing a NUL
 * byte, are ignored. An overlong frame yields SW_LINE_OVERLONG once; the rest
 * of that line is skipped. */
#define SW_LINE_MAX 512
typedef struct {
    char buf[SW_LINE_MAX + 3];
    size_t len;
    uint8_t state;
} sw_line;
typedef enum { SW_LINE_NONE, SW_LINE_FRAME, SW_LINE_OVERLONG } sw_line_event;
void sw_line_init(sw_line *);
/* On SW_LINE_FRAME, *payload (NUL-terminated, valid until the next feed) and *len
 * are the text after "@SW ". */
sw_line_event sw_line_feed(sw_line *, uint8_t byte, const char **payload, size_t *len);

#ifdef __cplusplus
}
#endif
#endif
