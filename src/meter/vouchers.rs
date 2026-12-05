//! Checks on a purchased voucher: service charge and tariff plausibility.

use chrono::{DateTime, Datelike, Local};
use serde::Serialize;

use crate::config::Tariff;
use crate::cost::{kwh_for, tariff_on};
use crate::meter::{DOUBLE_SERVICE, Entry, TARIFF_TOL, Voucher};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct VoucherCheck {
    pub usual_service: Option<f64>,
    pub double_service: bool,
    pub days_since_service: Option<f64>,
    pub predicted_vat_added: Option<f64>,
    pub predicted_vat_included: Option<f64>,
    pub mismatch: bool,
    /// `"vat_added"` or `"vat_included"`.
    pub better_fit: Option<&'static str>,
}

fn local(ms: i64) -> Option<DateTime<Local>> {
    DateTime::from_timestamp_millis(ms).map(|d| d.with_timezone(&Local))
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

pub fn check(v: &Voucher, earlier: &[Voucher], tariffs: &[Tariff]) -> VoucherCheck {
    let when = local(v.purchased_ms);
    let tariff = when.and_then(|d| tariff_on(tariffs, d.date_naive()));

    let history: Vec<f64> = earlier.iter().filter_map(|e| e.service_rand).filter(|&s| s > 0.0).collect();
    let usual_service = median(history).or_else(|| tariff.map(|t| t.fixed_monthly * (1.0 + t.vat)));
    let double_service = match (v.service_rand, usual_service) {
        (Some(s), Some(u)) => u > 0.0 && s >= DOUBLE_SERVICE * u,
        _ => false,
    };
    let days_since_service = earlier
        .iter()
        .filter(|e| e.service_rand.is_some_and(|s| s > 0.0))
        .map(|e| e.purchased_ms)
        .max()
        .map(|ms| (v.purchased_ms - ms) as f64 / 86_400_000.0);

    let (mut predicted_vat_added, mut predicted_vat_included) = (None, None);
    if let (Some(t), Some(d), Some(amount)) = (tariff, when, v.amount_rand) {
        let energy = amount - v.service_rand.unwrap_or(0.0) - v.other_rand.unwrap_or(0.0);
        let used: f64 = earlier
            .iter()
            .filter(|e| local(e.purchased_ms).is_some_and(|l| l.year() == d.year() && l.month() == d.month()))
            .filter_map(|e| e.kwh)
            .sum();
        predicted_vat_added = Some(kwh_for(used, energy / (1.0 + t.vat), t));
        predicted_vat_included = Some(kwh_for(used, energy, t));
    }

    let rel = |p: Option<f64>| match (v.kwh, p) {
        (Some(k), Some(p)) if p > 0.0 => Some((k - p).abs() / p),
        _ => None,
    };
    let (da, di) = (rel(predicted_vat_added), rel(predicted_vat_included));
    let mismatch = da.is_some_and(|x| x > TARIFF_TOL);
    let better_fit = match (da, di) {
        (Some(a), Some(i)) => Some(if i < a { "vat_included" } else { "vat_added" }),
        (Some(_), None) => Some("vat_added"),
        (None, Some(_)) => Some("vat_included"),
        _ => None,
    };

    VoucherCheck {
        usual_service,
        double_service,
        days_since_service,
        predicted_vat_added,
        predicted_vat_included,
        mismatch,
        better_fit,
    }
}

/// Vouchers that no entry references (bought, not yet loaded).
pub fn in_hand<'a>(vouchers: &'a [Voucher], entries: &[Entry]) -> Vec<&'a Voucher> {
    vouchers.iter().filter(|v| !entries.iter().any(|e| e.voucher_id == Some(v.id))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meter::EntryKind;
    use chrono::{NaiveDate, TimeZone};

    fn t() -> Tariff {
        Tariff {
            from: NaiveDate::from_ymd_opt(2026, 7, 1).unwrap(),
            vat: 0.15,
            fixed_monthly: 210.0,
            fixed_daily: 0.0,
            blocks: vec![(350.0, 2.9046), (150.0, 3.3318), (0.0, 3.7964)],
        }
    }

    fn ms(day: u32) -> i64 {
        Local.with_ymd_and_hms(2026, 11, day, 12, 0, 0).unwrap().timestamp_millis()
    }

    fn v(id: i64, day: u32, service: Option<f64>) -> Voucher {
        Voucher {
            id,
            purchased_ms: ms(day),
            vendor: None,
            amount_rand: None,
            kwh: None,
            service_rand: service,
            other_rand: None,
            token: None,
            photo: None,
            note: None,
            created_ms: 0,
            role: "admin".into(),
        }
    }

    #[test]
    fn usual_service_from_history_then_tariff() {
        let c = check(&v(1, 10, None), &[], &[t()]);
        assert!((c.usual_service.unwrap() - 241.5).abs() < 1e-9);
        let hist = [v(1, 2, Some(201.0)), v(2, 5, Some(201.0)), v(3, 7, Some(0.0))];
        assert_eq!(check(&v(4, 10, None), &hist, &[t()]).usual_service, Some(201.0));
        assert_eq!(check(&v(4, 10, None), &[], &[]).usual_service, None);
    }

    #[test]
    fn double_service_flagged() {
        let earlier = [v(1, 3, Some(201.0))];
        let c = check(&v(2, 10, Some(402.0)), &earlier, &[t()]);
        assert!(c.double_service);
        assert!((c.days_since_service.unwrap() - 7.0).abs() < 1e-9);
        assert!(!check(&v(2, 10, Some(201.0)), &earlier, &[t()]).double_service);
    }

    #[test]
    fn tariff_mismatch_flagged() {
        let mut x = v(1, 10, Some(0.0));
        x.amount_rand = Some(500.0);
        let pred = check(&x, &[], &[t()]).predicted_vat_added.unwrap();
        x.kwh = Some(pred * 0.92);
        let c = check(&x, &[], &[t()]);
        assert!(c.mismatch);
        assert_eq!(c.better_fit, Some("vat_added"));
        // A kWh figure matching the VAT-included prediction fits that reading better.
        x.kwh = Some(c.predicted_vat_included.unwrap());
        let c = check(&x, &[], &[t()]);
        assert!(c.mismatch);
        assert_eq!(c.better_fit, Some("vat_included"));
        x.kwh = Some(pred);
        assert!(!check(&x, &[], &[t()]).mismatch);
    }

    #[test]
    fn in_hand_excludes_loaded() {
        let vs = [v(1, 3, None), v(2, 4, None)];
        let e = Entry {
            id: 1,
            ts_ms: 0,
            kind: EntryKind::Topup,
            balance_kwh: None,
            loaded_kwh: None,
            amount_rand: None,
            voucher_id: Some(1),
            photo: None,
            note: None,
            label: None,
            created_ms: 0,
            role: "admin".into(),
        };
        let h = in_hand(&vs, &[e]);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].id, 2);
    }
}
