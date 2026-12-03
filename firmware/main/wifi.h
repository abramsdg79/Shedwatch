/* Wi-Fi station: joins the saved network, retrying forever. */
#pragma once
#include <stdbool.h>

#include "sw_core.h"

/* esp_netif and the default event loop must exist. */
bool wifi_start(void);
/* The saved details changed: reconnect at once. Any task; no-op before wifi_start(). */
void wifi_reconfigure(void);
sw_wifi_state wifi_state(void);
void wifi_ip(char out[16]); /* "" if not connected */
int wifi_rssi(void);        /* 0 if not connected */
