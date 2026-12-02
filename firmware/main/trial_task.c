#include "trial_task.h"

#include <stdlib.h>
#include <string.h>

#include "esp_log.h"
#include "esp_ota_ops.h"
#include "esp_system.h"
#include "esp_task_wdt.h"
#include "esp_timer.h"
#include "freertos/FreeRTOS.h"
#include "freertos/semphr.h"
#include "freertos/task.h"
#include "sdkconfig.h"

#include "nvs_store.h"
#include "ota.h"
#include "sw_core.h"

#define STABLE_MS 600000
#define INIT_FAILED_MS 60000
#define SAVE_RETRY_MS 10000

static const char *TAG = "sw_trial";
static StaticSemaphore_t s_lock_buf;
static SemaphoreHandle_t s_lock;
static sw_trial s_trial;
static sw_img s_at_boot;
static bool s_unsaved; // under s_lock
static volatile bool s_init_failed;
static StackType_t s_stack[4096];
static StaticTask_t s_task;

static uint64_t now_ms(void)
{
    return (uint64_t)esp_timer_get_time() / 1000;
}

static void lock(void)
{
    xSemaphoreTake(s_lock, portMAX_DELAY);
}

static void unlock(void)
{
    xSemaphoreGive(s_lock);
}

/* Only for an image known to be pending: the call doesn't check, and would
 * condemn a confirmed one. */
static void revert(void)
{
    ESP_LOGE(TAG, "not confirmed in time, going back");
    esp_err_t err = esp_ota_mark_app_invalid_rollback_and_reboot();
    ESP_LOGE(TAG, "rollback: %s, restarting", esp_err_to_name(err));
    esp_restart(); // still pending, so the bootloader rolls back
}

/* The result goes last: until it is saved, the next boot finishes this off. */
static bool save_confirmed(void)
{
    nvs_update u;
    if (!nvs_store_set_crash_switched(false)) {
        return false;
    }
    nvs_store_get_update(&u);
    if (strcmp(u.build, ota_build_id()) != 0 || u.slot != ota_running()->subtype) {
        strcpy(u.build, ota_build_id());
        u.slot = ota_running()->subtype;
        u.result = SW_UPD_CONFIRMED;
        return nvs_store_set_update(&u);
    }
    return nvs_store_set_update_result(SW_UPD_CONFIRMED);
}

/* Once marked valid the trial ends even if saving fails, or its deadline would
 * revert a confirmed image. Updates are refused until it is saved. */
static void confirm(void)
{
    esp_err_t err = esp_ota_mark_app_valid_cancel_rollback();
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "marking the image valid failed: %s", esp_err_to_name(err));
        return; // tried again until the deadline
    }
    bool saved = save_confirmed();
    ESP_LOGI(TAG, "update confirmed%s", saved ? "" : ", but not saved yet");
    lock();
    s_trial.trial = false;
    s_unsaved = !saved;
    unlock();
}

static void keep(void)
{
    ESP_LOGW(TAG, "this image isn't pending: the trial ends, nothing is recorded");
    trial_skip();
}

static void stable(void)
{
    sw_crash c = nvs_store_get_crash();
    uint8_t before = c.count;
    sw_crash_stable(&c);
    if (c.count != before) {
        nvs_store_set_crash_count(c.count);
    }
}

#if CONFIG_SW_TEST_IMAGE_CRASH_60S || CONFIG_SW_TEST_IMAGE_CRASH_AFTER_CONFIRM
static void test_crash(uint64_t now, bool on_trial)
{
#if CONFIG_SW_TEST_IMAGE_CRASH_60S
    if (now >= 60000) {
        abort();
    }
#else
    static uint64_t trial_seen; // 0 from boot once confirmed
    if (on_trial) {
        trial_seen = now;
    } else if (now - trial_seen >= 20000) {
        abort();
    }
#endif
}
#endif

static void task(void *arg)
{
    bool stable_done = false;
    uint64_t save_at = 0;
    // If this task hangs, a trial would never end: panic instead.
    esp_task_wdt_add(NULL);
    for (;;) {
        esp_task_wdt_reset();
        uint64_t now = now_ms();
        lock();
        sw_trial_action action = sw_trial_step(&s_trial, now);
        unlock();
        sw_trial_end end = SW_END_WAIT;
        if (action != SW_TRIAL_WAIT) {
            end = sw_trial_resolve(action, s_at_boot, ota_img());
        }
        if (end == SW_END_MARK_INVALID) {
            revert();
        } else if (end == SW_END_RESTART) {
            ESP_LOGE(TAG, "not confirmed in time, restarting");
            esp_restart();
        } else if (end == SW_END_KEEP) {
            keep();
        } else if (end == SW_END_CONFIRM) {
            confirm();
            save_at = now + SAVE_RETRY_MS;
        } else if (trial_unsaved() && now >= save_at) {
            save_at = now + SAVE_RETRY_MS;
            if (save_confirmed()) {
                lock();
                s_unsaved = false;
                unlock();
            }
        }
        if (s_init_failed && now >= INIT_FAILED_MS) {
            abort();
        }
        if (!stable_done && now >= STABLE_MS) {
            stable_done = true;
            stable();
        }
#if CONFIG_SW_TEST_IMAGE_CRASH_60S || CONFIG_SW_TEST_IMAGE_CRASH_AFTER_CONFIRM
        test_crash(now, trial_get().active);
#endif
        vTaskDelay(pdMS_TO_TICKS(500));
    }
}

void trial_start(sw_img at_boot)
{
    s_at_boot = at_boot;
    s_lock = xSemaphoreCreateMutexStatic(&s_lock_buf);
    s_trial = (sw_trial){.trial = at_boot != SW_IMG_NOT_PENDING, .start_ms = now_ms()};
    xTaskCreateStatic(task, "sw_trial", sizeof s_stack, NULL, 10, s_stack, &s_task);
}

void trial_skip(void)
{
    lock();
    s_trial.trial = false;
    unlock();
}

void trial_init_ok(void)
{
    lock();
    s_trial.init_ok = true;
    unlock();
}

void trial_init_failed(void)
{
    s_init_failed = true;
}

void trial_wifi(bool up)
{
    lock();
    sw_trial_wifi(&s_trial, now_ms(), up);
    unlock();
}

void trial_status_request(void)
{
    lock();
    sw_trial_status_request(&s_trial, now_ms());
    unlock();
}

void trial_dry_run_passed(void)
{
    lock();
    s_trial.dry_run_ok = true;
    unlock();
}

bool trial_unsaved(void)
{
    lock();
    bool unsaved = s_unsaved;
    unlock();
    return unsaved;
}

trial_info trial_get(void)
{
    lock();
    uint64_t used = now_ms() - s_trial.start_ms;
    trial_info i = {
        .active = s_trial.trial,
        .dry_run_ok = s_trial.dry_run_ok,
        .remaining_s = s_trial.trial && used < SW_TRIAL_DEADLINE_MS ? (SW_TRIAL_DEADLINE_MS - used) / 1000 : 0,
    };
    unlock();
    return i;
}
