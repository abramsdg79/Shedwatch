/* The running image, boot decisions, and receiving updates. */
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "esp_partition.h"
#include "esp_system.h"

#include "sw_core.h"

#define OTA_SLOT_SIZE 0x180000u

const char *ota_build_id(void); /* 64 hex: the app's ELF SHA-256 */
const esp_partition_t *ota_running(void);
sw_img ota_img(void);         /* read now; waits 20 ms after each failure */
sw_img ota_img_at_boot(void); /* settled by the first call */
bool ota_spare_ok(void); /* there is another slot to update into */
uint32_t ota_flash_bytes(void); /* the chip's detected size, not the configured one; 0 if unknown */
uint32_t ota_log_bytes(void);   /* size of the "log" partition, 0 if missing */

/* Once NVS is open: crash fallback, then the result of the last update. May
 * switch slots and restart. */
void ota_boot(esp_reset_reason_t reason);

/* Returns bytes read (at most len), or <= 0 if the body ended, stalled or ran
 * out of time. */
typedef int (*ota_read_fn)(void *ctx, uint8_t *buf, size_t len);

typedef struct {
    int status;        /* HTTP status; on 200 of a real update, restart */
    const char *error; /* wire error code, or NULL */
    char build[65];    /* on 200 of a real update */
} ota_result;

/* The request must already be authenticated. body_sha is 64 lowercase hex. */
ota_result ota_receive(ota_read_fn read, void *ctx, uint32_t len, const char *body_sha, bool dry_run);
