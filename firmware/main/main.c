#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>

#include "bootloader_random.h"
#include "esp_app_desc.h"
#include "esp_event.h"
#include "esp_log.h"
#include "esp_netif.h"
#include "esp_ota_ops.h"
#include "esp_random.h"
#include "esp_system.h"
#include "mbedtls/platform_util.h"
#include "sdkconfig.h"

#include "console.h"
#include "http_api.h"
#include "nvs_store.h"
#include "ota.h"
#include "trial_task.h"
#include "wifi.h"

static const char *TAG = "sw_main";

static const char *ota_state_name(const esp_partition_t *slot)
{
    esp_ota_img_states_t state;
    if (esp_ota_get_state_partition(slot, &state) != ESP_OK) {
        return "unknown";
    }
    switch (state) {
    case ESP_OTA_IMG_NEW:
        return "new";
    case ESP_OTA_IMG_PENDING_VERIFY:
        return "pending_verify";
    case ESP_OTA_IMG_VALID: // including an image flashed over USB
        return "valid";
    case ESP_OTA_IMG_INVALID:
        return "invalid";
    case ESP_OTA_IMG_ABORTED:
        return "aborted";
    default:
        return "undefined";
    }
}

/* Errors are returned, not aborted on: the console must keep working. */
static bool start_network(void)
{
    esp_err_t err = esp_netif_init();
    if (err == ESP_OK) {
        err = esp_event_loop_create_default();
    }
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "network can't start: %s", esp_err_to_name(err));
        return false;
    }
    // With the radio off, esp_random() alone isn't random enough.
    uint8_t nonce_key[32];
    bootloader_random_enable();
    esp_fill_random(nonce_key, sizeof nonce_key);
    bootloader_random_disable();

    bool ok = true;
#if !CONFIG_SW_TEST_IMAGE_NO_WIFI
    ok = wifi_start();
#endif
#if !CONFIG_SW_TEST_IMAGE_NO_API
    ok = ok && http_api_start(nonce_key);
#endif
    mbedtls_platform_zeroize(nonce_key, sizeof nonce_key);
    return ok;
}

void app_main(void)
{
    // Before any early return or crash: an image that never calls this has its
    // panics reported as software resets.
    esp_reset_reason_t reason = esp_reset_reason();

    printf("Shedwatch ESP32 %s\n", esp_app_get_description()->version);
    printf("build %s\n", ota_build_id());
    printf("slot %s, state %s\n", ota_running()->label, ota_state_name(ota_running()));

#if CONFIG_SW_TEST_IMAGE_CRASH_BOOT
    volatile bool crash = true; // or the rest, with the public key, isn't linked
    if (crash) {
        abort();
    }
#endif

    trial_start(ota_pending_verify());
    bool nvs_ok = nvs_store_init();
    if (nvs_ok) {
        ota_boot(reason);
    }
    console_start();
    if (!nvs_ok) {
        return; // the console reports it; a trial reverts at its deadline
    }
    if (!start_network()) {
        trial_init_failed();
        return;
    }
#if !CONFIG_SW_TEST_IMAGE_NO_API
    if (ota_spare_ok()) {
        trial_init_ok();
    }
#endif
}
