//! Bank-mail parsing: decode a raw mail, route it by sender domain + subject to one template.
//! No catch-all: bank mail that matches no template is `Unparsed`, never guessed at.
#[macro_use]
mod common;
mod bac;
mod banco_nacional;
pub(crate) mod dates;
mod davibank;
mod davivienda;
mod html;
mod money;
mod promerica;

pub(crate) use common::ws;
pub use dates::local_dt;
pub use html::labelled;
pub use money::{Format, parse_money};

use crate::senders::sender_domain;
use regex::Regex;
use rust_decimal::Decimal;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Expense,
    Refund,
    Income,
    CardPayment,
    InternalTransfer,
}

/// What the digits in `ParsedTxn::hint` identify; 11c maps `Card` through the card table and `Account` through
/// the account table, and treats `None` (the mail names no account) as "ask the user".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hint {
    /// Card last 4.
    Card(String),
    /// Tail of the account or IBAN the money left or arrived in (for a card payment: the SOURCE account).
    Account(String),
    None,
}

/// `amount` is always positive; the sign is applied in one place (11c).
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedTxn {
    /// Borrowed for built-ins, owned for user patterns.
    pub template: Cow<'static, str>,
    pub kind: Kind,
    pub bank: Cow<'static, str>,
    /// Digits only, see [`Hint`].
    pub hint: Hint,
    pub amount: Decimal,
    pub currency: &'static str,
    pub occurred_at: OffsetDateTime,
    pub merchant: String,
    pub payer: Option<String>,
    pub txn_key: Option<String>,
    /// The product as the mail words it (`AMEX`, `crédito VISA`), when the template has it. Bank mails can mislabel
    /// the card network, so it is shown, never matched on.
    pub instrument: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Txn(ParsedTxn),
    Ignored {
        template: Cow<'static, str>,
        reason: Cow<'static, str>,
    },
    /// `domain` is empty for a sender that is not a listed bank.
    Unparsed {
        domain: String,
        family: String,
    },
    Error {
        template: Cow<'static, str>,
        message: String,
    },
}

pub struct Mail {
    /// Lowercase domain of the From address, whatever it is (`domain` is only set for listed banks).
    pub from_domain: String,
    pub domain: Option<&'static str>,
    /// The decoded Subject header before parser-specific repairs.
    pub literal_subject: String,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    /// `Date:` header; templates whose body prints no time use it as the occurrence time.
    pub sent: Option<OffsetDateTime>,
}

pub struct Template {
    pub id: &'static str,
    pub domain: &'static str,
    pub subject: Regex,
    pub parse: fn(&Mail) -> Outcome,
}

/// One row per template; adding a bank is adding rows here.
static TEMPLATES: LazyLock<Vec<Template>> = LazyLock::new(|| {
    let mut v = bac::templates();
    v.extend(promerica::templates());
    v.extend(davibank::templates());
    v.push(banco_nacional::template());
    v.push(davivienda::template());
    v
});

/// Ids of every registered template (the catalogue test checks them).
pub fn template_ids() -> impl Iterator<Item = &'static str> {
    TEMPLATES.iter().map(|t| t.id)
}

// shortcut: hand-rolled for the six Spanish accents, upgrade to unicode-normalization if other scripts appear.
/// Some BAC subjects arrive decomposed (`o` + U+0301); the templates match composed Spanish letters.
fn nfc(s: &str) -> String {
    let mut out = s.to_owned();
    for (base, composed) in [
        ('a', 'á'),
        ('e', 'é'),
        ('i', 'í'),
        ('o', 'ó'),
        ('u', 'ú'),
        ('n', 'ñ'),
        ('A', 'Á'),
        ('E', 'É'),
        ('I', 'Í'),
        ('O', 'Ó'),
        ('U', 'Ú'),
        ('N', 'Ñ'),
    ] {
        let mark = if base.eq_ignore_ascii_case(&'n') {
            '\u{303}'
        } else {
            '\u{301}'
        };
        out = out.replace(&format!("{base}{mark}"), &composed.to_string());
    }
    out
}

/// A UTF-8 subject that was decoded as Latin-1 ("NotificaciÃ³n"); only the lowercase Spanish vowels and ñ seen so far.
fn unmojibake(s: &str) -> String {
    let mut out = s.to_owned();
    for (bad, good) in [
        ("Ã¡", "á"),
        ("Ã©", "é"),
        ("Ã\u{ad}", "í"),
        ("Ã³", "ó"),
        ("Ãº", "ú"),
        ("Ã±", "ñ"),
    ] {
        out = out.replace(bad, good);
    }
    out
}

pub fn decode(raw: &[u8]) -> Result<Mail, &'static str> {
    let msg = mail_parser::MessageParser::default()
        .parse(raw)
        .ok_or("unreadable mail")?;
    let subject = msg.subject().unwrap_or("");
    Ok(Mail {
        from_domain: msg
            .from()
            .and_then(|a| a.first())
            .and_then(|a| a.address())
            .and_then(|a| a.rsplit_once('@'))
            .map(|(_, d)| d.trim().trim_end_matches('>').to_ascii_lowercase())
            .unwrap_or_default(),
        domain: msg
            .from()
            .and_then(|a| a.first())
            .and_then(|a| a.address())
            .and_then(sender_domain),
        literal_subject: subject.to_owned(),
        subject: normalize_subject(subject),
        text: nfc(&msg.body_text(0).unwrap_or_default()),
        html: msg.body_html(0).map(|t| nfc(&t)),
        sent: msg
            .date()
            .and_then(|d| OffsetDateTime::from_unix_timestamp(d.to_timestamp()).ok()),
    })
}

