#include "console.h"

#include <stdio.h>
#include <string.h>

#include "driver/uart.h"
#include "driver/uart_vfs.h"
#include "esp_app_desc.h"
#include "esp_log.h"
#include "esp_mac.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "mbedtls/platform_util.h"
#include "sdkconfig.h"

#include "nvs_store.h"
#include "ota.h"
#include "sw_core.h"
#include "trial_task.h"
#include "wifi.h"

#define PORT CONFIG_ESP_CONSOLE_UART_NUM

static const char *TAG = "sw_console";
static sw_line s_line;

/* In one call, so log output can't land inside it, and starting a new line in
 * case a log line is half written. */
static void reply(const char *json)
{
    char line[SW_LINE_MAX + 2];
    int n = snprintf(line, sizeof line, "\n@SW %s\n", json);
    if (n > 0 && n < (int)sizeof line) {
        fwrite(line, 1, n, stdout);
        fflush(stdout);
    }
}

static void error(const char *code)
{
    char json[64];
    snprintf(json, sizeof json, "{\"ok\":false,\"error\":\"%s\"}", code);
    reply(json);
}

static void status(void)
{
    uint8_t mac[6] = {0}, key[32];
    char ssid[33], pass[64], ip[16], json[400];
    bool has_wifi = nvs_store_get_wifi(ssid, pass) == NVS_FOUND;
    bool has_token = nvs_store_get_key(key) == NVS_FOUND;
    mbedtls_platform_zeroize(ssid, sizeof ssid);
    mbedtls_platform_zeroize(pass, sizeof pass);
    mbedtls_platform_zeroize(key, sizeof key);
    esp_efuse_mac_get_default(mac);
    wifi_ip(ip);
    int n = snprintf(json, sizeof json,
             "{\"ok\":true,\"device_id\":\"%02x%02x%02x%02x%02x%02x\",\"version\":\"%s\",\"ip\":\"%s\","
             "\"wifi\":\"%s\",\"has_wifi\":%s,\"has_token\":%s,\"trial\":%s,"
             "\"chip\":\"%s\",\"flash_bytes\":%u,\"log_bytes\":%u}",
             mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], esp_app_get_description()->version, ip,
             sw_wifi_state_name(wifi_state()), has_wifi ? "true" : "false", has_token ? "true" : "false",
             trial_get().active ? "true" : "false", CONFIG_IDF_TARGET, (unsigned)ota_flash_bytes(),
             (unsigned)ota_log_bytes());
    if (n < 0 || n >= (int)sizeof json) {
        error("internal");
        return;
    }
    reply(json);
}

static void set_wifi(const sw_cmd *c)
{
    if (!sw_wifi_valid(c->ssid, c->ssid_len, c->password, c->password_len)) {
        error("bad_request");
    } else if (trial_get().active) {
        error("on_trial");
    } else if (!nvs_store_set_wifi(c->ssid, c->password)) {
        error("storage");
    } else {
        wifi_reconfigure();
        reply("{\"ok\":true}");
    }
}

static void set_token(const sw_cmd *c)
{
    uint8_t key[32];
    // the length rules out an embedded NUL
    if (c->token_len != 68 || !sw_token_decode(c->token, key)) {
        error("bad_request");
    } else if (trial_get().active) {
        error("on_trial");
    } else if (!nvs_store_set_token(c->token)) {
        error("storage");
    } else {
        reply("{\"ok\":true}");
    }
    mbedtls_platform_zeroize(key, sizeof key);
}

static void frame(char *json, size_t len)
{
    sw_cmd c;
    switch (sw_cmd_parse(json, len, &c)) {
    case SW_CMD_STATUS:
        status();
        break;
    case SW_CMD_SET_WIFI:
        set_wifi(&c);
        break;
    case SW_CMD_SET_TOKEN:
        set_token(&c);
        break;
    default:
        error("bad_request");
    }
}

static void task(void *arg)
{
    uint8_t in[64];
    sw_line_init(&s_line);
    for (;;) {
        // Returns what has arrived, rather than waiting to fill the buffer.
        int n = uart_read_bytes(PORT, in, 1, portMAX_DELAY);
        size_t more = 0;
        if (n == 1 && uart_get_buffered_data_len(PORT, &more) == ESP_OK && more > 0) {
            if (more > sizeof in - 1) {
                more = sizeof in - 1;
            }
            int m = uart_read_bytes(PORT, in + 1, more, 0);
            n += m > 0 ? m : 0;
        }
        if (n < 0) {
            vTaskDelay(pdMS_TO_TICKS(100));
            continue;
        }
        for (int i = 0; i < n; i++) {
            const char *payload;
            size_t len;
            sw_line_event ev = sw_line_feed(&s_line, in[i], &payload, &len);
            if (ev == SW_LINE_FRAME) {
                frame(s_line.buf + (payload - s_line.buf), len); // decoded in place
            } else if (ev == SW_LINE_OVERLONG) {
                error("bad_request");
            }
            if (in[i] == '\n' || ev == SW_LINE_OVERLONG) {
                mbedtls_platform_zeroize(s_line.buf, sizeof s_line.buf);
            }
        }
        mbedtls_platform_zeroize(in, sizeof in);
    }
}

void console_start(void)
{
    esp_err_t err = uart_driver_install(PORT, 2048, 0, 0, NULL, 0);
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "console can't start: %s", esp_err_to_name(err));
        return;
    }
    // The protocol's line end is a bare \n.
    uart_vfs_dev_port_set_tx_line_endings(PORT, ESP_LINE_ENDINGS_LF);
    if (xTaskCreate(task, "sw_console", 4096, NULL, 4, NULL) != pdPASS) {
        ESP_LOGE(TAG, "console can't start: no memory");
    }
}
