//! Prepaid block-tariff pricing, the same rules as the browser's
//! `web/src/lib/cost.ts` (`priceDays`).

use chrono::{Datelike, NaiveDate};

use crate::config::Tariff;

/// The tariff in force on `day`: the latest with `from` ≤ day.
pub fn tariff_on(tariffs: &[Tariff], day: NaiveDate) -> Option<&Tariff> {
    tariffs.iter().filter(|t| t.from <= day).max_by_key(|t| t.from)
}

/// Energy cost (excl. VAT) of `kwh` taken after `used` kWh this month.
fn through_blocks(mut used: f64, mut kwh: f64, t: &Tariff) -> f64 {
    let mut cost = 0.0;
    let mut floor = 0.0;
    for (i, &(size, price)) in t.blocks.iter().enumerate() {
        if kwh <= 0.0 {
            break;
        }
        let ceil = if i == t.blocks.len() - 1 { f64::INFINITY } else { floor + size };
        let take = kwh.min((ceil - used.max(floor)).max(0.0));
        if take > 0.0 {
            cost += take * price;
            kwh -= take;
            used += take;
        }
        floor = ceil;
    }
    cost
}

/// kWh bought with `rand` (excl. VAT) after `used` kWh this month: the
/// inverse of `through_blocks`.
pub fn kwh_for(mut used: f64, mut rand: f64, t: &Tariff) -> f64 {
    let mut kwh = 0.0;
    let mut floor = 0.0;
    for (i, &(size, price)) in t.blocks.iter().enumerate() {
        if rand <= 0.0 {
            break;
        }
        let last = i == t.blocks.len() - 1;
        let ceil = if last { f64::INFINITY } else { floor + size };
        let room = (ceil - used.max(floor)).max(0.0);
        if room > 0.0 && price > 0.0 {
            let take = if last { rand / price } else { (rand / price).min(room) };
            kwh += take;
            rand -= take * price;
            used += take;
        }
        floor = ceil;
    }
    kwh
}

/// Energy cost incl. VAT per `(local date, kWh)` day. Days must be in date
/// order and include every earlier day of their month that is wanted in the
/// block position: it carries across days and resets when the month changes.
/// A day with no tariff in force gives `None` (its kWh still count towards
/// the month's blocks).
pub fn price_days(days: &[(NaiveDate, f64)], tariffs: &[Tariff]) -> Vec<Option<f64>> {
    let mut month = None;
    let mut used = 0.0;
    days.iter()
        .map(|&(day, kwh)| {
            let m = (day.year(), day.month());
            if month != Some(m) {
                month = Some(m);
                used = 0.0;
            }
            let kw = kwh.max(0.0);
            let cost = tariff_on(tariffs, day).map(|t| through_blocks(used, kw, t) * (1.0 + t.vat));
            used += kw;
            cost
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Tariff {
        Tariff {
            from: date("2026-07-01"),
            vat: 0.15,
            fixed_monthly: 210.0,
            fixed_daily: 0.0,
            blocks: vec![(350.0, 2.9046), (150.0, 3.3318), (0.0, 3.7964)],
        }
    }

    fn date(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn d(s: &str, kwh: f64) -> (NaiveDate, f64) {
        (date(s), kwh)
    }

    fn close(a: Option<f64>, b: f64) {
        let a = a.expect("priced");
        assert!((a - b).abs() < 1e-6, "{a} vs {b}");
    }

    #[test]
    fn kwh_for_inverts_blocks() {
        for used in [0.0, 300.0, 600.0] {
            let kwh = kwh_for(used, 500.0, &t());
            assert!((through_blocks(used, kwh, &t()) - 500.0).abs() < 1e-6, "used {used}");
        }
    }

    #[test]
    fn tariff_on_picks_latest_on_or_before() {
        let later = Tariff { from: date("2027-07-01"), ..t() };
        let both = [t(), later.clone()];
        assert_eq!(tariff_on(&both, date("2026-06-30")), None);
        assert_eq!(tariff_on(&both, date("2026-07-01")), Some(&both[0]));
        assert_eq!(tariff_on(&both, date("2027-06-30")), Some(&both[0]));
        assert_eq!(tariff_on(&both, date("2027-07-01")), Some(&both[1]));
        assert_eq!(tariff_on(&[], date("2027-08-01")), None);
    }

    #[test]
    fn carries_block_position_across_days_in_a_month() {
        let p = price_days(&[d("2026-11-01", 200.0), d("2026-11-02", 200.0)], &[t()]);
        assert_eq!(p.len(), 2);
        close(p[0], 200.0 * 2.9046 * 1.15);
        close(p[1], (150.0 * 2.9046 + 50.0 * 3.3318) * 1.15);
    }

    #[test]
    fn resets_blocks_at_a_month_change() {
        let p = price_days(&[d("2026-10-31", 400.0), d("2026-11-01", 10.0)], &[t()]);
        close(p[1], 10.0 * 2.9046 * 1.15);
    }

    #[test]
    fn reaches_the_last_block_beyond_500_kwh() {
        let p = price_days(&[d("2026-11-01", 600.0)], &[t()]);
        close(p[0], (350.0 * 2.9046 + 150.0 * 3.3318 + 100.0 * 3.7964) * 1.15);
    }

    #[test]
    fn none_before_any_tariff() {
        assert_eq!(price_days(&[d("2026-06-30", 5.0)], &[t()]), vec![None]);
        assert_eq!(price_days(&[d("2026-11-01", 5.0)], &[]), vec![None]);
    }

    #[test]
    fn uses_each_days_tariff_when_it_changes() {
        let next = Tariff { from: date("2027-07-01"), vat: 0.0, blocks: vec![(0.0, 4.0)], ..t() };
        let p = price_days(&[d("2027-06-30", 10.0), d("2027-07-01", 10.0)], &[t(), next]);
        close(p[0], 10.0 * 2.9046 * 1.15);
        close(p[1], 40.0);
    }

    #[test]
    fn unpriced_days_still_advance_the_month() {
        let late = Tariff { from: date("2026-11-02"), ..t() };
        let p = price_days(&[d("2026-11-01", 350.0), d("2026-11-02", 10.0)], &[late]);
        assert_eq!(p[0], None);
        close(p[1], 10.0 * 3.3318 * 1.15);
    }

    #[test]
    fn negative_kwh_counts_as_zero() {
        let p = price_days(&[d("2026-11-01", -5.0), d("2026-11-02", 10.0)], &[t()]);
        close(p[0], 0.0);
        close(p[1], 10.0 * 2.9046 * 1.15);
    }
}
