#include "sw_core.h"
#include "sha256.h"
#include "hmac_vectors.h"
#include <stdio.h>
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


static void test_vectors(void) {
    size_t n = sizeof VECS / sizeof VECS[0];
    CHECK(n >= 6);
    for (size_t i = 0; i < n; i++) {
        const vec_case *v = &VECS[i];
        uint8_t key[32], other[32];
        char out[65] = "x";
        CHECK(sw_token_decode(v->token, key));
        memset(other, 0x55, 32);
        for (int pass = 0; pass < 2; pass++) { /* pass 1: a wrong key must not match */
            bool ok = strcmp(v->kind, "request") == 0
                          ? sw_request_mac(rec_hmac, pass ? other : key, v->method, v->path, v->nonce,
                                           (uint32_t)v->content_length, v->body_sha256, out)
                          : sw_response_mac(rec_hmac, pass ? other : key, v->nonce, v->status, v->body_sha256, out);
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
    const char *n = VECS[0].nonce, *s = VECS[0].body_sha256;
    CHECK(sw_request_mac(test_hmac, key, "GET", "/a", n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, NULL, "/a", n, 0, s, out) && out[0] == 0);
    CHECK(!sw_request_mac(test_hmac, key, "GET", NULL, n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", NULL, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", n, 0, NULL, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", n, 0, s, NULL));
    CHECK(!sw_request_mac(NULL, key, "GET", "/a", n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, NULL, "GET", "/a", n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "", "/a", n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET\nX", "/a", n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a\nb", n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "", n, 0, s, out));
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", "0123", 0, s, out));
    char up[65];
    strcpy(up, n); up[20] = 'A'; /* uppercase hex */
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", up, 0, s, out));
    strcpy(up, s); up[3] = 'g';
    CHECK(!sw_request_mac(test_hmac, key, "GET", "/a", n, 0, up, out));
    char longp[1500];
    memset(longp, 'a', sizeof longp); longp[0] = '/'; longp[sizeof longp - 1] = 0;
    CHECK(!sw_request_mac(test_hmac, key, "GET", longp, n, 0, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, 99, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, 600, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, -200, s, out));
    CHECK(!sw_response_mac(test_hmac, key, NULL, 200, s, out));
    CHECK(!sw_response_mac(test_hmac, key, n, 200, "short", out));
    CHECK(sw_response_mac(test_hmac, key, n, 100, s, out) && sw_response_mac(test_hmac, key, n, 599, s, out));
    /* the largest content length and a 32-bit-wide value print in full */
    CHECK(sw_request_mac(rec_hmac, key, "POST", "/a", n, 4294967295u, s, out));
    CHECK(strstr(last_msg, "\n4294967295\n") != NULL);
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

int main(void) {
    test_vectors();
    test_mac_inputs();
    test_token();
    test_eq();
    test_nonce();
    test_nonce_table();
    test_trial();
    test_crash();
    test_wifi();
    test_line();
    printf("%d checks, %d failed\n", checks, fails);
    return fails ? 1 : 0;
}
