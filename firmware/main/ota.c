#include "ota.h"

#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

#include "esp_app_desc.h"
#include "esp_app_format.h"
#include "esp_flash.h"
#include "esp_image_format.h"
#include "esp_log.h"
#include "esp_ota_ops.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "mbedtls/sha256.h"

#include "nvs_store.h"
#include "sw_core.h"
#include "trial_task.h"

#define DEADLINE_US (120 * 1000000LL)
#ifdef CONFIG_SECURE_SIGNED_APPS_RSA_SCHEME
#define V2 true // signed by build.py with RSA (V2), else ECDSA (V1)
#else
#define V2 false
#endif
#define HEAD_LEN (sizeof(esp_image_header_t) + sizeof(esp_image_segment_header_t) + sizeof(esp_app_desc_t))

static const char *TAG = "sw_ota";
static atomic_flag s_busy = ATOMIC_FLAG_INIT;
static uint8_t s_buf[4096];

static void hex32(const uint8_t in[32], char out[65])
{
    static const char digits[] = "0123456789abcdef";
    for (int i = 0; i < 32; i++) {
        out[2 * i] = digits[in[i] >> 4];
        out[2 * i + 1] = digits[in[i] & 15];
    }
    out[64] = 0;
}

const char *ota_build_id(void)
{
    static char id[65]; // first called from app_main, before other tasks
    if (id[0] == 0) {
        hex32(esp_app_get_description()->app_elf_sha256, id);
    }
    return id;
}

const esp_partition_t *ota_running(void)
{
    return esp_ota_get_running_partition();
}

static bool read_pending(void *ctx, bool *pending)
{
    esp_ota_img_states_t state;
    esp_err_t err = esp_ota_get_state_partition(ota_running(), &state);
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "reading this image's state failed: %s", esp_err_to_name(err));
        vTaskDelay(pdMS_TO_TICKS(20));
        return false;
    }
    *pending = state == ESP_OTA_IMG_PENDING_VERIFY;
    return true;
}

sw_img ota_img(void)
{
    return sw_read_img(read_pending, NULL, 5);
}

sw_img ota_img_at_boot(void)
{
    static bool known; // first called from app_main, before other tasks
    static sw_img img;
    if (!known) {
        img = ota_img();
        known = true;
    }
    return img;
}

/* How crash_go names an image. */
static void image_name(char out[CRASH_GO_LEN], const char *build, const esp_partition_t *slot)
{
    snprintf(out, CRASH_GO_LEN, "%s@%u", build, (unsigned)slot->subtype);
}

static const esp_partition_t *spare(void)
{
    const esp_partition_t *p = esp_ota_get_next_update_partition(NULL);
    return p && p != ota_running() && p->size >= OTA_SLOT_SIZE ? p : NULL;
}

bool ota_spare_ok(void)
{
    return spare() != NULL;
}

uint32_t ota_flash_bytes(void)
{
    uint32_t size = 0;
    return esp_flash_get_physical_size(NULL, &size) == ESP_OK ? size : 0;
}

uint32_t ota_log_bytes(void)
{
    const esp_partition_t *p = esp_partition_find_first(ESP_PARTITION_TYPE_DATA, ESP_PARTITION_SUBTYPE_ANY, "log");
    return p ? p->size : 0;
}

// --- boot ---

static bool abnormal(esp_reset_reason_t r)
{
    switch (r) {
    case ESP_RST_PANIC:
    case ESP_RST_INT_WDT:
    case ESP_RST_TASK_WDT:
    case ESP_RST_WDT:
        return true;
    default:
        return false;
    }
}

/* crash_go is saved before the switch and crash_sw after it, so a power cut
 * between any two steps leaves this image running with its one switch unused,
 * or the other one, which finishes the job in ota_boot(). */
static void crash_fallback(void)
{
    const esp_partition_t *other = spare();
    esp_ota_img_states_t state;
    esp_app_desc_t desc;
    char build[65], image[CRASH_GO_LEN];
    nvs_update u;
    if (!other || esp_ota_get_partition_description(other, &desc) != ESP_OK) {
        ESP_LOGE(TAG, "crash loop, and no other image");
        return;
    }
    bool valid = esp_ota_get_state_partition(other, &state) == ESP_OK && state == ESP_OTA_IMG_VALID;
    hex32(desc.app_elf_sha256, build);
    image_name(image, build, other);
    nvs_store_get_update(&u);
    if (!sw_crash_target_ok(valid, build, u.build, u.result) || !nvs_store_set_crash_go(image)) {
        ESP_LOGE(TAG, "crash loop, but the other image isn't known to be good");
        return;
    }
    esp_err_t err = esp_ota_set_boot_partition(other); // checks the image and its signature
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "crash loop, but the other image is unusable: %s", esp_err_to_name(err));
        nvs_store_clear_crash_go();
        return;
    }
    nvs_store_set_crash_switched(true);
    ESP_LOGE(TAG, "crash loop, switching to %s", other->label);
    esp_restart();
}

