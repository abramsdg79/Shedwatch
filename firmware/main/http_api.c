#include "http_api.h"

#include <errno.h>
#include <stdio.h>
#include <string.h>

#include "esp_app_desc.h"
#include "esp_http_server.h"
#include "esp_httpd_priv.h" // for count_header()
#include "esp_log.h"
#include "esp_mac.h"
#include "esp_random.h"
#include "esp_system.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "freertos/task.h"
#include "lwip/sockets.h"
#include "mbedtls/md.h"
#include "mbedtls/platform_util.h"
#include "mbedtls/sha256.h"
#include "sdkconfig.h"

#include "nvs_store.h"
#include "ota.h"
#include "sw_core.h"
#include "trial_task.h"
#include "wifi.h"

#define RECV_US 10000000LL   // one receive, and all of the headers
#define UPLOAD_US 120000000LL
#define LINGER_US 2000000LL
#define EMPTY_SHA "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"

static const char *TAG = "sw_http";
static SemaphoreHandle_t s_nonce_lock;
static sw_nonces s_nonces;
static bool s_hmac_failed; // the last HMAC since hmac_begin()

// The server has one task and handles one request at a time.
static int s_fd = -1;         // the connection being read
static int64_t s_deadline_us; // when reading from it must end
static uint32_t s_unread;     // body bytes not yet read

static uint64_t now_ms(void)
{
    return (uint64_t)esp_timer_get_time() / 1000;
}

static void hmac(const uint8_t *key, size_t klen, const uint8_t *msg, size_t mlen, uint8_t out[32])
{
    if (mbedtls_md_hmac(mbedtls_md_info_from_type(MBEDTLS_MD_SHA256), key, klen, msg, mlen, out) != 0) {
        esp_fill_random(out, 32); // match nothing
        s_hmac_failed = true;
    }
}

/* HMACs run between these, so a failure is seen rather than taken for a wrong
 * MAC. Also protects s_nonces. */
static void hmac_begin(void)
{
    xSemaphoreTake(s_nonce_lock, portMAX_DELAY);
    s_hmac_failed = false;
}

static bool hmac_end(void) // false if any failed
{
    bool ok = !s_hmac_failed;
    xSemaphoreGive(s_nonce_lock);
    return ok;
}

// --- connections ---

/* Every read, including the headers, ends by s_deadline_us, however slowly the
 * other end sends. The time for a request starts at its first read. */
static int recv_until(httpd_handle_t server, int fd, char *buf, size_t len, int flags)
{
    int64_t now = esp_timer_get_time();
    if (fd != s_fd) {
        s_fd = fd;
        s_deadline_us = now + RECV_US;
    }
    int64_t left = s_deadline_us - now;
    if (left < 1000) { // 0 ms would mean no timeout
        return HTTPD_SOCK_ERR_TIMEOUT;
    }
    if (left > RECV_US) {
        left = RECV_US;
    }
    struct timeval tv = {.tv_sec = left / 1000000, .tv_usec = left % 1000000};
    if (setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv) != 0) {
        return HTTPD_SOCK_ERR_FAIL;
    }
    int n = recv(fd, buf, len, flags);
    if (n < 0) {
        return errno == EAGAIN || errno == EWOULDBLOCK ? HTTPD_SOCK_ERR_TIMEOUT : HTTPD_SOCK_ERR_FAIL;
    }
    return n;
}

static esp_err_t on_open(httpd_handle_t server, int fd)
{
    if (fd == s_fd) { // the number has been reused
        s_fd = -1;
    }
    return httpd_sess_set_recv_override(server, fd, recv_until);
}

// --- responses ---

typedef struct {
    uint8_t key[32];
    char nonce[65];
    char cnonce[33];
    char mac[65]; // the request's X-SW-Auth, which the reply's MAC covers
    char body_sha[65];
    uint32_t len;
} auth;

static const char *status_line(int status)
{
    switch (status) {
    case 200:
        return "200 OK";
    case 400:
        return "400 Bad Request";
    case 401:
        return "401 Unauthorized";
    case 404:
        return "404 Not Found";
    case 405:
        return "405 Method Not Allowed";
    case 409:
        return "409 Conflict";
    case 413:
        return "413 Content Too Large";
    case 422:
        return "422 Unprocessable Content";
    case 429:
        return "429 Too Many Requests";
    default:
        return "500 Internal Server Error";
    }
}

/* Closing with data unread resets the connection, and the client might then
 * never see the response. Give it a moment to finish. */
