#include "sw_core.h"
#include "sha256.h"
#include "hmac_vectors.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int fails, checks;
#define CHECK(c) do { checks++; if (!(c)) { fails++; printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #c); } } while (0)

/* The HMAC given to the core records the message it was asked to sign. */
static char last_msg[2048];
static size_t last_len;
static void rec_hmac(const uint8_t *k, size_t kl, const uint8_t *m, size_t ml, uint8_t out[32]) {
    last_len = ml < sizeof last_msg ? ml : sizeof last_msg;
    memcpy(last_msg, m, last_len);
    test_hmac(k, kl, m, ml, out);
}


#define CN "0123456789abcdef0123456789abcdef"

static void test_vectors(void) {
    size_t n = sizeof VECS / sizeof VECS[0];
    CHECK(n >= 9);
    for (size_t i = 0; i < n; i++) {
        const vec_case *v = &VECS[i];
        uint8_t key[32], other[32];
        char out[65] = "x";
        CHECK(sw_token_decode(v->token, key));
        memset(other, 0x55, 32);
        for (int pass = 0; pass < 2; pass++) { /* pass 1: a wrong key must not match */
            bool ok = strcmp(v->kind, "request") == 0
                          ? sw_request_mac(rec_hmac, pass ? other : key, v->method, v->path, v->nonce, v->cnonce,
                                           (uint32_t)v->content_length, v->body_sha256, out)
                          : sw_response_mac(rec_hmac, pass ? other : key, v->nonce, v->request_auth, v->status,
                                            v->body_sha256, out);
            CHECK(ok);
            CHECK(last_len == strlen(v->canonical) && memcmp(last_msg, v->canonical, last_len) == 0);
            CHECK((strcmp(out, v->mac) == 0) == (pass == 0));
            CHECK(strlen(out) == 64);
        }
    }
}

