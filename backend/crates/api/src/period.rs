//! Financial months. A user's period starts on `start_day` (1..=28) and ends the day before
//! the next start; it is named `YYYY-MM` after the month it starts in. Day 1 is the calendar
//! month. Entries are stored by date, so changing the start day re-buckets all history
//! (budget carry, limit versions, planning); nothing is migrated.
//!
//! Recurring rules, installments and the imported-data reconciliation stay on calendar dates.

use crate::{error::AppError, state};
use chrono::{DateTime, Datelike, Months, NaiveDate, Utc};

/// First day of the period labelled by the month containing `label`.
pub fn period_start(label: NaiveDate, start_day: u32) -> NaiveDate {
    label.with_day(start_day.clamp(1, 28)).unwrap_or(label)
}

/// The period named after `year`-`month`: `(first day, first day of the next period)`.
pub fn period_bounds(year: i32, month: u32, start_day: u32) -> Option<(NaiveDate, NaiveDate)> {
    let label = NaiveDate::from_ymd_opt(year, month, 1)?;
    let next = label.checked_add_months(Months::new(1))?;
    Some((
        period_start(label, start_day),
        period_start(next, start_day),
    ))
}

/// The first-of-month label of the period holding `date`.
pub fn label_of(date: NaiveDate, start_day: u32) -> NaiveDate {
    let first = date.with_day(1).unwrap_or(date);
    if date.day() >= start_day.clamp(1, 28) {
        first
    } else {
        first.checked_sub_months(Months::new(1)).unwrap_or(first)
    }
}

/// `YYYY-MM` ⇒ its local midnights in `tz`: `[start, next start)`.
pub fn month_range(
    m: &str,
    start_day: u32,
    tz: &str,
) -> Result<(DateTime<Utc>, DateTime<Utc>), AppError> {
    let (s, e) = parse_label(m)
        .and_then(|l| period_bounds(l.year(), l.month(), start_day))
        .ok_or(AppError::Validation("invalid_date"))?;
    let at = |d| state::local_midnight(d, tz);
    Ok((
        at(s).ok_or(AppError::Validation("invalid_date"))?,
        at(e).ok_or(AppError::Validation("invalid_date"))?,
    ))
}

fn parse_label(m: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(&format!("{m}-01"), "%Y-%m-%d")
        .ok()
        .filter(|d| d.format("%Y-%m").to_string() == m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn day_one_is_the_calendar_month() {
        assert_eq!(
            period_bounds(2026, 2, 1),
            Some((d(2026, 2, 1), d(2026, 3, 1)))
        );
        assert_eq!(label_of(d(2026, 11, 13), 1), d(2026, 11, 1));
    }

    #[test]
    fn start_15_spans_two_months_and_rolls_the_year() {
        assert_eq!(
            period_bounds(2026, 11, 15),
            Some((d(2026, 11, 15), d(2026, 12, 15)))
        );
        assert_eq!(
            period_bounds(2026, 12, 15),
            Some((d(2026, 12, 15), d(2027, 1, 15)))
        );
        // 14 Jan is still December's period; 15 Jan opens January's.
        assert_eq!(label_of(d(2027, 1, 14), 15), d(2026, 12, 1));
        assert_eq!(label_of(d(2027, 1, 15), 15), d(2027, 1, 1));
        assert_eq!(label_of(d(2026, 11, 13), 15), d(2026, 10, 1));
    }

    #[test]
    fn start_28_around_february() {
        assert_eq!(
            period_bounds(2027, 1, 28),
            Some((d(2027, 1, 28), d(2027, 2, 28)))
        );
        assert_eq!(
            period_bounds(2027, 2, 28),
            Some((d(2027, 2, 28), d(2027, 3, 28)))
        );
        // 27 Feb ends January's period; 28 and 29 Feb are February's.
        assert_eq!(label_of(d(2028, 2, 27), 28), d(2028, 1, 1));
        assert_eq!(label_of(d(2028, 2, 28), 28), d(2028, 2, 1));
        assert_eq!(label_of(d(2028, 2, 29), 28), d(2028, 2, 1));
        assert_eq!(label_of(d(2027, 3, 1), 28), d(2027, 2, 1));
    }

    #[test]
    fn month_range_rejects_garbage() {
        assert!(month_range("2026-13", 15, "UTC").is_err());
        assert!(month_range("2026-1", 15, "UTC").is_err());
        let (a, b) = month_range("2026-11", 15, "UTC").unwrap();
        assert_eq!(
            (a.to_rfc3339(), b.to_rfc3339()),
            (
                "2026-11-15T00:00:00+00:00".into(),
                "2026-12-15T00:00:00+00:00".into()
            )
        );
    }
}