static void linger(httpd_req_t *req)
{
    int fd = httpd_req_to_sockfd(req);
    shutdown(fd, SHUT_WR);
    int64_t end = esp_timer_get_time() + LINGER_US;
    if (s_fd != fd || s_deadline_us > end) {
        s_fd = fd;
        s_deadline_us = end;
    }
    char skip[256];
    while (s_unread > 0) {
        int n = recv_until(req->handle, fd, skip, sizeof skip, 0);
        if (n <= 0) {
            break;
        }
        s_unread -= (uint32_t)n < s_unread ? (uint32_t)n : s_unread;
    }
}

static bool sign(const auth *a, int status, const char *json, char mac[65])
{
    char sha[65];
    uint8_t digest[32];
    if (mbedtls_sha256((const uint8_t *)json, strlen(json), digest, 0) != 0) {
        return false;
    }
    for (int i = 0; i < 32; i++) {
        snprintf(sha + 2 * i, 3, "%02x", digest[i]);
    }
    hmac_begin();
    bool ok = sw_response_mac(hmac, a->key, a->nonce, a->mac, status, sha, mac);
    return hmac_end() && ok;
}

/* Signed if a is not NULL. Always returns ESP_FAIL, which closes the
 * connection without reading the rest of the body. */
static esp_err_t respond(httpd_req_t *req, const auth *a, int status, const char *json)
{
    char mac[65] = "";
    if (a && !sign(a, status, json, mac)) {
        ESP_LOGE(TAG, "signing a response failed");
        a = NULL;
        status = 500;
        json = "{\"error\":\"internal\"}";
    }
    httpd_resp_set_status(req, status_line(status));
    httpd_resp_set_type(req, "application/json");
    httpd_resp_set_hdr(req, "Connection", "close");
    httpd_resp_set_hdr(req, "Cache-Control", "no-store");
    if (a) {
        httpd_resp_set_hdr(req, "X-SW-Auth", mac);
    }
    if (httpd_resp_send(req, json, HTTPD_RESP_USE_STRLEN) == ESP_OK) {
        linger(req);
    }
    return ESP_FAIL;
}

static esp_err_t error(httpd_req_t *req, const auth *a, int status, const char *code)
{
    char json[48];
    snprintf(json, sizeof json, "{\"error\":\"%s\"}", code);
    return respond(req, a, status, json);
}

// --- authentication ---

/* ESP-IDF has no public way to see that a header was sent twice: it would use
 * the first. Same layout as httpd_req_get_hdr_value_len() reads (v5.5.1). */
static size_t count_header(httpd_req_t *req, const char *name)
{
    const struct httpd_req_aux *aux = req->aux;
    return sw_count_header(aux->scratch, aux->scratch_cur_size, aux->req_hdrs_count, name);
}

static bool get_hex(httpd_req_t *req, const char *name, char *out, size_t digits)
{
    return httpd_req_get_hdr_value_str(req, name, out, digits + 1) == ESP_OK && strlen(out) == digits &&
           strspn(out, "0123456789abcdef") == digits;
}

/* Headers, then nonce, then MAC, and only then is the nonce used up. */
static sw_refusal check(httpd_req_t *req, const char *method, bool need_length, auth *a)
{
    char length[16];
    uint32_t len = 0;

    nvs_result token = nvs_store_get_key(a->key);
    if (token != NVS_FOUND) {
        return token == NVS_NONE ? SW_REFUSE_NO_TOKEN : SW_REFUSE_STORAGE;
    }
    size_t n = count_header(req, "X-SW-Nonce");
    size_t c = count_header(req, "X-SW-CNonce");
    size_t b = count_header(req, "X-SW-Body-SHA256");
    size_t m = count_header(req, "X-SW-Auth");
    if (n == 0 && c == 0 && b == 0 && m == 0) {
        return SW_REFUSE_NO_HEADERS;
    }
    if (n != 1 || c != 1 || b != 1 || m != 1) {
        return SW_REFUSE_MALFORMED;
    }
    if (!get_hex(req, "X-SW-Nonce", a->nonce, 64) || !get_hex(req, "X-SW-CNonce", a->cnonce, 32) ||
        !get_hex(req, "X-SW-Body-SHA256", a->body_sha, 64) || !get_hex(req, "X-SW-Auth", a->mac, 64)) {
        return SW_REFUSE_MALFORMED;
    }
    if (httpd_req_get_hdr_value_len(req, "Transfer-Encoding") != 0) {
        return SW_REFUSE_MALFORMED;
    }
    if (httpd_req_get_hdr_value_len(req, "Content-Length") != 0) {
        if (httpd_req_get_hdr_value_str(req, "Content-Length", length, sizeof length) != ESP_OK ||
            !sw_parse_length(length, &len)) {
            return SW_REFUSE_MALFORMED;
        }
    } else if (need_length) {
        return SW_REFUSE_MALFORMED;
    }
    if (len != req->content_len) { // what the server will actually read
        return SW_REFUSE_MALFORMED;
    }
    a->len = len;

    hmac_begin();
    sw_refusal r = sw_auth_check(&s_nonces, now_ms(), a->key, method, req->uri, a->nonce, a->cnonce, len, a->body_sha,
                                 a->mac);
    return hmac_end() ? r : SW_REFUSE_HMAC;
}