void ota_boot(esp_reset_reason_t reason)
{
    char go[CRASH_GO_LEN], self[CRASH_GO_LEN];
    nvs_update u;
    nvs_result go_read = nvs_store_get_crash_go(go);
    image_name(self, ota_build_id(), ota_running());
    nvs_store_get_update(&u);
    sw_boot_in in = {
        .pending_verify = ota_img_at_boot() != SW_IMG_NOT_PENDING,
        .build = ota_build_id(),
        .self = self,
        .go = go,
        .upd_build = u.build,
        .upd_slot_matches = u.slot == ota_running()->subtype,
        .upd = u.result,
    };
    sw_boot_out out = sw_boot_decide(&in);

    if (out.mark_valid) {
        esp_err_t err = esp_ota_mark_app_valid_cancel_rollback();
        if (err != ESP_OK) {
            // Stay on trial: going back is no worse than before the switch.
            ESP_LOGE(TAG, "keeping this image failed: %s", esp_err_to_name(err));
            return;
        }
        trial_skip();
    }
    sw_crash crash = nvs_store_get_crash();
    bool switched = out.switched || (crash.switched && !out.clear_switched);
    bool saved = true;
    if (switched != crash.switched) {
        saved = nvs_store_set_crash_switched(switched);
        crash.switched = switched;
    }
    if (out.upd != u.result && saved) {
        saved = nvs_store_set_update_result(out.upd);
    }
    // Kept if either wasn't saved, so that the next boot tries again. A new
    // update clears it first, or is refused.
    if (saved && (out.clear_go || go_read != NVS_NONE)) {
        nvs_store_clear_crash_go();
    }

    uint8_t count = crash.count;
    bool go_now = sw_crash_boot(&crash, abnormal(reason));
    if (crash.count != count) {
        nvs_store_set_crash_count(crash.count);
    }
    if (go_now) {
        crash_fallback();
    }
}

// --- updates ---

static ota_result fail(int status, const char *error)
{
    return (ota_result){.status = status, .error = error};
}

static bool project_ok(const esp_app_desc_t *d)
{
    const esp_app_desc_t *me = esp_app_get_description();
    return d->magic_word == ESP_APP_DESC_MAGIC_WORD &&
           memcmp(d->project_name, me->project_name, sizeof d->project_name) == 0;
}

/* Cheap checks on the first block, so that an obviously wrong file doesn't cost
 * the fallback image. The real verification is esp_ota_end(). */
static bool head_ok(const uint8_t *buf, size_t len, char build[65])
{
    esp_image_header_t h;
    esp_app_desc_t d;
    if (len < HEAD_LEN) {
        return false;
    }
    memcpy(&h, buf, sizeof h);
    memcpy(&d, buf + sizeof h + sizeof(esp_image_segment_header_t), sizeof d);
    hex32(d.app_elf_sha256, build);
    return h.magic == ESP_IMAGE_HEADER_MAGIC && h.chip_id == CONFIG_IDF_FIRMWARE_CHIP_ID && project_ok(&d);
}

/* The image must be exactly the body. Flash past a short body can hold the
 * rest of an older copy, so a truncated image might otherwise verify. image_len
 * ends after the appended hash: no signature, and no padding before one. */
static bool length_ok(const esp_partition_t *p, uint32_t len, uint32_t *image_len)
{
    const esp_partition_pos_t pos = {.offset = p->address, .size = p->size};
    esp_image_metadata_t m;
    if (esp_image_get_metadata(&pos, &m) != ESP_OK || sw_signed_len(m.image_len, V2) != len) {
        return false;
    }
    *image_len = m.image_len;
    return true;
}

/* After a failed verification: is the image itself intact? */
static bool intact(const esp_partition_t *p, uint32_t image_len)
{
    const uint32_t hashed = image_len - 32;
    uint8_t want[32], got[32];
    mbedtls_sha256_context sha;
    mbedtls_sha256_init(&sha);
    bool ok = mbedtls_sha256_starts(&sha, 0) == 0 && esp_partition_read(p, hashed, want, 32) == ESP_OK;
    for (uint32_t at = 0; ok && at < hashed;) {
        uint32_t n = hashed - at < sizeof s_buf ? hashed - at : sizeof s_buf;
        ok = esp_partition_read(p, at, s_buf, n) == ESP_OK && mbedtls_sha256_update(&sha, s_buf, n) == 0;
        at += n;
    }
    ok = ok && mbedtls_sha256_finish(&sha, got) == 0 && memcmp(want, got, 32) == 0;
    mbedtls_sha256_free(&sha);
    return ok;
}

/* Fills the buffer with as much as is left, up to its size. */
static bool fill(ota_read_fn read, void *ctx, size_t n, int64_t deadline)
{
    for (size_t have = 0; have < n;) {
        if (esp_timer_get_time() >= deadline) {
            return false;
        }
        int got = read(ctx, s_buf + have, n - have);
        if (got <= 0 || (size_t)got > n - have) {
            return false;
        }
        have += (size_t)got;
    }
    return true;
}

