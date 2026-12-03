# Faulty test images

Firmware that is wrong on purpose, for proving on a real board that a bad update recovers by itself. Never use it otherwise.

```
./build.sh --test-image NAME            # Linux, macOS
.\build.ps1 --test-image NAME           # Windows
```

This writes `dist-<name>/shedwatch-esp32.bin`, signed with your key like normal firmware. Upload it to a device running confirmed, normal firmware.

| Name | Fault | Expected |
|---|---|---|
| `CRASH_BOOT` | crashes at boot | old firmware back within seconds |
| `NO_WIFI` | never joins Wi-Fi | old firmware back after 10 minutes |
| `NO_API` | joins Wi-Fi, serves nothing | old firmware back after 10 minutes |
| `BROKEN_UPLOAD` | `/firmware` always answers 500, so the dry run fails | old firmware back after 10 minutes |
| `CRASH_60S` | crashes 60 s after boot | old firmware back after a minute |
| `CRASH_AFTER_CONFIRM` | works through its trial, then crashes 20 s after it is confirmed and 20 s after every boot | after 5 crashes, the previous slot; the last update shows `rolled_back` |

`CRASH_AFTER_CONFIRM` has to be confirmed first: 3 minutes of Wi-Fi, a dry run and an authenticated status request, which Shedwatch makes by itself.

The sources are in `main/`, guarded by `CONFIG_SW_TEST_IMAGE_*`.
