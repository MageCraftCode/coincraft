//! The one place that parses amounts and applies the sign (the money rule).

use crate::error::AppError;
use rust_decimal::Decimal;
use serde::Deserialize;

/// Currencies accounts and default currencies may use (0010/0023 CHECKs mirror this list).
pub const CURRENCIES: &[&str] = &["CRC", "USD", "EUR"];
/// Default (main) currencies: EUR is account-only, because USD↔EUR has no direct rate (no cross conversion).
pub const MAIN_CURRENCIES: &[&str] = &["CRC", "USD"];

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Expense,
    Income,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Expense => "expense",
            Kind::Income => "income",
        }
    }
}

/// Plain positive decimal, ≤ 4 fraction digits, < 10^15 (NUMERIC(19,4)). No rounding, ever.
pub fn parse_amount(s: &str) -> Result<Decimal, AppError> {
    let d = plain(s)?;
    if d.is_zero() {
        return Err(AppError::Validation("invalid_amount"));
    }
    Ok(d)
}

/// Like `parse_amount`, but `0` and a leading `-` are allowed (balances, limits); `-0` is not.
pub fn parse_signed(s: &str) -> Result<Decimal, AppError> {
    match s.strip_prefix('-') {
        Some(rest) => parse_amount(rest).map(|d| -d),
        None => plain(s),
    }
}

/// Unsigned plain decimal, zero allowed.
pub(crate) fn plain(s: &str) -> Result<Decimal, AppError> {
    digits(s, 15, 4).ok_or(AppError::Validation("invalid_amount"))
}

/// Exchange rate to the main currency: positive, ≤ 8 fraction digits (NUMERIC(19,8)).
pub fn parse_rate(s: &str) -> Result<Decimal, AppError> {
    digits(s, 11, 8)
        .filter(|d| !d.is_zero())
        .ok_or(AppError::Validation("invalid_rate"))
}

/// `int.frac` with only ASCII digits, 1..=`max_int` integer and 0..=`max_frac` fraction digits.
fn digits(s: &str, max_int: usize, max_frac: usize) -> Option<Decimal> {
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let ascii = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    if int.is_empty()
        || int.len() > max_int
        || !ascii(int)
        || frac.len() > max_frac
        || !ascii(frac)
        || (s.contains('.') && frac.is_empty())
    {
        return None;
    }
    s.parse().ok()
}

pub fn signed(kind: Kind, amount: Decimal) -> Decimal {
    match kind {
        Kind::Expense => -amount,
        Kind::Income => amount,
    }
}

/// The outgoing leg of a transfer: money leaves the account.
pub fn outflow(amount: Decimal) -> Decimal {
    -amount
}

/// `amount` in `target`, always the higher number for the direction: USD/EUR→CRC × max(buy, sell)
/// (`rate.0`), CRC→USD/EUR ÷ min(buy, sell) (`rate.1`); `fx_override` (CRC per unit) replaces both.
/// `rate` is the one of the non-CRC side. No rate, or any other pair ⇒ None. SQL twin: `pw_convert` (0023), kept equal by
/// `rls_tests::rust_convert_matches_pw_convert`.
pub fn convert(
    amount: Decimal,
    cur: &str,
    target: &str,
    fx_override: Option<Decimal>,
    rate: Option<(Decimal, Decimal)>,
) -> Option<Decimal> {
    if cur == target {
        return Some(amount);
    }
    let (hi, lo) = fx_override.map(|o| (o, o)).or(rate)?;
    match (cur, target) {
        ("USD" | "EUR", "CRC") => amount.checked_mul(hi),
        ("CRC", "USD" | "EUR") => amount.checked_div(lo),
        _ => None,
    }
    // Postgres round(numeric, 4): half away from zero.
    .map(|d| d.round_dp_with_strategy(4, rust_decimal::RoundingStrategy::MidpointAwayFromZero))
}

/// Always 4 fraction digits (`"1000.0000"`).
pub fn fmt(mut d: Decimal) -> String {
    d.rescale(4);
    d.to_string()
}

/// Two fraction digits (`"-10.00"`), for display amounts.
pub fn fmt2(mut d: Decimal) -> String {
    d.rescale(2);
    d.to_string()
}

/// `fmt2` after rounding to 2 digits, half away from zero (`fmt2` alone only pads).
pub fn fmt2_round(d: Decimal) -> String {
    fmt2(d.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero))
}

