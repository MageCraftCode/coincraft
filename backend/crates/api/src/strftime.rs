//! The strftime subset an FX source's `date_format` may use: literals plus date items only.
//! Mirrors what chrono's `%`-parser allowed (and printed) before chrono was dropped; time and zone
//! items, unknown specifiers and padding on composite items are rejected, never ignored.

use time::Date;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pad {
    Zero,
    Space,
    None,
}

#[derive(Clone, Copy, Debug)]
enum Num {
    Year,
    YearDiv100,
    YearMod100,
    IsoYear,
    IsoYearMod100,
    Month,
    Day,
    WeekFromSun,
    WeekFromMon,
    IsoWeek,
    DaysFromSun,
    WeekdayFromMon,
    Ordinal,
}

#[derive(Clone, Copy, Debug)]
enum Name {
    ShortMonth,
    LongMonth,
    ShortWeekday,
    LongWeekday,
}

#[derive(Clone, Debug)]
enum Item {
    Lit(char),
    Num(Num, Pad),
    Name(Name),
}

/// A parsed format: `parse` is the validator and `format` the printer, so they cannot disagree.
#[derive(Debug)]
pub struct Format(Vec<Item>);

pub fn parse(f: &str) -> Option<Format> {
    use Item::{Lit, Num as N};
    let z = Pad::Zero;
    let mut out = Vec::new();
    let mut it = f.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(Lit(c));
            continue;
        }
        let mut spec = it.next()?;
        let pad = match spec {
            '-' => Some(Pad::None),
            '0' => Some(z),
            '_' => Some(Pad::Space),
            _ => None,
        };
        if pad.is_some() {
            spec = it.next()?;
        }
        let single = match spec {
            'A' => Item::Name(Name::LongWeekday),
            'B' => Item::Name(Name::LongMonth),
            'a' => Item::Name(Name::ShortWeekday),
            'b' | 'h' => Item::Name(Name::ShortMonth),
            'C' => N(Num::YearDiv100, z),
            'G' => N(Num::IsoYear, z),
            'g' => N(Num::IsoYearMod100, z),
            'U' => N(Num::WeekFromSun, z),
            'V' => N(Num::IsoWeek, z),
            'W' => N(Num::WeekFromMon, z),
            'Y' => N(Num::Year, z),
            'd' => N(Num::Day, z),
            'e' => N(Num::Day, Pad::Space),
            'j' => N(Num::Ordinal, z),
            'm' => N(Num::Month, z),
            'u' => N(Num::WeekdayFromMon, Pad::None),
            'w' => N(Num::DaysFromSun, Pad::None),
            'y' => N(Num::YearMod100, z),
            // Composite or literal items take no padding modifier.
            _ if pad.is_some() => return None,
            '%' => Lit('%'),
            'n' => Lit('\n'),
            't' => Lit('\t'),
            'D' | 'x' => {
                out.extend([N(Num::Month, z), Lit('/'), N(Num::Day, z), Lit('/')]);
                N(Num::YearMod100, z)
            }
            'F' => {
                out.extend([N(Num::Year, z), Lit('-'), N(Num::Month, z), Lit('-')]);
                N(Num::Day, z)
            }
            'v' => {
                out.extend([
                    N(Num::Day, Pad::Space),
                    Lit('-'),
                    Item::Name(Name::ShortMonth),
                    Lit('-'),
                ]);
                N(Num::Year, z)
            }
            _ => return None,
        };
        out.push(match (single, pad) {
            (Item::Num(n, _), Some(p)) => Item::Num(n, p),
            (Item::Name(_) | Item::Lit(_), Some(_)) => return None,
            (s, None) => s,
        });
    }
    Some(Format(out))
}

fn two(o: &mut String, v: u8, pad: Pad) {
    match (v / 10, pad) {
        (0, Pad::None) => {}
        (0, Pad::Space) => o.push(' '),
        (tens, _) => o.push((b'0' + tens) as char),
    }
    o.push((b'0' + v % 10) as char);
}

