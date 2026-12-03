# Faulty test images

Firmware that is wrong on purpose, for proving on a real board that a bad update recovers by itself. Never use it otherwise.

```
./build.sh --test-image NAME            # Linux, macOS
.\build.ps1 --test-image NAME           # Windows
```

Add `--chip esp32s3` for the ESP32-S3. This writes `dist-<name>/shedwatch-esp32.bin` (`dist-esp32s3-<name>/` for the S3), signed with your key for that chip like normal firmware. Upload it to a device of that chip running confirmed, normal firmware.

| Name | Fault | Expected |
|---|---|---|
| `CRASH_BOOT` | crashes at boot | old firmware back within seconds |
| `NO_WIFI` | never joins Wi-Fi | old firmware back after 10 minutes |
| `NO_API` | joins Wi-Fi, serves nothing | old firmware back after 10 minutes |
| `BROKEN_UPLOAD` | `/firmware` always answers 500, so the dry run fails | old firmware back after 10 minutes |
| `CRASH_60S` | crashes 60 s after boot | old firmware back after a minute |
| `CRASH_AFTER_CONFIRM` | works through its trial, then crashes 20 s after it is confirmed and 20 s after every boot | after 5 crashes, the previous slot; the last update shows `rolled_back` |

`CRASH_AFTER_CONFIRM` has to be confirmed first: 3 minutes of Wi-Fi, a dry run and an authenticated status request, which Shedwatch makes by itself.

All six were run on a real ESP32-S3 (16 MB layout) and went back as expected; for `CRASH_AFTER_CONFIRM` the result was seen, not each of the five crashes. On the classic board they were run with the first version of the platform.

The sources are in `main/`, guarded by `CONFIG_SW_TEST_IMAGE_*`.
