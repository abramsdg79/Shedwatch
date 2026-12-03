# ESP32 devices

Small ESP32 boards (the classic ESP32 and the ESP32-S3) that join your Wi-Fi and are managed from Shedwatch. **So far this is only the platform:** you flash a board over USB once, add it in Shedwatch, and update its firmware from there. It doesn't read an inverter yet.

Shedwatch connects to the device. The device never connects to Shedwatch or to the internet.

- [What has been tested](#what-has-been-tested)
- [What you need](#what-you-need)
- [Get the firmware](#get-the-firmware): [a release](#a-release) or [build it yourself](#build-it-yourself)
- [Flash and set up a board](#flash-and-set-up-a-board)
- [Add it in Shedwatch](#add-it-in-shedwatch)
- [Update the firmware](#update-the-firmware)
- [When something goes wrong](#when-something-goes-wrong)
- [Known issues](#known-issues)
- [Signing keys](#signing-keys)
- [Security limits](#security-limits)
- [Licences](#licences)

## What has been tested

Two boards, both set up from Windows on a real Wi-Fi network and updated from Shedwatch. An *emulator* below means QEMU, not a board.

**ESP32-S3** (rev 0.2, 16 MB quad flash, 8 MB PSRAM, CH343 USB), with this version of the firmware:
- **USB:** flashing, and flashing again over a different layout (see [Storage layouts](#storage-layouts)). All three layouts booted and could read and write the start and end of the log area. The `16mb` and `4mb` layouts were also updated over Wi-Fi; `8mb` was only booted and flashed.
- **Layout change:** `16mb` to `4mb` and back, with the real flash tool (its prompt answered by a script). Wi-Fi settings and token were kept.
- **Updates:** updating and going back to the first version, on `16mb`. On `4mb` one update was confirmed.
- **Broken firmware:** all six test images (see [firmware/test_images](../firmware/test_images/README.md)) went back to the old firmware by themselves on `16mb`. `crash_after_confirm` is counted as five crashes, but only the result was seen, not each crash. On `4mb`, `CRASH_BOOT` went back.
- **Refusals:** images signed with another key, unsigned, built for the classic chip, truncated or altered, on `16mb` and on `4mb`.
- **Interruptions:** the power cut during an upload and during the trial. The Wi-Fi switched off for about 2.5 minutes: the board joined again by itself, without restarting.
- **Checks:** the `device_check` script, 13 of 13 passed.
- **Shedwatch:** adding the board, updating it both ways, and through Shedwatch these refusals and failures: an image with the wrong key (the device refused it), the classic image (Shedwatch refused it, 409), and the `CRASH_BOOT` rollback. It used a Windows test build of the server (a small launcher around the library, not the normal program, and not in Docker or on Linux). The browser pages were looked at at two widths.

**Classic ESP32** (ESP32-D0WD-V3 revision 3.1, 4 MB, CP210x USB), with the firmware of the first version of this platform, before the S3 and layouts were added (everything in this list, except the next paragraph, is from then):
- **USB:** flashing, and Wi-Fi settings and token kept over a reflash.
- **Updates:** updating, going back to an older version, and restarting Shedwatch in the middle of an update.
- **Broken firmware:** images that crash at start or after a minute, never join the Wi-Fi, don't serve the API or can't take another update. Each went back to the old firmware by itself; the crash at start was the first update after a USB flash. Firmware that started crashing after its trial went back to the other slot.
- **Refusals:** images signed with another key, truncated or altered (also with a repaired checksum), wrong tokens, and replayed requests and replies.
- **Interruptions:** an upload cut off, and the power cut during an upload and during the trial.
- **Wi-Fi:** a wrong password, a network that doesn't exist, and the Wi-Fi switched off and on again (about a minute or less).

**Classic ESP32, `8mb` and `16mb` layouts:** only in an emulator. There, one app (a modified test build) booted, updated, rolled back and wrote the start and end of the log area on all layouts. No classic board with 8 or 16 MB was flashed. The `4mb` layout on the classic is the same as before.

**Classic ESP32 with this version** (the same board, from Windows, with the real tool):
- **USB:** the S3 bundle was refused, the `8mb` layout was refused on the 4 MB flash, and the classic bundle was refused on the S3; nothing was written in each case. It was flashed twice, the second time with `--layout 4mb`: the layout, Wi-Fi settings and token were kept, and `info` was correct.
- **Wi-Fi:** `device_check` passed 13 of 13 (two connect timeouts were retried). It updated to the previous build of this version and back, each confirmed by itself, and `CRASH_BOOT` rolled back. The earlier update from git 0a22fd2 also confirmed, with status `esp32`, 4 MB and a 917504-byte log. The device refused S3 images (`bad_image`) before and after.
- **Not done with this version:** the other five broken images (done with the first version), a wrong-key image other than the one in `device_check`, an S3 image sent through Shedwatch (only automated tests cover that), power cuts, and `erase`, `rotate-token` and `configure`.

**Not tried on a board:**
- The classic board with this version: the items listed under "Not done" above.
- On the S3 again: a wrong Wi-Fi password, a network that doesn't exist, and restarting Shedwatch in the middle of an update.
- A second board of either kind, other ESP32 boards, an S3 with 4 or 8 MB of flash, an S3 with octal flash, and CH340 adapters. Flashing from Linux or a Mac.
- A network that gives out no IP address, and a Wi-Fi outage longer than about 2.5 minutes.
- A power cut in the instant between saving a new image and switching to it.
- A release download (there is none yet, and CI has not run on GitHub yet), and someone new following this page from start to finish.
- The S3's PSRAM isn't used, so it isn't tested.

In an emulator, the board once refused a valid request (401) for an unknown reason. It didn't happen in 500 requests to the board. Shedwatch tries again once, and logs it.

## What you need

- **A classic ESP32 board** (sold as ESP32, ESP32-WROOM-32, ESP32 DevKit), any chip revision, or **an ESP32-S3 board** with quad flash (boards with octal flash are refused). Either needs **at least 4 MB of flash**. ESP32-S2, C3, C6, H2 and other chips are refused by the flash tool, as are boards with less flash. Nothing permanent is burned into the chip, so the board can be reused for something else later.
- **The right USB port.** Many ESP32-S3 boards have two USB sockets. Use the one that appears as a COM port (usually marked COM or UART). The tool doesn't support the S3's own USB socket and says so if that is the only port it finds. The board's log also appears on its own USB socket by default, which is harmless.
- **A USB cable that carries data.** Many charging cables don't.
- **2.4 GHz Wi-Fi** with a WPA or newer password, or an open network. The ESP32 can't use 5 GHz. Networks that ask for a user name aren't supported.
- **Python 3.10 or later** and this repository (`git clone`, or *Code → Download ZIP* on GitHub), for the flash tool.
- **Docker**, only if you build the firmware yourself.

### USB drivers

Most boards have a CP210x (Silicon Labs), CH340 or CH343 (both WCH) USB chip; it is usually printed on the small chip next to the USB socket.

| | Driver | Port name |
|---|---|---|
| Windows | If no COM port shows up in Device Manager, install the [CP210x](https://www.silabs.com/developer-tools/usb-to-uart-bridge-vcp-drivers) or CH340 or CH343 ([WCH](https://www.wch-ic.com/downloads/CH341SER_EXE.html)) driver | `COM5` |
| Linux | In the kernel. You need access to the port: `sudo usermod -aG dialout $USER` (`uucp` on Arch), then log out and in | `/dev/ttyUSB0` |
| macOS | Usually built in; otherwise the maker's driver | `/dev/cu.usbserial-…` |

### Install the flash tool

From the repository folder:

```
# Linux, macOS
python3 -m venv ~/shedwatch-esp32
. ~/shedwatch-esp32/bin/activate
python -m pip install ./firmware/tools

# Windows (PowerShell)
python -m venv $HOME\shedwatch-esp32
& $HOME\shedwatch-esp32\Scripts\python.exe -m pip install ./firmware/tools
$env:Path = "$HOME\shedwatch-esp32\Scripts;$env:Path"
```

On Debian and Ubuntu, if `venv` is missing, first run `sudo apt install python3-venv`.

Then `shedwatch-esp32 --help` works in that terminal window. In a new window, repeat the last `activate` or `$env:Path` line. `pipx install ./firmware/tools` also works if you have pipx.

It has five commands, all over USB. Each takes `--port` (`--port COM5`, `--port /dev/ttyUSB0`); without it the tool uses the only serial port, or asks if there are several.

| Command | What it does |
|---|---|
| `flash` | Writes the firmware, keeps the saved Wi-Fi and token, and sets them up if there are none. `--layout` picks the [storage layout](#storage-layouts) |
| `configure` | Sets the Wi-Fi network |
| `info` | Shows the chip, flash size, storage layout, device ID, version, IP address, Wi-Fi state and whether an update is on trial |
| `rotate-token` | Replaces the token. Shedwatch must then be given the new one |
| `erase` | Erases **everything**: firmware, Wi-Fi settings and token |

## Get the firmware

There are two ways, and they use different [signing keys](#signing-keys), so a device flashed one way only accepts updates made the same way. The two chips also use different keys and different files: a classic ESP32 needs the classic firmware and an ESP32-S3 the S3 firmware.

### A release

Once published, releases will be on the repository's GitHub **Releases** page as two ZIPs: `shedwatch-esp32-<version>.zip` for the classic ESP32 and `shedwatch-esp32s3-<version>.zip` for the ESP32-S3. Download the one for your board and don't unpack it; the flash tool reads it as it is and checks every file in it. Docker isn't needed.

The checks catch a damaged download. What tells you the file is genuine is getting it over HTTPS from this repository's own page.

### Build it yourself

With Docker running, from the repository folder:

```
# Linux, macOS
./firmware/build.sh                    # classic ESP32
./firmware/build.sh --chip esp32s3     # ESP32-S3

# Windows (PowerShell)
powershell -ExecutionPolicy Bypass -File firmware\build.ps1
powershell -ExecutionPolicy Bypass -File firmware\build.ps1 --chip esp32s3
```

The first run downloads the ESP-IDF image (several GB). The result is in `firmware/dist` (`firmware/dist-esp32s3` for the S3): the bootloader, the partition tables of all [layouts](#storage-layouts), initial boot data, signed app (`shedwatch-esp32.bin`) and a manifest with checksums.

**The first build of each chip creates your signing key** at `~/.shedwatch/esp32-signing-key.pem` for the classic and `~/.shedwatch/esp32s3-signing-key.pem` for the S3 (`%USERPROFILE%\.shedwatch\` on Windows). Back them up; see [Signing keys](#signing-keys). Options:
- `--chip esp32|esp32s3` picks the chip. The default is `esp32`.
- `--key PATH` uses another key. It must exist, unless you also pass `--generate-key`.
- `--test-image NAME` builds firmware that is broken on purpose (into `dist-<name>`, or `dist-esp32s3-<name>` for the S3), see [firmware/test_images](../firmware/test_images/README.md).

Docker isn't used if `IDF_PATH` is set: then the build runs with your own ESP-IDF, which must be version 5.5.1 (run its `export.sh` or `export.ps1` first).

## Flash and set up a board

This overwrites whatever is on the board. Use a normal PowerShell, Command Prompt or terminal window, not PowerShell ISE, where the tool can't ask its questions. Plug the board in, then:

```
shedwatch-esp32 flash --bundle "$HOME/Downloads/shedwatch-esp32-0.1.0.zip"     # a release, classic
shedwatch-esp32 flash --bundle "$HOME/Downloads/shedwatch-esp32s3-0.1.0.zip"   # a release, ESP32-S3
shedwatch-esp32 flash --bundle firmware/dist                                   # your own build, classic
shedwatch-esp32 flash --bundle firmware/dist-esp32s3                           # your own build, ESP32-S3
```

Give the path to where your browser saved the ZIP, with its real name. `firmware/dist` works from the repository folder. The tool refuses a bundle for the other chip, before it writes anything. Run from the repository folder without `--bundle`, it uses `firmware/dist` or `firmware/dist-esp32s3`, whichever matches the board.

1. The tool first asks the board for its settings, which takes about 10 seconds on a new one, then checks the chip and flash size, [chooses the storage layout](#storage-layouts) and writes the firmware.
2. On a board that didn't answer, it asks whether to create a token: answer **yes** for a new board, or one you have just erased.
3. It prints the **token** (`sw1_` and 64 characters). **Save it now; it is shown only once** and the device never gives it out again.
4. It asks for the Wi-Fi name and password. The password isn't shown as you type.
5. It waits up to 60 seconds and prints the **IP address**. If the device can't connect it says why, as far as it can tell, and keeps trying by itself. Fix the settings with `shedwatch-esp32 configure`. Being too far from the router can look like a wrong password.

Write down the device ID, IP address and token.

**Give the device a fixed address.** It gets its address from your router (DHCP), which may change it. In the router, add a *DHCP reservation* for the device; its MAC address is the device ID with colons (`02005e10a1c4` is `02:00:5e:10:a1:c4`).

Flashing again later keeps the Wi-Fi settings and token, and the storage layout. If the tool asks about creating a token on a device that Shedwatch already uses, answer **no**, unless you have run `erase`, which deleted the old token: then answer **yes** and enter the new token in Shedwatch.

If flashing fails or is interrupted, the board may not start until you run the same command again. If the tool can't talk to the board, hold its **BOOT** button while it connects, try another cable, and close other programs that use the port.

### Storage layouts

The firmware keeps a log area at the end of the flash for readings, which a later step will fill. How big it is depends on the layout, and it is chosen when you flash. The app is the same on every layout, so one update file works for all of them.

| Layout | Needs | Log area | Holds about |
|---|---|---|---|
| `4mb` | 4 MB flash | 0.9 MB | 1.4 days |
| `8mb` | 8 MB flash | 4.9 MB | 8 days |
| `16mb` | 16 MB flash | 12.9 MB | 21 days |

The times are estimates for one 220-byte record every 30 seconds. Nothing is stored there yet.

- A board that already has one of these layouts keeps it, and isn't asked.
- A board with 4 MB gets `4mb` without being asked. On a larger board the tool lists the layouts that fit and suggests the largest.
- `--layout 4mb`, `--layout 8mb` or `--layout 16mb` chooses without asking. If it differs from what is on the board, the tool warns that **stored readings will be lost** and asks you to type `yes`. Wi-Fi settings and token are kept. With no console to ask on, it refuses.
- Flashing is refused if the layout needs more flash than the board has.
- Updating over Wi-Fi never changes the layout. To change it, flash over USB.

## Add it in Shedwatch

You need to be logged in as Admin. In **Settings → Devices**:

1. Press **Add device** and enter a name, the address and the token.
   - The address is an IP address or a host name that your Shedwatch machine can look up, with a port if it isn't 80 (`192.168.1.50`). No `http://`.
2. Press **Save device**. Shedwatch contacts the device first. If it can't be reached, **Save anyway** stores it and Shedwatch keeps trying. Other faults, such as a wrong token, aren't saved.

Shedwatch remembers the device ID from the first contact. If another device later answers at that address, it shows "Different device at this address" and doesn't use it.

- **Replacing a board:** remove the old entry and add the new board. An entry can't be moved to another board.
- **The same board twice** is refused ("this device has already been added"). If you saved it twice while it was offline, remove one of the two.
- **Edit** changes the name, address or token. Leave the token empty to keep it.
- **Remove** makes Shedwatch forget the device and its token. The device itself isn't changed.

The list shows each device's chip and storage, for example `ESP32-S3 · 16 MB · log 12.9 MB`. A device that doesn't report its chip is taken to be a classic ESP32; one with an unknown chip is shown but can't be updated.

Shedwatch checks each device every 30 seconds, and every 5 seconds during an update.

## Update the firmware

1. In **Settings → Devices**, under **Firmware**, press **Upload .bin** and choose `shedwatch-esp32.bin`: from `firmware/dist` or `firmware/dist-esp32s3`, or unpacked from a release ZIP (not the ZIP itself). Shedwatch reads which chip the file is for. The newest 5 of each chip are kept.
2. Pick the version next to the device and press **Update**. Older versions are allowed. Only firmware for the device's chip is offered; Shedwatch and the device both refuse the other chip's.

The device stores the new firmware in its spare slot, checks its signature and restarts into it **on trial**.

### The trial

The new firmware is kept only once all of these have worked: 3 minutes of running with uninterrupted Wi-Fi, then a status request from Shedwatch with a valid token, and a full-size practice upload that Shedwatch makes to prove that the next update would work. Expect about 3 minutes.

**Otherwise the old firmware comes back by itself:** after any restart during the trial (crash, power cut, reset button), or after 10 minutes without success. So:
- Shedwatch must be running and able to reach the device for those minutes. If it isn't, a perfectly good update is undone. Just try again.
- **Don't use USB during a trial.** Opening the port resets some boards, which ends the trial and brings the old firmware back. The flash tool tries not to reset the board, but can't prevent it on every adapter, and `info` reminds you.
- Settings can't be changed over USB, and another update can't start, until the trial ends.

After the trial there is one more safety net: if the firmware crashes 5 times in a row, each within 10 minutes of starting, the device switches once to the other slot, if that holds a firmware that is known to be good.

Wi-Fi settings and token survive updates, rollbacks and going back to older versions.

### A failed upload uses up the fallback

The spare slot normally holds the previous firmware, which is what the crash safety net goes back to. An upload erases it as it goes, so **an upload that is interrupted, or refused after it began (for example, signed with the wrong key), destroys that copy**. The running firmware carries on and isn't affected, but the crash safety net has nothing to fall back to until the next good update. The trial of that next update still works, since it goes back to the firmware running now. A board freshly flashed over USB has no fallback until its first update either.

### What Shedwatch shows

| | |
|---|---|
| Uploading, Restarting, On trial | In progress |
| Updated | The new version was confirmed |
| Update failed and was undone | The old version came back |
| The update was confirmed, but the device later went back to its previous firmware | The new version passed its trial and then kept crashing, see above |
| Update failed: … | The reason follows |
| Gave up waiting: … | The device couldn't be reached, so nobody knows how the update ended. Once it is back, its version shows which firmware it runs |

While an update is in progress the device can't be edited, removed or updated again.
- For a device that can be reached this usually ends within about 15 minutes.
- A device that **can't be reached keeps its entry locked for up to 24 hours** from the start of the update. Restarting Shedwatch doesn't start the 24 hours again, but after a restart it gives the device at least 15 minutes to answer. If the clock was set back, the lock lasts until the clock has caught up. There is no button yet to give up sooner; bring the device back online to end it sooner.
- If the device's **address changes during an update**, the entry can't be corrected until then. This is the main reason for a DHCP reservation.

## When something goes wrong

| Problem | What to do |
|---|---|
| Shedwatch shows the device offline | Check power and Wi-Fi, and whether its address changed. Plug it into USB and run `shedwatch-esp32 info` |
| The Wi-Fi name or password changed | `shedwatch-esp32 configure` over USB. Wi-Fi can't be changed over the network |
| Lost token, "the device did not accept the token" | `shedwatch-esp32 rotate-token` over USB. Until you enter the new token in Shedwatch (**Edit**), Shedwatch can't reach the device |
| "refused: not signed with the key this device was flashed with" | The firmware is from another [signing key](#signing-keys). Flash over USB instead |
| "this firmware is for a different chip" | Use the file built for the device's chip (`dist` or `dist-esp32s3`) |
| The tool says "This is the board's USB port. Use the one marked COM." | Plug into the other USB socket of the S3 board, the one that shows up as a COM port |
| Flashing stops with "Can't read the board's partition table" | Run it again, and try another cable or port. Nothing was written |
| "refused: the device is still trying out its last update" | Wait up to 10 minutes |
| The update was undone | Keep Shedwatch running and USB unplugged, check the signal (dBm in the list), and try again |
| The device doesn't start, or keeps restarting | Flash it again over USB. Wi-Fi and token are kept |
| "couldn't save to its flash", or flashing again doesn't help | `shedwatch-esp32 erase`, then `flash`. **Erase deletes the Wi-Fi settings and token**, so answer **yes** when `flash` asks about a token, and enter the new one in Shedwatch (**Edit**) |
| Giving the board away | `shedwatch-esp32 erase` |

## Signing keys

Every firmware is signed with a private key, and contains the matching public key. A running device only installs updates signed with the key it was flashed with. (Flashing over USB isn't checked: it replaces everything, including which key counts.)

**Each chip has its own key.** The classic ESP32 uses ECDSA. The ESP32-S3 can't use that scheme without burning eFuses, which this project never does, so it uses RSA-3072 (Secure Boot V2 signing, with no eFuses involved). If you have both kinds of board you have two keys, and each is as important as the other. Keep the S3 key safe too.

- **Your own keys:** made by your first build of each chip (`esp32-signing-key.pem` and `esp32s3-signing-key.pem`). Your devices accept only your builds. Back both up somewhere other than that computer.
- **The release keys:** one per chip, held by the maintainer, for releases. A release makes two ZIPs, one for each key. The private halves are never in the repository, in CI or in Shedwatch. The public halves belong in [firmware/keys](../firmware/keys/README.md).

**Changing between a release and your own builds takes one USB flash** with the new firmware; Wi-Fi settings and token are kept. After that, updates over Wi-Fi follow the new key. (On the classic, a firmware signed with the old key but containing the new public key could do it over Wi-Fi, but the build scripts don't make one. On the S3 that isn't possible: the trusted key is the one in the running firmware's own signature block, the key that signed it.)

**If you lose a key,** the devices of that chip keep working but can't be updated over Wi-Fi. Build with a new key and flash each once over USB. **If someone else gets a key,** they can make firmware your devices accept, though to install it they also need the device's token and access to your network. Make a new key and reflash.

## Known issues

- **The board ignores a new connection from a port it has just used.** If the board itself closed a connection, a new connection from the same local port is ignored for a while. A Windows client then sees a connect timeout of about 21 seconds, now and then (3 of 969 and 1 of 1056 connections in tests on the S3). Trying again on another port works at once. In Shedwatch a status check can then show the board offline for about 5 seconds, and an update that starts at that moment can fail with "could not be reached"; start the update again. Shedwatch doesn't retry by itself. (That update failure is read from the code, not seen; why one of Shedwatch's own 205 connections timed out was not confirmed.) Reusing a port was shown to time out on the S3 only. The classic board also had connect timeouts, but the cause was not shown.
- **A damaged file can replace a good one in Shedwatch.** A truncated, unsigned or altered firmware file with the same build ID as a stored one replaces the good copy, because Shedwatch only checks the file's header. The device checks the signature itself (tested directly on the device), but through Shedwatch this was not tried for these files. Upload the good file again.
- **A board may stay on a weak access point.** A board stays on the access point it joined until it disconnects or restarts. With several access points, the S3 was seen at about -77 dBm after one Wi-Fi off and on test, and at about -48 dBm after the next. The classic was at -90 dBm, and at about -58 dBm after it restarted into its update. If the signal in the list is poor and a better access point is near, restart the board by unplugging it for a moment or pressing its reset button, but **not during an update's trial**, when it would go back to its old firmware. (The device has a reboot request in its API, but Shedwatch has no button for it.)

## Security limits

- **Don't port-forward the device or put it on the internet.** For access from elsewhere use a VPN such as Netbird.
- **The connection proves who is talking; it doesn't hide anything.** Requests and replies are signed using the token, and the token itself is never sent over the network. A signed reply only counts for the request it answers, so a recorded one is of no use. But it is plain HTTP: someone on your network can read the status and the firmware as they pass.
- **Anyone on your network can get in its way.** The device handles one request at a time. A computer that keeps opening connections can hold it up for 10 seconds at a time, over and over. They can't log in or install anything, but the device may look offline, and a trial may run out of time and be undone. Keep it on a network you trust.
- **Anyone holding the board can read its Wi-Fi password and token** from its flash memory, and can flash anything onto it. Nothing is encrypted there. If a board is stolen, change the Wi-Fi password and remove the device.
- **Shedwatch stores the token in readable form,** because signing needs it, in its database and so in every backup of it. Keep those private. It isn't shown again in the app or returned by the web API. Someone who has the token and can reach the device can restart it, and can install firmware that has been signed with the device's key.
- Only an Admin can see or change devices and firmware in Shedwatch.
- The firmware files are in the `firmware` folder beside the database (`/var/lib/shedwatch/firmware` by default). They aren't in the backups that `update.sh` makes; upload them again if you need to.

## Licences

Shedwatch's own code, including the firmware and flash tool, is MIT. The flash tool depends on two packages that pip installs: [esptool](https://github.com/espressif/esptool) (GPL-2.0-or-later), which it runs as a separate, unmodified program, and [pyserial](https://github.com/pyserial/pyserial) (BSD-3-Clause). The built firmware contains ESP-IDF and other open-source code; see [NOTICE](../NOTICE) and [THIRD-PARTY-LICENSES.txt](../firmware/THIRD-PARTY-LICENSES.txt).
