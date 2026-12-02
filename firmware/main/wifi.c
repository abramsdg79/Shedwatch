#include "wifi.h"

#include <stdio.h>
#include <string.h>

#include "esp_event.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"
#include "freertos/task.h"
#include "mbedtls/platform_util.h"

#include "nvs_store.h"
#include "trial_task.h"

#define NO_IP_MS 20000
#define CONNECT_MS 60000 // a join attempt that reports nothing at all

// The numbers in core/wifi.c
_Static_assert(WIFI_REASON_AUTH_EXPIRE == 2 && WIFI_REASON_MIC_FAILURE == 14 &&
                   WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT == 15 && WIFI_REASON_802_1X_AUTH_FAILED == 23 &&
                   WIFI_REASON_NO_AP_FOUND == 201 && WIFI_REASON_AUTH_FAIL == 202 &&
                   WIFI_REASON_HANDSHAKE_TIMEOUT == 204 && WIFI_REASON_NO_AP_FOUND_W_COMPATIBLE_SECURITY == 210 &&
                   WIFI_REASON_NO_AP_FOUND_IN_AUTHMODE_THRESHOLD == 211 &&
                   WIFI_REASON_NO_AP_FOUND_IN_RSSI_THRESHOLD == 212,
               "reason numbers changed");

typedef enum { EV_STARTED, EV_ASSOCIATED, EV_DISCONNECTED, EV_GOT_IP, EV_LOST_IP, EV_RECONFIGURE } event;
typedef struct {
    event ev;
    int reason;
} message;

/* What the timer is for. */
typedef enum { T_NONE, T_RETRY, T_JOIN, T_IP } timer;

static const char *TAG = "sw_wifi";
static QueueHandle_t s_queue;
static esp_netif_t *s_netif;
static volatile sw_wifi_state s_state = SW_WIFI_UNCONFIGURED;

// Owned by the Wi-Fi task
static timer s_timer;
static int64_t s_due_ms;
static uint32_t s_backoff;
static bool s_restarting, s_associated;
static nvs_result s_config; // whether the driver has the saved details

static int64_t now_ms(void)
{
    return esp_timer_get_time() / 1000;
}

static void set_timer(timer t, int64_t in_ms)
{
    s_timer = t;
    s_due_ms = now_ms() + in_ms;
}

static void post(event ev, int reason)
{
    message m = {ev, reason};
    // Losing an event could stop the retries, so wait for the task.
    xQueueSend(s_queue, &m, portMAX_DELAY);
}

static void on_event(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    if (base == WIFI_EVENT) {
        if (id == WIFI_EVENT_STA_START) {
            post(EV_STARTED, 0);
        } else if (id == WIFI_EVENT_STA_CONNECTED) {
            post(EV_ASSOCIATED, 0);
        } else if (id == WIFI_EVENT_STA_DISCONNECTED) {
            post(EV_DISCONNECTED, ((wifi_event_sta_disconnected_t *)data)->reason);
        }
    } else if (id == IP_EVENT_STA_GOT_IP) {
        post(EV_GOT_IP, 0);
    } else if (id == IP_EVENT_STA_LOST_IP) {
        post(EV_LOST_IP, 0);
    }
}

static void retry_later(void)
{
    s_backoff = sw_wifi_backoff_s(s_backoff);
    set_timer(T_RETRY, s_backoff * 1000LL);
}

/* Loads the saved details into the driver, which must not be connecting. */
static void configure(void)
{
    wifi_config_t c = {0};
    char ssid[33], pass[64];
    s_config = nvs_store_get_wifi(ssid, pass);
    if (s_config == NVS_FOUND) {
        memcpy(c.sta.ssid, ssid, strnlen(ssid, sizeof c.sta.ssid));
        memcpy(c.sta.password, pass, strnlen(pass, sizeof c.sta.password));
        c.sta.scan_method = WIFI_ALL_CHANNEL_SCAN; // strongest access point
        c.sta.sort_method = WIFI_CONNECT_AP_BY_SIGNAL;
        // With a password, never join an open network of the same name.
        c.sta.threshold.authmode = pass[0] ? WIFI_AUTH_WPA_PSK : WIFI_AUTH_OPEN;
        c.sta.sae_pwe_h2e = WPA3_SAE_PWE_BOTH;
        c.sta.pmf_cfg.capable = true;
        esp_err_t err = esp_wifi_set_config(WIFI_IF_STA, &c);
        if (err != ESP_OK) {
            ESP_LOGE(TAG, "configuring failed: %s", esp_err_to_name(err));
            s_config = NVS_ERROR;
        }
    } else if (s_config == NVS_ERROR) {
        ESP_LOGE(TAG, "the saved details can't be read");
    }
    mbedtls_platform_zeroize(&c, sizeof c);
    mbedtls_platform_zeroize(ssid, sizeof ssid);
    mbedtls_platform_zeroize(pass, sizeof pass);
    s_state = s_config == NVS_NONE ? SW_WIFI_UNCONFIGURED : SW_WIFI_CONNECTING;
}

/* Stops and restarts the driver, the one way to change the details from any
 * state. Events up to EV_STARTED belong to the old connection. */
static void restart_driver(void)
{
    trial_wifi(false);
    s_restarting = true;
    s_associated = false;
    s_backoff = 0;
    set_timer(T_JOIN, CONNECT_MS); // in case EV_STARTED never comes
    esp_wifi_stop();
    configure();
    esp_err_t err = esp_wifi_start();
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "starting failed: %s", esp_err_to_name(err));
    }
}