/* Fixed state, RAM only, and at most one line per reason in 10 s. */
static void log_refusal(sw_refusal r)
{
    static sw_log_limit limit; // only the server task
    uint32_t skipped;
    if (sw_log_allow(&limit, r, now_ms(), &skipped)) {
        ESP_LOGW(TAG, "request refused: %s (%u more since the last)", sw_refusal_name(r), (unsigned)skipped);
    }
}

static const char *refusal_code(int status)
{
    switch (status) {
    case 400:
        return "bad_request";
    case 401:
        return "unauthorized";
    case 429:
        return "busy_nonces";
    default:
        return "internal";
    }
}

typedef esp_err_t (*handler)(httpd_req_t *req, const auth *a);

static esp_err_t authenticated(httpd_req_t *req, const char *method, bool need_length, handler h)
{
    auth a = {0};
    esp_err_t err;
    s_unread = req->content_len;
    sw_refusal r = check(req, method, need_length, &a);
    if (r == SW_REFUSE_NONE) {
        err = h(req, &a);
    } else {
        int status = sw_refusal_status(r);
        log_refusal(r);
        // With the table full the request was genuine, so that answer is signed.
        err = error(req, r == SW_REFUSE_FULL ? &a : NULL, status, refusal_code(status));
    }
    mbedtls_platform_zeroize(&a, sizeof a);
    return err;
}

static bool no_body(const auth *a)
{
    return a->len == 0 && strcmp(a->body_sha, EMPTY_SHA) == 0;
}

// --- endpoints ---

static esp_err_t get_nonce(httpd_req_t *req)
{
    char nonce[65], json[80];
    uint8_t rnd[8];
    s_unread = req->content_len;
    esp_fill_random(rnd, sizeof rnd);
    hmac_begin();
    sw_nonce_issue(&s_nonces, now_ms(), rnd, nonce);
    if (!hmac_end()) { // it would never be accepted
        log_refusal(SW_REFUSE_HMAC);
        return error(req, NULL, 500, "internal");
    }
    snprintf(json, sizeof json, "{\"nonce\":\"%s\"}", nonce);
    return respond(req, NULL, 200, json);
}

static const char *reset_reason(void)
{
    switch (esp_reset_reason()) {
    case ESP_RST_POWERON:
        return "poweron";
    case ESP_RST_EXT:
        return "external";
    case ESP_RST_SW:
        return "software";
    case ESP_RST_PANIC:
        return "panic";
    case ESP_RST_INT_WDT:
        return "int_wdt";
    case ESP_RST_TASK_WDT:
        return "task_wdt";
    case ESP_RST_WDT:
        return "wdt";
    case ESP_RST_DEEPSLEEP:
        return "deepsleep";
    case ESP_RST_BROWNOUT:
        return "brownout";
    case ESP_RST_USB:
        return "usb";
    default:
        return "unknown";
    }
}

static esp_err_t handle_status(httpd_req_t *req, const auth *a)
{
    if (strcmp(req->uri, "/api/v1/status") != 0 || !no_body(a)) {
        return error(req, a, 400, "bad_request");
    }
    trial_status_request();
    uint8_t mac[6] = {0};
    nvs_update u;
    char json[768];
    trial_info t = trial_get();
    nvs_store_get_update(&u);
    esp_efuse_mac_get_default(mac);
    int n = snprintf(json, sizeof json,
                     "{\"device_id\":\"%02x%02x%02x%02x%02x%02x\",\"version\":\"%s\",\"build_id\":\"%s\",\"git\":\"%s\","
                     "\"slot\":\"%s\",\"state\":\"%s\",\"trial_remaining_s\":%u,\"dry_run_ok\":%s,"
                     "\"update\":{\"build_id\":\"%s\",\"result\":\"%s\"},\"uptime_s\":%llu,\"reset_reason\":\"%s\","
                     "\"rssi\":%d,\"heap_free\":%u,\"chip\":\"%s\",\"flash_bytes\":%u,\"log_bytes\":%u}",
                     mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], esp_app_get_description()->version, ota_build_id(),
                     SW_GIT, ota_running()->label, t.active ? "trial" : "confirmed", (unsigned)t.remaining_s,
                     t.dry_run_ok ? "true" : "false", u.build, sw_upd_name(u.result),
                     (unsigned long long)(now_ms() / 1000), reset_reason(), wifi_rssi(),
                     (unsigned)esp_get_free_heap_size(), CONFIG_IDF_TARGET, (unsigned)ota_flash_bytes(),
                     (unsigned)ota_log_bytes());
    if (n < 0 || n >= (int)sizeof json) {
        return error(req, a, 500, "internal");
    }
    return respond(req, a, 200, json);
}

