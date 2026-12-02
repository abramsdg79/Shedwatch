#include "sw_core.h"

bool sw_crash_boot(sw_crash *c, bool abnormal) {
    if (!c) return false;
    if (!abnormal) {
        c->count = 0;
        return false;
    }
    if (c->count < UINT8_MAX) c->count++;
    if (c->count >= SW_CRASH_LIMIT && !c->switched) {
        c->switched = true;
        c->count = 0;
        return true;
    }
    return false;
}

void sw_crash_stable(sw_crash *c) {
    if (c) c->count = 0;
}
