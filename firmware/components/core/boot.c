#include "sw_core.h"
#include <string.h>

const char *sw_upd_name(sw_upd u) {
    switch (u) {
    case SW_UPD_PENDING: return "pending";
    case SW_UPD_CONFIRMED: return "confirmed";
    case SW_UPD_ROLLED_BACK: return "rolled_back";
    case SW_UPD_FAILED: return "failed";
    default: return "none";
    }
}

static bool same(const char *a, const char *b) { return a && b && a[0] && strcmp(a, b) == 0; }

sw_boot_out sw_boot_decide(const sw_boot_in *in) {
    sw_boot_out o = {.upd = in->upd};
    /* A crash_go for another build is cleared too: left behind, it would let a
     * later update to that image skip its trial. */
    o.clear_go = in->go && in->go[0];
    if (same(in->go, in->self)) {
        o.mark_valid = in->pending_verify;
        o.switched = true;
        if (!same(in->upd_build, in->build)) o.upd = SW_UPD_ROLLED_BACK;
    } else if (in->pending_verify) {
        o.trial = true;
    } else if (in->upd == SW_UPD_PENDING) {
        bool running = in->upd_slot_matches && same(in->upd_build, in->build);
        o.upd = running ? SW_UPD_CONFIRMED : SW_UPD_ROLLED_BACK;
        o.clear_switched = running;
    }
    return o;
}

sw_img sw_read_img(sw_read_pending_fn read, void *ctx, unsigned tries) {
    for (unsigned i = 0; read && i < tries; i++) {
        bool pending;
        if (read(ctx, &pending)) return pending ? SW_IMG_PENDING : SW_IMG_NOT_PENDING;
    }
    return SW_IMG_UNKNOWN;
}

bool sw_crash_target_ok(bool other_valid, const char *other_build, const char *upd_build, sw_upd upd) {
    if (!other_valid || !other_build || !other_build[0]) return false;
    return !same(other_build, upd_build) || upd == SW_UPD_CONFIRMED;
}
