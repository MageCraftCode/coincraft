//! The recurring-entry schedule: pure date math, no clock, no database.

use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Freq {
    Monthly,
    Weekly,
    Yearly,
}

impl Freq {
    pub fn as_str(self) -> &'static str {
        match self {
            Freq::Monthly => "monthly",
            Freq::Weekly => "weekly",
            Freq::Yearly => "yearly",
        }
    }

    pub fn parse(s: &str) -> Option<Freq> {
        Some(match s {
            "monthly" => Freq::Monthly,
            "weekly" => Freq::Weekly,
            "yearly" => Freq::Yearly,
            _ => return None,
        })
    }
}

/// The anchor's day in (y, m), or the month's last day when it is shorter (31st in April,
/// Feb 29 in a common year).
fn clamped(y: i32, m: u32, day: u32) -> Option<NaiveDate> {
    (1..=day)
        .rev()
        .find_map(|d| NaiveDate::from_ymd_opt(y, m, d))
}

/// The k-th occurrence (k = 0 is the anchor); None past the calendar's range.
fn nth(freq: Freq, interval: u32, anchor: NaiveDate, k: u32) -> Option<NaiveDate> {
    let n = interval.checked_mul(k)?;
    match freq {
        Freq::Weekly => anchor.checked_add_days(Days::new(7 * u64::from(n))),
        Freq::Monthly => {
            let months = anchor.year() * 12 + anchor.month0() as i32 + i32::try_from(n).ok()?;
            clamped(
                months.div_euclid(12),
                months.rem_euclid(12) as u32 + 1,
                anchor.day(),
            )
        }
        Freq::Yearly => clamped(
            anchor.year() + i32::try_from(n).ok()?,
            anchor.month(),
            anchor.day(),
        ),
    }
}

/// Every occurrence in `from..=to` (inclusive), never after `end`, in date order.
/// Weekly keeps the anchor's weekday; a month shorter than the anchor's day uses its last day.
pub fn occurrences(
    freq: Freq,
    interval: u32,
    anchor: NaiveDate,
    end: Option<NaiveDate>,
    from: NaiveDate,
    to: NaiveDate,
) -> Vec<NaiveDate> {
    let last = end.map_or(to, |e| e.min(to));
    (0..)
        .map_while(|k| nth(freq, interval, anchor, k).filter(|d| *d <= last))
        .filter(|d| *d >= from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn monthly_31_clamps() {
        let got = occurrences(
            Freq::Monthly,
            1,
            d("2026-01-31"),
            None,
            d("2026-01-01"),
            d("2026-05-31"),
        );
        assert_eq!(
            got,
            [
                d("2026-01-31"),
                d("2026-02-28"),
                d("2026-03-31"),
                d("2026-04-30"),
                d("2026-05-31")
            ]
        );
        // the clamp is per month: the next one goes back to the 31st, not the 28th
        let leap = occurrences(
            Freq::Monthly,
            1,
            d("2028-01-30"),
            None,
            d("2028-02-01"),
            d("2028-03-31"),
        );
        assert_eq!(leap, [d("2028-02-29"), d("2028-03-30")]);
    }

    #[test]
    fn yearly_feb29() {
        let got = occurrences(
            Freq::Yearly,
            1,
            d("2024-02-29"),
            None,
            d("2024-01-01"),
            d("2028-12-31"),
        );
        assert_eq!(
            got,
            [
                d("2024-02-29"),
                d("2025-02-28"),
                d("2026-02-28"),
                d("2027-02-28"),
                d("2028-02-29")
            ]
        );
    }

    #[test]
    fn weekly_crosses_month() {
        let got = occurrences(
            Freq::Weekly,
            1,
            d("2026-10-28"),
            None,
            d("2026-10-29"),
            d("2026-11-18"),
        );
        assert_eq!(got, [d("2026-11-04"), d("2026-11-11"), d("2026-11-18")]);
    }

    #[test]
    fn interval_2() {
        let m = occurrences(
            Freq::Monthly,
            2,
            d("2026-01-15"),
            None,
            d("2026-01-01"),
            d("2026-07-31"),
        );
        assert_eq!(
            m,
            [
                d("2026-01-15"),
                d("2026-03-15"),
                d("2026-05-15"),
                d("2026-07-15")
            ]
        );
        let w = occurrences(
            Freq::Weekly,
            2,
            d("2026-11-02"),
            None,
            d("2026-11-01"),
            d("2026-12-01"),
        );
        assert_eq!(w, [d("2026-11-02"), d("2026-11-16"), d("2026-11-30")]);
        let y = occurrences(
            Freq::Yearly,
            2,
            d("2026-06-01"),
            None,
            d("2026-01-01"),
            d("2031-01-01"),
        );
        assert_eq!(y, [d("2026-06-01"), d("2028-06-01"), d("2030-06-01")]);
    }

    #[test]
    fn end_date_inclusive() {
        let got = occurrences(
            Freq::Monthly,
            1,
            d("2026-01-10"),
            Some(d("2026-03-10")),
            d("2026-01-01"),
            d("2026-12-31"),
        );
        assert_eq!(got, [d("2026-01-10"), d("2026-02-10"), d("2026-03-10")]);
        // `to` is inclusive too
        let got = occurrences(
            Freq::Weekly,
            1,
            d("2026-11-02"),
            None,
            d("2026-11-02"),
            d("2026-11-09"),
        );
        assert_eq!(got, [d("2026-11-02"), d("2026-11-09")]);
    }

    #[test]
    fn range_empty_before_anchor() {
        let got = occurrences(
            Freq::Monthly,
            1,
            d("2026-06-15"),
            None,
            d("2026-01-01"),
            d("2026-06-14"),
        );
        assert!(got.is_empty());
        let got = occurrences(
            Freq::Monthly,
            1,
            d("2026-06-15"),
            Some(d("2026-06-20")),
            d("2026-07-01"),
            d("2026-09-01"),
        );
        assert!(got.is_empty());
    }
}