fn year(o: &mut String, y: i32, pad: Pad) {
    let sign = !(0..10_000).contains(&y);
    let s = match (pad, sign) {
        (Pad::None, false) => format!("{y}"),
        (Pad::Zero, false) => format!("{y:04}"),
        (Pad::Space, false) => format!("{y:4}"),
        (Pad::None, true) => format!("{y:+}"),
        (Pad::Zero, true) => format!("{y:+05}"),
        (Pad::Space, true) => format!("{y:+5}"),
    };
    o.push_str(&s);
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

impl Format {
    pub fn format(&self, d: Date) -> String {
        let mut o = String::new();
        let (iso_year, iso_week, _) = d.to_iso_week_date();
        for item in &self.0 {
            match *item {
                Item::Lit(c) => o.push(c),
                Item::Name(n) => {
                    let m = MONTHS[d.month() as usize - 1];
                    let w = DAYS[d.weekday().number_days_from_sunday() as usize];
                    o.push_str(match n {
                        Name::LongMonth => m,
                        Name::ShortMonth => &m[..3],
                        Name::LongWeekday => w,
                        Name::ShortWeekday => &w[..3],
                    });
                }
                Item::Num(n, p) => match n {
                    Num::Year => year(&mut o, d.year(), p),
                    Num::IsoYear => year(&mut o, iso_year, p),
                    Num::YearDiv100 => two(&mut o, d.year().div_euclid(100) as u8, p),
                    Num::YearMod100 => two(&mut o, d.year().rem_euclid(100) as u8, p),
                    Num::IsoYearMod100 => two(&mut o, iso_year.rem_euclid(100) as u8, p),
                    Num::Month => two(&mut o, u8::from(d.month()), p),
                    Num::Day => two(&mut o, d.day(), p),
                    Num::WeekFromSun => two(&mut o, d.sunday_based_week(), p),
                    Num::WeekFromMon => two(&mut o, d.monday_based_week(), p),
                    Num::IsoWeek => two(&mut o, iso_week, p),
                    Num::DaysFromSun => {
                        o.push_str(&d.weekday().number_days_from_sunday().to_string())
                    }
                    Num::WeekdayFromMon => {
                        o.push_str(&d.weekday().number_from_monday().to_string())
                    }
                    Num::Ordinal => match p {
                        Pad::None => o.push_str(&d.ordinal().to_string()),
                        Pad::Zero => o.push_str(&format!("{:03}", d.ordinal())),
                        Pad::Space => o.push_str(&format!("{:3}", d.ordinal())),
                    },
                },
            }
        }
        o
    }
}

/// `n` digits at the start of `s` (1..=`max`), plus the rest.
fn digits(s: &str, max: usize) -> Option<(i64, &str)> {
    let n = s.bytes().take(max).take_while(u8::is_ascii_digit).count();
    (n > 0).then(|| (s[..n].parse().expect("ascii digits"), &s[n..]))
}

/// Name at the start of `s`: the full name when present, else its three-letter prefix, ignoring case.
fn name<'a>(s: &'a str, names: &[&str], long: bool) -> Option<(usize, &'a str)> {
    let head = |n: usize| s.get(..n).filter(|h| !h.is_empty());
    names
        .iter()
        .position(|full| head(3).is_some_and(|h| h.eq_ignore_ascii_case(&full[..3])))
        .map(|i| {
            let rest = &s[3..];
            let tail = &names[i][3..];
            let longer = long
                && rest
                    .get(..tail.len())
                    .is_some_and(|t| t.eq_ignore_ascii_case(tail));
            (i, if longer { &rest[tail.len()..] } else { rest })
        })
}

