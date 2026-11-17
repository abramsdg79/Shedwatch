//! The inverter's battery and System Mode (Time of Use) settings, read-only.
//!
//! Register map from kellerza/sunsynk `definitions/single_phase.py`.

use serde::Serialize;

/// (start register, count): 217..=280 in one read.
pub const SETTINGS_BLOCK: (u16, u16) = (217, 64);

/// (start register, count): the inverter's date and time, registers 22..=24
/// (kellerza/sunsynk `single_phase.py`). Read separately from the settings so
/// the ticking clock never reaches `Settings.raw` or the settings log.
pub const CLOCK_BLOCK: (u16, u16) = (22, 3);

/// Registers in the block that change on their own (live values, not
/// settings); the settings log ignores them when deciding whether anything
/// changed. None known yet.
pub const VOLATILE: &[u16] = &[];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Slot {
    /// "HH:MM"
    pub start: String,
    /// The next slot's start (the sixth wraps to the first).
    pub end: String,
    pub power_w: u16,
    /// Battery SoC (%) the slot targets: it discharges no lower, and charges up to it when charging is allowed.
    pub soc: u16,
    pub voltage: f32,
    pub grid_charge: bool,
    pub gen_charge: bool,
    pub raw_flags: u16,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Settings {
    pub battery_shutdown_soc: u16,
    pub battery_restart_soc: u16,
    pub battery_low_soc: u16,
    pub grid_charge_enabled: bool,
    pub grid_charge_current_a: u16,
    /// 0 Disable, 1 Smart load, 2 Generator
    pub aux_port: u16,
    /// true: Load first, false: Battery first
    pub priority_load: bool,
    /// 0 Allow export (Selling first), 1 Essentials (Limited to load), 2 Zero export (Limited to home)
    pub load_limit: u16,
    pub max_sell_w: u16,
    pub solar_export: bool,
    /// "Use timer": the time slots are active.
    pub use_timer: bool,
    pub slots: Vec<Slot>,
    /// Registers 217..=280 as read, for checking against the inverter screen.
    pub raw: Vec<u16>,
}

fn hhmm(v: u16) -> String {
    format!("{:02}:{:02}", v / 100, v % 100)
}

pub fn decode(block: &[u16]) -> anyhow::Result<Settings> {
    anyhow::ensure!(
        block.len() == SETTINGS_BLOCK.1 as usize,
        "settings block has wrong length {}",
        block.len()
    );
    let r = |reg: u16| block[(reg - SETTINGS_BLOCK.0) as usize];
    for i in 0..6 {
        let t = r(250 + i);
        anyhow::ensure!(t / 100 < 24 && t % 100 < 60, "implausible slot {} time {t}", i + 1);
    }
    let slots = (0..6u16)
        .map(|i| {
            let flags = r(274 + i);
            Slot {
                start: hhmm(r(250 + i)),
                end: hhmm(r(250 + (i + 1) % 6)),
                power_w: r(256 + i),
                soc: r(268 + i),
                voltage: r(262 + i) as f32 * 0.01,
                grid_charge: flags & 1 != 0,
                gen_charge: flags & 2 != 0,
                raw_flags: flags,
            }
        })
        .collect();
    Ok(Settings {
        battery_shutdown_soc: r(217),
        battery_restart_soc: r(218),
        battery_low_soc: r(219),
        grid_charge_enabled: r(232) & 1 != 0,
        grid_charge_current_a: r(230),
        aux_port: r(235),
        priority_load: r(243) & 1 != 0,
        load_limit: r(244),
        max_sell_w: r(245),
        solar_export: r(247) & 1 != 0,
        use_timer: r(248) & 1 != 0,
        slots,
        raw: block.to_vec(),
    })
}

/// The inverter's clock from registers 22..=24: year-2000 and month, day and
/// hour, minute and second, one byte each (high byte first). `None` if the
/// block is short or the date or time is impossible.
pub fn decode_clock(b: &[u16]) -> Option<chrono::NaiveDateTime> {
    let [ym, dh, ms] = b else { return None };
    let bytes = |v: u16| (u32::from(v >> 8), u32::from(v & 0xFF));
    let (year, month) = bytes(*ym);
    let (day, hour) = bytes(*dh);
    let (minute, second) = bytes(*ms);
    chrono::NaiveDate::from_ymd_opt(2000 + year as i32, month, day)?.and_hms_opt(hour, minute, second)
}

/// Plausible settings for the simulator.
pub fn simulated() -> Settings {
    let mut b = vec![0u16; SETTINGS_BLOCK.1 as usize];
    let mut set = |reg: u16, v: u16| b[(reg - SETTINGS_BLOCK.0) as usize] = v;
    set(217, 20);
    set(218, 50);
    set(219, 35);
    set(230, 40);
    set(232, 1);
    set(244, 2);
    set(245, 5000);
    set(248, 1);
    for (i, (t, soc, flags)) in [(0, 100, 1), (500, 100, 1), (900, 100, 0), (1300, 100, 0), (1700, 100, 1), (2100, 100, 1)]
        .into_iter()
        .enumerate()
    {
        let i = i as u16;
        set(250 + i, t);
        set(256 + i, 5000);
        set(262 + i, 4900);
        set(268 + i, soc);
        set(274 + i, flags);
    }
    decode(&b).expect("simulated settings decode")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_documented_registers() {
        let mut b = vec![0u16; 64];
        let mut set = |reg: u16, v: u16| b[(reg - 217) as usize] = v;
        set(217, 20);
        set(218, 50);
        set(219, 35);
        set(230, 40);
        set(232, 1);
        set(235, 2);
        set(243, 1);
        set(244, 2);
        set(245, 4600);
        set(247, 0);
        set(248, 0xFF);
        for i in 0..6u16 {
            set(250 + i, [100, 500, 900, 1300, 1700, 2230][i as usize]);
            set(256 + i, 5000);
            set(262 + i, 4920);
            set(268 + i, 30 + i * 10);
            set(274 + i, [0, 1, 2, 3, 0x45, 0][i as usize]);
        }
        let s = decode(&b).unwrap();
        assert_eq!((s.battery_shutdown_soc, s.battery_restart_soc, s.battery_low_soc), (20, 50, 35));
        assert!(s.grid_charge_enabled && s.priority_load && s.use_timer && !s.solar_export);
        assert_eq!((s.grid_charge_current_a, s.aux_port, s.load_limit, s.max_sell_w), (40, 2, 2, 4600));
        assert_eq!(s.slots[0].start, "01:00");
        assert_eq!(s.slots[0].end, "05:00");
        assert_eq!(s.slots[5].start, "22:30");
        assert_eq!(s.slots[5].end, "01:00");
        assert_eq!(s.slots[3].soc, 60);
        assert!((s.slots[0].voltage - 49.2).abs() < 1e-4);
        let charge: Vec<(bool, bool)> = s.slots.iter().map(|x| (x.grid_charge, x.gen_charge)).collect();
        assert_eq!(charge, [(false, false), (true, false), (false, true), (true, true), (true, false), (false, false)]);
        assert_eq!(s.slots[4].raw_flags, 0x45);
        assert_eq!(s.raw.len(), 64);
    }

    #[test]
    fn rejects_wrong_length_and_bad_times() {
        assert!(decode(&[0; 10]).is_err());
        let mut b = vec![0u16; 64];
        b[(252 - 217) as usize] = 2460;
        assert!(decode(&b).is_err());
    }

    #[test]
    fn decodes_the_clock() {
        let t = decode_clock(&[0x1A0B, 0x110E, 0x2A05]).unwrap();
        assert_eq!(t.format("%Y-%m-%d %H:%M:%S").to_string(), "2026-11-17 14:42:05");
        // month 13, hour 24, second 60, short block
        assert_eq!(decode_clock(&[0x1A0D, 0x110E, 0x2A05]), None);
        assert_eq!(decode_clock(&[0x1A0B, 0x1118, 0x2A05]), None);
        assert_eq!(decode_clock(&[0x1A0B, 0x110E, 0x2A3C]), None);
        assert_eq!(decode_clock(&[0x1A0B, 0x110E]), None);
    }

    #[test]
    fn simulated_is_valid() {
        assert_eq!(simulated().slots.len(), 6);
    }
}
