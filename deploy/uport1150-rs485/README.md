# uport1150-rs485: Moxa UPort 1150 in RS-485 2-wire mode (DKMS)

Mainline `ti_usb_3410_5052` puts the UPort 1150 (USB 110a:1150) in RS-232 only.
This package is the in-tree driver with one added `case` so the 1150 is treated like the
1130/1131: `bUartMode = 0x01` (`TI_UART_485_RECEIVER_DISABLED`, Moxa's "RS-485 2W").
Working on the author's UPort 1150 with a Sunsynk 5 kW inverter.

Licence: GPL-2.0-or-later (see `COPYING`), like the kernel driver it is a copy of. The MIT licence of the rest of the repository does not apply here.

## Source provenance
- Ubuntu kernel git, tag `Ubuntu-7.0.0-43.43` (matches `uname -r` = 7.0.0-43-generic), file `drivers/usb/serial/ti_usb_3410_5052.c`:
  https://git.launchpad.net/~ubuntu-kernel/ubuntu/+source/linux/+git/resolute/plain/drivers/usb/serial/ti_usb_3410_5052.c?h=Ubuntu-7.0.0-43.43
- Fetched 2026-11-13. Only change: see `uport1150-rs485.patch` (one line in `ti_startup()`).

## Decision on `td_rs485_only`
In this source the flag is used in exactly one place: `ti_port_probe()` picks
`TI_UART_485_RECEIVER_DISABLED` instead of `TI_UART_232`. It does not touch termios or flow
control, so giving the 1150 the same flag has no side effects beyond the UART mode.
The 1150 has the same firmware loader and the same mode byte as the 1130. Consequence: the
1150 can no longer do RS-232 while this module is installed. Roll back to restore that.

## Install
```
sudo apt install dkms
sudo cp -r deploy/uport1150-rs485 /usr/src/uport1150-rs485-1.0   # from the repo root
sudo dkms add     -m uport1150-rs485 -v 1.0
sudo dkms build   -m uport1150-rs485 -v 1.0
sudo dkms install -m uport1150-rs485 -v 1.0
sudo modprobe -r ti_usb_3410_5052 && sudo modprobe ti_usb_3410_5052   # or unplug/replug the adapter
```
(Unplug the adapter first if `modprobe -r` says the module is in use.)
Secure Boot is disabled here, so no signing is needed. `AUTOINSTALL=yes` rebuilds it on
kernel upgrades; when the kernel's major version changes, re-fetch the source for the new
tag, because the in-tree file changes.

## Verify
```
modinfo -n ti_usb_3410_5052      # must show /lib/modules/<ver>/updates/dkms/ti_usb_3410_5052.ko*
dkms status                      # uport1150-rs485/1.0 ... installed
dmesg | tail -30                 # firmware load / "cannot set config" errors
```
The driver never reports the mode, so the real proof is a Modbus exchange (or TX/RX LEDs).
If the inverter is silent, swap A/B first.

## Uninstall / roll back
```
sudo dkms remove -m uport1150-rs485 -v 1.0 --all
sudo rm -rf /usr/src/uport1150-rs485-1.0
sudo modprobe -r ti_usb_3410_5052 && sudo modprobe ti_usb_3410_5052
modinfo -n ti_usb_3410_5052      # back to kernel/drivers/usb/serial/
```

## Local build test (no install)
`make` produces `ti_usb_3410_5052.ko` against the running kernel; `make clean` removes it.
