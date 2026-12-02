#include "sw_core.h"

enum { COLLECT = 0, SKIP = 1 }; /* SKIP: ignore everything up to the next newline */
#define PREFIX "@SW "
#define PREFIX_LEN 4
#define BUF_CAP (SW_LINE_MAX + 1) /* one spare byte so a trailing CR on a full frame fits */

void sw_line_init(sw_line *l) {
    if (!l) return;
    l->len = 0;
    l->state = COLLECT;
}

sw_line_event sw_line_feed(sw_line *l, uint8_t byte, const char **payload, size_t *len) {
    if (!l) return SW_LINE_NONE;
    if (byte == '\n') {
        sw_line_event ev = SW_LINE_NONE;
        if (l->state == COLLECT && l->len >= PREFIX_LEN) {
            size_t n = l->len;
            if (n > PREFIX_LEN && l->buf[n - 1] == '\r') n--;
            if (n > SW_LINE_MAX) {
                ev = SW_LINE_OVERLONG;
            } else {
                l->buf[n] = 0;
                if (payload) *payload = l->buf + PREFIX_LEN;
                if (len) *len = n - PREFIX_LEN;
                ev = SW_LINE_FRAME;
            }
        }
        l->len = 0;
        l->state = COLLECT;
        return ev;
    }
    if (l->state == SKIP) return SW_LINE_NONE;
    if (byte == 0 || (l->len < PREFIX_LEN && (char)byte != PREFIX[l->len])) {
        l->state = SKIP; /* noise, or a frame that cannot hold a NUL */
        return SW_LINE_NONE;
    }
    if (l->len == BUF_CAP) { /* 514th byte: certainly overlong, even without its CR */
        l->state = SKIP;
        return SW_LINE_OVERLONG;
    }
    l->buf[l->len++] = (char)byte;
    return SW_LINE_NONE;
}
