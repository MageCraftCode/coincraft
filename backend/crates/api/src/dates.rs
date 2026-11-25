//! Calendar-date formats shared by the API, on `time`.
use time::{Date, format_description::BorrowedFormatItem, macros::format_description};

pub const ISO: &[BorrowedFormatItem<'static>] = format_description!("[year]-[month]-[day]");

const ISO_LENIENT: &[BorrowedFormatItem<'static>] =
    format_description!("[year padding:none]-[month padding:none]-[day padding:none]");

/// `YYYY-M-D` with one- or two-digit month and day (as chrono's `%Y-%m-%d` read it); a time part is None.
pub fn parse_iso(s: &str) -> Option<Date> {
    Date::parse(s, ISO_LENIENT).ok()
}

/// `Date::from_calendar_date` with the `u32` month and day the callers carry.
pub fn ymd(y: i32, m: u32, d: u32) -> Option<Date> {
    Date::from_calendar_date(
        y,
        time::Month::try_from(u8::try_from(m).ok()?).ok()?,
        u8::try_from(d).ok()?,
    )
    .ok()
}

pub fn fmt_iso(d: Date) -> String {
    d.format(ISO).expect("a date formats as YYYY-MM-DD")
}

/// Microseconds since the epoch, as `link_undo` stores them.
pub fn micros(t: time::OffsetDateTime) -> i64 {
    (t.unix_timestamp_nanos() / 1000) as i64
}

pub fn from_micros(us: i64) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(us) * 1000).ok()
}

pub fn rfc3339(t: time::OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .expect("a year in 0..=9999 formats as RFC 3339")
}

/// RFC 3339 in UTC with whole seconds and a `Z` (a stored dedup key; the fraction would change it).
pub fn rfc3339_secs(t: time::OffsetDateTime) -> String {
    rfc3339(
        t.to_offset(time::UtcOffset::UTC)
            .replace_nanosecond(0)
            .expect("0 ns is valid"),
    )
}

pub fn parse_rfc3339(s: &str) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|t| t.to_offset(time::UtcOffset::UTC))
}

/// `YYYY-MM`, the label of a financial month.
pub fn fmt_ym(d: Date) -> String {
    d.format(time::macros::format_description!("[year]-[month]"))
        .expect("a date formats as YYYY-MM")
}

/// `YYYY/MM/DD`, the form the BCCR query string takes.
pub fn fmt_slash(d: Date) -> String {
    d.format(time::macros::format_description!("[year]/[month]/[day]"))
        .expect("a date formats as YYYY/MM/DD")
}

/// `parse_iso` keeping the parse error, for callers that match on it.
pub fn try_parse_iso(s: &str) -> Result<Date, time::error::Parse> {
    Date::parse(s, ISO_LENIENT)
}

/// `dd/MM/yy`, how the API shows a date.
pub fn fmt_dmy(d: Date) -> String {
    d.format(time::macros::format_description!(
        "[day]/[month]/[year repr:last_two]"
    ))
    .expect("a date formats as dd/MM/yy")
}

/// RFC 3339 in UTC with the fraction chrono's `AutoSi` printed (none, 3, 6 or 9 digits), so API
/// strings stay byte-identical; `zulu` picks `Z` over `+00:00`.
pub fn rfc3339_si(t: time::OffsetDateTime, zulu: bool) -> String {
    let t = t.to_offset(time::UtcOffset::UTC);
    let ns = t.nanosecond();
    let frac = match ns {
        0 => String::new(),
        n if n % 1_000_000 == 0 => format!(".{:03}", n / 1_000_000),
        n if n % 1_000 == 0 => format!(".{:06}", n / 1_000),
        n => format!(".{n:09}"),
    };
    let head = t
        .format(time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second]"
        ))
        .expect("a year in 0..=9999 formats");
    format!("{head}{frac}{}", if zulu { "Z" } else { "+00:00" })
}
