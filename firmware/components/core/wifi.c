#include "sw_core.h"
#include <string.h>

bool sw_wifi_valid(const char *ssid, size_t ssid_len, const char *pass, size_t pass_len) {
    if (!ssid || ssid_len < 1 || ssid_len > 32) return false;
    if (pass_len != 0 && (!pass || pass_len < 8 || pass_len > 63)) return false;
    if (memchr(ssid, 0, ssid_len)) return false;
    if (pass_len && memchr(pass, 0, pass_len)) return false;
    return true;
}
