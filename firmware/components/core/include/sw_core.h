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

/* nonce, body_sha and request_auth must be exactly 64 lowercase hex, cnonce 32;
 * method and path must be non-empty printable ASCII without spaces (path at most
 * 1024 bytes, method 16); status 100..599. Any violation returns false and leaves
 * out_hex empty. request_auth is the request's X-SW-Auth: a reply counts only for
 * that request, and its cnonce makes every request of an honest client new. */
bool sw_request_mac(sw_hmac_fn, const uint8_t key[32], const char *method, const char *path, const char *nonce,
                    const char *cnonce, uint32_t len, const char *body_sha, char out_hex[65]);
bool sw_response_mac(sw_hmac_fn, const uint8_t key[32], const char *nonce, const char *request_auth, int status,
                     const char *body_sha, char out_hex[65]);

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

/* --- Authentication --- */

/* Why a request was refused. The names are for the log and hold no secrets. */
typedef enum {
    SW_REFUSE_NONE,
    SW_REFUSE_NO_TOKEN,
    SW_REFUSE_STORAGE, /* the token can't be read */
    SW_REFUSE_HMAC,    /* HMAC couldn't be computed */
    SW_REFUSE_NO_HEADERS,
    SW_REFUSE_MALFORMED,
    SW_REFUSE_NOT_AUTHENTIC,
    SW_REFUSE_EXPIRED,
    SW_REFUSE_FUTURE,
    SW_REFUSE_MAC,
    SW_REFUSE_USED,
    SW_REFUSE_FULL,
    SW_REFUSE_COUNT
} sw_refusal;
const char *sw_refusal_name(sw_refusal);
int sw_refusal_status(sw_refusal); /* HTTP status; 0 for NONE */
/* What is wrong with a nonce, whether or not it has been used. Writes no state. */
sw_refusal sw_nonce_inspect(const sw_nonces *, uint64_t now_ms, const char *nonce);
/* The cnonce's form, the nonce, the MAC, and only then uses the nonce up. */
sw_refusal sw_auth_check(sw_nonces *, uint64_t now_ms, const uint8_t key[32], const char *method, const char *path,
                         const char *nonce, const char *cnonce, uint32_t len, const char *body_sha,
                         const char *given_mac);

/* At most one log line per reason in 10 s. Fixed size. */
#define SW_LOG_INTERVAL_MS 10000u
typedef struct {
    uint64_t next_ms[SW_REFUSE_COUNT];
    uint32_t skipped[SW_REFUSE_COUNT];
} sw_log_limit;
/* True: log now, with the number left out since the last line. */
bool sw_log_allow(sw_log_limit *, sw_refusal, uint64_t now_ms, uint32_t *skipped);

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
/* Whether the running image is pending verification. */
typedef enum { SW_IMG_UNKNOWN, SW_IMG_PENDING, SW_IMG_NOT_PENDING } sw_img;
/* What to do about that action, given the image's state at boot and now. Only an
 * image known to be pending is marked invalid, and only one known to have been
 * on trial is recorded as confirmed. */
typedef enum {
    SW_END_WAIT,         /* nothing yet */
    SW_END_CONFIRM,      /* mark valid and record it */
    SW_END_KEEP,         /* it wasn't on trial: carry on, recording nothing */
    SW_END_MARK_INVALID, /* and go back */
    SW_END_RESTART,      /* the bootloader aborts a pending image and keeps a valid one */
} sw_trial_end;
sw_trial_end sw_trial_resolve(sw_trial_action, sw_img at_boot, sw_img now);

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

/* --- Boot decisions --- */

typedef enum { SW_UPD_NONE, SW_UPD_PENDING, SW_UPD_CONFIRMED, SW_UPD_ROLLED_BACK, SW_UPD_FAILED } sw_upd;
const char *sw_upd_name(sw_upd); /* unknown values are "none" */

typedef struct {
    bool pending_verify;   /* the running image is PENDING_VERIFY */
    const char *build;     /* running build ID */
    const char *self;      /* the running image as crash_go names it (build and slot) */
    const char *go;        /* crash_go, or "" */
    const char *upd_build; /* last attempted update, or "" */
    bool upd_slot_matches; /* the last update was written to the running slot */
    sw_upd upd;
} sw_boot_in;
typedef struct {
    bool trial;          /* run the update trial */
    bool mark_valid;     /* confirm the image now: the crash fallback chose it */
    bool switched;       /* record that the crash fallback happened */
    bool clear_go;       /* crash_go must be erased, whoever it was for */
    bool clear_switched; /* a confirmation was interrupted: finish it */
    sw_upd upd;          /* new last-update result */
} sw_boot_out;
sw_boot_out sw_boot_decide(const sw_boot_in *);

/* Is the running image pending verification? Reads up to tries times. Unknown
 * goes on trial too, as a skipped trial can't be made up for, but see
 * sw_trial_resolve. */
typedef bool (*sw_read_pending_fn)(void *ctx, bool *pending); /* false: couldn't be read */
sw_img sw_read_img(sw_read_pending_fn, void *ctx, unsigned tries);

/* The other slot may be switched to without a trial: it was running before
 * (VALID), and isn't the image of an update that was never confirmed. */
bool sw_crash_target_ok(bool other_valid, const char *other_build, const char *upd_build, sw_upd upd);

/* --- Images --- */

/* Length of an image once signed: 68 bytes more (ECDSA, V1), or padded to 4096
 * and one sector more (RSA, V2). 0 if that doesn't fit in 32 bits. */
uint32_t sw_signed_len(uint32_t image_len, bool v2);

/* --- Serial commands --- */

typedef enum { SW_CMD_BAD, SW_CMD_STATUS, SW_CMD_SET_WIFI, SW_CMD_SET_TOKEN } sw_cmd_type;
typedef struct {
    const char *ssid, *password, *token; /* point into json; NUL-terminated */
    size_t ssid_len, password_len, token_len;
} sw_cmd;
/* Strict: one flat JSON object of strings with exactly the command's fields, in
 * any order. Decodes in place, so json is overwritten; it needs json[len] == 0. */
sw_cmd_type sw_cmd_parse(char *json, size_t len, sw_cmd *);

/* --- HTTP and Wi-Fi helpers --- */

/* A Content-Length value: 1..10 digits only, at most UINT32_MAX. */
bool sw_parse_length(const char *, uint32_t *);
/* How many of the count headers in buf have this name, in any case. They are
 * "Name: value" strings, one or more NULs apart, all within size bytes (as
 * ESP-IDF's server keeps them). */
size_t sw_count_header(const char *buf, size_t size, size_t count, const char *name);

typedef enum {
    SW_WIFI_UNCONFIGURED,
    SW_WIFI_CONNECTING,
    SW_WIFI_CONNECTED,
    SW_WIFI_AUTH_FAILED,
    SW_WIFI_NOT_FOUND,
    SW_WIFI_NO_IP
} sw_wifi_state;
const char *sw_wifi_state_name(sw_wifi_state);
/* State after a disconnect with this ESP-IDF reason; reasons that say nothing
 * about the cause keep a failure already shown, else give CONNECTING. */
sw_wifi_state sw_wifi_failure(sw_wifi_state now, int reason);
uint32_t sw_wifi_backoff_s(uint32_t previous); /* 0 -> 1, 2, 4, 8, 16, 30, 30 ... */

#ifdef __cplusplus
}
#endif
#endif
