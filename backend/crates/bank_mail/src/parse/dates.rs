use regex::Regex;
use std::sync::OnceLock;
use time::{Date, Month, OffsetDateTime, Time, UtcOffset, macros::offset};

/// Costa Rica has been UTC-6 all year with no DST since 1992; bank mails are recent.
/// shortcut: a fixed offset, not the tz database, so pre-1992 dates would be an hour off.
pub(crate) const COSTA_RICA: UtcOffset = offset!(-6);

/// Costa Rica local `DD-MM-YYYY` / `DD/MM/YYYY` / `D/M/YYYY` + `HH:MM[:SS]` with optional
/// `a.m.`/`p.m.`/`AM`/`PM`, as UTC. `12:xx a.m.` is 00:xx, `12:xx p.m.` is 12:xx.
pub fn local_dt(date: &str, time: &str) -> Option<OffsetDateTime> {
    static RE: OnceLock<[Regex; 2]> = OnceLock::new();
    let [dre, tre] = RE.get_or_init(|| {
        [
            Regex::new(r"^(\d{1,2})[-/](\d{1,2})[-/](\d{4})$").expect("static regex"),
            Regex::new(r"^(\d{1,2}):(\d{2})(?::(\d{2}))?([ap]m)?$").expect("static regex"),
        ]
    });
    let dc = dre.captures(date.trim())?;
    let day = Date::from_calendar_date(
        dc[3].parse().ok()?,
        Month::try_from(dc[2].parse::<u8>().ok()?).ok()?,
        dc[1].parse().ok()?,
    )
    .ok()?;
    let t: String = time
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '.')
        .collect::<String>()
        .to_lowercase();
    let tc = tre.captures(&t)?;
    let mut h: u8 = tc[1].parse().ok()?;
    if let Some(ap) = tc.get(4).map(|m| m.as_str()) {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = h % 12 + if ap == "pm" { 12 } else { 0 };
    }
    let s = tc.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
    let t = Time::from_hms(h, tc[2].parse().ok()?, s).ok()?;
    Some(
        day.with_time(t)
            .assume_offset(COSTA_RICA)
            .to_offset(UtcOffset::UTC),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(s: &str) -> Option<OffsetDateTime> {
        Some(OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).unwrap())
    }

    #[test]
    fn midnight_am() {
        assert_eq!(
            local_dt("01-11-2026", "12:05 a.m."),
            z("2026-11-01T06:05:00Z")
        );
    }

    #[test]
    fn pm_noon() {
        assert_eq!(
            local_dt("10/11/2026", "12:33 p.m."),
            z("2026-11-10T18:33:00Z")
        );
        assert_eq!(
            local_dt("1/2/2026", "09:05:07 PM"),
            z("2026-02-02T03:05:07Z")
        );
        assert_eq!(local_dt("1/2/2026", "13:00"), z("2026-02-01T19:00:00Z"));
        assert_eq!(local_dt("1/2/2026", "13:00 pm"), None);
        assert_eq!(local_dt("31/02/2026", "10:00"), None);
    }
}
