//! Temporary chrono <-> time conversions at the `bank_mail`/`import_ext` boundary; deleted when sqlx flips to `time`.
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};

pub fn date_in(d: NaiveDate) -> Date {
    Date::from_calendar_date(
        d.year(),
        Month::try_from(d.month() as u8).expect("chrono month is 1..=12"),
        d.day() as u8,
    )
    .expect("chrono date is a valid calendar date")
}

pub fn date_out(d: Date) -> NaiveDate {
    NaiveDate::from_ymd_opt(d.year(), u32::from(d.month() as u8), u32::from(d.day()))
        .expect("time date is a valid calendar date")
}

pub fn naive_in(t: NaiveDateTime) -> PrimitiveDateTime {
    let clock = Time::from_hms_nano(
        t.hour() as u8,
        t.minute() as u8,
        t.second() as u8,
        t.nanosecond() % 1_000_000_000,
    )
    .expect("chrono time is valid");
    PrimitiveDateTime::new(date_in(t.date()), clock)
}

pub fn dt_in(t: DateTime<Utc>) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(
        i128::from(t.timestamp()) * 1_000_000_000 + i128::from(t.timestamp_subsec_nanos()),
    )
    .expect("chrono instant is in time's range")
}

pub fn dt_out(t: OffsetDateTime) -> DateTime<Utc> {
    DateTime::from_timestamp(t.unix_timestamp(), t.nanosecond())
        .expect("time instant is in chrono's range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let t: DateTime<Utc> = "2026-01-02T03:04:05.123456Z".parse().unwrap();
        assert_eq!(dt_out(dt_in(t)), t);
        let d = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
        assert_eq!(date_out(date_in(d)), d);
        let n = d.and_hms_opt(23, 59, 58).unwrap();
        assert_eq!(naive_in(n).to_string(), "2024-02-29 23:59:58.0");
    }
}
