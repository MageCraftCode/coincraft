//! Fixture harness shared by the per-bank test files: load `tests/fixtures/<bank>/<name>.*` and compare the
//! classification with the `.expected.toml` beside it.
use bank_mail::parse::{Hint, Outcome, classify};
use rust_decimal::Decimal;
use serde::Deserialize;
use std::{fs, path::PathBuf};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Deserialize)]
struct Expected {
    unparsed: Option<bool>,
    ignored: Option<String>,
    template: Option<String>,
    kind: Option<String>,
    bank: Option<String>,
    hint: Option<String>,
    amount: Option<String>,
    currency: Option<String>,
    occurred_at: Option<String>,
    merchant: Option<String>,
    payer: Option<String>,
    txn_key: Option<String>,
    instrument: Option<String>,
}

fn hint_str(h: &Hint) -> String {
    match h {
        Hint::Card(t) => format!("card:{t}"),
        Hint::Account(t) => format!("account:{t}"),
        Hint::None => "none".into(),
    }
}

fn path(bank: &str, name: &str, ext: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(bank)
        .join(format!("{name}.{ext}"))
}

// Bytes, not text: some bodies are iso-8859-1 as delivered.
pub fn raw(bank: &str, name: &str) -> Vec<u8> {
    fs::read(path(bank, name, "fixture.txt")).unwrap()
}

pub fn check(bank: &str, name: &str) {
    let e: Expected =
        toml::from_str(&fs::read_to_string(path(bank, name, "expected.toml")).unwrap()).unwrap();
    match (classify(&raw(bank, name)), e.ignored) {
        (Outcome::Unparsed { .. }, None) if e.unparsed == Some(true) => {}
        (Outcome::Ignored { template, .. }, Some(t)) if e.unparsed != Some(true) => {
            assert_eq!(template, t, "{name}")
        }
        (Outcome::Txn(p), None) if e.unparsed != Some(true) => {
            assert_eq!(Some(&*p.template), e.template.as_deref(), "{name}");
            assert_eq!(Some(format!("{:?}", p.kind)), e.kind, "{name}");
            assert_eq!(Some(&*p.bank), e.bank.as_deref(), "{name}");
            assert_eq!(Some(hint_str(&p.hint)), e.hint, "{name}");
            assert_eq!(
                Some(p.amount),
                e.amount.map(|a| a.parse::<Decimal>().unwrap()),
                "{name}"
            );
            assert_eq!(Some(p.currency), e.currency.as_deref(), "{name}");
            assert_eq!(
                Some(p.occurred_at),
                e.occurred_at
                    .map(|t| OffsetDateTime::parse(&t, &Rfc3339).unwrap()),
                "{name}"
            );
            assert_eq!(Some(p.merchant), e.merchant, "{name}");
            assert_eq!(p.payer, e.payer, "{name}");
            assert_eq!(p.txn_key, e.txn_key, "{name}");
            assert_eq!(p.instrument, e.instrument, "{name}");
        }
        (o, ig) => panic!("{name}: {o:?} vs ignored={ig:?}"),
    }
}
