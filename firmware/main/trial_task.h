/* The update trial, and the checks that run every 500 ms. Safe to call from any task. */
#pragma once
#include <stdbool.h>
#include <stdint.h>

#include "sw_core.h"

/* Called before anything that could hang, so that a trial always ends.
 * An image whose state is unknown goes on trial. */
void trial_start(sw_img at_boot);
/* No trial: the crash fallback chose this image and it has been marked valid, or
 * it turned out not to be pending. */
void trial_skip(void);
/* NVS, the HTTP server and the spare slot are ready. */
void trial_init_ok(void);
/* Wi-Fi or HTTP can't start. Panics after 60 s, leaving time to read the console:
 * a trial rolls back, and a confirmed image counts towards the crash fallback. */
void trial_init_failed(void);

void trial_wifi(bool up);
void trial_status_request(void); /* an authenticated /status */
void trial_dry_run_passed(void); /* of a slot-sized body */

/* Confirmed, but that couldn't be saved yet; it is retried. */
bool trial_unsaved(void);

typedef struct {
    bool active, dry_run_ok;
    uint32_t remaining_s;
} trial_info;
trial_info trial_get(void);
