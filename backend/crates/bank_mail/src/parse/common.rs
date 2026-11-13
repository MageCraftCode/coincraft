//! Helpers shared by the per-bank template modules.
use super::Outcome;

/// A template that is recognised by subject alone and carries no movement.
macro_rules! ignore {
    ($id:literal, $why:literal) => {{
        fn f(_: &Mail) -> Outcome {
            Outcome::Ignored {
                template: $id.into(),
                reason: $why.into(),
            }
        }
        f
    }};
}

/// Three-letter Spanish month abbreviations, January first.
pub const MONTHS: [&str; 12] = [
    "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
];

pub fn err(template: &'static str, message: &str) -> Outcome {
    Outcome::Error {
        template: template.into(),
        message: message.into(),
    }
}

pub fn ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Amounts under one unit print without the leading zero (`.50`).
pub fn lead_zero(amount: &str) -> String {
    if amount.starts_with('.') {
        format!("0{amount}")
    } else {
        amount.to_owned()
    }
}