impl Format {
    /// Reads a whole string the way chrono's `NaiveDate::parse_from_str` did for the items that can
    /// name a date: year, month, day, ordinal and names, with numeric fields skipping leading blanks.
    /// shortcut: week-number and ISO-year items (`%U %W %V %G %g %u %w`) print but never parse (None);
    /// a source whose dates arrive that way would need them added here.
    pub fn parse_date(&self, s: &str) -> Option<Date> {
        let (mut y, mut c, mut yy, mut m, mut d, mut j, mut wd) =
            (None, None, None, None, None, None, None);
        fn set<T: PartialEq>(slot: &mut Option<T>, v: T) -> Option<()> {
            (slot
                .replace(v)
                .is_none_or(|old| slot.as_ref() == Some(&old)))
            .then_some(())
        }
        let mut s = s;
        for item in &self.0 {
            match *item {
                Item::Lit(l) if l.is_whitespace() => s = s.trim_start(),
                Item::Lit(l) => s = s.strip_prefix(l)?,
                Item::Name(Name::ShortMonth | Name::LongMonth) => {
                    let long = matches!(item, Item::Name(Name::LongMonth));
                    let (i, rest) = name(s, &MONTHS, long)?;
                    set(&mut m, i as i64 + 1)?;
                    s = rest;
                }
                Item::Name(n) => {
                    let (i, rest) = name(s, &DAYS, matches!(n, Name::LongWeekday))?;
                    set(&mut wd, i)?;
                    s = rest;
                }
                Item::Num(n, _) => {
                    s = s.trim_start();
                    let (slot, width) = match n {
                        Num::Year => (&mut y, 4),
                        Num::YearDiv100 => (&mut c, 2),
                        Num::YearMod100 => (&mut yy, 2),
                        Num::Month => (&mut m, 2),
                        Num::Day => (&mut d, 2),
                        Num::Ordinal => (&mut j, 3),
                        _ => return None,
                    };
                    let (v, rest) = match (n, s.strip_prefix(['-', '+'])) {
                        (Num::Year, Some(r)) => {
                            let (v, rest) = digits(r, usize::MAX)?;
                            (if s.starts_with('-') { -v } else { v }, rest)
                        }
                        _ => digits(s, width)?,
                    };
                    set(slot, v)?;
                    s = rest;
                }
            }
        }
        if !s.is_empty() {
            return None;
        }
        let year = match (y, c, yy) {
            (y, None, None) => y,
            (Some(y), q, r)
                if y >= 0 && q.unwrap_or(y / 100) == y / 100 && r.unwrap_or(y % 100) == y % 100 =>
            {
                Some(y)
            }
            (None, Some(q), Some(r)) => Some(q * 100 + r),
            (None, None, Some(r)) => Some(r + if r < 70 { 2000 } else { 1900 }),
            _ => return None,
        }?;
        let year = i32::try_from(year).ok()?;
        let date = match (m, d, j) {
            (Some(m), Some(d), j) => {
                let date = Date::from_calendar_date(
                    year,
                    time::Month::try_from(u8::try_from(m).ok()?).ok()?,
                    u8::try_from(d).ok()?,
                )
                .ok()?;
                if j.is_some_and(|j| j != i64::from(date.ordinal())) {
                    return None;
                }
                date
            }
            (None, None, Some(j)) => Date::from_ordinal_date(year, u16::try_from(j).ok()?).ok()?,
            _ => return None,
        };
        wd.is_none_or(|w| w == date.weekday().number_days_from_sunday() as usize)
            .then_some(date)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Month;

    /// Expected strings were produced by chrono's `format` before it was removed.
    #[test]
    fn prints_what_chrono_printed() {
        let table: &[(&str, (i32, u8, u8), &str)] = &[
            ("%Y-%m-%d", (2020, 12, 31), "2020-12-31"),
            ("%Y-%m-%d", (2021, 1, 3), "2021-01-03"),
            ("%Y-%m-%d", (2024, 12, 30), "2024-12-30"),
            ("%Y-%m-%d", (2024, 2, 29), "2024-02-29"),
            ("%Y-%m-%d", (2026, 1, 1), "2026-01-01"),
            ("%G-W%V-%u", (2020, 12, 31), "2020-W53-4"),
            ("%G-W%V-%u", (2021, 1, 3), "2020-W53-7"),
            ("%G-W%V-%u", (2024, 12, 30), "2025-W01-1"),
            ("%G-W%V-%u", (2024, 2, 29), "2024-W09-4"),
            ("%G-W%V-%u", (2026, 1, 1), "2026-W01-4"),
            ("%U %W %j %w", (2020, 12, 31), "52 52 366 4"),
            ("%U %W %j %w", (2021, 1, 3), "01 00 003 0"),
            ("%U %W %j %w", (2024, 12, 30), "52 53 365 1"),
            ("%U %W %j %w", (2024, 2, 29), "08 09 060 4"),
            ("%U %W %j %w", (2026, 1, 1), "00 00 001 4"),
            (
                "%a %A %b %B %e",
                (2020, 12, 31),
                "Thu Thursday Dec December 31",
            ),
            ("%a %A %b %B %e", (2021, 1, 3), "Sun Sunday Jan January  3"),
            (
                "%a %A %b %B %e",
                (2024, 12, 30),
                "Mon Monday Dec December 30",
            ),
            (
                "%a %A %b %B %e",
                (2024, 2, 29),
                "Thu Thursday Feb February 29",
            ),
            (
                "%a %A %b %B %e",
                (2026, 1, 1),
                "Thu Thursday Jan January  1",
            ),
            ("%C %y %g", (2020, 12, 31), "20 20 20"),
            ("%C %y %g", (2021, 1, 3), "20 21 20"),
            ("%C %y %g", (2024, 12, 30), "20 24 25"),
            ("%C %y %g", (2024, 2, 29), "20 24 24"),
            ("%C %y %g", (2026, 1, 1), "20 26 26"),
            (
                "%D|%F|%v",
                (2020, 12, 31),
                "12/31/20|2020-12-31|31-Dec-2020",
            ),
            ("%D|%F|%v", (2021, 1, 3), "01/03/21|2021-01-03| 3-Jan-2021"),
            (
                "%D|%F|%v",
                (2024, 12, 30),
                "12/30/24|2024-12-30|30-Dec-2024",
            ),
            ("%D|%F|%v", (2024, 2, 29), "02/29/24|2024-02-29|29-Feb-2024"),
            ("%D|%F|%v", (2026, 1, 1), "01/01/26|2026-01-01| 1-Jan-2026"),
            ("%-d/%-m/%_y", (2020, 12, 31), "31/12/20"),
            ("%-d/%-m/%_y", (2021, 1, 3), "3/1/21"),
            ("%-d/%-m/%_y", (2024, 12, 30), "30/12/24"),
            ("%-d/%-m/%_y", (2024, 2, 29), "29/2/24"),
            ("%-d/%-m/%_y", (2026, 1, 1), "1/1/26"),
            ("%d%%%n%t.", (2020, 12, 31), "31%\n\t."),
            ("%d%%%n%t.", (2021, 1, 3), "03%\n\t."),
            ("%d%%%n%t.", (2024, 12, 30), "30%\n\t."),
            ("%d%%%n%t.", (2024, 2, 29), "29%\n\t."),
            ("%d%%%n%t.", (2026, 1, 1), "01%\n\t."),
        ];
        for (f, (y, m, d), want) in table {
            let d = Date::from_calendar_date(*y, Month::try_from(*m).unwrap(), *d).unwrap();
            assert_eq!(parse(f).unwrap().format(d), *want, "{f} {d}");
        }
    }

    #[test]
    fn reads_dates_back() {
        use time::macros::date;
        let read = |f: &str, s: &str| parse(f).unwrap().parse_date(s);
        assert_eq!(read("%Y-%m-%d", "2026-11-05"), Some(date!(2026 - 11 - 05)));
        assert_eq!(read("%d/%m/%Y", "5/1/2026"), Some(date!(2026 - 01 - 05)));
        assert_eq!(read("%d/%m/%y", "05/01/69"), Some(date!(2069 - 01 - 05)));
        assert_eq!(read("%d/%m/%y", "05/01/70"), Some(date!(1970 - 01 - 05)));
        assert_eq!(read("%e %b %Y", " 5 JAN 2026"), Some(date!(2026 - 01 - 05)));
        assert_eq!(
            read("%A %B %d %Y", "Monday January 05 2026"),
            Some(date!(2026 - 01 - 05))
        );
        assert_eq!(read("%A %d %m %Y", "Tuesday 05 01 2026"), None);
        assert_eq!(read("%Y-%j", "2024-060"), Some(date!(2024 - 02 - 29)));
        assert_eq!(read("%F", "2026-02-30"), None);
        assert_eq!(read("%Y-%m-%d", "2026-11-05T00:00"), None);
        assert_eq!(read("%Y-%m-%d", "2026-11"), None);
        assert_eq!(read("%Y-%m", "2026-11"), None);
        assert_eq!(read("%G-%V", "2026-10"), None);
    }

    #[test]
    fn rejects_what_chrono_rejected() {
        for bad in [
            "%H", "%M", "%S", "%z", "%Z", "%s", "%c", "%X", "%T", "%R", "%r", "%p", "%P", "%k",
            "%l", "%q", "%f", "%.3f", "%+", "%:z", "%#z", "%E", "%Ey", "%", "%Y%", "%-", "%-D",
            "%-F", "%-v", "%-a", "%-b", "%-%", "%-n", "%Q", "%i",
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
        assert!(parse("").is_some_and(|f| f.format(Date::MIN).is_empty()));
    }
}
