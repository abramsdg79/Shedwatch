#include "sw_core.h"

static uint64_t since(uint64_t now, uint64_t then) { return now >= then ? now - then : 0; }

static bool wifi_stable(const sw_trial *t, uint64_t now_ms) {
    return t->wifi && now_ms >= t->wifi_since_ms && now_ms - t->wifi_since_ms >= SW_TRIAL_WIFI_MS;
}

void sw_trial_wifi(sw_trial *t, uint64_t now_ms, bool up) {
    if (!t) return;
    if (up && !t->wifi) {
        t->wifi = true;
        t->wifi_since_ms = now_ms;
    } else if (!up) {
        t->wifi = false;
        t->status_ok = false;
    }
}

void sw_trial_status_request(sw_trial *t, uint64_t now_ms) {
    if (t && t->trial && wifi_stable(t, now_ms)) t->status_ok = true;
}

sw_trial_action sw_trial_step(sw_trial *t, uint64_t now_ms) {
    if (!t || !t->trial) return SW_TRIAL_WAIT;
    if (since(now_ms, t->start_ms) >= SW_TRIAL_DEADLINE_MS) return SW_TRIAL_REVERT;
    if (t->dry_run_ok && t->status_ok && t->init_ok && wifi_stable(t, now_ms)) return SW_TRIAL_CONFIRM;
    return SW_TRIAL_WAIT;
}

sw_trial_end sw_trial_resolve(sw_trial_action action, sw_img at_boot, sw_img now) {
    switch (action) {
    case SW_TRIAL_CONFIRM:
        if (now == SW_IMG_PENDING) return SW_END_CONFIRM;
        if (now == SW_IMG_UNKNOWN) return SW_END_WAIT; /* until the deadline */
        return at_boot == SW_IMG_PENDING ? SW_END_CONFIRM : SW_END_KEEP; /* marked valid by an earlier try */
    case SW_TRIAL_REVERT:
        if (now == SW_IMG_PENDING) return SW_END_MARK_INVALID;
        return now == SW_IMG_UNKNOWN ? SW_END_RESTART : SW_END_KEEP;
    default:
        return SW_END_WAIT;
    }
}
