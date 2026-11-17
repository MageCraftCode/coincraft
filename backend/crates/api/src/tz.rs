//! Time-zone math for `time` values: the only module that imports `jiff`.
//! Mirrors the chrono-tz helpers in `state.rs` (unknown zone => Costa Rica, DST overlap => earlier
//! instant); a DST gap differs on purpose: it yields the first valid instant after the gap, not None.
#![allow(dead_code)] // shortcut: callers still use chrono; remove when they switch to this module.

use jiff::{Timestamp, civil, tz::TimeZone};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime};

pub const DEFAULT_TZ: &str = "America/Costa_Rica";

#[derive(Clone, Debug)]
pub struct Tz(TimeZone);

impl Tz {
    /// IANA name; unknown names fall back to Costa Rica like `state::local_date` does today.
    pub fn parse(name: &str) -> Tz {
        Self::try_parse(name)
            .or_else(|| Self::try_parse(DEFAULT_TZ))
            .expect("bundled tz database has America/Costa_Rica")
    }

    pub fn try_parse(name: &str) -> Option<Tz> {
        TimeZone::get(name).ok().map(Tz)
    }
}

fn to_ts(t: OffsetDateTime) -> Timestamp {
    let n = t.unix_timestamp_nanos();
    Timestamp::from_nanosecond(n).unwrap_or(if n < 0 {
        Timestamp::MIN
    } else {
        Timestamp::MAX
    })
}

fn from_ts(t: Timestamp) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(t.as_nanosecond()).ok()
}

fn to_civil(d: Date, h: i8, mi: i8) -> Option<civil::DateTime> {
    civil::DateTime::new(
        i16::try_from(d.year()).ok()?,
        d.month() as i8,
        d.day() as i8,
        h,
        mi,
        0,
        0,
    )
    .ok()
}

/// The calendar date of `t` in `tz`.
pub fn local_date(t: OffsetDateTime, tz: &Tz) -> Date {
    let z = tz.0.to_datetime(to_ts(t));
    Date::from_calendar_date(
        i32::from(z.year()),
        Month::try_from(z.month() as u8).expect("jiff month is 1..=12"),
        z.day() as u8,
    )
    .expect("jiff date is a valid calendar date")
}

/// Local `d hh:mm` as a UTC instant. Overlap: the earlier instant. Gap: the first instant after it.
pub fn local_to_utc(dt: PrimitiveDateTime, tz: &Tz) -> Option<OffsetDateTime> {
    let c = to_civil(dt.date(), dt.hour() as i8, dt.minute() as i8)?;
    // `compatible` takes the earlier instant on overlap; on a gap it shifts forward by the gap length.
    let ts = tz.0.to_ambiguous_timestamp(c).compatible().ok()?;
    let local = tz.0.to_datetime(ts);
    if local == c {
        return from_ts(ts);
    }
    // Gap: the latest transition at or before the shifted instant is the gap's end.
    let end =
        tz.0.preceding(ts.checked_add(jiff::SignedDuration::from_nanos(1)).ok()?)
            .next()?;
    from_ts(end.timestamp())
}

/// Start of local day `d` in `tz`.
pub fn local_midnight(d: Date, tz: &Tz) -> Option<OffsetDateTime> {
    local_to_utc(d.midnight(), tz)
}