static void test_mac_inputs(void) {
    uint8_t key[32] = {1};
    char out[65] = "keep";
    const char *n = VECS[0].nonce, *s = VECS[0].body_sha256, *v_auth = VECS[0].mac;
    CHECK(sw_request_mac(test_hmac, key, "GET", "/a", n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, NULL, "/a", n, CN, 0, s, out) && out[0] == 0);
    CHECK(!sw_request_mac(test_hmac, key, "GET", NULL, n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", NULL, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", n, CN, 0, NULL, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", n, CN, 0, s, NULL));
    CHECK(!sw_request_mac(NULL, key, "GET", "/a", n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, NULL, "GET", "/a", n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "", "/a", n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET\nX", "/a", n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a\nb", n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "", n, CN, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", "0123", CN, 0, s, out));
    char up[65];
    strcpy(up, n); up[20] = 'A'; /* uppercase hex */
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", up, CN, 0, s, out));
    strcpy(up, s); up[3] = 'g';
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", n, CN, 0, up, out));
    char longp[1500];
    memset(longp, 'a', sizeof longp); longp[0] = '/'; longp[sizeof longp - 1] = 0;
    CHECK(!sw_request_mac(test_hmac, key, "GET", longp, n, CN, 0, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, v_auth, 99, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, v_auth, 600, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, v_auth, -200, s, out));
    CHECK(!sw_response_mac(test_hmac, key, NULL, v_auth, 200, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, v_auth, 200, "short", out));
    CHECK(sw_response_mac(test_hmac, key, n, v_auth, 100, s, out) && sw_response_mac(test_hmac, key, n, v_auth, 599, s, out));
    /* the largest content length and a 32-bit-wide value print in full */
    CHECK(sw_request_mac(rec_hmac, key, "POST", "/a", n, CN, 4294967295u, s, out));
    CHECK(strstr(last_msg, "\n4294967295\n") != NULL);

    /* cnonce: exactly 32 lowercase hex */
    static const char *const bad[] = {NULL, "", "0123456789abcdef0123456789abcde", "0123456789abcdef0123456789abcdef0",
                                      "0123456789ABCDEF0123456789abcdef", "0123456789abcdef0123456789abcdeg"};
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", n, bad[i], 0, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, NULL, 200, s, out) && !sw_response_mac(test_hmac, key, n, CN, 200, s, out));

    /* The longest message fits its buffer, and a path one byte longer is refused. */
    char method[18], path[1026];
    memset(method, 'M', sizeof method); method[16] = 0;
    memset(path, 'a', sizeof path); path[0] = '/'; path[1024] = 0;
    CHECK(sw_request_mac(rec_hmac, key, method, path, n, CN, 4294967295u, s, out));
    CHECK(last_len == 4 + 17 + 1025 + 65 + 33 + 11 + 64 && memcmp(last_msg + last_len - 64, s, 64) == 0);
    path[1024] = 'a'; path[1025] = 0;
    CHECK(!sw_request_mac(test_hmac, key, "GET", path, n, CN, 0, s, out));
    path[1024] = 0; method[16] = 'M'; method[17] = 0;
    CHECK(!sw_request_mac(test_hmac, key, method, "/a", n, CN, 0, s, out));
    for (const char *c = " \x7f\t\x80"; *c; c++) {
        char odd[4] = {'/', *c, 'a', 0};
        CHECK(!sw_request_mac(test_hmac, key, "GET", odd, n, CN, 0, s, out));
    }
}

/* A reply counts only for the request it answers. */
static void test_reply_is_bound(void) {
    uint8_t key[32] = {1};
    const char *n = VECS[0].nonce, *s = VECS[0].body_sha256;
    static const char *const cn2 = "ffeeddccbbaa99887766554433221100";
    char status[65], upload[65], again[65], a[65], b[65];
    CHECK(sw_request_mac(test_hmac, key, "GET", "/api/v1/status", n, CN, 0, s, status));
    CHECK(sw_request_mac(test_hmac, key, "POST", "/api/v1/firmware", n, CN, 0, s, upload));
    CHECK(sw_request_mac(test_hmac, key, "GET", "/api/v1/status", n, cn2, 0, s, again));
    CHECK(strcmp(status, upload) != 0 && strcmp(status, again) != 0);
    CHECK(sw_response_mac(test_hmac, key, n, status, 200, s, a));
    CHECK(sw_response_mac(test_hmac, key, n, upload, 200, s, b) && strcmp(a, b) != 0);
    CHECK(sw_response_mac(test_hmac, key, n, again, 200, s, b) && strcmp(a, b) != 0);
    CHECK(sw_response_mac(test_hmac, key, n, status, 200, s, b) && strcmp(a, b) == 0);
}

static void test_token(void) {
    uint8_t k[32], before[32];
    memset(k, 0xAA, 32); memcpy(before, k, 32);
    const char *good = VECS[0].token;
    CHECK(sw_token_decode(good, k));
    CHECK(k[0] == 0x03 && k[1] == 0x0a && k[31] == 0xdc);
    memset(k, 0xAA, 32);
    char t[80];
    CHECK(!sw_token_decode(NULL, k));
    CHECK(!sw_token_decode("", k));
    strcpy(t, good); t[0] = 'S';
    CHECK(!sw_token_decode(t, k));                   /* prefix case */
    strcpy(t, good); t[3] = '2';
    CHECK(!sw_token_decode(t, k));                   /* wrong version */
    strcpy(t, good); t[10] = 'A';
    CHECK(!sw_token_decode(t, k));                   /* uppercase hex */
    strcpy(t, good); t[10] = 'g';
    CHECK(!sw_token_decode(t, k));                   /* non-hex */
    strcpy(t, good); t[67] = 0;
    CHECK(!sw_token_decode(t, k));                   /* 63 digits */
    strcpy(t, good); strcat(t, "0");
    CHECK(!sw_token_decode(t, k));                   /* 65 digits */
    strcpy(t, good); strcat(t, "\n");
    CHECK(!sw_token_decode(t, k));                   /* trailing newline */
    CHECK(!sw_token_decode(good + 4, k));            /* no prefix */
    CHECK(!sw_token_decode("sw1_", k));
    CHECK(memcmp(k, before, 32) == 0);               /* untouched on failure */
    CHECK(!sw_token_decode(good, NULL));
}

static void test_eq(void) {
    CHECK(sw_hex_eq_ct("abcd", "abcd", 4));
    CHECK(!sw_hex_eq_ct("abcd", "abce", 4));
    CHECK(!sw_hex_eq_ct("bbcd", "abcd", 4));
    CHECK(!sw_hex_eq_ct("abc", "abcd", 4));          /* short, never read past the NUL */
    CHECK(!sw_hex_eq_ct("abcd", "abc", 4));
    CHECK(!sw_hex_eq_ct("abcde", "abcde", 4));       /* longer than n */
    CHECK(!sw_hex_eq_ct(NULL, "abcd", 4));
    CHECK(!sw_hex_eq_ct("abcd", NULL, 4));
    CHECK(sw_hex_eq_ct("", "", 0));
    CHECK(!sw_hex_eq_ct("", "a", 0));
}

static const uint8_t RND[8] = {1, 2, 3, 4, 5, 6, 7, 8};
static void nonces_init(sw_nonces *s, uint8_t keybyte) {
    memset(s, 0, sizeof *s);
    memset(s->key, keybyte, 32);
    s->hmac = test_hmac;
}

static void test_nonce(void) {
    static sw_nonces s;
    char n[65], m[65];
    nonces_init(&s, 7);
    sw_nonce_issue(&s, 1000, RND, n);
    CHECK(strlen(n) == 64);
    CHECK(strncmp(n, "00000000000003e80102030405060708", 32) == 0);
    for (int i = 0; i < 64; i++) CHECK((n[i] >= '0' && n[i] <= '9') || (n[i] >= 'a' && n[i] <= 'f'));
    CHECK(sw_nonce_check(&s, 1000, n));
    CHECK(sw_nonce_check(&s, 1000 + 59999, n));
    CHECK(!sw_nonce_check(&s, 1000 + 60000, n));
    CHECK(!sw_nonce_check(&s, 1000 + 60001, n));
    CHECK(!sw_nonce_check(&s, 999, n));              /* from the future, no underflow */
    CHECK(!sw_nonce_check(&s, 0, n));
    /* checking writes nothing, and consume is the only thing that marks */
    sw_nonces copy = s;
    CHECK(sw_nonce_check(&s, 2000, n) && sw_nonce_check(&s, 2000, n));
    CHECK(memcmp(&copy, &s, sizeof s) == 0);
    CHECK(sw_nonce_consume(&s, 2000, n) == SW_NONCE_OK);
    CHECK(sw_nonce_consume(&s, 2001, n) == SW_NONCE_BAD);
    CHECK(sw_nonce_check(&s, 2001, n));              /* check alone ignores the table */
    /* hostile input */
    CHECK(!sw_nonce_check(&s, 2000, NULL));
    CHECK(!sw_nonce_check(&s, 2000, ""));
    CHECK(!sw_nonce_check(&s, 2000, "00"));
    strcpy(m, n); m[63] = 0;
    CHECK(!sw_nonce_check(&s, 2000, m));
    strcpy(m, n); m[10] ^= 1;                        /* tampered timestamp */
    CHECK(!sw_nonce_check(&s, 2000, m));
    strcpy(m, n); m[63] = m[63] == '0' ? '1' : '0';  /* tampered mac */
    CHECK(!sw_nonce_check(&s, 2000, m));
    strcpy(m, n); m[40] = 'Z';
    CHECK(!sw_nonce_check(&s, 2000, m));
    strcpy(m, n); m[0] = 'F';
    CHECK(!sw_nonce_check(&s, 2000, m));
    char big[66]; strcpy(big, n); strcat(big, "0");
    CHECK(!sw_nonce_check(&s, 2000, big));
    /* uppercase of a real nonce is rejected even though it is the same value */
    for (int i = 0; i < 64; i++) m[i] = n[i] >= 'a' ? (char)(n[i] - 32) : n[i];
    m[64] = 0;
    CHECK(strcmp(m, n) != 0 && !sw_nonce_check(&s, 2000, m));
    CHECK(sw_nonce_consume(&s, 2000, m) == SW_NONCE_BAD);
    /* after a reboot (new key) old nonces are bad */
    sw_nonces t;
    nonces_init(&t, 8);
    CHECK(!sw_nonce_check(&t, 2000, n));
    CHECK(sw_nonce_consume(&t, 2000, n) == SW_NONCE_BAD);
    /* nonces at the maximum timestamp do not overflow */
    sw_nonce_issue(&s, UINT64_MAX - 5, RND, n);
    CHECK(sw_nonce_check(&s, UINT64_MAX - 5, n));
    CHECK(sw_nonce_consume(&s, UINT64_MAX - 5, n) == SW_NONCE_OK);
}

static void test_nonce_table(void) {
    static sw_nonces s;
    char n[65];
    nonces_init(&s, 9);
    sw_nonces empty = s;
    for (int i = 0; i < 10000; i++) {
        uint8_t r[8] = {(uint8_t)i, (uint8_t)(i >> 8), 0, 0, 0, 0, 0, 0};
        sw_nonce_issue(&s, (uint64_t)i * 3, r, n);
    }
    CHECK(memcmp(&empty, &s, sizeof s) == 0);

    char list[65][65];
    for (int i = 0; i < 65; i++) {
        uint8_t r[8] = {(uint8_t)i, 0xEE, 0, 0, 0, 0, 0, 0};
        sw_nonce_issue(&s, 10000 + (uint64_t)i, r, list[i]);
    }
    for (int i = 0; i < 64; i++) CHECK(sw_nonce_consume(&s, 10100, list[i]) == SW_NONCE_OK);
    CHECK(sw_nonce_consume(&s, 10100, list[64]) == SW_NONCE_FULL);
    CHECK(sw_nonce_consume(&s, 10100, list[3]) == SW_NONCE_BAD);   /* replay is BAD, not FULL */
    CHECK(sw_nonce_consume(&s, 10100, list[64]) == SW_NONCE_FULL); /* FULL stored nothing */
    /* the 65th is still valid at 69999 (issued at 10064) but the first entries expire at 70000 */
    CHECK(sw_nonce_check(&s, 10000 + 64 + 59999, list[64]));
    CHECK(sw_nonce_consume(&s, 10000 + 59999, list[64]) == SW_NONCE_FULL);
    /* at 70000 only list[0] has expired; its slot comes before the live entries.
     * A replay of a live one must still be BAD while that slot is free for reuse. */
    CHECK(sw_nonce_consume(&s, 70000, list[5]) == SW_NONCE_BAD);
    CHECK(sw_nonce_consume(&s, 70000, list[64]) == SW_NONCE_OK);   /* the 65th works after expiry */
    CHECK(sw_nonce_consume(&s, 70000, list[64]) == SW_NONCE_BAD);
    CHECK(sw_nonce_consume(&s, 70000, list[5]) == SW_NONCE_BAD);
    /* an expired nonce stays bad, it cannot be replayed once its slot is reused */
    CHECK(sw_nonce_consume(&s, 70001, list[0]) == SW_NONCE_BAD);
}

static void test_trial(void) {
    sw_trial t;
    memset(&t, 0, sizeof t);
    t.trial = true; t.init_ok = true; t.dry_run_ok = true; t.start_ms = 1000;
    sw_trial_wifi(&t, 1000, true);
    sw_trial_status_request(&t, 1000 + 179999);
    CHECK(!t.status_ok);                                          /* 179 s: not yet */
    CHECK(sw_trial_step(&t, 1000 + 179999) == SW_TRIAL_WAIT);
    CHECK(sw_trial_step(&t, 1000 + 180000) == SW_TRIAL_WAIT);     /* 180 s but no status yet */
    sw_trial_status_request(&t, 1000 + 180000);
    CHECK(t.status_ok);
    CHECK(sw_trial_step(&t, 1000 + 180000) == SW_TRIAL_CONFIRM);

    /* each condition is needed */
    for (int missing = 0; missing < 4; missing++) {
        memset(&t, 0, sizeof t);
        t.trial = true; t.start_ms = 0;
        t.init_ok = missing != 0; t.dry_run_ok = missing != 1;
        if (missing != 2) sw_trial_status_request(&t, 0); /* no wifi: ignored */
        sw_trial_wifi(&t, 0, true);
        if (missing != 2) sw_trial_status_request(&t, 200000);
        sw_trial_action a = sw_trial_step(&t, missing == 3 ? 100000 : 200000);
        if (missing == 3) { sw_trial_status_request(&t, 100000); a = sw_trial_step(&t, 100000); }
        CHECK(a == SW_TRIAL_WAIT);
    }

    /* a Wi-Fi drop at 170 s restarts the 180 s */
    memset(&t, 0, sizeof t);
    t.trial = true; t.init_ok = t.dry_run_ok = true; t.start_ms = 0;
    sw_trial_wifi(&t, 0, true);
    sw_trial_wifi(&t, 170000, false);
    sw_trial_wifi(&t, 175000, true);
    sw_trial_status_request(&t, 200000);                          /* only 25 s since link-up */
    CHECK(!t.status_ok);
    CHECK(sw_trial_step(&t, 354999) == SW_TRIAL_WAIT);
    sw_trial_status_request(&t, 355000);
    CHECK(sw_trial_step(&t, 355000) == SW_TRIAL_CONFIRM);
    /* a drop after the status request needs a new status request */
    sw_trial_wifi(&t, 360000, false);
    sw_trial_wifi(&t, 361000, true);
    CHECK(sw_trial_step(&t, 541000) == SW_TRIAL_WAIT);
    sw_trial_wifi(&t, 361500, true);                              /* repeated "up" keeps the start */
    sw_trial_status_request(&t, 541000);
    CHECK(sw_trial_step(&t, 541000) == SW_TRIAL_CONFIRM);

    /* deadline */
    memset(&t, 0, sizeof t);
    t.trial = true; t.start_ms = 5000;
    CHECK(sw_trial_step(&t, 5000 + 599999) == SW_TRIAL_WAIT);
    CHECK(sw_trial_step(&t, 5000 + 600000) == SW_TRIAL_REVERT);
    CHECK(sw_trial_step(&t, 4000) == SW_TRIAL_WAIT);              /* clock before start: no underflow */
    t.wifi = true; t.wifi_since_ms = 9000;                        /* wifi_since in the future */
    sw_trial_status_request(&t, 4000);
    CHECK(!t.status_ok);
    /* everything met: CONFIRM before the deadline, REVERT from 600 s on, however late the first step */
    static const uint64_t at[] = {599999, 600000, 700000};
    for (int k = 0; k < 3; k++) {
        memset(&t, 0, sizeof t);
        t.trial = true; t.init_ok = t.dry_run_ok = true; t.start_ms = 0;
        sw_trial_wifi(&t, 300000, true);
        sw_trial_status_request(&t, 480000);
        CHECK(sw_trial_step(&t, at[k]) == (k == 0 ? SW_TRIAL_CONFIRM : SW_TRIAL_REVERT));
    }
    /* not on trial: nothing happens */
    memset(&t, 0, sizeof t);
    CHECK(sw_trial_step(&t, 9999999) == SW_TRIAL_WAIT);
    sw_trial_wifi(&t, 0, true);
    sw_trial_status_request(&t, 999999);
    CHECK(!t.status_ok);
}

static void test_crash(void) {
    sw_crash c = {0, false};
    for (int i = 0; i < 4; i++) CHECK(!sw_crash_boot(&c, true));
    CHECK(sw_crash_boot(&c, true) && c.switched);
    for (int i = 0; i < 5; i++) CHECK(!sw_crash_boot(&c, true));
    CHECK(c.switched);
    /* a normal reset, or 600 s of uptime, breaks the run */
    c = (sw_crash){0, false};
    for (int i = 0; i < 4; i++) sw_crash_boot(&c, true);
    CHECK(!sw_crash_boot(&c, false) && c.count == 0);
    for (int i = 0; i < 4; i++) CHECK(!sw_crash_boot(&c, true));
    sw_crash_stable(&c);
    CHECK(c.count == 0);
    for (int i = 0; i < 4; i++) CHECK(!sw_crash_boot(&c, true));
    CHECK(sw_crash_boot(&c, true));
    /* the flag is the owner's to clear after a confirmed update; then it can switch again */
    c.switched = false;
    for (int i = 0; i < 4; i++) CHECK(!sw_crash_boot(&c, true));
    CHECK(sw_crash_boot(&c, true));
    /* a corrupt stored count cannot overflow */
    c = (sw_crash){255, true};
    CHECK(!sw_crash_boot(&c, true));
    c = (sw_crash){255, false};
    CHECK(sw_crash_boot(&c, true));
    CHECK(!sw_crash_boot(NULL, true));
    sw_crash_stable(NULL);
}

static void test_wifi(void) {
    char s33[34], p64[65], p63[64], p8[9];
    memset(s33, 's', 33); s33[33] = 0;
    memset(p64, 'p', 64); p64[64] = 0;
    memset(p63, 'p', 63); p63[63] = 0;
    memset(p8, 'p', 8); p8[8] = 0;
    CHECK(sw_wifi_valid("a", 1, "", 0));
    CHECK(sw_wifi_valid(s33, 32, p63, 63));
    CHECK(!sw_wifi_valid(s33, 33, "", 0));                        /* 33-byte SSID */
    CHECK(!sw_wifi_valid("", 0, "", 0));
    CHECK(!sw_wifi_valid(NULL, 0, "", 0));
    CHECK(!sw_wifi_valid(NULL, 3, "", 0));
    CHECK(!sw_wifi_valid("net", 3, "1234567", 7));                /* 7-byte password */
    CHECK(!sw_wifi_valid("net", 3, p64, 64));                     /* 64-byte password */
    CHECK(sw_wifi_valid("net", 3, "12345678", 8));
    CHECK(sw_wifi_valid("net", 3, p8, 8));
    CHECK(sw_wifi_valid("net", 3, NULL, 0));
    CHECK(!sw_wifi_valid("net", 3, NULL, 8));
    CHECK(sw_wifi_valid("my \"home\" 'net'", 15, "pa\"ss'w\\rd\"", 11));
    CHECK(sw_wifi_valid("caf\xc3\xa9 \xe2\x82\xac", 9, "p\xc3\xa4ssw\xc3\xb6rd", 10));
    CHECK(!sw_wifi_valid("a\0b", 3, "", 0));                      /* embedded NUL */
    CHECK(!sw_wifi_valid("net", 3, "pass\0word", 9));
}

/* feeds s byte by byte; returns the last event and records counts */
static int frames, overlongs;
static char got[600];
static size_t got_len;
static void feed(sw_line *l, const char *s, size_t n) {
    for (size_t i = 0; i < n; i++) {
        const char *p = NULL; size_t len = 0;
        sw_line_event e = sw_line_feed(l, (uint8_t)s[i], &p, &len);
        if (e == SW_LINE_FRAME) {
            frames++; got_len = len;
            memcpy(got, p, len); got[len] = 0;
            CHECK(p[len] == 0);
        } else if (e == SW_LINE_OVERLONG) overlongs++;
    }
}
static void feeds(sw_line *l, const char *s) { feed(l, s, strlen(s)); }
static void reset_counts(void) { frames = overlongs = 0; got[0] = 0; got_len = 0; }

static void test_line(void) {
    sw_line l; sw_line_init(&l);
    reset_counts();
    feeds(&l, "@SW {\"cmd\":\"status\"}\n");
    CHECK(frames == 1 && strcmp(got, "{\"cmd\":\"status\"}") == 0 && overlongs == 0);
    reset_counts();
    feeds(&l, "@SW {\"cmd\":\"status\"}\r\n");                    /* CRLF */
    CHECK(frames == 1 && strcmp(got, "{\"cmd\":\"status\"}") == 0);
    reset_counts();
    feeds(&l, "boot: rst:0x1 (POWERON)\nets Jun  8 2016\n\n\r\n@SWX {}\n@sw {}\n @SW {}\n@SW{}\n@SW\n");
    CHECK(frames == 0 && overlongs == 0);                         /* noise and near misses */
    reset_counts();
    feeds(&l, "garbage @SW {\"cmd\":\"status\"}\n");              /* not at line start */
    CHECK(frames == 0);
    feeds(&l, "\xff\xfe\x01\n@SW {\"a\":1}\n");                   /* binary noise before */
    CHECK(frames == 1 && strcmp(got, "{\"a\":1}") == 0);
    /* split in arbitrary places, two frames in one burst */
    reset_counts();
    feeds(&l, "@S"); feeds(&l, "W {\"cmd\""); feeds(&l, ":\"sta"); feeds(&l, "tus\"}"); CHECK(frames == 0);
    feeds(&l, "\n@SW {\"b\":2}\n");
    CHECK(frames == 2 && strcmp(got, "{\"b\":2}") == 0);
    /* empty payload is a frame with length 0 */
    reset_counts();
    feeds(&l, "@SW \n");
    CHECK(frames == 1 && got_len == 0);
    /* a lone CR in the middle is content, only the one before the LF is dropped */
    reset_counts();
    feeds(&l, "@SW a\rb\r\r\n");
    CHECK(frames == 1 && got_len == 4 && memcmp(got, "a\rb\r", 4) == 0);
    /* embedded NUL: the frame is dropped, the next one is fine */
    reset_counts();
    feed(&l, "@SW {\"a\0\":1}\n", 13);
    CHECK(frames == 0 && overlongs == 0);
    feeds(&l, "@SW {}\n");
    CHECK(frames == 1 && strcmp(got, "{}") == 0);
    reset_counts();
    feed(&l, "\0\0@SW {}\n", 9);                                  /* NULs as line noise */
    CHECK(frames == 0);
    feeds(&l, "@SW {}\n");
    CHECK(frames == 1);

    /* the whole message, "@SW " and line end included, is at most 512 bytes */
    char buf[1400];
    memset(buf, 'x', sizeof buf);
    memcpy(buf, "@SW ", 4);
    reset_counts();
    feed(&l, buf, 511); feeds(&l, "\n");                          /* 512 in total */
    CHECK(frames == 1 && got_len == 507 && overlongs == 0);
    reset_counts();
    feed(&l, buf, 510); feeds(&l, "\r\n");                        /* 512 in total */
    CHECK(frames == 1 && got_len == 506 && overlongs == 0);
    /* 513 or more is too long, reported once */
    static const size_t lens[] = {513, 514, 515, 600, 1400};
    for (size_t k = 0; k < sizeof lens / sizeof lens[0]; k++) {
        reset_counts();
        feed(&l, buf, lens[k] - 1); feeds(&l, "\n");
        CHECK(frames == 0 && overlongs == 1);
        reset_counts();
        feed(&l, buf, lens[k] - 2); feeds(&l, "\r\n");
        CHECK(frames == 0 && overlongs == 1);
        /* resynchronised: the next line is parsed normally */
        feeds(&l, "@SW {\"ok\":1}\n");
        CHECK(frames == 1 && strcmp(got, "{\"ok\":1}") == 0 && overlongs == 1);
    }
    /* an overlong frame never leaks into the next, even when it has no newline for a while */
    reset_counts();
    feed(&l, buf, 1400); feed(&l, buf, 1400);
    CHECK(overlongs == 1 && frames == 0);
    feeds(&l, "tail\n@SW {\"z\":3}\n");
    CHECK(overlongs == 1 && frames == 1 && strcmp(got, "{\"z\":3}") == 0);
    /* long noise lines are not errors */
    reset_counts();
    memset(buf, 'y', sizeof buf);
    feed(&l, buf, sizeof buf); feeds(&l, "\n@SW {}\n");
    CHECK(overlongs == 0 && frames == 1);
    /* an overlong frame ending in a CR-less LF right after a valid one */
    reset_counts();
    memcpy(buf, "@SW ", 4);
    feeds(&l, "@SW {}\n"); feed(&l, buf, 700); feeds(&l, "\n@SW {}\n");
    CHECK(frames == 2 && overlongs == 1);
}

static sw_boot_out boot(bool pending, const char *go, const char *upd_build, bool slot, sw_upd upd) {
    sw_boot_in in = {pending, "B", "B@1", go, upd_build, slot, upd};
    return sw_boot_decide(&in);
}

static void test_boot(void) {
    sw_boot_out o;
    /* plain boot */
    o = boot(false, "", "", false, SW_UPD_NONE);
    CHECK(!o.trial && !o.mark_valid && !o.switched && !o.clear_go && !o.clear_switched && o.upd == SW_UPD_NONE);
    /* new update: trial, still pending */
    o = boot(true, "", "B", true, SW_UPD_PENDING);
    CHECK(o.trial && !o.mark_valid && !o.clear_switched && o.upd == SW_UPD_PENDING);
    /* rolled back to the old build; also a power cut before the boot partition was set */
    o = boot(false, "", "N", false, SW_UPD_PENDING);
    CHECK(!o.trial && o.upd == SW_UPD_ROLLED_BACK && !o.clear_switched);
    /* the same build was uploaded again, and its trial failed */
    o = boot(false, "", "B", false, SW_UPD_PENDING);
    CHECK(!o.trial && o.upd == SW_UPD_ROLLED_BACK);
    o = boot(false, "", "N", true, SW_UPD_PENDING);
    CHECK(o.upd == SW_UPD_ROLLED_BACK);
    /* power cut after the image was marked valid but before the result was saved */
    o = boot(false, "", "B", true, SW_UPD_PENDING);
    CHECK(!o.trial && o.upd == SW_UPD_CONFIRMED && o.clear_switched);
    /* other results are left alone */
    o = boot(false, "", "N", false, SW_UPD_FAILED);
    CHECK(o.upd == SW_UPD_FAILED);
    o = boot(false, "", "N", false, SW_UPD_ROLLED_BACK);
    CHECK(o.upd == SW_UPD_ROLLED_BACK);
    o = boot(false, "", "B", true, SW_UPD_CONFIRMED);
    CHECK(o.upd == SW_UPD_CONFIRMED && !o.clear_switched);
    /* crash fallback landed here: no trial, valid at once */
    o = boot(true, "B@1", "A", false, SW_UPD_CONFIRMED);
    CHECK(!o.trial && o.mark_valid && o.switched && o.clear_go && !o.clear_switched && o.upd == SW_UPD_ROLLED_BACK);
    /* the same, resumed after a power cut */
    o = boot(false, "B@1", "A", false, SW_UPD_CONFIRMED);
    CHECK(!o.trial && !o.mark_valid && o.switched && o.clear_go && o.upd == SW_UPD_ROLLED_BACK);
    /* fell back from a USB flash to the last confirmed update: that update wasn't rolled back */
    o = boot(true, "B@1", "B", true, SW_UPD_CONFIRMED);
    CHECK(o.mark_valid && o.switched && o.upd == SW_UPD_CONFIRMED);
    /* crash_go for another build never skips a trial, and is always cleared */
    o = boot(true, "A@0", "B", true, SW_UPD_PENDING);
    CHECK(o.trial && !o.mark_valid && !o.switched && o.clear_go && o.upd == SW_UPD_PENDING);
    o = boot(false, "A@0", "", false, SW_UPD_NONE);
    CHECK(!o.trial && !o.mark_valid && !o.switched && o.clear_go);
    o = boot(true, "", "", false, SW_UPD_NONE);
    CHECK(o.trial);

    /* the same build in the other slot: power cut before the switch, so it wasn't used */
    o = boot(false, "B@0", "B", true, SW_UPD_CONFIRMED);
    CHECK(!o.mark_valid && !o.switched && o.clear_go && o.upd == SW_UPD_CONFIRMED);
    o = boot(true, "B@0", "B", true, SW_UPD_PENDING);
    CHECK(o.trial && !o.mark_valid && !o.switched && o.clear_go);

    CHECK(sw_crash_target_ok(true, "B", "A", SW_UPD_CONFIRMED));
    CHECK(sw_crash_target_ok(true, "B", "", SW_UPD_NONE));
    CHECK(sw_crash_target_ok(true, "B", "B", SW_UPD_CONFIRMED));
    CHECK(!sw_crash_target_ok(true, "B", "B", SW_UPD_ROLLED_BACK));
    CHECK(!sw_crash_target_ok(true, "B", "B", SW_UPD_PENDING));
    CHECK(!sw_crash_target_ok(true, "B", "B", SW_UPD_FAILED));
    CHECK(!sw_crash_target_ok(false, "B", "A", SW_UPD_CONFIRMED));
    CHECK(!sw_crash_target_ok(true, "", "A", SW_UPD_CONFIRMED));
    CHECK(!sw_crash_target_ok(true, NULL, "A", SW_UPD_CONFIRMED));

    CHECK(!strcmp(sw_upd_name(SW_UPD_NONE), "none") && !strcmp(sw_upd_name(SW_UPD_PENDING), "pending"));
    CHECK(!strcmp(sw_upd_name(SW_UPD_CONFIRMED), "confirmed") && !strcmp(sw_upd_name(SW_UPD_FAILED), "failed"));
    CHECK(!strcmp(sw_upd_name(SW_UPD_ROLLED_BACK), "rolled_back") && !strcmp(sw_upd_name((sw_upd)99), "none"));
}

static unsigned reads, fail_first;
static bool actual;
static bool read_pending(void *ctx, bool *pending) {
    (void)ctx;
    *pending = !actual; /* a failed read may leave anything here */
    if (reads++ < fail_first) return false;
    *pending = actual;
    return true;
}

static void test_pending(void) {
    for (int a = 0; a < 2; a++) {
        actual = a;
        for (fail_first = 0; fail_first < 5; fail_first++) {
            reads = 0;
            CHECK(sw_read_img(read_pending, NULL, 5) == (actual ? SW_IMG_PENDING : SW_IMG_NOT_PENDING) && reads == fail_first + 1);
        }
        reads = 0;
        CHECK(sw_read_img(read_pending, NULL, 5) == SW_IMG_UNKNOWN && reads == 5);
    }
    CHECK(sw_read_img(read_pending, NULL, 0) == SW_IMG_UNKNOWN && sw_read_img(NULL, NULL, 5) == SW_IMG_UNKNOWN);
    /* unknown must not be recorded as a confirmation */
    sw_boot_out o = boot(true, "", "B", true, SW_UPD_PENDING);
    CHECK(o.trial && o.upd == SW_UPD_PENDING && !o.clear_switched);
}

static void test_resolve(void) {
    const sw_img P = SW_IMG_PENDING, N = SW_IMG_NOT_PENDING, U = SW_IMG_UNKNOWN;
    /* deadline */
    CHECK(sw_trial_resolve(SW_TRIAL_REVERT, P, P) == SW_END_MARK_INVALID);
    CHECK(sw_trial_resolve(SW_TRIAL_REVERT, P, N) == SW_END_KEEP);
    CHECK(sw_trial_resolve(SW_TRIAL_REVERT, P, U) == SW_END_RESTART);
    CHECK(sw_trial_resolve(SW_TRIAL_REVERT, U, P) == SW_END_MARK_INVALID);
    CHECK(sw_trial_resolve(SW_TRIAL_REVERT, U, N) == SW_END_KEEP);
    CHECK(sw_trial_resolve(SW_TRIAL_REVERT, U, U) == SW_END_RESTART);
    /* conditions met */
    CHECK(sw_trial_resolve(SW_TRIAL_CONFIRM, P, P) == SW_END_CONFIRM);
    CHECK(sw_trial_resolve(SW_TRIAL_CONFIRM, P, N) == SW_END_CONFIRM); /* marked valid, but that reported an error */
    CHECK(sw_trial_resolve(SW_TRIAL_CONFIRM, P, U) == SW_END_WAIT);
    CHECK(sw_trial_resolve(SW_TRIAL_CONFIRM, U, P) == SW_END_CONFIRM);
    CHECK(sw_trial_resolve(SW_TRIAL_CONFIRM, U, N) == SW_END_KEEP);
    CHECK(sw_trial_resolve(SW_TRIAL_CONFIRM, U, U) == SW_END_WAIT);
    for (int a = 0; a < 3; a++)
        for (int b = 0; b < 3; b++) CHECK(sw_trial_resolve(SW_TRIAL_WAIT, (sw_img)a, (sw_img)b) == SW_END_WAIT);
}

static unsigned hmac_calls;
static void broken_hmac(const uint8_t *k, size_t kl, const uint8_t *m, size_t ml, uint8_t out[32]) {
    (void)k; (void)kl; (void)m; (void)ml;
    memset(out, 0x11 + (int)hmac_calls++, 32); /* differs each time, like random */
}

static void test_auth(void) {
    static sw_nonces s;
    uint8_t key[32] = {7}, other[32] = {8}, rnd[8] = {1};
    const char *sha = VECS[0].body_sha256;
    char n[65], m[65], bad[65];
    nonces_init(&s, 1);
    sw_nonce_issue(&s, 100000, rnd, n);
    CHECK(sw_request_mac(test_hmac, key, "GET", "/a", n, CN, 5, sha, m));
#define AUTH(now, k, meth, path, len, mac) sw_auth_check(&s, now, k, meth, path, n, CN, len, sha, mac)
    CHECK(sw_nonce_inspect(&s, 100000, n) == SW_REFUSE_NONE && sw_nonce_inspect(&s, 159999, n) == SW_REFUSE_NONE);
    CHECK(sw_nonce_inspect(&s, 160000, n) == SW_REFUSE_EXPIRED && sw_nonce_inspect(&s, 99999, n) == SW_REFUSE_FUTURE);
    CHECK(sw_nonce_inspect(&s, 100000, NULL) == SW_REFUSE_NOT_AUTHENTIC && sw_nonce_inspect(&s, 100000, "00") == SW_REFUSE_NOT_AUTHENTIC);
    strcpy(bad, n); bad[40] = bad[40] == '0' ? '1' : '0';
    CHECK(sw_nonce_inspect(&s, 100000, bad) == SW_REFUSE_NOT_AUTHENTIC);
    CHECK(sw_auth_check(&s, 100000, key, "GET", "/a", bad, CN, 5, sha, m) == SW_REFUSE_NOT_AUTHENTIC);
    CHECK(AUTH(160000, key, "GET", "/a", 5, m) == SW_REFUSE_EXPIRED);
    CHECK(AUTH(99999, key, "GET", "/a", 5, m) == SW_REFUSE_FUTURE);
    CHECK(AUTH(100001, other, "GET", "/a", 5, m) == SW_REFUSE_MAC);
    CHECK(AUTH(100001, key, "POST", "/a", 5, m) == SW_REFUSE_MAC);
    CHECK(AUTH(100001, key, "GET", "/b", 5, m) == SW_REFUSE_MAC);
    CHECK(AUTH(100001, key, "GET", "/ b", 5, m) == SW_REFUSE_MAC);
    CHECK(AUTH(100001, key, "GET", "/a", 6, m) == SW_REFUSE_MAC);
    CHECK(AUTH(100001, key, "GET", "/a", 5, "") == SW_REFUSE_MAC && AUTH(100001, key, "GET", "/a", 5, NULL) == SW_REFUSE_MAC);
    /* the cnonce: another one, or none, or a malformed one */
    CHECK(sw_auth_check(&s, 100001, key, "GET", "/a", n, "0123456789abcdef0123456789abcdee", 5, sha, m) == SW_REFUSE_MAC);
    static const char *const odd[] = {NULL, "", "0123456789abcdef0123456789abcde", CN "0", "0123456789ABCDEF0123456789ABCDEF"};
    for (size_t i = 0; i < sizeof odd / sizeof odd[0]; i++)
        CHECK(sw_auth_check(&s, 100001, key, "GET", "/a", n, odd[i], 5, sha, m) == SW_REFUSE_MALFORMED);
    for (int i = 0; i < 64; i++) CHECK(s.used[i].nonce[0] == 0); /* nothing refused was used up */
    CHECK(AUTH(100001, key, "GET", "/a", 5, m) == SW_REFUSE_NONE);
    CHECK(AUTH(100001, key, "GET", "/a", 5, m) == SW_REFUSE_USED);
    for (int i = 1; i < 64; i++) {
        rnd[1] = (uint8_t)i;
        sw_nonce_issue(&s, 100000, rnd, n);
        CHECK(sw_request_mac(test_hmac, key, "GET", "/a", n, CN, 5, sha, m) && AUTH(100001, key, "GET", "/a", 5, m) == SW_REFUSE_NONE);
    }
    rnd[2] = 1;
    sw_nonce_issue(&s, 100000, rnd, n);
    CHECK(sw_request_mac(test_hmac, key, "GET", "/a", n, CN, 5, sha, m) && AUTH(100001, key, "GET", "/a", 5, m) == SW_REFUSE_FULL);
    s.hmac = broken_hmac; /* matches nothing */
    CHECK(AUTH(100001, key, "GET", "/a", 5, m) == SW_REFUSE_NOT_AUTHENTIC);

    static const int status[SW_REFUSE_COUNT] = {0, 401, 500, 500, 401, 400, 401, 401, 401, 401, 401, 429};
    for (int i = 0; i < SW_REFUSE_COUNT; i++) {
        CHECK(sw_refusal_status((sw_refusal)i) == status[i]);
        for (int j = 0; j < i; j++) CHECK(strcmp(sw_refusal_name((sw_refusal)i), sw_refusal_name((sw_refusal)j)) != 0);
    }
    CHECK(sw_refusal_status((sw_refusal)99) == 500 && sw_refusal_name((sw_refusal)99) != NULL);

    sw_log_limit l = {0};
    uint32_t k = 9;
    CHECK(sw_log_allow(&l, SW_REFUSE_MAC, 0, &k) && k == 0);
    for (uint32_t i = 0; i < 1000; i++) CHECK(!sw_log_allow(&l, SW_REFUSE_MAC, i, &k));
    CHECK(sw_log_allow(&l, SW_REFUSE_USED, 5, &k) && k == 0); /* other reasons aren't hidden */
    CHECK(!sw_log_allow(&l, SW_REFUSE_MAC, 9999, &k));
    CHECK(sw_log_allow(&l, SW_REFUSE_MAC, 10000, &k) && k == 1001);
    CHECK(!sw_log_allow(&l, SW_REFUSE_MAC, 19999, &k) && sw_log_allow(&l, SW_REFUSE_MAC, 20000, &k) && k == 1);
    CHECK(!sw_log_allow(&l, SW_REFUSE_COUNT, 0, &k) && !sw_log_allow(NULL, SW_REFUSE_MAC, 0, &k));
}

static char cmd_buf[600];
static sw_cmd cmd;
static sw_cmd_type parse(const char *s) {
    memset(cmd_buf, 'Z', sizeof cmd_buf);
    strcpy(cmd_buf, s);
    return sw_cmd_parse(cmd_buf, strlen(s), &cmd);
}

static void test_command(void) {
    CHECK(parse("{\"cmd\":\"status\"}") == SW_CMD_STATUS);
    CHECK(parse(" { \"cmd\" :\t\"status\" } ") == SW_CMD_STATUS);
    CHECK(parse("{\"cmd\":\"set_wifi\",\"ssid\":\"a b\",\"password\":\"p\\\"q\\\\r\\/\"}") == SW_CMD_SET_WIFI);
    CHECK(!strcmp(cmd.ssid, "a b") && cmd.ssid_len == 3 && !strcmp(cmd.password, "p\"q\\r/") && cmd.password_len == 6);
    CHECK(parse("{\"password\":\"\",\"ssid\":\"x\",\"cmd\":\"set_wifi\"}") == SW_CMD_SET_WIFI);
    CHECK(cmd.password_len == 0 && !strcmp(cmd.ssid, "x"));
    CHECK(parse("{\"cmd\":\"set_token\",\"token\":\"sw1_x\"}") == SW_CMD_SET_TOKEN);
    CHECK(!strcmp(cmd.token, "sw1_x") && cmd.token_len == 5 && cmd.ssid == NULL);
    /* Python's json.dumps escapes non-ASCII; raw UTF-8 passes through */
    CHECK(parse("{\"cmd\":\"set_token\",\"token\":\"\\u00e9\\u20AC\\ud83d\\ude00\\u0041\\b\\f\\n\\r\\t\"}") == SW_CMD_SET_TOKEN);
    CHECK(!strcmp(cmd.token, "\xc3\xa9\xe2\x82\xac\xf0\x9f\x98\x80" "A\b\f\n\r\t"));
    CHECK(parse("{\"cmd\":\"set_token\",\"token\":\"\xc3\xa9\"}") == SW_CMD_SET_TOKEN && cmd.token_len == 2);
    /* an escaped NUL is visible in the length */
    CHECK(parse("{\"cmd\":\"set_token\",\"token\":\"a\\u0000b\"}") == SW_CMD_SET_TOKEN && cmd.token_len == 3);
    CHECK(parse("{\"c\\u006dd\":\"status\"}") == SW_CMD_STATUS);
    static const char *const bad[] = {
        "", "{", "{}", "[]", "null", "\"x\"", "x", "{\"cmd\"}", "{\"cmd\":}", "{\"cmd\":\"status\"", "{\"cmd\":\"status\",}",
        "{,\"cmd\":\"status\"}", "{\"cmd\":\"status\"}x", "{\"cmd\":\"status\"}{}", "{\"cmd\":\"Status\"}", "{\"cmd\":\"\"}",
        "{\"cmd\":1}", "{\"cmd\":null}", "{\"cmd\":[\"status\"]}", "{\"cmd\":\"status\",\"cmd\":\"status\"}",
        "{\"cmd\":\"status\",\"x\":\"y\"}", "{\"cmd\":\"status\",\"token\":\"y\"}", "{\"cmd\":\"set_token\"}",
        "{\"cmd\":\"set_wifi\",\"ssid\":\"a\"}", "{\"cmd\":\"set_wifi\",\"password\":\"a\"}",
        "{\"cmd\":\"set_wifi\",\"ssid\":\"a\",\"password\":\"\",\"token\":\"\"}", "{\"token\":\"x\"}",
        "{\"cmd\":\"set_token\",\"token\":\"a\\u12\"}", "{\"cmd\":\"set_token\",\"token\":\"a\\uZZZZ\"}",
        "{\"cmd\":\"set_token\",\"token\":\"\\ud83d\"}", "{\"cmd\":\"set_token\",\"token\":\"\\ud83dx\"}",
        "{\"cmd\":\"set_token\",\"token\":\"\\ude00\"}", "{\"cmd\":\"set_token\",\"token\":\"\\ud83d\\u0041\"}",
        "{\"cmd\":\"set_token\",\"token\":\"\\x\"}", "{\"cmd\":\"set_token\",\"token\":\"\t\"}", "{\"cmd\":\"set_token\",\"token\":\"a",
        "{\"cmd\":\"set_token\",\"token\":\"a\\", "{\"cmd\":\"set_token\",\"token\":\"a\\u", "{\"cmd\":\"status\\u0000\"}",
        "{\"cmd\\u0000\":\"status\"}", "{\"cmd\":\"status\" \"x\":\"y\"}", "{'cmd':'status'}", "{cmd:\"status\"}",
    };
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) CHECK(parse(bad[i]) == SW_CMD_BAD);
    /* every prefix of a valid command is refused; exact-size copies let ASan see overreads */
    const char *full = "{\"cmd\":\"set_wifi\",\"ssid\":\"a\\u00e9\",\"password\":\"\\ud83d\\ude00abcd\"}";
    for (size_t n = 0; n < strlen(full); n++) {
        char *p = malloc(n + 1);
        memcpy(p, full, n); p[n] = 0;
        CHECK(sw_cmd_parse(p, n, &cmd) == SW_CMD_BAD);
        free(p);
    }
    /* deep nesting is refused without recursion */
    memset(cmd_buf, '[', 507); cmd_buf[507] = 0;
    CHECK(sw_cmd_parse(cmd_buf, 507, &cmd) == SW_CMD_BAD);
    CHECK(sw_cmd_parse(NULL, 0, &cmd) == SW_CMD_BAD);
}

static void test_http_wifi_helpers(void) {
    static const char h[] = "Host: a\0\0X-SW-CNonce: X-SW-Nonce: 1\0\0x-sw-cnonce:2\0\0X-SW-Nonce: 3\0\0X-SW-CNonce2: 4\0\0";
    CHECK(sw_count_header(h, sizeof h, 5, "X-SW-CNonce") == 2);
    CHECK(sw_count_header(h, sizeof h, 5, "X-SW-Nonce") == 1);
    CHECK(sw_count_header(h, sizeof h, 5, "X-SW") == 0 && sw_count_header(h, sizeof h, 5, "host") == 1);
    CHECK(sw_count_header(h, sizeof h, 2, "X-SW-CNonce") == 1); /* only as many as were counted */
    CHECK(sw_count_header(h, sizeof h, 99, "X-SW-CNonce") == 2); /* never past the end */
    char *exact = malloc(4); /* no NUL at the end, and ASan guards it */
    if (exact) {
        memcpy(exact, "A: b", 4);
        CHECK(sw_count_header(exact, 4, 1, "A") == 1 && sw_count_header(exact, 4, 9, "A") == 1);
        CHECK(sw_count_header(exact, 4, 1, "X-SW-CNonce") == 0);
        free(exact);
    }
    CHECK(sw_count_header("A", 1, 1, "A") == 0 && sw_count_header(h, 0, 5, "Host") == 0);
    CHECK(sw_count_header(NULL, 0, 5, "Host") == 0 && sw_count_header(h, sizeof h, 5, NULL) == 0);
    uint32_t v = 7;
    CHECK(sw_parse_length("0", &v) && v == 0);
    CHECK(sw_parse_length("1572864", &v) && v == 1572864);
    CHECK(sw_parse_length("4294967295", &v) && v == 4294967295u);
    static const char *const bad[] = {"", "4294967296", "9999999999", "00000000001", "-1", "+1", " 1", "1 ", "0x10", "1,1", "1a"};
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) CHECK(!sw_parse_length(bad[i], &v));
    CHECK(!sw_parse_length(NULL, &v) && v == 4294967295u);

    CHECK(sw_wifi_failure(SW_WIFI_CONNECTING, 15) == SW_WIFI_AUTH_FAILED);
    CHECK(sw_wifi_failure(SW_WIFI_CONNECTED, 204) == SW_WIFI_AUTH_FAILED);
    CHECK(sw_wifi_failure(SW_WIFI_NOT_FOUND, 202) == SW_WIFI_AUTH_FAILED);
    CHECK(sw_wifi_failure(SW_WIFI_CONNECTING, 2) == SW_WIFI_AUTH_FAILED);
    CHECK(sw_wifi_failure(SW_WIFI_CONNECTING, 211) == SW_WIFI_AUTH_FAILED);
    CHECK(sw_wifi_failure(SW_WIFI_AUTH_FAILED, 201) == SW_WIFI_NOT_FOUND);
    CHECK(sw_wifi_failure(SW_WIFI_CONNECTED, 200) == SW_WIFI_CONNECTING);
    CHECK(sw_wifi_failure(SW_WIFI_NO_IP, 8) == SW_WIFI_NO_IP);
    CHECK(sw_wifi_failure(SW_WIFI_AUTH_FAILED, 205) == SW_WIFI_AUTH_FAILED);
    CHECK(sw_wifi_failure(SW_WIFI_CONNECTING, 205) == SW_WIFI_CONNECTING);
    static const uint32_t want[] = {1, 2, 4, 8, 16, 30, 30, 30};
    uint32_t b = 0;
    for (size_t i = 0; i < 8; i++) CHECK((b = sw_wifi_backoff_s(b)) == want[i]);
    CHECK(!strcmp(sw_wifi_state_name(SW_WIFI_UNCONFIGURED), "unconfigured") && !strcmp(sw_wifi_state_name(SW_WIFI_CONNECTING), "connecting"));
    CHECK(!strcmp(sw_wifi_state_name(SW_WIFI_CONNECTED), "connected") && !strcmp(sw_wifi_state_name(SW_WIFI_AUTH_FAILED), "auth_failed"));
    CHECK(!strcmp(sw_wifi_state_name(SW_WIFI_NOT_FOUND), "not_found") && !strcmp(sw_wifi_state_name(SW_WIFI_NO_IP), "no_ip"));
}

static void test_signed_len(void) {
    CHECK(sw_signed_len(1000, false) == 1068);
    CHECK(sw_signed_len(1000, true) == 8192);
    CHECK(sw_signed_len(4096, true) == 8192);
    CHECK(sw_signed_len(4097, true) == 12288);
    CHECK(sw_signed_len(UINT32_MAX - 10, false) == 0);
    CHECK(sw_signed_len(UINT32_MAX - 10, true) == 0);
}

int main(void) {
    test_vectors();
    test_mac_inputs();
    test_reply_is_bound();
    test_token();
    test_eq();
    test_nonce();
    test_nonce_table();
    test_trial();
    test_crash();
    test_wifi();
    test_line();
    test_boot();
    test_pending();
    test_resolve();
    test_auth();
    test_command();
    test_http_wifi_helpers();
    test_signed_len();
    printf("%d checks, %d failed\n", checks, fails);
    return fails ? 1 : 0;
}