static esp_err_t get_status(httpd_req_t *req)
{
    return authenticated(req, "GET", false, handle_status);
}

static void restart_soon(void)
{
    vTaskDelay(pdMS_TO_TICKS(500)); // nothing else is served meanwhile
    esp_restart();
}

static esp_err_t handle_reboot(httpd_req_t *req, const auth *a)
{
    if (strcmp(req->uri, "/api/v1/reboot") != 0 || !no_body(a)) {
        return error(req, a, 400, "bad_request");
    }
    respond(req, a, 200, "{\"ok\":true}");
    restart_soon();
    return ESP_FAIL;
}

static esp_err_t post_reboot(httpd_req_t *req)
{
    return authenticated(req, "POST", false, handle_reboot);
}

static int read_body(void *ctx, uint8_t *buf, size_t len)
{
    int n = httpd_req_recv(ctx, (char *)buf, len);
    if (n > 0) {
        s_unread -= (uint32_t)n < s_unread ? (uint32_t)n : s_unread;
    }
    return n;
}

static esp_err_t handle_firmware(httpd_req_t *req, const auth *a)
{
#if CONFIG_SW_TEST_IMAGE_BROKEN_UPLOAD
    return error(req, a, 500, "internal");
#endif
    bool dry_run = strcmp(req->uri, "/api/v1/firmware?dry_run=1") == 0;
    if (!dry_run && strcmp(req->uri, "/api/v1/firmware") != 0) {
        return error(req, a, 400, "bad_request");
    }
    s_fd = httpd_req_to_sockfd(req);
    s_deadline_us = esp_timer_get_time() + UPLOAD_US;
    ota_result r = ota_receive(read_body, req, a->len, a->body_sha, dry_run);
    if (r.status != 200) {
        ESP_LOGW(TAG, "%s refused: %d %s", dry_run ? "dry run" : "update", r.status, r.error);
        return error(req, a, r.status, r.error);
    }
    if (dry_run) {
        return respond(req, a, 200, "{\"dry_run\":true}");
    }
    char json[96];
    snprintf(json, sizeof json, "{\"build_id\":\"%s\"}", r.build);
    respond(req, a, 200, json);
    restart_soon();
    return ESP_FAIL;
}

static esp_err_t post_firmware(httpd_req_t *req)
{
    return authenticated(req, "POST", true, handle_firmware);
}

static esp_err_t on_error(httpd_req_t *req, httpd_err_code_t err)
{
    s_unread = req->content_len;
    return error(req, NULL, err == HTTPD_404_NOT_FOUND ? 404 : 405, "bad_request");
}

bool http_api_start(const uint8_t nonce_key[32])
{
    // These log once per bad request, from a blocking serial port.
    static const char *const quiet[] = {"httpd", "httpd_uri", "httpd_parse", "httpd_txrx", "httpd_sess"};
    for (size_t i = 0; i < sizeof quiet / sizeof quiet[0]; i++) {
        esp_log_level_set(quiet[i], ESP_LOG_NONE);
    }
    s_nonce_lock = xSemaphoreCreateMutex();
    if (!s_nonce_lock) {
        return false;
    }
    memcpy(s_nonces.key, nonce_key, sizeof s_nonces.key);
    s_nonces.hmac = hmac;

    httpd_config_t cfg = HTTPD_DEFAULT_CONFIG();
    cfg.stack_size = 8192;
    cfg.lru_purge_enable = true;
    cfg.recv_wait_timeout = 10;
    cfg.open_fn = on_open;
    httpd_handle_t server = NULL;
    esp_err_t err = httpd_start(&server, &cfg);
    static const httpd_uri_t uris[] = {
        {.uri = "/api/v1/nonce", .method = HTTP_GET, .handler = get_nonce},
        {.uri = "/api/v1/status", .method = HTTP_GET, .handler = get_status},
        {.uri = "/api/v1/firmware", .method = HTTP_POST, .handler = post_firmware},
        {.uri = "/api/v1/reboot", .method = HTTP_POST, .handler = post_reboot},
    };
    for (size_t i = 0; err == ESP_OK && i < sizeof uris / sizeof uris[0]; i++) {
        err = httpd_register_uri_handler(server, &uris[i]);
    }
    if (err == ESP_OK) {
        httpd_register_err_handler(server, HTTPD_404_NOT_FOUND, on_error);
        httpd_register_err_handler(server, HTTPD_405_METHOD_NOT_ALLOWED, on_error);
    }
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "HTTP can't start: %s", esp_err_to_name(err));
    }
    return err == ESP_OK;
}
