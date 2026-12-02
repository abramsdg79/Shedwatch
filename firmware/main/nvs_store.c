#include "nvs_store.h"

#include <string.h>

#include "esp_log.h"
#include "mbedtls/platform_util.h"
#include "nvs.h"
#include "nvs_flash.h"

static const char *TAG = "sw_nvs";
static nvs_handle_t s_nvs;
static bool s_ok;

/* Saved values: don't renumber. */
_Static_assert(SW_UPD_NONE == 0 && SW_UPD_PENDING == 1 && SW_UPD_CONFIRMED == 2 && SW_UPD_ROLLED_BACK == 3 &&
                   SW_UPD_FAILED == 4,
               "upd_result values are saved");

bool nvs_store_init(void)
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_OK) {
        err = nvs_open("sw", NVS_READWRITE, &s_nvs);
    }
    s_ok = err == ESP_OK;
    if (!s_ok) {
        ESP_LOGE(TAG, "saved settings are unavailable: %s", esp_err_to_name(err));
    }
    return s_ok;
}

bool nvs_store_ok(void)
{
    return s_ok;
}

#define TRIES 3

static nvs_result get_str(const char *key, char *out, size_t size)
{
    esp_err_t err = ESP_ERR_NVS_NOT_INITIALIZED;
    for (int i = 0; s_ok && i < TRIES; i++) {
        size_t len = size;
        out[0] = 0;
        err = nvs_get_str(s_nvs, key, out, &len);
        if (err == ESP_OK) {
            return NVS_FOUND;
        }
        if (err == ESP_ERR_NVS_NOT_FOUND) {
            break;
        }
    }
    mbedtls_platform_zeroize(out, size);
    return err == ESP_ERR_NVS_NOT_FOUND ? NVS_NONE : NVS_ERROR;
}

static bool done(const char *key, esp_err_t err)
{
    if (err == ESP_OK) {
        err = nvs_commit(s_nvs);
    }
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "saving %s failed: %s", key, esp_err_to_name(err));
    }
    return err == ESP_OK;
}

static bool set_str(const char *key, const char *value)
{
    for (int i = 0; s_ok && i < TRIES; i++) {
        if (done(key, nvs_set_str(s_nvs, key, value))) {
            return true;
        }
    }
    return false;
}

static uint8_t get_u8(const char *key)
{
    uint8_t v = 0;
    if (s_ok) {
        nvs_get_u8(s_nvs, key, &v);
    }
    return v;
}

static bool set_u8(const char *key, uint8_t value)
{
    for (int i = 0; s_ok && i < TRIES; i++) {
        if (done(key, nvs_set_u8(s_nvs, key, value))) {
            return true;
        }
    }
    return false;
}

nvs_result nvs_store_get_wifi(char ssid[33], char pass[64])
{
    nvs_result r = get_str("ssid", ssid, 33);
    if (r != NVS_FOUND) {
        pass[0] = 0;
        return r;
    }
    return get_str("pass", pass, 64); // never join without the password
}

bool nvs_store_set_wifi(const char *ssid, const char *pass)
{
    return set_str("pass", pass) && set_str("ssid", ssid);
}

nvs_result nvs_store_get_key(uint8_t key[32])
{
    char text[69];
    nvs_result r = get_str("token", text, sizeof text);
    if (r == NVS_FOUND && !sw_token_decode(text, key)) {
        r = NVS_ERROR;
    }
    mbedtls_platform_zeroize(text, sizeof text);
    return r;
}

bool nvs_store_set_token(const char *token)
{
    return set_str("token", token);
}

void nvs_store_get_update(nvs_update *u)
{
    get_str("upd_build", u->build, sizeof u->build);
    u->slot = get_u8("upd_slot");
    uint8_t r = get_u8("upd_result");
    u->result = r <= SW_UPD_FAILED ? (sw_upd)r : SW_UPD_NONE;
}

/* The result goes first: a power cut part-way can then only pair a "failed"
 * or "pending" result with the previous build, never a success with this one. */
bool nvs_store_set_update(const nvs_update *u)
{
    return set_u8("upd_result", u->result) && set_str("upd_build", u->build) && set_u8("upd_slot", u->slot);
}

bool nvs_store_set_update_result(sw_upd r)
{
    return set_u8("upd_result", r);
}

sw_crash nvs_store_get_crash(void)
{
    return (sw_crash){.count = get_u8("crash_n"), .switched = get_u8("crash_sw") != 0};
}

bool nvs_store_set_crash_count(uint8_t n)
{
    return set_u8("crash_n", n);
}

bool nvs_store_set_crash_switched(bool switched)
{
    return set_u8("crash_sw", switched);
}

nvs_result nvs_store_get_crash_go(char image[CRASH_GO_LEN])
{
    return get_str("crash_go", image, CRASH_GO_LEN);
}

bool nvs_store_set_crash_go(const char *image)
{
    return set_str("crash_go", image);
}

bool nvs_store_clear_crash_go(void)
{
    char image[CRASH_GO_LEN];
    for (int i = 0; s_ok && i < TRIES; i++) {
        esp_err_t err = nvs_erase_key(s_nvs, "crash_go");
        if (err != ESP_ERR_NVS_NOT_FOUND) {
            done("crash_go", err);
        }
        if (nvs_store_get_crash_go(image) == NVS_NONE) {
            return true;
        }
    }
    ESP_LOGE(TAG, "crash_go can't be cleared");
    return false;
}
