use regex::Regex;
use rust_decimal::Decimal;
use std::{str::FromStr, sync::OnceLock};

/// The number format a template declares; never sniffed from the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// `1,234.56`
    Us,
    /// `1.234,56`
    Eu,
}

/// `None` when `s` is not a number in the declared format (the caller turns that into `Outcome::Error`).
pub fn parse_money(s: &str, f: Format) -> Option<Decimal> {
    static RE: OnceLock<[Regex; 2]> = OnceLock::new();
    let [us, eu] = RE.get_or_init(|| {
        let r = |t: char, d: char| {
            Regex::new(&format!(r"^(?:\d{{1,3}}(?:\{t}\d{{3}})+|\d+)(?:\{d}\d+)?$"))
                .expect("static regex")
        };
        [r(',', '.'), r('.', ',')]
    });
    let (re, t, d) = match f {
        Format::Us => (us, ',', '.'),
        Format::Eu => (eu, '.', ','),
    };
    let s = s.trim();
    if !re.is_match(s) {
        return None;
    }
    Decimal::from_str(&s.replace(t, "").replace(d, ".")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Option<Decimal> {
        Some(Decimal::from_str(s).unwrap())
    }

    #[test]
    fn money_declared_format() {
        assert_eq!(parse_money("535,706.00", Format::Us), d("535706.00"));
        assert_eq!(parse_money("1.234,56", Format::Eu), d("1234.56"));
        assert_eq!(parse_money("1.234,56", Format::Us), None);
        assert_eq!(parse_money("535,706.00", Format::Eu), None);
        assert_eq!(parse_money("8.99", Format::Us), d("8.99"));
        assert_eq!(parse_money("abc", Format::Us), None);
    }
}