pub(crate) fn normalize_subject(subject: &str) -> String {
    nfc(&unmojibake(subject))
}

/// Subject with digits removed, whitespace collapsed and capped, so one family covers every date/reference.
pub fn family(subject: &str) -> String {
    let s: String = subject.chars().filter(|c| !c.is_numeric()).collect();
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(40)
        .collect()
}

pub fn classify(raw: &[u8]) -> Outcome {
    let mail = match decode(raw) {
        Ok(m) => m,
        Err(message) => {
            return Outcome::Error {
                template: "decode".into(),
                message: message.into(),
            };
        }
    };
    classify_mail(&mail)
}

pub(crate) fn classify_mail(mail: &Mail) -> Outcome {
    match built_in_template(mail) {
        Some(t) => (t.parse)(mail),
        None => unparsed(mail),
    }
}

fn built_in_template(mail: &Mail) -> Option<&'static Template> {
    let dom = mail.domain.unwrap_or("");
    TEMPLATES
        .iter()
        .find(|t| t.domain == dom && t.subject.is_match(&mail.subject))
}

/// A header match may still need the body to tell a purchase from a notice.
pub fn may_have_built_in_match(mail: &Mail) -> bool {
    built_in_template(mail).is_some()
}

pub(crate) fn unparsed(mail: &Mail) -> Outcome {
    Outcome::Unparsed {
        domain: mail.domain.unwrap_or("").into(),
        family: family(&mail.subject),
    }
}

/// Counts per (template, outcome) and per unparsed domain; subject families only on request.
#[derive(Debug, Default, PartialEq)]
pub struct Report {
    pub counts: BTreeMap<(String, &'static str), usize>,
    pub unparsed: BTreeMap<(String, String), usize>,
    pub non_bank: usize,
}

impl Report {
    /// `families` adds subject stems, which can contain names or merchants: local terminal only.
    pub fn render(&self, families: bool) -> String {
        let mut o = String::new();
        for ((t, k), n) in &self.counts {
            o += &format!("{n}\t{t}\t{k}\n");
        }
        o += &format!("{}\t-\tnon-bank\n", self.non_bank);
        let mut per_domain: BTreeMap<&str, usize> = BTreeMap::new();
        for ((d, _), n) in &self.unparsed {
            *per_domain.entry(d).or_default() += n;
        }
        for (d, n) in per_domain {
            o += &format!("{n}\tunparsed\t{d}\n");
        }
        if families {
            for ((d, fam), n) in &self.unparsed {
                o += &format!("{n}\tfamily\t{d}\t{fam}\n");
            }
        }
        o
    }
}

/// Classify every `*.eml` in `dir`; an unreadable file counts as an `io` error.
pub fn coverage(dir: &Path) -> std::io::Result<Report> {
    let mut r = Report::default();
    let rd = std::fs::read_dir(dir)
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", dir.display())))?;
    for e in rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "eml"))
    {
        let (t, o) = match std::fs::read(e.path()).map(|b| classify(&b)) {
            Err(_) => ("io".to_owned(), "error"),
            Ok(Outcome::Txn(p)) => (p.template.into(), "txn"),
            Ok(Outcome::Ignored { template, .. }) => (template.into(), "ignored"),
            Ok(Outcome::Error { template, .. }) => (template.into(), "error"),
            Ok(Outcome::Unparsed { domain, .. }) if domain.is_empty() => {
                r.non_bank += 1;
                continue;
            }
            Ok(Outcome::Unparsed { domain, family }) => {
                *r.unparsed.entry((domain, family)).or_default() += 1;
                continue;
            }
        };
        *r.counts.entry((t, o)).or_default() += 1;
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Assembled so no address literal sits in the source (leak-check).
    fn eml(dom: &str, subject: &str) -> Vec<u8> {
        format!("From: Banco <aviso{}{dom}>\r\nSubject: {subject}\r\nContent-Type: text/plain\r\n\r\ncuerpo\r\n", '@').into_bytes()
    }

    #[test]
    fn unparsed_for_unknown_bank_subject() {
        match classify(&eml("baccredomatic.cr", "Aviso raro 123456 del 10/11/2026")) {
            Outcome::Unparsed { domain, family } => {
                assert_eq!(domain, "baccredomatic.cr");
                assert_eq!(family, "Aviso raro del //");
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn non_bank_domain_is_unparsed_none() {
        assert_eq!(
            classify(&eml("example.test", "Hola")),
            Outcome::Unparsed {
                domain: String::new(),
                family: "Hola".into()
            }
        );
    }

    #[test]
    fn coverage_counts_files() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.eml"), eml("davibank.cr", "Otro 1")).unwrap();
        std::fs::write(d.path().join("b.eml"), eml("davibank.cr", "Otro 2")).unwrap();
        std::fs::write(d.path().join("c.eml"), eml("example.test", "x")).unwrap();
        std::fs::write(d.path().join("index.tsv"), "ignored").unwrap();
        let r = coverage(d.path()).unwrap();
        assert_eq!(r.non_bank, 1);
        assert_eq!(r.unparsed[&("davibank.cr".into(), "Otro".into())], 2);
        assert_eq!(
            r.render(false),
            "1\t-\tnon-bank\n2\tunparsed\tdavibank.cr\n"
        );
        assert_eq!(
            r.render(true),
            "1\t-\tnon-bank\n2\tunparsed\tdavibank.cr\n2\tfamily\tdavibank.cr\tOtro\n"
        );
        let missing = d.path().join("missing");
        assert!(
            coverage(&missing)
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
    }

    #[test]
    fn family_strips_unicode_digits() {
        assert_eq!(family("Pago \u{663}\u{664} \u{ff11}\u{ff12}x"), "Pago x");
    }
}
