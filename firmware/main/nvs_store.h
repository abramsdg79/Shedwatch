/* Saved settings and state: NVS namespace "sw". Keys are only ever added, so
 * that older firmware always still works. Nothing here erases the partition.
 * Every getter returns an empty value, and every setter false, if NVS failed. */
#pragma once
#include <stdbool.h>
#include <stdint.h>

#include "sw_core.h"

bool nvs_store_init(void);
bool nvs_store_ok(void);

/* NVS_NONE only when it isn't there; anything unreadable or corrupt is an error. */
typedef enum { NVS_FOUND, NVS_NONE, NVS_ERROR } nvs_result;

nvs_result nvs_store_get_wifi(char ssid[33], char pass[64]);
bool nvs_store_set_wifi(const char *ssid, const char *pass);
nvs_result nvs_store_get_key(uint8_t key[32]); /* the decoded token */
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

/* The image the crash fallback switched to, so that it skips the update trial. */
#define CRASH_GO_LEN 72
nvs_result nvs_store_get_crash_go(char image[CRASH_GO_LEN]); /* "" unless found */
bool nvs_store_set_crash_go(const char *image);
/* True only once it is certainly gone. */
bool nvs_store_clear_crash_go(void);
