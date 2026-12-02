#include <stdio.h>
#include <stdlib.h>

#include "esp_app_desc.h"
#include "esp_ota_ops.h"
#include "sdkconfig.h"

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
    case ESP_OTA_IMG_VALID:
        return "valid";
    case ESP_OTA_IMG_INVALID:
        return "invalid";
    case ESP_OTA_IMG_ABORTED:
        return "aborted";
    default: // UNDEFINED: flashed over USB
        return "undefined";
    }
}

void app_main(void)
{
    const esp_app_desc_t *app = esp_app_get_description();
    const esp_partition_t *slot = esp_ota_get_running_partition();

    printf("Shedwatch ESP32 %s\n", app->version);
    printf("build ");
    for (size_t i = 0; i < sizeof(app->app_elf_sha256); i++) {
        printf("%02x", app->app_elf_sha256[i]);
    }
    printf("\nslot %s, state %s\n", slot->label, ota_state_name(slot));

#if CONFIG_SW_TEST_IMAGE_CRASH_BOOT
    abort();
#endif
}