static ota_result activate(const esp_partition_t *slot, uint32_t len, const char *build, esp_ota_handle_t handle)
{
    uint32_t image_len;
    if (!length_ok(slot, len, &image_len)) {
        esp_ota_abort(handle);
        return fail(422, "bad_image");
    }
    vTaskDelay(1); // each verification is about a second of solid work
    esp_err_t err = esp_ota_end(handle);
    vTaskDelay(1);
    if (err == ESP_ERR_OTA_VALIDATE_FAILED) {
        return fail(422, intact(slot, image_len) ? "bad_signature" : "bad_image");
    }
    if (err != ESP_OK) {
        return fail(500, "internal");
    }

    esp_app_desc_t desc;
    char flashed[65];
    if (esp_ota_get_partition_description(slot, &desc) != ESP_OK || !project_ok(&desc)) {
        return fail(422, "bad_image");
    }
    hex32(desc.app_elf_sha256, flashed);
    if (strcmp(flashed, build) != 0) {
        return fail(500, "internal");
    }
    // Saved before the switch; see sw_boot_decide() for a power cut in between.
    if (!nvs_store_set_update_result(SW_UPD_PENDING)) {
        return fail(500, "internal");
    }
    err = esp_ota_set_boot_partition(slot);
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "switching to the update failed: %s", esp_err_to_name(err));
        nvs_store_set_update_result(SW_UPD_FAILED);
        return fail(500, "internal");
    }
    ota_result r = {.status = 200};
    strcpy(r.build, build);
    return r;
}

static ota_result receive(ota_read_fn read, void *ctx, uint32_t len, const char *body_sha, bool dry_run)
{
    const int64_t deadline = esp_timer_get_time() + DEADLINE_US;
    const esp_partition_t *slot = spare();
    if (!dry_run) {
        if (trial_get().active) {
            return fail(409, "on_trial");
        }
        // A stale crash_go could let this update skip its trial, and an unsaved
        // confirmation would overwrite its record.
        char go[CRASH_GO_LEN];
        if (trial_unsaved() || (nvs_store_get_crash_go(go) != NVS_NONE && !nvs_store_clear_crash_go())) {
            return fail(409, "busy");
        }
        if (!slot) {
            return fail(500, "internal");
        }
    }
    if (len > OTA_SLOT_SIZE) {
        return fail(413, "too_large");
    }
    if (!dry_run && len < sw_signed_len(HEAD_LEN + 32, V2)) {
        return fail(422, "bad_image");
    }

    ota_result r = {0};
    esp_ota_handle_t handle = 0;
    bool open = false;
    char build[65] = "";
    uint8_t digest[32];
    char hex[65];
    mbedtls_sha256_context sha;
    mbedtls_sha256_init(&sha);
    if (mbedtls_sha256_starts(&sha, 0) != 0) {
        r = fail(500, "internal");
        goto out;
    }
    for (uint32_t at = 0; at < len;) {
        uint32_t n = len - at < sizeof s_buf ? len - at : sizeof s_buf;
        if (!fill(read, ctx, n, deadline)) {
            r = fail(400, "bad_request");
            goto out;
        }
        if (mbedtls_sha256_update(&sha, s_buf, n) != 0) {
            r = fail(500, "internal");
            goto out;
        }
        if (!dry_run) {
            if (at == 0) {
                if (!head_ok(s_buf, n, build)) {
                    r = fail(422, "bad_image");
                    goto out;
                }
                // Recorded as failed until proven otherwise, before any erase.
                nvs_update u = {.slot = slot->subtype, .result = SW_UPD_FAILED};
                strcpy(u.build, build);
                if (!nvs_store_set_update(&u) ||
                    esp_ota_begin(slot, OTA_WITH_SEQUENTIAL_WRITES, &handle) != ESP_OK) {
                    r = fail(500, "internal");
                    goto out;
                }
                open = true;
            }
            esp_err_t err = esp_ota_write(handle, s_buf, n);
            if (err != ESP_OK) {
                ESP_LOGE(TAG, "write failed: %s", esp_err_to_name(err));
                r = fail(500, "internal");
                goto out;
            }
        }
        at += n;
    }
    if (mbedtls_sha256_finish(&sha, digest) != 0) {
        r = fail(500, "internal");
        goto out;
    }
    hex32(digest, hex);
    if (!sw_hex_eq_ct(hex, body_sha, 64)) {
        r = fail(422, "bad_hash");
        goto out;
    }
    if (dry_run) {
        if (len == OTA_SLOT_SIZE) {
            trial_dry_run_passed();
        }
        r.status = 200;
        goto out;
    }
    open = false; // activate() finishes it either way
    r = activate(slot, len, build, handle);

out:
    if (open) {
        esp_ota_abort(handle);
    }
    mbedtls_sha256_free(&sha);
    return r;
}

ota_result ota_receive(ota_read_fn read, void *ctx, uint32_t len, const char *body_sha, bool dry_run)
{
    if (atomic_flag_test_and_set(&s_busy)) {
        return fail(409, "busy");
    }
    ota_result r = receive(read, ctx, len, body_sha, dry_run);
    if (dry_run || r.status != 200) { // after a success the device restarts
        atomic_flag_clear(&s_busy);
    }
    return r;
}