/// `d` plus `n` months (negative goes back), clamping the day: 31 Jan + 1 = 28/29 Feb.
pub fn add_months(d: Date, n: i32) -> Option<Date> {
    let idx = d.year().checked_mul(12)? + i32::from(d.month() as u8) - 1 + n;
    let (y, m) = (
        idx.div_euclid(12),
        Month::try_from(idx.rem_euclid(12) as u8 + 1).ok()?,
    );
    Date::from_calendar_date(y, m, d.day().min(m.length(y))).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::{format_description::well_known::Rfc3339, macros::date};

    const ZONES: [&str; 5] = [
        "America/Costa_Rica",
        "America/New_York",
        "Pacific/Auckland",
        "Asia/Kolkata",
        "UTC",
    ];

    fn at(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &Rfc3339).unwrap()
    }

    #[test]
    fn local_midnight_round_trips_over_two_years() {
        for name in ZONES {
            let tz = Tz::parse(name);
            let mut d = date!(2025 - 01 - 01);
            while d < date!(2027 - 01 - 01) {
                let m = local_midnight(d, &tz).unwrap();
                assert_eq!(local_date(m, &tz), d, "{name} {d}");
                // one second earlier is the previous local day
                assert_eq!(
                    local_date(m - time::Duration::seconds(1), &tz),
                    d.previous_day().unwrap(),
                    "{name} {d}"
                );
                d = d.next_day().unwrap();
            }
        }
    }

    #[test]
    fn new_york_spring_gap_resolves_after_the_gap() {
        let tz = Tz::parse("America/New_York");
        // 02:30 on 2026-03-08 does not exist; the gap ends at 03:00 EDT = 07:00Z.
        let t = local_to_utc(date!(2026 - 03 - 08).with_hms(2, 30, 0).unwrap(), &tz).unwrap();
        assert_eq!(t, at("2026-03-08T07:00:00Z"));
        assert_eq!(
            local_to_utc(date!(2026 - 03 - 08).with_hms(3, 0, 0).unwrap(), &tz).unwrap(),
            t
        );
        // a real midnight on that day is unaffected (EST, UTC-5)
        assert_eq!(
            local_midnight(date!(2026 - 03 - 08), &tz).unwrap(),
            at("2026-03-08T05:00:00Z")
        );
    }

    #[test]
    fn new_york_fall_fold_takes_the_earlier_instant() {
        let tz = Tz::parse("America/New_York");
        // 01:30 happens twice on 2026-11-01: 05:30Z (EDT) then 06:30Z (EST).
        let t = local_to_utc(date!(2026 - 11 - 01).with_hms(1, 30, 0).unwrap(), &tz).unwrap();
        assert_eq!(t, at("2026-11-01T05:30:00Z"));
        assert_eq!(
            local_date(at("2026-11-01T06:30:00Z"), &tz),
            date!(2026 - 11 - 01)
        );
    }

    #[test]
    fn midnight_swallowed_by_dst_gap_is_the_first_instant_after() {
        // America/Sao_Paulo skipped 2018-11-04 00:00 -> 01:00 (UTC-3 -> UTC-2).
        let tz = Tz::parse("America/Sao_Paulo");
        assert_eq!(
            local_midnight(date!(2018 - 11 - 04), &tz).unwrap(),
            at("2018-11-04T03:00:00Z")
        );
    }

    #[test]
    fn late_night_groups_under_the_local_date() {
        let tz = Tz::parse("America/Costa_Rica");
        // 23:30 on the 15th in Costa Rica is already the 16th in UTC.
        let t = at("2026-10-16T05:30:00Z");
        assert_eq!(t.date(), date!(2026 - 10 - 16));
        assert_eq!(local_date(t, &tz), date!(2026 - 10 - 15));
    }

    #[test]
    fn add_months_clamps_the_day() {
        assert_eq!(
            add_months(date!(2026 - 01 - 31), 1),
            Some(date!(2026 - 02 - 28))
        );
        assert_eq!(
            add_months(date!(2028 - 01 - 31), 1),
            Some(date!(2028 - 02 - 29))
        );
        assert_eq!(
            add_months(date!(2026 - 03 - 31), -1),
            Some(date!(2026 - 02 - 28))
        );
        assert_eq!(
            add_months(date!(2026 - 12 - 15), 1),
            Some(date!(2027 - 01 - 15))
        );
        assert_eq!(
            add_months(date!(2026 - 01 - 15), -2),
            Some(date!(2025 - 11 - 15))
        );
    }

    #[test]
    fn month_start_day_1_15_31_over_february() {
        // period start = start_day clamped to the month length, as the budget period code needs.
        let start = |label: Date, day: u8| {
            label
                .replace_day(day.min(label.month().length(label.year())))
                .unwrap()
        };
        let feb = |y| Date::from_calendar_date(y, Month::February, 1).unwrap();
        assert_eq!(start(feb(2026), 1), date!(2026 - 02 - 01));
        assert_eq!(start(feb(2026), 15), date!(2026 - 02 - 15));
        assert_eq!(start(feb(2026), 31), date!(2026 - 02 - 28));
        assert_eq!(start(feb(2028), 31), date!(2028 - 02 - 29));
        // and add_months from a day-31 start walks month ends without drifting back to 28
        assert_eq!(
            add_months(date!(2026 - 01 - 31), 2),
            Some(date!(2026 - 03 - 31))
        );
    }

    #[test]
    fn rfc3339_fraction_lengths_parse_equal() {
        assert_eq!(
            at("2026-10-16T05:30:00.1234Z"),
            at("2026-10-16T05:30:00.123400Z")
        );
        let t = at("2026-10-16T05:30:00.1234Z");
        assert_eq!(from_ts(to_ts(t)), Some(t));
    }

    #[test]
    fn invalid_zone_falls_back_to_costa_rica() {
        let t = at("2026-10-16T05:59:00Z");
        assert_eq!(
            local_date(t, &Tz::parse("Nope/Zone")),
            date!(2026 - 10 - 15)
        );
        assert!(Tz::try_parse("Nope/Zone").is_none());
    }

    /// The new helpers agree with the chrono-tz ones in `state.rs` on pseudo-random instants and zones.
    #[test]
    fn parity_with_chrono_helpers() {
        let names = [
            "America/Costa_Rica",
            "America/New_York",
            "Pacific/Auckland",
            "Asia/Kolkata",
            "UTC",
            "Europe/London",
            "Australia/Lord_Howe",
            "America/Sao_Paulo",
            "Nope/Zone",
            "Asia/Kathmandu",
        ];
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for i in 0..4000 {
            x = x
                .wrapping_mul(0x5851_F42D_4C95_7F2D)
                .wrapping_add(0x1405_7B7E_F767_814F);
            let secs = 946_684_800 + (x >> 33) as i64 % 1_262_304_000; // 2000..2040
            let name = names[i % names.len()];
            let (tz, ch) = (
                Tz::parse(name),
                chrono::DateTime::from_timestamp(secs, 0).unwrap(),
            );
            let t = OffsetDateTime::from_unix_timestamp(secs).unwrap();

            let want = crate::state::local_date(ch, name);
            let got = local_date(t, &tz);
            assert_eq!(
                (got.year(), got.month() as u32, got.day() as u32),
                {
                    use chrono::Datelike;
                    (want.year(), want.month(), want.day())
                },
                "{name} {secs}"
            );

            // midnight of that local day: identical whenever chrono finds one
            if let Some(w) = crate::state::local_midnight(want, name) {
                assert_eq!(
                    local_midnight(got, &tz).unwrap().unix_timestamp(),
                    w.timestamp(),
                    "{name} {secs}"
                );
            }
            // wall-clock time of day (covers folds): same instant as chrono, unless chrono hit a gap
            let local = t.replace_date(got).replace_time(
                time::Time::from_hms((x % 24) as u8, (x >> 8) as u8 % 60, 0).unwrap(),
            );
            let nd =
                chrono::NaiveDate::from_ymd_opt(got.year(), got.month() as u32, got.day() as u32)
                    .unwrap();
            let nt = nd
                .and_hms_opt(local.hour() as u32, local.minute() as u32, 0)
                .unwrap();
            if let Some(w) = crate::state::local_to_utc(nt, name) {
                let g = local_to_utc(PrimitiveDateTime::new(got, local.time()), &tz).unwrap();
                assert_eq!(g.unix_timestamp(), w.timestamp(), "{name} {nt}");
            }
        }
    }
}
