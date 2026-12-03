#include "sw_core.h"

#define V1_SIGNATURE 68u
#define SECTOR 4096u

uint32_t sw_signed_len(uint32_t image_len, bool v2) {
    uint64_t len = image_len;
    if (v2) len = (len + SECTOR - 1) / SECTOR * SECTOR + SECTOR;
    else len += V1_SIGNATURE;
    return len <= UINT32_MAX ? (uint32_t)len : 0;
}
