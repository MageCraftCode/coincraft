//! Time-zone math for `time` values: the only module that imports `jiff`.
//! Mirrors the chrono-tz helpers in `state.rs` (unknown zone => Costa Rica, DST overlap => earlier
//! instant); a DST gap differs on purpose: it yields the first valid instant after the gap, not None.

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

    /// IANA name; unknown names fall back to UTC (the summary, graph and export code paths).
    pub fn parse_or_utc(name: &str) -> Tz {
        Self::try_parse(name).unwrap_or(Tz(TimeZone::UTC))
    }

    /// Exact IANA name (links such as `US/Pacific` included); jiff matches case-insensitively, so the
    /// name must be in the database's listed spellings, as chrono-tz's exact match did.
    pub fn try_parse(name: &str) -> Option<Tz> {
        static NAMES: std::sync::OnceLock<std::collections::HashSet<String>> =
            std::sync::OnceLock::new();
        NAMES
            .get_or_init(|| {
                jiff::tz::db()
                    .available()
                    .map(|n| n.as_str().to_owned())
                    .collect()
            })
            .contains(name)
            .then(|| TimeZone::get(name).ok().map(Tz))
            .flatten()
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

/// The wall-clock date and time of `t` in `tz`.
pub fn local_datetime(t: OffsetDateTime, tz: &Tz) -> PrimitiveDateTime {
    let z = tz.0.to_datetime(to_ts(t));
    PrimitiveDateTime::new(
        local_date(t, tz),
        time::Time::from_hms_nano(
            z.hour() as u8,
            z.minute() as u8,
            z.second() as u8,
            z.subsec_nanosecond() as u32,
        )
        .expect("jiff time is a valid time of day"),
    )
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
    let idx = d
        .year()
        .checked_mul(12)?
        .checked_add(i32::from(d.month() as u8) - 1)?
        .checked_add(n)?;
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
    fn add_months_from_a_day_31_walks_month_ends() {
        assert_eq!(
            add_months(date!(2026 - 01 - 31), 2),
            Some(date!(2026 - 03 - 31))
        );
        assert_eq!(add_months(date!(2026 - 01 - 31), i32::MAX), None);
    }

    #[test]
    fn zone_names() {
        // IANA links resolve; unknown names and wrong case do not (chrono-tz was exact too).
        for name in [
            "US/Pacific",
            "Etc/UTC",
            "GMT",
            "UTC",
            "Asia/Calcutta",
            "EST",
            "America/Costa_Rica",
        ] {
            assert!(Tz::try_parse(name).is_some(), "{name}");
        }
        for name in [
            "Nope/Zone",
            "",
            "america/costa_rica",
            "AMERICA/NEW_YORK",
            "utc",
            "us/pacific",
        ] {
            assert!(Tz::try_parse(name).is_none(), "{name:?}");
        }
    }

    /// Wall times around every DST transition 2020..2032 round-trip through UTC, and a time inside a
    /// spring-forward gap resolves to the transition instant.
    #[test]
    fn local_to_utc_around_dst_transitions() {
        let wall = |c: jiff::civil::DateTime| {
            PrimitiveDateTime::new(
                Date::from_calendar_date(
                    i32::from(c.year()),
                    Month::try_from(c.month() as u8).unwrap(),
                    c.day() as u8,
                )
                .unwrap(),
                time::Time::from_hms(c.hour() as u8, c.minute() as u8, 0).unwrap(),
            )
        };
        let (start, end): (Timestamp, Timestamp) = (
            "2020-01-01T00:00:00Z".parse().unwrap(),
            "2032-01-01T00:00:00Z".parse().unwrap(),
        );
        let mut gaps = 0;
        for name in [
            "America/New_York",
            "Europe/London",
            "Pacific/Auckland",
            "Australia/Lord_Howe",
            "America/Santiago",
        ] {
            let tz = Tz::parse(name);
            for tr in tz.0.following(start).take_while(|t| t.timestamp() < end) {
                let after = tz.0.to_datetime(tr.timestamp());
                for step in -8..=8i64 {
                    let c = after
                        .checked_add(jiff::SignedDuration::from_mins(step * 15))
                        .unwrap();
                    let got = local_to_utc(wall(c), &tz).unwrap();
                    // the result's own wall clock is the input, unless the input was in a gap
                    let back = tz.0.to_datetime(to_ts(got));
                    if back == c {
                        continue;
                    }
                    gaps += 1;
                    assert_eq!(
                        got.unix_timestamp(),
                        tr.timestamp().as_second(),
                        "{name} {c}"
                    );
                }
            }
        }
        assert!(gaps > 20, "{gaps}");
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
}
