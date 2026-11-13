//! The built-in bank-mail rules the user sees (Settings -> Importacion bancaria -> Reglas predeterminadas).
//! One row per thing a user can reason about; `emits` are the template ids the parsers put on an outcome. A row
//! is the only place that says what the user may change, so the importer and the API cannot drift.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// Money-moving: a default category may be set.
    Category,
    /// Ignored mail: it may be sent to Review ("Sin entender") instead.
    Review,
    /// Never overridable: no money moved, a duplicate of another mail, or a transfer leg.
    Fixed,
}

pub struct Rule {
    pub id: &'static str,
    pub bank: &'static str,
    /// `expense` | `income` | `refund` | `transfer` | `ignore`.
    pub outcomes: &'static [&'static str],
    pub control: Control,
    pub emits: &'static [&'static str],
}

use Control::{Category, Fixed, Review};

const fn r(
    id: &'static str,
    bank: &'static str,
    outcomes: &'static [&'static str],
    control: Control,
    emits: &'static [&'static str],
) -> Rule {
    Rule {
        id,
        bank,
        outcomes,
        control,
        emits,
    }
}

const IGN: &[&str] = &["ignore"];

/// Display order = array order (bank, then the order of the mockup).
pub static CATALOGUE: &[Rule] = &[
    r(
        "bac.purchase",
        "BAC",
        &["expense", "refund"],
        Category,
        &["bac.purchase"],
    ),
    r(
        "bac.sinpe.in",
        "BAC",
        &["income"],
        Category,
        &["bac.sinpe.in"],
    ),
    r(
        "bac.sinpe.out",
        "BAC",
        &["expense", "transfer"],
        Category,
        &["bac.sinpe.out"],
    ),
    r(
        "bac.transfer.in",
        "BAC",
        &["income"],
        Category,
        &["bac.transfer.in"],
    ),
    r(
        "bac.transfer.out",
        "BAC",
        &["expense", "transfer"],
        Category,
        &["bac.transfer.out"],
    ),
    r(
        "bac.sinpe.rejected",
        "BAC",
        IGN,
        Fixed,
        &["bac.sinpe.rejected"],
    ),
    r(
        "bac.transfer.copy",
        "BAC",
        IGN,
        Fixed,
        &["bac.transfer.copy"],
    ),
    r("bac.otp", "BAC", IGN, Review, &["bac.otp"]),
    r("bac.security", "BAC", IGN, Review, &["bac.security"]),
    r("bac.wallet", "BAC", IGN, Review, &["bac.wallet"]),
    r("bac.advisory", "BAC", IGN, Review, &["bac.advisory"]),
    r("bac.receipt", "BAC", IGN, Fixed, &["bac.receipt"]),
    r("bac.statement", "BAC", IGN, Review, &["bac.statement"]),
    r(
        "promerica.purchase",
        "Promerica",
        &["expense", "refund"],
        Category,
        &["promerica.purchase"],
    ),
    r(
        "promerica.apply.card",
        "Promerica",
        &["expense"],
        Category,
        &["promerica.apply.card"],
    ),
    r(
        "promerica.apply.service",
        "Promerica",
        &["expense"],
        Category,
        &["promerica.apply.service"],
    ),
    r(
        "promerica.service",
        "Promerica",
        &["expense"],
        Category,
        &["promerica.service"],
    ),
    r(
        "promerica.card_payment",
        "Promerica",
        &["transfer"],
        Fixed,
        &["promerica.card_payment"],
    ),
    r(
        "promerica.rejected",
        "Promerica",
        IGN,
        Fixed,
        &["promerica.rejected"],
    ),
    r(
        "promerica.upsell",
        "Promerica",
        IGN,
        Review,
        &["promerica.upsell"],
    ),
    r(
        "promerica.security",
        "Promerica",
        IGN,
        Review,
        &["promerica.security"],
    ),
    r(
        "promerica.statement",
        "Promerica",
        IGN,
        Review,
        &["promerica.statement"],
    ),
    r(
        "promerica.advisory",
        "Promerica",
        IGN,
        Review,
        &["promerica.advisory"],
    ),
    r(
        "davibank.sinpe.in",
        "DAVIbank",
        &["income"],
        Category,
        &["davibank.sinpe.in"],
    ),
    r(
        "davibank.sinpe.out",
        "DAVIbank",
        &["expense", "transfer"],
        Category,
        &["davibank.sinpe.out"],
    ),
    r(
        "davibank.purchase",
        "DAVIbank",
        &["expense"],
        Category,
        &["davibank.purchase"],
    ),
    r(
        "davibank.card_payment",
        "DAVIbank",
        &["transfer"],
        Fixed,
        &["davibank.card_payment"],
    ),
    r(
        "davibank.account",
        "DAVIbank",
        &["income", "expense"],
        Category,
        &["davibank.account.credit", "davibank.account.debit"],
    ),
    r(
        "davibank.service",
        "DAVIbank",
        &["expense"],
        Category,
        &["davibank.service"],
    ),
    r(
        "davibank.rejected",
        "DAVIbank",
        IGN,
        Fixed,
        &["davibank.rejected"],
    ),
    r(
        "davibank.mirror",
        "DAVIbank",
        IGN,
        Fixed,
        &["davibank.mirror"],
    ),
    r(
        "davibank.security",
        "DAVIbank",
        IGN,
        Review,
        &["davibank.security"],
    ),
    r(
        "davibank.statement",
        "DAVIbank",
        IGN,
        Review,
        &["davibank.statement"],
    ),
    r(
        "davibank.servicing",
        "DAVIbank",
        IGN,
        Review,
        &["davibank.servicing"],
    ),
    r(
        "davibank.advisory",
        "DAVIbank",
        IGN,
        Review,
        &["davibank.advisory"],
    ),
];

