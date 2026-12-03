# ESP32 devices

Small ESP32 boards that join your Wi-Fi and are managed from Shedwatch. **So far this is only the platform:** you flash a board over USB once, add it in Shedwatch, and update its firmware from there. It doesn't read an inverter yet.

Shedwatch connects to the device. The device never connects to Shedwatch or to the internet.

- [What has been tested](#what-has-been-tested)
- [What you need](#what-you-need)
- [Get the firmware](#get-the-firmware): [a release](#a-release) or [build it yourself](#build-it-yourself)
- [Flash and set up a board](#flash-and-set-up-a-board)
- [Add it in Shedwatch](#add-it-in-shedwatch)
- [Update the firmware](#update-the-firmware)
- [When something goes wrong](#when-something-goes-wrong)
- [Signing keys](#signing-keys)
- [Security limits](#security-limits)
- [Licences](#licences)

## What has been tested

On one board (ESP32-D0WD-V3 revision 3.1, 4 MB, CP210x USB), set up from Windows, on a real Wi-Fi network and updated from Shedwatch:
- **USB:** flashing, and Wi-Fi settings and token kept over a reflash.
- **Updates:** updating, going back to an older version, and restarting Shedwatch in the middle of an update.
- **Broken firmware:** images that crash at start or after a minute, never join the Wi-Fi, don't serve the API or can't take another update. Each went back to the old firmware by itself; the crash at start was the first update after a USB flash. Firmware that started crashing after its trial went back to the other slot.
- **Refusals:** images signed with another key, truncated or altered (also with a repaired checksum), wrong tokens, and replayed requests and replies.
- **Interruptions:** an upload cut off, and the power cut during an upload and during the trial.
- **Wi-Fi:** a wrong password, a network that doesn't exist, and the Wi-Fi switched off and on again (about a minute or less).

**Not tried on a board:**
- A second board, other ESP32 boards, and CH340 adapters. Flashing from Linux or a Mac.
- A network that gives out no IP address, and a longer Wi-Fi outage.
- A power cut in the instant between saving a new image and switching to it.
- A release download (there is none yet), and someone new following this page from start to finish.

In an emulator, the board once refused a valid request (401) for an unknown reason. It didn't happen in 500 requests to the board. Shedwatch tries again once, and logs it.

## What you need

- **A classic ESP32 board** (sold as ESP32, ESP32-WROOM-32, ESP32 DevKit), any chip revision, with **at least 4 MB of flash**. ESP32-S2, S3, C3, C6, H2 and other newer chips are refused by the flash tool, as are boards with less flash. Nothing permanent is burned into the chip, so the board can be reused for something else later.
- **A USB cable that carries data.** Many charging cables don't.
- **2.4 GHz Wi-Fi** with a WPA or newer password, or an open network. The ESP32 can't use 5 GHz. Networks that ask for a user name aren't supported.
- **Python 3.10 or later** and this repository (`git clone`, or *Code → Download ZIP* on GitHub), for the flash tool.
- **Docker**, only if you build the firmware yourself.

### USB drivers

Most boards have a CP210x (Silicon Labs) or CH340 (WCH) USB chip; it is usually printed on the small chip next to the USB socket.

| | Driver | Port name |
|---|---|---|
| Windows | If no COM port shows up in Device Manager, install the [CP210x](https://www.silabs.com/developer-tools/usb-to-uart-bridge-vcp-drivers) or [CH340](https://www.wch-ic.com/downloads/CH341SER_EXE.html) driver | `COM5` |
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
| `flash` | Writes the firmware, keeps the saved Wi-Fi and token, and sets them up if there are none |
| `configure` | Sets the Wi-Fi network |
| `info` | Shows the device ID, version, IP address, Wi-Fi state and whether an update is on trial |
| `rotate-token` | Replaces the token. Shedwatch must then be given the new one |
| `erase` | Erases **everything**: firmware, Wi-Fi settings and token |

## Get the firmware

There are two ways, and they use different [signing keys](#signing-keys), so a device flashed one way only accepts updates made the same way.

### A release

Once published, releases will be on the repository's GitHub **Releases** page as `shedwatch-esp32-<version>.zip`. Download the ZIP and don't unpack it; the flash tool reads it as it is and checks every file in it. Docker isn't needed.

The checks catch a damaged download. What tells you the file is genuine is getting it over HTTPS from this repository's own page.

### Build it yourself

With Docker running, from the repository folder:

```
# Linux, macOS
./firmware/build.sh

# Windows (PowerShell)
powershell -ExecutionPolicy Bypass -File firmware\build.ps1
```

The first run downloads the ESP-IDF image (several GB). The result is in `firmware/dist`: the bootloader, partition table, initial boot data, signed app (`shedwatch-esp32.bin`) and a manifest with checksums.

**The first build creates your signing key** at `~/.shedwatch/esp32-signing-key.pem` (`%USERPROFILE%\.shedwatch\esp32-signing-key.pem` on Windows). Back it up; see [Signing keys](#signing-keys). Options:
- `--key PATH` uses another key. It must exist, unless you also pass `--generate-key`.
- `--test-image NAME` builds firmware that is broken on purpose, see [firmware/test_images](../firmware/test_images/README.md).

Docker isn't used if `IDF_PATH` is set: then the build runs with your own ESP-IDF, which must be version 5.5.1 (run its `export.sh` or `export.ps1` first).

## Flash and set up a board

This overwrites whatever is on the board. Use a normal PowerShell, Command Prompt or terminal window, not PowerShell ISE, where the tool can't ask its questions. Plug the board in, then:

```
shedwatch-esp32 flash --bundle "$HOME/Downloads/shedwatch-esp32-0.1.0.zip"   # a release
shedwatch-esp32 flash --bundle firmware/dist                                 # your own build
```

Give the path to where your browser saved the ZIP, with its real name. `firmware/dist` works from the repository folder.

1. The tool first asks the board for its settings, which takes about 10 seconds on a new one, then checks the chip and flash size and writes the firmware.
2. On a board that didn't answer, it asks whether to create a token: answer **yes** for a new board, or one you have just erased.
3. It prints the **token** (`sw1_` and 64 characters). **Save it now; it is shown only once** and the device never gives it out again.
4. It asks for the Wi-Fi name and password. The password isn't shown as you type.
5. It waits up to 60 seconds and prints the **IP address**. If the device can't connect it says why, as far as it can tell, and keeps trying by itself. Fix the settings with `shedwatch-esp32 configure`. Being too far from the router can look like a wrong password.

Write down the device ID, IP address and token.

**Give the device a fixed address.** It gets its address from your router (DHCP), which may change it. In the router, add a *DHCP reservation* for the device; its MAC address is the device ID with colons (`02005e10a1c4` is `02:00:5e:10:a1:c4`).

Flashing again later keeps the Wi-Fi settings and token. If the tool asks about creating a token on a device that Shedwatch already uses, answer **no**, unless you have run `erase`, which deleted the old token: then answer **yes** and enter the new token in Shedwatch.

If flashing fails or is interrupted, the board may not start until you run the same command again. If the tool can't talk to the board, hold its **BOOT** button while it connects, try another cable, and close other programs that use the port.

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

Shedwatch checks each device every 30 seconds, and every 5 seconds during an update.

## Update the firmware

1. In **Settings → Devices**, under **Firmware**, press **Upload .bin** and choose `shedwatch-esp32.bin`: from `firmware/dist`, or unpacked from a release ZIP (not the ZIP itself). The newest 5 are kept.
2. Pick the version next to the device and press **Update**. Older versions are allowed.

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
| "refused: the device is still trying out its last update" | Wait up to 10 minutes |
| The update was undone | Keep Shedwatch running and USB unplugged, check the signal (dBm in the list), and try again |
| The device doesn't start, or keeps restarting | Flash it again over USB. Wi-Fi and token are kept |
| "couldn't save to its flash", or flashing again doesn't help | `shedwatch-esp32 erase`, then `flash`. **Erase deletes the Wi-Fi settings and token**, so answer **yes** when `flash` asks about a token, and enter the new one in Shedwatch (**Edit**) |
| Giving the board away | `shedwatch-esp32 erase` |

## Signing keys

Every firmware is signed with a private key, and contains the matching public key. A running device only installs updates signed with the key it was flashed with. (Flashing over USB isn't checked: it replaces everything, including which key counts.)

- **Your own key:** made by your first build. Your devices accept only your builds. Back it up somewhere other than that computer.
- **The release key:** held by the maintainer, for releases. Its private half is never in the repository, in CI or in Shedwatch. Its public half belongs in [firmware/keys](../firmware/keys/README.md).

**Changing between a release and your own builds takes one USB flash** with the new firmware; Wi-Fi settings and token are kept. After that, updates over Wi-Fi follow the new key. (A firmware signed with the old key but containing the new public key could do it over Wi-Fi, but the build scripts don't make one.)

**If you lose your key,** your devices keep working but can't be updated over Wi-Fi. Build with a new key and flash each once over USB. **If someone else gets your key,** they can make firmware your devices accept, though to install it they also need the device's token and access to your network. Make a new key and reflash.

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
