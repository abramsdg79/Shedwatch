# Hardware: Moxa UPort 1150 to Sunsynk RS-485

## RS-485 findings
The mainline Linux driver (`ti_usb_3410_5052`) forces the UPort 1150 into RS-232 mode.
It has no ioctl, module parameter or sysfs attribute to change that. Only the 1130/1131
are forced into RS-485 2-wire. We ship a one-line patched copy of the driver in
`deploy/uport1150-rs485/` that treats the 1150 like the 1130 (mode byte 0x01, Moxa's "RS-485 2W").
The driver sets this mode every time a port is opened, so no udev `RUN+=` or `ExecStartPre=` is needed.
The patch is untested on hardware (medium-high confidence). Research: `.superpowers/sdd/2026-11-13-sunsynk-monitor/task-4-research.md`.

## Driver (DKMS)
Full steps are in [`deploy/uport1150-rs485/README.md`](../deploy/uport1150-rs485/README.md). Summary:
- Install: `sudo apt install dkms`, copy to `/usr/src/uport1150-rs485-1.0`, then `dkms add`, `dkms build`, `dkms install`, and reload `ti_usb_3410_5052` (or replug).
- Verify: `modinfo -n ti_usb_3410_5052` must show a path under `updates/dkms/`; `dkms status` shows `installed`.
- Roll back: `sudo dkms remove -m uport1150-rs485 -v 1.0 --all`, remove `/usr/src/uport1150-rs485-1.0`, reload the module.
- While installed, the 1150 cannot do RS-232.

## Wiring
Pinout details below are not confirmed for the 1150: verify against the label on your unit.
- UPort terminal D+ / D- / GND goes to the inverter's RS-485 port, NOT the BMS port.
- D+ is Moxa "B", D- is "A". Sunsynk labelling varies. If there is no reply, swap A/B.
- Connect GND to the inverter's signal ground if the port has one.
- DB9 pins 3 = Data+(B), 4 = Data-(A), 5 = GND come from the UPort 1200-G2 manual, not confirmed for the 1150 (low confidence).
- The Sunsynk RJ45 RS-485 pinout was not researched. A commonly cited layout is pins 1/8 = B, 2/7 = A; check the Sunsynk documentation (low confidence).
- The 1100-series DIP switches (per port) set pull-up/pull-down and termination: SW1 pull-high, SW2 pull-low (OFF = 150 kohm default, ON = 1 kohm), SW3 = 120 ohm terminator (ON = enabled). Low confidence, taken from search summaries; verify against the label.
- Keep the 150 kohm default bias. Enable the 120 ohm terminator if the cable is long (tens of metres) or the far end is unterminated. For a short run at 9600 baud it rarely matters.

## Probe checklist
Run `sunsynk-monitor --config /etc/sunsynk-monitor/config.toml probe` and compare with the inverter screen:
- [ ] SOC
- [ ] Battery voltage and temperature
- [ ] PV power (W)
- [ ] Load power (W)
- [ ] Grid voltage and frequency
- [ ] Sign of battery power when charging vs discharging
