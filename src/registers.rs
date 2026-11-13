use crate::reading::Reading;

/// (start register, count) of the first read block.
pub const BLOCK1: (u16, u16) = (59, 58);
/// (start register, count) of the second read block.
pub const BLOCK2: (u16, u16) = (150, 45);

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("block {block} has wrong length {got}")]
    WrongLength { block: u8, got: usize },
    #[error("implausible reading: {0}")]
    Implausible(String),
}

/// Decode the two register blocks into a `Reading`.
pub fn decode(ts_ms: i64, b1: &[u16], b2: &[u16]) -> Result<Reading, DecodeError> {
    if b1.len() != BLOCK1.1 as usize {
        return Err(DecodeError::WrongLength { block: 1, got: b1.len() });
    }
    if b2.len() != BLOCK2.1 as usize {
        return Err(DecodeError::WrongLength { block: 2, got: b2.len() });
    }
    let r1 = |reg: u16| b1[(reg - BLOCK1.0) as usize];
    let r2 = |reg: u16| b2[(reg - BLOCK2.0) as usize];
    let scaled = |raw: u16, s: f32| raw as f32 * s;
    let signed = |raw: u16| raw as i16 as i32;
    let temp = |raw: u16| (raw as f32 - 1000.0) / 10.0;

    let battery_soc = r2(184);
    let battery_voltage = scaled(r2(183), 0.01);
    if battery_soc > 100 {
        return Err(DecodeError::Implausible(format!("battery SOC {battery_soc}%")));
    }
    if !(30.0..=70.0).contains(&battery_voltage) {
        return Err(DecodeError::Implausible(format!("battery voltage {battery_voltage} V")));
    }

    Ok(Reading {
        ts_ms,
        inverter_state: r1(59),
        grid_connected: r2(194) == 1,
        grid_voltage: scaled(r2(150), 0.1),
        grid_frequency: scaled(r1(79), 0.01),
        grid_power_w: signed(r2(169)),
        inverter_voltage: scaled(r2(154), 0.1),
        inverter_power_w: signed(r2(175)),
        load_power_w: signed(r2(178)),
        pv1_voltage: scaled(r1(109), 0.1),
        pv1_current: scaled(r1(110), 0.1),
        pv1_power_w: signed(r2(186)),
        pv2_voltage: scaled(r1(111), 0.1),
        pv2_current: scaled(r1(112), 0.1),
        pv2_power_w: signed(r2(187)),
        battery_soc: battery_soc as u8,
        battery_voltage,
        battery_current_a: signed(r2(191)) as f32 * 0.01,
        battery_power_w: signed(r2(190)),
        battery_temp_c: temp(r2(182)),
        dc_temp_c: temp(r1(90)),
        radiator_temp_c: temp(r1(91)),
        fault_bits: r1(103) as u64
            | (r1(104) as u64) << 16
            | (r1(105) as u64) << 32
            | (r1(106) as u64) << 48,
        day_pv_kwh: scaled(r1(108), 0.1),
        day_load_kwh: scaled(r1(84), 0.1),
        day_grid_import_kwh: scaled(r1(76), 0.1),
        day_grid_export_kwh: scaled(r1(77), 0.1),
        day_battery_charge_kwh: scaled(r1(70), 0.1),
        day_battery_discharge_kwh: scaled(r1(71), 0.1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks() -> (Vec<u16>, Vec<u16>) {
        let mut b1 = vec![0u16; BLOCK1.1 as usize];
        let mut b2 = vec![0u16; BLOCK2.1 as usize];
        set1(&mut b1, 59, 2);
        set1(&mut b1, 90, 1400);
        set1(&mut b1, 91, 1350);
        set2(&mut b2, 150, 2300);
        set2(&mut b2, 182, 1250);
        set2(&mut b2, 183, 5260);
        set2(&mut b2, 184, 78);
        (b1, b2)
    }
    fn set1(b: &mut [u16], reg: u16, raw: u16) {
        b[(reg - BLOCK1.0) as usize] = raw;
    }
    fn set2(b: &mut [u16], reg: u16, raw: u16) {
        b[(reg - BLOCK2.0) as usize] = raw;
    }

    #[test]
    fn decodes_scaled_and_signed_values() {
        let (mut b1, mut b2) = blocks();
        set2(&mut b2, 169, 0xFF9C);
        set2(&mut b2, 182, 1245);
        set2(&mut b2, 183, 5260);
        set2(&mut b2, 184, 78);
        set2(&mut b2, 190, 0xF880);
        set2(&mut b2, 194, 1);
        set1(&mut b1, 79, 5000);
        set1(&mut b1, 108, 184);
        let r = decode(1_000, &b1, &b2).unwrap();
        assert_eq!(r.grid_power_w, -100);
        assert!((r.battery_temp_c - 24.5).abs() < 1e-4);
        assert!((r.battery_voltage - 52.6).abs() < 1e-4);
        assert_eq!(r.battery_soc, 78);
        assert_eq!(r.battery_power_w, -1920);
        assert!(r.grid_connected);
        assert!((r.grid_frequency - 50.0).abs() < 1e-4);
        assert!((r.day_pv_kwh - 18.4).abs() < 1e-4);
    }

    #[test]
    fn fault_word_maps_to_codes() {
        let (mut b1, b2) = blocks();
        set1(&mut b1, 104, 0x0001);
        set1(&mut b1, 103, 0x0002);
        let r = decode(0, &b1, &b2).unwrap();
        assert_eq!(r.fault_codes(), vec!["F02", "F17"]);
    }

    #[test]
    fn wrong_length_is_error() {
        let (b1, b2) = blocks();
        assert!(matches!(
            decode(0, &b1[..10], &b2),
            Err(DecodeError::WrongLength { block: 1, got: 10 })
        ));
    }

    #[test]
    fn implausible_soc_rejected() {
        let (b1, mut b2) = blocks();
        set2(&mut b2, 184, 255);
        assert!(matches!(decode(0, &b1, &b2), Err(DecodeError::Implausible(_))));
    }

    #[test]
    fn zero_battery_voltage_rejected() {
        let (b1, mut b2) = blocks();
        set2(&mut b2, 183, 0);
        assert!(matches!(decode(0, &b1, &b2), Err(DecodeError::Implausible(_))));
    }
}
