use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use chrono_tz::America::Costa_Rica;
use regex::Regex;
use std::sync::OnceLock;

/// Costa Rica local `DD-MM-YYYY` / `DD/MM/YYYY` / `D/M/YYYY` + `HH:MM[:SS]` with optional
/// `a.m.`/`p.m.`/`AM`/`PM`, as UTC. `12:xx a.m.` is 00:xx, `12:xx p.m.` is 12:xx.
pub fn local_dt(date: &str, time: &str) -> Option<DateTime<Utc>> {
    static RE: OnceLock<[Regex; 2]> = OnceLock::new();
    let [dre, tre] = RE.get_or_init(|| {
        [
            Regex::new(r"^(\d{1,2})[-/](\d{1,2})[-/](\d{4})$").expect("static regex"),
            Regex::new(r"^(\d{1,2}):(\d{2})(?::(\d{2}))?([ap]m)?$").expect("static regex"),
        ]
    });
    let dc = dre.captures(date.trim())?;
    let day = NaiveDate::from_ymd_opt(
        dc[3].parse().ok()?,
        dc[2].parse().ok()?,
        dc[1].parse().ok()?,
    )?;
    let t: String = time
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '.')
        .collect::<String>()
        .to_lowercase();
    let tc = tre.captures(&t)?;
    let mut h: u32 = tc[1].parse().ok()?;
    if let Some(ap) = tc.get(4).map(|m| m.as_str()) {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = h % 12 + if ap == "pm" { 12 } else { 0 };
    }
    let s = tc.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
    let naive = day.and_hms_opt(h, tc[2].parse().ok()?, s)?;
    Some(
        Costa_Rica
            .from_local_datetime(&naive)
            .single()?
            .with_timezone(&Utc),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(s: &str) -> Option<DateTime<Utc>> {
        Some(s.parse().unwrap())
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