static void join(void)
{
    if (s_config == NVS_ERROR) {
        configure();
    }
    if (s_config != NVS_FOUND) {
        if (s_config == NVS_ERROR) {
            retry_later();
        }
        return;
    }
    esp_err_t err = esp_wifi_connect();
    if (err == ESP_OK) {
        set_timer(T_JOIN, CONNECT_MS);
    } else {
        ESP_LOGW(TAG, "joining failed: %s", esp_err_to_name(err));
        if (s_backoff >= 16) { // it isn't going to start working by itself
            restart_driver();
        } else {
            retry_later();
        }
    }
}

static void handle(const message *m)
{
    if (m->ev == EV_RECONFIGURE) {
        restart_driver();
        return;
    }
    if (m->ev == EV_STARTED) {
        s_restarting = false;
        s_timer = T_NONE;
        join();
        return;
    }
    if (s_restarting) {
        return;
    }
    switch (m->ev) {
    case EV_ASSOCIATED:
        s_associated = true;
        set_timer(T_IP, NO_IP_MS);
        break;
    case EV_DISCONNECTED:
        s_associated = false;
        trial_wifi(false);
        s_state = sw_wifi_failure(s_state, m->reason);
        ESP_LOGW(TAG, "disconnected: %s, reason %d", sw_wifi_state_name(s_state), m->reason);
        retry_later();
        break;
    case EV_GOT_IP:
        // It can arrive just after a disconnect, and must not stop the retries.
        if (!s_associated) {
            break;
        }
        s_state = SW_WIFI_CONNECTED;
        s_backoff = 0;
        s_timer = T_NONE;
        trial_wifi(true);
        break;
    case EV_LOST_IP:
        trial_wifi(false);
        if (s_state == SW_WIFI_CONNECTED) {
            s_state = SW_WIFI_CONNECTING;
            set_timer(T_IP, NO_IP_MS);
        }
        break;
    default:
        break;
    }
}

static void timed_out(void)
{
    timer t = s_timer;
    s_timer = T_NONE;
    if (t == T_RETRY) {
        join();
        return;
    }
    if (t == T_IP) {
        s_state = SW_WIFI_NO_IP;
        ESP_LOGW(TAG, "no IP address");
        // Leaving reports EV_DISCONNECTED, which retries.
        if (esp_wifi_disconnect() == ESP_OK) {
            set_timer(T_JOIN, CONNECT_MS);
            return;
        }
    }
    restart_driver(); // it has stopped reporting
}

static void task(void *arg)
{
    for (;;) {
        TickType_t wait = portMAX_DELAY;
        if (s_timer != T_NONE) {
            int64_t left = s_due_ms - now_ms();
            wait = left > 0 ? pdMS_TO_TICKS(left) + 1 : 0;
        }
        message m;
        if (xQueueReceive(s_queue, &m, wait)) {
            handle(&m);
        } else if (s_timer != T_NONE && now_ms() >= s_due_ms) {
            timed_out();
        }
    }
}

bool wifi_start(void)
{
    esp_log_level_set("wifi", ESP_LOG_WARN); // the driver is chatty
    QueueHandle_t queue = xQueueCreate(16, sizeof(message));
    s_netif = esp_netif_create_default_wifi_sta();
    wifi_init_config_t cfg = WIFI_INIT_CONFIG_DEFAULT();
    cfg.nvs_enable = 0; // the driver keeps no copy of the details in flash
    esp_err_t err = queue && s_netif ? esp_wifi_init(&cfg) : ESP_ERR_NO_MEM;
    if (err == ESP_OK) {
        err = esp_wifi_set_storage(WIFI_STORAGE_RAM);
    }
    if (err == ESP_OK) {
        err = esp_wifi_set_mode(WIFI_MODE_STA);
    }
    if (err == ESP_OK) {
        s_queue = queue; // before any event can arrive
        err = esp_event_handler_register(WIFI_EVENT, ESP_EVENT_ANY_ID, on_event, NULL);
    }
    if (err == ESP_OK) {
        err = esp_event_handler_register(IP_EVENT, ESP_EVENT_ANY_ID, on_event, NULL);
    }
    if (err == ESP_OK) {
        s_restarting = true;
        set_timer(T_JOIN, CONNECT_MS);
        configure();
        err = esp_wifi_start();
    }
    if (err == ESP_OK && xTaskCreate(task, "sw_wifi", 4096, NULL, 6, NULL) != pdPASS) {
        err = ESP_ERR_NO_MEM;
    }
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "Wi-Fi can't start: %s", esp_err_to_name(err));
    }
    return err == ESP_OK;
}

void wifi_reconfigure(void)
{
    if (s_queue) {
        post(EV_RECONFIGURE, 0);
    }
}

sw_wifi_state wifi_state(void)
{
    return s_state;
}

void wifi_ip(char out[16])
{
    esp_netif_ip_info_t ip;
    out[0] = 0;
    if (s_state == SW_WIFI_CONNECTED && s_netif && esp_netif_get_ip_info(s_netif, &ip) == ESP_OK) {
        snprintf(out, 16, IPSTR, IP2STR(&ip.ip));
    }
}

int wifi_rssi(void)
{
    int rssi = 0;
    return s_state == SW_WIFI_CONNECTED && esp_wifi_sta_get_rssi(&rssi) == ESP_OK ? rssi : 0;
}