/// Display amount in the reader's locale, mirroring the frontend's `formatMoney` (es-CR / en-US):
/// "₡12 300", "$1,234.50". Colones drop a zero fraction; other currencies always show two decimals.
pub fn fmt_locale(d: Decimal, currency: &str, es: bool) -> String {
    let d = d
        .abs()
        .round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero);
    let digits = if currency == "CRC" && d.fract().is_zero() {
        d.trunc().to_string()
    } else {
        fmt2(d)
    };
    let (int, frac) = digits.split_once('.').unwrap_or((&digits, ""));
    let (group, point) = if es { ('\u{a0}', ',') } else { (',', '.') };
    // Spanish only groups from five integer digits.
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 && (!es || int.len() >= 5) {
            grouped.push(group);
        }
        grouped.push(c);
    }
    let prefix = match currency {
        "CRC" => "₡".to_owned(),
        "USD" => "$".to_owned(),
        "EUR" => "€".to_owned(),
        c => format!("{c}\u{a0}"),
    };
    if frac.is_empty() {
        format!("{prefix}{grouped}")
    } else {
        format!("{prefix}{grouped}{point}{frac}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_amount_rejects_everything_but_plain_decimals() {
        for ok in ["1", "1000", "0.0001", "12.3456", "999999999999999.9999"] {
            assert!(parse_amount(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "0",
            "0.0000",
            "-5",
            "+5",
            " 5",
            "5 ",
            "1e3",
            "1.000,50",
            "1,5",
            "12.34567",
            "1000000000000000",
            "NaN",
            "inf",
            ".5",
            "5.",
            "0x10",
            "١٢",
        ] {
            assert!(
                matches!(
                    parse_amount(bad),
                    Err(AppError::Validation("invalid_amount"))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn parse_signed_allows_minus_and_zero() {
        for (s, want) in [
            ("-5.5", "-5.5000"),
            ("0", "0.0000"),
            ("1500.5", "1500.5000"),
        ] {
            assert_eq!(parse_signed(s).map(fmt), Ok(want.to_string()), "{s}");
        }
        for bad in [
            "-0",
            "-0.00",
            "--5",
            "+5",
            "- 5",
            "-",
            "1e3",
            "-12.34567",
            "-1000000000000000",
        ] {
            assert!(
                matches!(
                    parse_signed(bad),
                    Err(AppError::Validation("invalid_amount"))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn parse_rate_is_positive_with_eight_places() {
        assert_eq!(parse_rate("0.00123456").unwrap().to_string(), "0.00123456");
        assert!(parse_rate("12345678901.12345678").is_ok());
        for bad in ["0", "0.0", "-1", "1e2", "0.123456789", "123456789012", ""] {
            assert_eq!(
                parse_rate(bad),
                Err(AppError::Validation("invalid_rate")),
                "{bad}"
            );
        }
    }

    #[test]
    fn sign_is_applied_in_one_place_and_formats_four_places() {
        let a = parse_amount("1000").unwrap();
        assert_eq!(fmt(signed(Kind::Expense, a)), "-1000.0000");
        assert_eq!(fmt(signed(Kind::Income, a)), "1000.0000");
        assert_eq!(fmt(outflow(a)), "-1000.0000");
        assert_eq!(fmt(parse_amount("0.5").unwrap()), "0.5000");
    }

    #[test]
    fn local_date_follows_timezone() {
        let dt = crate::testutil::at("2026-11-01T05:30:00Z");
        assert_eq!(
            crate::state::fmt_local_date(dt, "America/Costa_Rica"),
            "31/10/26"
        );
        assert_eq!(
            crate::state::fmt_local(dt, "America/Costa_Rica"),
            "31/10/26 23:30"
        );
    }

    #[test]
    fn locale_amounts() {
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        assert_eq!(fmt_locale(d("-12300.0000"), "CRC", true), "₡12\u{a0}300");
        assert_eq!(fmt_locale(d("42666.6667"), "CRC", true), "₡42\u{a0}666,67");
        assert_eq!(fmt_locale(d("12300"), "CRC", false), "₡12,300");
        assert_eq!(fmt_locale(d("1234.5"), "USD", false), "$1,234.50");
        assert_eq!(fmt_locale(d("1234.5"), "USD", true), "$1234,50");
        assert_eq!(fmt_locale(d("5"), "EUR", true), "€5,00");
        assert_eq!(fmt_locale(d("5"), "GBP", false), "GBP\u{a0}5.00");
    }
}
