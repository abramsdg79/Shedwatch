/* Saved settings and state: NVS namespace "sw". Keys are only ever added, so
 * that older firmware always still works. Nothing here erases the partition.
 * Every getter returns an empty value, and every setter false, if NVS failed. */
#pragma once
#include <stdbool.h>
#include <stdint.h>

#include "sw_core.h"

bool nvs_store_init(void);
bool nvs_store_ok(void);

bool nvs_store_get_wifi(char ssid[33], char pass[64]); /* false if not configured */
bool nvs_store_set_wifi(const char *ssid, const char *pass);
bool nvs_store_get_key(uint8_t key[32]); /* the decoded token; false if none */
bool nvs_store_set_token(const char *token);

typedef struct {
    char build[65]; /* last attempted update, or "" */
    uint8_t slot;   /* partition subtype it was written to */
    sw_upd result;
} nvs_update;
void nvs_store_get_update(nvs_update *);
bool nvs_store_set_update(const nvs_update *);
bool nvs_store_set_update_result(sw_upd);

sw_crash nvs_store_get_crash(void);
bool nvs_store_set_crash_count(uint8_t);
bool nvs_store_set_crash_switched(bool);

void nvs_store_get_crash_go(char build[65]);
bool nvs_store_set_crash_go(const char *build); /* "" erases it */