pub fn rule(id: &str) -> Option<&'static Rule> {
    CATALOGUE.iter().find(|r| r.id == id)
}

/// The row a parser's template id belongs to (user patterns, `user:...`, have none).
pub fn rule_of(template: &str) -> Option<&'static Rule> {
    CATALOGUE.iter().find(|r| r.emits.contains(&template))
}

impl Rule {
    /// Entry kinds (`expense` | `income`) a default category of this rule can serve; a refund books as income.
    pub fn entry_kinds(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.outcomes.iter().filter_map(|o| match *o {
            "expense" => Some("expense"),
            "income" | "refund" => Some("income"),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_only_banks_with_templates() {
        let ids: HashSet<_> = CATALOGUE.iter().map(|r| r.id).collect();
        assert_eq!(ids.len(), CATALOGUE.len());
        assert!(
            CATALOGUE
                .iter()
                .all(|r| ["BAC", "Promerica", "DAVIbank"].contains(&r.bank))
        );
        // overridable kinds match their outcomes
        for r in CATALOGUE {
            let ignore = r.outcomes == IGN;
            assert_eq!(
                r.control == Review,
                ignore && r.control != Fixed,
                "{}",
                r.id
            );
            assert!(r.control != Category || !ignore, "{}", r.id);
        }
    }

    /// Every id a parser can put on an outcome (string literals `"bank.x.y"` in the parse sources) and every
    /// registered template resolves to a catalogue row; the sinpe/account templates are parents of their rows.
    #[test]
    fn every_template_the_parsers_emit_has_a_row() {
        let sources = [
            include_str!("parse/bac.rs"),
            include_str!("parse/promerica.rs"),
            include_str!("parse/davibank.rs"),
        ];
        // sender domains share the shape of an id
        let domains = ["davibank.cr", "promerica.fi.cr"];
        let lit = regex::Regex::new(r#""((?:bac|promerica|davibank)\.[a-z_.]+)""#).unwrap();
        let mut seen = HashSet::new();
        for src in sources {
            for c in lit.captures_iter(src) {
                seen.insert(c[1].to_owned());
            }
        }
        seen.retain(|s| !domains.contains(&s.as_str()));
        assert!(seen.len() > 30, "scan found {seen:?}");
        for id in &seen {
            let parent = CATALOGUE
                .iter()
                .any(|r| r.emits.iter().any(|e| e.starts_with(&format!("{id}."))));
            assert!(rule_of(id).is_some() || parent, "no catalogue row for {id}");
        }
        for t in super::super::parse::template_ids() {
            let parent = CATALOGUE
                .iter()
                .any(|r| r.emits.iter().any(|e| e.starts_with(&format!("{t}."))));
            assert!(rule_of(t).is_some() || parent, "no catalogue row for {t}");
        }
        // and no row points at an id nothing emits
        for r in CATALOGUE {
            for e in r.emits {
                assert!(seen.contains(*e), "{} emits {e}, no parser does", r.id);
            }
        }
    }
}
