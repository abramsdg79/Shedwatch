#include "sw_core.h"
#include <string.h>

bool sw_wifi_valid(const char *ssid, size_t ssid_len, const char *pass, size_t pass_len) {
    if (!ssid || ssid_len < 1 || ssid_len > 32) return false;
    if (pass_len != 0 && (!pass || pass_len < 8 || pass_len > 63)) return false;
    if (memchr(ssid, 0, ssid_len)) return false;
    if (pass_len && memchr(pass, 0, pass_len)) return false;
    return true;
}

const char *sw_wifi_state_name(sw_wifi_state s) {
    switch (s) {
    case SW_WIFI_CONNECTING: return "connecting";
    case SW_WIFI_CONNECTED: return "connected";
    case SW_WIFI_AUTH_FAILED: return "auth_failed";
    case SW_WIFI_NOT_FOUND: return "not_found";
    case SW_WIFI_NO_IP: return "no_ip";
    default: return "unconfigured";
    }
}

/* Reasons are wifi_err_reason_t values; main/wifi.c asserts that they match. */
sw_wifi_state sw_wifi_failure(sw_wifi_state now, int reason) {
    switch (reason) {
    case 2:   /* AUTH_EXPIRE */
    case 14:  /* MIC_FAILURE */
    case 15:  /* 4WAY_HANDSHAKE_TIMEOUT */
    case 23:  /* 802_1X_AUTH_FAILED */
    case 202: /* AUTH_FAIL */
    case 204: /* HANDSHAKE_TIMEOUT */
    case 210: /* NO_AP_FOUND_W_COMPATIBLE_SECURITY */
    case 211: /* NO_AP_FOUND_IN_AUTHMODE_THRESHOLD */
        return SW_WIFI_AUTH_FAILED;
    case 201: /* NO_AP_FOUND */
    case 212: /* NO_AP_FOUND_IN_RSSI_THRESHOLD */
        return SW_WIFI_NOT_FOUND;
    default:
        return now == SW_WIFI_AUTH_FAILED || now == SW_WIFI_NOT_FOUND || now == SW_WIFI_NO_IP ? now : SW_WIFI_CONNECTING;
    }
}

uint32_t sw_wifi_backoff_s(uint32_t previous) {
    if (previous == 0) return 1;
    return previous >= 16 ? 30 : previous * 2;
}
