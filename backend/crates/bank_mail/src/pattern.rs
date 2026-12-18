//! Declarative bank patterns: what an LLM may produce for a bank with no built-in template.
//! A pattern is data, never code: it names the sender domain, a subject regex, the money format, the kind and
//! where each field sits (a table label or a regex). `validate` and `validate_own` gate stored patterns, `apply`
//! interprets them with the same helpers as the built-ins, and `classify_with` tries them only after built-ins.
//! A listed bank sender may use an eligible own pattern, never a shared pattern.
//!
//! JSON shape (all keys required unless marked `?`; unknown keys are rejected):
//! ```json
//! {"domain":"banco.example","subject_regex":"(?i)^compra","money_format":"us","kind":"expense",
//!  "ignore_reason":null,
//!  "fields":{"amount":{"label":"Monto"},"currency":{"fixed":"CRC"},
//!            "date":{"regex":"Fecha: (\\S+)"},"time":{"label":"Hora"},
//!            "merchant":{"label":"Comercio"},"hint":{"kind":"card","regex":"terminada en (\\d+)"}}}
//! ```
//! `kind:"ignore"` takes `ignore_reason` and no `fields`; every other kind takes `fields` and no reason.
//! `amount`/`date`/`time`/`merchant`: exactly one of `label` (table cell next to the label, else a `Label: value`
//! line) or `regex` (group 1, else the whole match, over the whitespace-collapsed body). `currency` also takes
//! `fixed` (`CRC`|`USD`); read values are mapped to CRC/USD. `date` is `D/M/YYYY` (or `-`); a time found inside the
//! date value is used when `time` is absent, else the `Date:` header.
use crate::anonymize::Map;
use crate::parse::{
    Format, Hint, Kind, Mail, Outcome, ParsedTxn, classify_mail, decode, labelled, local_dt,
    may_have_built_in_match, normalize_subject, parse_money, ws,
};
use regex::{Regex, RegexBuilder};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::LazyLock;

const REGEX_SIZE_LIMIT: usize = 64 * 1024;
const REGEX_MAX_LEN: usize = 500;
const TEXT_MAX_LEN: usize = 200;
pub const PRIVATE_IGNORE_REASON: &str = "private_ignore_rule";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pattern {
    pub domain: String,
    pub subject_regex: String,
    /// Set only for a private ignore rule taken from a Review message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact_subject: Option<String>,
    pub money_format: MoneyFormat,
    pub kind: PatternKind,
    /// Required iff `kind` is `ignore`.
    pub ignore_reason: Option<String>,
    /// Required unless `kind` is `ignore`.
    pub fields: Option<Fields>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MoneyFormat {
    Us,
    Eu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatternKind {
    Expense,
    Income,
    Refund,
    CardPayment,
    InternalTransfer,
    Ignore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fields {
    pub amount: Source,
    pub currency: Source,
    pub date: Source,
    pub time: Option<Source>,
    pub merchant: Option<Source>,
    pub hint: Option<HintSpec>,
}

/// Exactly one of the three; `fixed` is only valid for `currency`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub label: Option<String>,
    pub regex: Option<String>,
    pub fixed: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HintSpec {
    pub kind: HintKind,
    pub label: Option<String>,
    pub regex: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HintKind {
    Card,
    Account,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PatternError(pub String);

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PatternError {}

fn bad<T>(m: impl Into<String>) -> Result<T, PatternError> {
    Err(PatternError(m.into()))
}

fn compile(re: &str) -> Result<Regex, PatternError> {
    if re.len() > REGEX_MAX_LEN {
        return bad("regex too long");
    }
    RegexBuilder::new(re)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| PatternError(format!("invalid regex: {e}")))
}

/// The one lowercase letter a class stands for when it only lists case variants (`[Aa]`, from `(?i)a`).
fn fold_class(c: &regex_syntax::hir::ClassUnicode) -> Option<String> {
    if c.iter().map(|r| r.len()).sum::<usize>() > 8 {
        return None;
    }
    let set: std::collections::BTreeSet<String> = c
        .iter()
        .flat_map(|r| r.start()..=r.end())
        .map(|ch| match ch {
            // case-fold siblings of s and k
            '\u{17f}' => "s".into(),
            '\u{212a}' => "k".into(),
            _ => ch.to_lowercase().collect::<String>(),
        })
        .collect();
    (set.len() == 1).then(|| set.into_iter().next().unwrap_or_default())
}

/// Literal text of a regex as the engine sees it, in lowercase: `1[2]34`, `12(?:)34`, `(?x)1 2 3 4`, `\x{31}2`,
/// `Zac[a]rias` and `(?i)zac` all come out as plain runs. Anything that can match several different strings
/// (classes, alternations, open repetitions) ends the current run.
fn literal_runs(re: &str) -> Result<Vec<String>, PatternError> {
    use regex_syntax::hir::{Class, Hir, HirKind};
    fn flush(cur: &mut String, out: &mut Vec<String>) {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    }
    fn walk(h: &Hir, cur: &mut String, out: &mut Vec<String>) {
        match h.kind() {
            HirKind::Literal(l) => cur.push_str(&String::from_utf8_lossy(&l.0).to_lowercase()),
            HirKind::Class(Class::Unicode(c)) => match fold_class(c) {
                Some(l) => cur.push_str(&l),
                None => flush(cur, out),
            },
            HirKind::Class(_) => flush(cur, out),
            HirKind::Capture(c) => walk(&c.sub, cur, out),
            HirKind::Concat(v) => v.iter().for_each(|x| walk(x, cur, out)),
            HirKind::Alternation(v) => {
                flush(cur, out);
                for x in v {
                    walk(x, cur, out);
                    flush(cur, out);
                }
            }
            HirKind::Repetition(r) if r.min == 1 && r.max == Some(1) => walk(&r.sub, cur, out),
            HirKind::Repetition(r) if r.max == Some(r.min) => {
                // `1{1}2{1}3{1}4{1}`: exact counts still spell a literal
                for _ in 0..r.min.min(16) {
                    walk(&r.sub, cur, out);
                }
            }
            HirKind::Repetition(r) => {
                flush(cur, out);
                walk(&r.sub, cur, out);
                flush(cur, out);
            }
            HirKind::Empty | HirKind::Look(_) => {}
        }
    }
    let hir = regex_syntax::Parser::new()
        .parse(re)
        .map_err(|e| PatternError(format!("invalid regex: {e}")))?;
    let (mut cur, mut out) = (String::new(), Vec::new());
    walk(&hir, &mut cur, &mut out);
    flush(&mut cur, &mut out);
    Ok(out)
}

/// Longest run of literal characters that EVERY match must contain (alternation = weakest branch, open repeats 0).
fn min_literal(re: &str) -> usize {
    use regex_syntax::hir::{Hir, HirKind};
    fn pure(h: &Hir) -> Option<usize> {
        match h.kind() {
            HirKind::Literal(l) => Some(String::from_utf8_lossy(&l.0).chars().count()),
            HirKind::Class(regex_syntax::hir::Class::Unicode(c)) => {
                fold_class(c).map(|l| l.chars().count())
            }
            HirKind::Capture(c) => pure(&c.sub),
            HirKind::Empty | HirKind::Look(_) => Some(0),
            HirKind::Concat(v) => v.iter().map(pure).sum(),
            HirKind::Repetition(r) if r.min == 1 && r.max == Some(1) => pure(&r.sub),
            _ => None,
        }
    }
    fn best(h: &Hir) -> usize {
        if let Some(n) = pure(h) {
            return n;
        }
        match h.kind() {
            HirKind::Capture(c) => best(&c.sub),
            HirKind::Alternation(v) => v.iter().map(best).min().unwrap_or(0),
            HirKind::Repetition(r) if r.min >= 1 => best(&r.sub),
            HirKind::Concat(v) => {
                let (mut top, mut cur) = (0, 0);
                for c in v {
                    match pure(c) {
                        Some(n) => cur += n,
                        None => {
                            top = top.max(cur).max(best(c));
                            cur = 0;
                        }
                    }
                }
                top.max(cur)
            }
            _ => 0,
        }
    }
    regex_syntax::Parser::new()
        .parse(re)
        .map_or(0, |h| best(&h))
}

/// Plain text: any run of 4+ digits is a number (account, card, phone), wherever it sits.
fn has_digit_run(s: &str) -> bool {
    let mut run = 0;
    s.chars().any(|c| {
        run = if c.is_numeric() { run + 1 } else { 0 };
        run >= 4
    })
}

fn has_email(s: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[^\s@]+@[^\s@]+\.[^\s@]+").expect("static regex"));
    RE.is_match(s)
}

fn mentions(s: &str, map: &Map) -> bool {
    let low = s.to_lowercase();
    let tokens: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    map.emails
        .iter()
        .any(|e| !e.is_empty() && low.contains(&e.to_lowercase()))
        || map
            .names
            .iter()
            .flat_map(|n| n.split_whitespace())
            .map(str::to_lowercase)
            .any(|w| {
                // short words only as whole tokens, or "ana" would reject "banana"-like labels
                if w.chars().count() >= 4 {
                    low.contains(&w)
                } else {
                    tokens.contains(&w.as_str())
                }
            })
}

fn check_text(what: &str, s: &str, map: &Map) -> Result<(), PatternError> {
    if has_digit_run(s) {
        return bad(format!("{what}: digit run of 4 or more"));
    }
    if has_email(s) {
        return bad(format!("{what}: looks like an email address"));
    }
    if mentions(s, map) {
        return bad(format!(
            "{what}: contains a name or email from the privacy map"
        ));
    }
    Ok(())
}

fn check_source(what: &str, s: &Source, fixed_ok: bool, map: &Map) -> Result<(), PatternError> {
    let n = [&s.label, &s.regex, &s.fixed]
        .iter()
        .filter(|x| x.is_some())
        .count();
    if n != 1 {
        return bad(format!("{what}: exactly one of label/regex/fixed"));
    }
    match (&s.label, &s.regex, &s.fixed) {
        (Some(l), ..) => check_label(what, l, map),
        (_, Some(r), _) => check_regex(what, r, map).map(drop),
        (.., Some(f)) if fixed_ok && matches!(f.as_str(), "CRC" | "USD") => Ok(()),
        _ => bad(format!(
            "{what}: fixed must be CRC or USD, only for currency"
        )),
    }
}

fn check_label(what: &str, l: &str, map: &Map) -> Result<(), PatternError> {
    if l.trim().is_empty() || l.chars().count() > 80 {
        return bad(format!("{what}: label empty or too long"));
    }
    check_text(what, l, map)
}

/// Compiles within the limits and runs the privacy checks on the literal text, not the source text.
fn check_regex(what: &str, r: &str, map: &Map) -> Result<Vec<String>, PatternError> {
    compile(r).map_err(|e| PatternError(format!("{what}: {e}")))?;
    if has_email(r) {
        return bad(format!("{what}: looks like an email address"));
    }
    let runs = literal_runs(r).map_err(|e| PatternError(format!("{what}: {e}")))?;
    for run in &runs {
        check_text(what, run, map)?;
    }
    Ok(runs)
}

pub fn is_host(d: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$",
        )
        .expect("static regex")
    });
    d.len() <= 253 && RE.is_match(d)
}

pub fn domain_matches(sender: &str, domain: &str) -> bool {
    sender == domain
        || sender
            .strip_suffix(domain)
            .is_some_and(|p| p.ends_with('.'))
}

/// Shared mail providers (incl. Spanish/Mexican/CR regional ones): a pattern on one would claim personal mail.
/// Kept short on purpose; extend when a provider turns up.
const COMMON_PROVIDERS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "yahoo.com",
    "icloud.com",
    "me.com",
    "aol.com",
    "proton.me",
    "protonmail.com",
    "gmx.com",
    "zoho.com",
    "mail.com",
    "hotmail.es",
    "yahoo.es",
    "outlook.es",
    "live.com.mx",
    "yahoo.com.mx",
    "racsa.co.cr",
];

/// A domain a pattern may claim: registrable (a label left of a public suffix), not a shared provider and not a
/// parent of a listed bank, so one user's pattern cannot swallow other senders' mail.
pub fn claimable(d: &str) -> Result<(), PatternError> {
    claimable_inner(d, false)
}

/// Like `claimable`, but an own pattern may claim mail from a listed bank domain.
pub fn claimable_own(d: &str) -> Result<(), PatternError> {
    claimable_inner(d, true)
}

fn claimable_inner(d: &str, allow_bank_domain: bool) -> Result<(), PatternError> {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:com|net|org|edu|gov|gob|mil|nom|co|ac|go|or|ne|fi|sa|ed)\.[a-z]{2}$")
            .expect("static regex")
    });
    if SUFFIX.is_match(d) {
        return bad("domain: a public suffix, not a registrable domain");
    }
    if COMMON_PROVIDERS.iter().any(|p| domain_matches(d, p)) {
        return bad("domain: a shared mail provider");
    }
    if !allow_bank_domain
        && crate::senders::BANK_DOMAINS
            .iter()
            .any(|b| domain_matches(d, b))
    {
        return bad("domain: handled by a built-in template");
    }
    let listed = crate::senders::BANK_DOMAINS
        .iter()
        .chain(crate::senders::OTHER_BANKS.iter().map(|(dom, _)| dom));
    if listed.into_iter().any(|b| *b != d && domain_matches(b, d)) {
        return bad("domain: a parent of a listed bank");
    }
    Ok(())
}

/// Schema invariants, regex limits and the privacy gate. Nothing is stored unless this passes.
pub fn validate(p: &Pattern, map: &Map) -> Result<(), PatternError> {
    if p.exact_subject.is_some() {
        return bad("exact-subject rules are private");
    }
    validate_inner(p, map, claimable)
}

/// As `validate`, but an own pattern may claim mail from a listed bank domain.
pub fn validate_own(p: &Pattern, map: &Map) -> Result<(), PatternError> {
    validate_inner(p, map, claimable_own)
}

/// Builds a rule from decoded mail when no built-in parser classifies it.
pub fn review_ignore(mail: &Mail, map: &Map) -> Result<Pattern, PatternError> {
    if !matches!(classify_mail(mail), Outcome::Unparsed { .. }) {
        return bad("the message has a built-in template");
    }
    let p = Pattern {
        domain: mail.from_domain.clone(),
        subject_regex: String::new(),
        exact_subject: Some(mail.literal_subject.clone()),
        money_format: MoneyFormat::Us,
        kind: PatternKind::Ignore,
        ignore_reason: Some(PRIVATE_IGNORE_REASON.into()),
        fields: None,
    };
    validate_own(&p, map)?;
    Ok(p)
}

/// Used to preview and recheck the queue. The caller supplies the body when a built-in might match.
pub fn matches_review_ignore(p: &Pattern, mail: &Mail) -> bool {
    matches_exact(p, mail) && matches!(classify_mail(mail), Outcome::Unparsed { .. })
}

fn matches_exact(p: &Pattern, mail: &Mail) -> bool {
    p.domain == mail.from_domain && p.exact_subject.as_deref() == Some(&mail.literal_subject)
}

fn validate_inner(
    p: &Pattern,
    map: &Map,
    claim: fn(&str) -> Result<(), PatternError>,
) -> Result<(), PatternError> {
    if !is_host(&p.domain) {
        return bad("domain: not a valid lowercase host name");
    }
    claim(&p.domain)?;
    check_text("domain", &p.domain, map)?;
    if let Some(subject) = &p.exact_subject {
        if p.kind != PatternKind::Ignore
            || !p.subject_regex.is_empty()
            || p.ignore_reason.as_deref() != Some(PRIVATE_IGNORE_REASON)
            || p.fields.is_some()
            || subject.trim().is_empty()
            || subject.len() > REGEX_MAX_LEN
            || subject.chars().any(char::is_control)
        {
            return bad("invalid exact-subject ignore rule");
        }
        check_text("exact_subject", subject, map)?;
        return check_text("exact_subject", &normalize_subject(subject), map);
    }
    check_regex("subject_regex", &p.subject_regex, map)?;
    // no catch-all: the subject must pin down at least 3 literal characters and never match the empty subject
    if compile(&p.subject_regex)?.is_match("") || min_literal(&p.subject_regex) < 3 {
        return bad("subject_regex: too generic");
    }
    match (p.kind, &p.ignore_reason, &p.fields) {
        (PatternKind::Ignore, Some(r), None) => {
            if r.trim().is_empty() || r.chars().count() > TEXT_MAX_LEN {
                return bad("ignore_reason: empty or too long");
            }
            check_text("ignore_reason", r, map)
        }
        (PatternKind::Ignore, ..) => bad("ignore needs ignore_reason and no fields"),
        (_, None, Some(f)) => {
            check_source("amount", &f.amount, false, map)?;
            check_source("currency", &f.currency, true, map)?;
            check_source("date", &f.date, false, map)?;
            for (what, s) in [("time", &f.time), ("merchant", &f.merchant)] {
                if let Some(s) = s {
                    check_source(what, s, false, map)?;
                }
            }
            if let Some(h) = &f.hint {
                match (&h.label, &h.regex) {
                    (Some(l), None) => check_label("hint", l, map),
                    (None, Some(r)) => check_regex("hint", r, map).map(drop),
                    _ => bad("hint: exactly one of label/regex"),
                }?;
            }
            Ok(())
        }
        _ => bad("non-ignore kinds need fields and no ignore_reason"),
    }
}

/// `user:<domain>:<8 hex>`: unique per pattern content (FNV-1a over its JSON, stable across releases).
pub fn template_id(p: &Pattern) -> String {
    let json = serde_json::to_string(p).unwrap_or_default();
    let h = json.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    format!("user:{}:{:08x}", p.domain, h >> 32)
}

fn body(m: &Mail) -> String {
    static TAGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").expect("static regex"));
    let t = ws(&m.text);
    match (&m.html, t.is_empty()) {
        (Some(h), true) => ws(&crate::anonymize::decode_entities(
            &TAGS.replace_all(h, " "),
        )),
        _ => t,
    }
}

fn by_label(m: &Mail, label: &str) -> Option<String> {
    m.html
        .as_deref()
        .and_then(|h| labelled(h, &[label]).remove(label))
        .or_else(|| {
            m.text.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                (k.trim().eq_ignore_ascii_case(label) && !v.trim().is_empty()).then(|| ws(v))
            })
        })
}

// shortcut: regexes are recompiled per mail (validated and size-limited, so cheap); cache if import gets slow.
fn by_regex(body: &str, re: &str) -> Option<String> {
    let c = compile(re).ok()?.captures(body)?;
    Some(c.get(1).or_else(|| c.get(0))?.as_str().trim().to_owned())
}

fn read(m: &Mail, body: &str, label: &Option<String>, regex: &Option<String>) -> Option<String> {
    let v = match (label, regex) {
        (Some(l), _) => by_label(m, l),
        (_, Some(r)) => by_regex(body, r),
        _ => None,
    };
    v.filter(|v| !v.is_empty())
}

fn currency(v: &str) -> Option<&'static str> {
    let u = v.to_uppercase();
    if ["USD", "US$", "$", "DOLAR", "DÓLAR"]
        .iter()
        .any(|k| u.contains(k))
    {
        Some("USD")
    } else if ["CRC", "₡", "COLON", "COLÓN"].iter().any(|k| u.contains(k)) {
        Some("CRC")
    } else {
        None
    }
}

/// Interpret one pattern against one mail. Never panics; a field that cannot be read is `Error` naming it.
pub fn apply(p: &Pattern, m: &Mail) -> Outcome {
    let template = template_id(p);
    let err = |field: &str| Outcome::Error {
        template: template.clone().into(),
        message: format!("{field} not found or unreadable"),
    };
    let Some(f) = &p.fields else {
        return match (&p.ignore_reason, p.kind) {
            (Some(r), PatternKind::Ignore) => Outcome::Ignored {
                template: template.into(),
                reason: r.clone().into(),
            },
            _ => err("fields"),
        };
    };
    let kind = match p.kind {
        PatternKind::Expense => Kind::Expense,
        PatternKind::Income => Kind::Income,
        PatternKind::Refund => Kind::Refund,
        PatternKind::CardPayment => Kind::CardPayment,
        PatternKind::InternalTransfer => Kind::InternalTransfer,
        PatternKind::Ignore => return err("fields"),
    };
    let b = body(m);
    let get = |s: &Source| read(m, &b, &s.label, &s.regex);

    let fmt = match p.money_format {
        MoneyFormat::Us => Format::Us,
        MoneyFormat::Eu => Format::Eu,
    };
    static NUM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[0-9][0-9.,]*").expect("static regex"));
    let amount = get(&f.amount)
        .and_then(|v| {
            let n = NUM.find(&v)?.as_str().trim_end_matches(['.', ',']);
            parse_money(n, fmt)
        })
        .filter(|a| {
            a.is_sign_positive() && !a.is_zero() && *a < Decimal::from(1_000_000_000_000_000i64)
        }); // fits NUMERIC(19,4)
    let Some(amount) = amount else {
        return err("amount");
    };
    let cur = match &f.currency.fixed {
        Some(c) => currency(c),
        None => get(&f.currency).and_then(|v| currency(&v)),
    };
    let Some(cur) = cur else {
        return err("currency");
    };

    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[0-9]{1,2}[-/][0-9]{1,2}[-/][0-9]{4}").expect("static regex")
    });
    static TIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)[0-9]{1,2}:[0-9]{2}(?::[0-9]{2})?(?:\s*[ap]\.?\s?m\.?)?")
            .expect("static regex")
    });
    let Some(dv) = get(&f.date) else {
        return err("date");
    };
    let Some(date) = DATE.find(&dv).map(|d| d.as_str()) else {
        return err("date");
    };
    let time = match &f.time {
        Some(t) => match get(t).and_then(|v| TIME.find(&v).map(|x| x.as_str().to_owned())) {
            Some(t) => Some(t),
            None => return err("time"),
        },
        None => TIME.find(&dv).map(|x| x.as_str().to_owned()),
    };
    let at = match time {
        Some(t) => local_dt(date, &t),
        // the body prints no time: the Date header stands in, as for the built-ins
        None => m.sent.filter(|_| local_dt(date, "00:00").is_some()),
    };
    let Some(occurred_at) = at else {
        return err("date");
    };

    let merchant = match &f.merchant {
        Some(s) => match get(s) {
            Some(v) => v,
            None => return err("merchant"),
        },
        None => p.domain.clone(),
    };
    let hint = match &f.hint {
        None => Hint::None,
        Some(h) => {
            let v = read(m, &b, &h.label, &h.regex).unwrap_or_default();
            static RUN: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"[0-9]{4,}").expect("static regex"));
            let all: String = v.chars().filter(char::is_ascii_digit).collect();
            match h.kind {
                // last 4 of the first run of digits: "9876 el 10/11/2026" is card 9876, not 2026
                HintKind::Card => match RUN.find(&v) {
                    Some(r) => Hint::Card(r.as_str()[r.len() - 4..].into()), // ASCII digits only: byte slice is safe
                    None => return err("hint"),
                },
                HintKind::Account if !all.is_empty() => Hint::Account(all),
                _ => return err("hint"),
            }
        }
    };
    Outcome::Txn(ParsedTxn {
        template: template.into(),
        kind,
        bank: p.domain.clone().into(),
        hint,
        amount,
        currency: cur,
        occurred_at,
        merchant,
        payer: None,
        txn_key: None,
        instrument: None,
    })
}

/// Built-ins first; when none reads the mail, eligible supplied own patterns run. Bank-domain patterns are allowed.
pub fn classify_with(raw: &[u8], patterns: &[Pattern]) -> Outcome {
    classify_layers(raw, patterns, &[])
}

/// Built-ins win. Bank mail without a built-in match may use only the owner's patterns; other mail uses own,
/// then shared patterns.
pub fn classify_layers(raw: &[u8], own: &[Pattern], shared: &[Pattern]) -> Outcome {
    let mail = match decode(raw) {
        Ok(m) => m,
        Err(message) => {
            return Outcome::Error {
                template: "decode".into(),
                message: message.into(),
            };
        }
    };
    let built_in = classify_mail(&mail);
    if !matches!(built_in, Outcome::Unparsed { .. }) {
        return built_in;
    }
    // Sender and subject belong to a built-in format that could not read this body (a purchase in a new layout, or a
    // notice sharing the subject): an ignore rule never hides it, it stays Unparsed for Review.
    let claimed = may_have_built_in_match(&mail);
    if let Some(p) = own.iter().find(|p| !claimed && matches_exact(p, &mail)) {
        return apply(p, &mail);
    }
    let layers: &[&[Pattern]] = if mail.domain.is_some() {
        &[own]
    } else {
        &[own, shared]
    };
    let mut found: Vec<&Pattern> = Vec::new();
    for layer in layers {
        found = layer
            .iter()
            .filter(|p| {
                p.exact_subject.is_none()
                    && !(claimed && p.kind == PatternKind::Ignore)
                    && domain_matches(&mail.from_domain, &p.domain)
                    && (mail.domain.is_none() || claimable_own(&p.domain).is_ok())
                    && compile(&p.subject_regex).is_ok_and(|r| r.is_match(&mail.subject))
            })
            .collect();
        if !found.is_empty() {
            break;
        }
    }
    let mut hits = found.into_iter();
    match (hits.next(), hits.next()) {
        (None, _) => built_in,
        (Some(p), None) => apply(p, &mail),
        // fail safe: two patterns claiming one mail is a conflict, never first-wins
        (Some(_), Some(_)) => Outcome::Error {
            template: "user".into(),
            message: "ambiguous_patterns".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    fn z(s: &str) -> time::OffsetDateTime {
        time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).unwrap()
    }

    fn pat(j: &str) -> Pattern {
        serde_json::from_str(j).unwrap()
    }

    fn map() -> Map {
        Map {
            names: vec!["Zacarias Quintero".into()],
            emails: vec![format!("zq{}mail.test", '@')],
            ..Map::default()
        }
    }

    const BASE: &str = r#"{"domain":"banco.example","subject_regex":"(?i)^compra","money_format":"us","kind":"expense","ignore_reason":null,
      "fields":{"amount":{"label":"Monto"},"currency":{"fixed":"CRC"},"date":{"label":"Fecha"},"time":{"label":"Hora"},
      "merchant":{"label":"Comercio"},"hint":{"kind":"card","regex":"terminada en (\\d+)"}}}"#;

    fn mail(html: &str) -> Mail {
        Mail {
            from_domain: "banco.example".into(),
            domain: None,
            literal_subject: "Compra aprobada".into(),
            subject: "Compra aprobada".into(),
            text: String::new(),
            html: Some(html.into()),
            sent: Some(z("2026-11-10T20:00:00Z")),
        }
    }

    const HTML: &str = "<table><tr><td>Monto:</td><td>CRC 1,234.50</td></tr><tr><td>Fecha</td><td>10/11/2026</td></tr>\
        <tr><td>Hora</td><td>12:33 p.m.</td></tr><tr><td>Comercio</td><td>Tienda Uno</td></tr>\
        <tr><td>Tarjeta</td><td>terminada en 9876</td></tr></table>";

    fn txn(o: Outcome) -> ParsedTxn {
        match o {
            Outcome::Txn(t) => t,
            o => panic!("{o:?}"),
        }
    }

    fn msg(o: Outcome) -> String {
        match o {
            Outcome::Error { message, .. } => message,
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn label_regex_fixed_and_pm() {
        let t = txn(apply(&pat(BASE), &mail(HTML)));
        assert_eq!(t.template, template_id(&pat(BASE)));
        assert!(t.template.starts_with("user:banco.example:"));
        assert_eq!(t.bank, "banco.example");
        assert_eq!(t.kind, Kind::Expense);
        assert_eq!(t.amount, Decimal::from_str("1234.50").unwrap());
        assert_eq!(t.currency, "CRC");
        assert_eq!(t.merchant, "Tienda Uno");
        assert_eq!(t.hint, Hint::Card("9876".into()));
        assert_eq!(t.occurred_at, z("2026-11-10T18:33:00Z"));
    }

    #[test]
    fn eu_money_regex_currency_text_lines_and_header_time() {
        let j = BASE
            .replace(r#""us""#, r#""eu""#)
            .replace(r#"{"fixed":"CRC"}"#, r#"{"regex":"Moneda (\\w+)"}"#)
            .replace(r#","time":{"label":"Hora"}"#, "")
            .replace(
                r#""hint":{"kind":"card","regex":"terminada en (\\d+)"}"#,
                r#""hint":{"kind":"account","label":"Cuenta"}"#,
            );
        let mut m = mail("");
        m.html = None;
        m.text = "Monto: 1.234,50\nFecha: 10/11/2026\nComercio: Tienda Dos\nCuenta: 00-11-2233\nMoneda USD ok".into();
        let t = txn(apply(&pat(&j), &m));
        assert_eq!(t.amount, Decimal::from_str("1234.50").unwrap());
        assert_eq!(t.currency, "USD");
        assert_eq!(t.hint, Hint::Account("00112233".into()));
        assert_eq!(t.occurred_at, m.sent.unwrap());
        // the same text in us format is not a number
        assert!(msg(apply(&pat(BASE), &m)).starts_with("amount"));
    }

    #[test]
    fn time_inside_date_value() {
        let j = BASE.replace(r#","time":{"label":"Hora"}"#, "");
        let h = HTML.replace("<td>10/11/2026</td>", "<td>10/11/2026 09:05 a.m.</td>");
        let t = txn(apply(&pat(&j), &mail(&h)));
        assert_eq!(t.occurred_at, z("2026-11-10T15:05:00Z"));
    }

    #[test]
    fn ignore_kind() {
        let p = pat(
            r#"{"domain":"banco.example","subject_regex":"^Promo","money_format":"us","kind":"ignore","ignore_reason":"publicidad","fields":null}"#,
        );
        assert_eq!(
            apply(&p, &mail("")),
            Outcome::Ignored {
                template: template_id(&p).into(),
                reason: "publicidad".into()
            }
        );
        validate(&p, &map()).unwrap();
        let mut bad = p.clone();
        bad.ignore_reason = None;
        assert!(validate(&bad, &map()).is_err());
    }

    #[test]
    fn error_names_missing_field() {
        for (cut, field) in [
            ("Monto", "amount"),
            ("Fecha", "date"),
            ("Comercio", "merchant"),
            ("Hora", "time"),
        ] {
            let h = HTML.replace(&format!("<td>{cut}"), "<td>Otro");
            assert!(
                msg(apply(&pat(BASE), &mail(&h))).starts_with(field),
                "{cut}"
            );
        }
        let h = HTML.replace("terminada en 9876", "sin tarjeta");
        assert!(msg(apply(&pat(BASE), &mail(&h))).starts_with("hint"));
        let h = HTML.replace("10/11/2026", "mañana");
        assert!(msg(apply(&pat(BASE), &mail(&h))).starts_with("date"));
    }

    #[test]
    fn validate_accepts_base_and_rejects_schema_violations() {
        validate(&pat(BASE), &map()).unwrap();
        let both = BASE.replace(
            r#""amount":{"label":"Monto"}"#,
            r#""amount":{"label":"Monto","regex":"x"}"#,
        );
        assert!(validate(&pat(&both), &map()).is_err());
        let fixed = BASE.replace(
            r#""amount":{"label":"Monto"}"#,
            r#""amount":{"fixed":"CRC"}"#,
        );
        assert!(validate(&pat(&fixed), &map()).is_err());
        let cur = BASE.replace(r#""fixed":"CRC""#, r#""fixed":"EUR""#);
        assert!(validate(&pat(&cur), &map()).is_err());
        let unknown = BASE.replace(r#""kind":"expense""#, r#""kind":"expense","extra":1"#);
        assert!(serde_json::from_str::<Pattern>(&unknown).is_err());
        let nofields = BASE.replace(r#""kind":"expense""#, r#""kind":"ignore""#);
        assert!(validate(&pat(&nofields), &map()).is_err());
    }

    #[test]
    fn domain_rules() {
        for d in [
            "Banco.Example",
            "banco",
            "a b.cr",
            "baccredomatic.cr",
            "mail.davibank.cr",
            "fi.cr",
            "co.cr",
            "go.cr",
            "com.mx",
            "gmail.com",
            "mail.gmail.com",
            "hotmail.com",
            "outlook.com",
        ] {
            let p = pat(&BASE.replace("banco.example", d));
            assert!(validate(&p, &map()).is_err(), "{d}");
        }
    }

    #[test]
    fn privacy_rejections() {
        let m = map();
        for (from, to) in [
            (r#"{"label":"Monto"}"#, r#"{"regex":"cuenta 12345678"}"#),
            (r#"{"label":"Monto"}"#, r#"{"label":"Cuenta 1234"}"#),
            (r#"{"label":"Comercio"}"#, r#"{"regex":"juan@banco.test"}"#),
            (r#"{"label":"Comercio"}"#, r#"{"label":"Zacarias"}"#),
            (
                r#"{"label":"Comercio"}"#,
                r#"{"regex":"(?i)quintero\\s+pagó"}"#,
            ),
            ("(?i)^compra", "^Hola zq@mail.test"),
        ] {
            let p = pat(&BASE.replace(from, to));
            assert!(validate(&p, &m).is_err(), "{to}");
        }
        // digits inside classes, quantifiers and escapes are shapes, not values
        let ok = BASE.replace(
            r#"{"label":"Monto"}"#,
            r#"{"regex":"[0-9]{4,10}\\d{4}x\\.(\\d+)"}"#,
        );
        validate(&pat(&ok), &m).unwrap();
    }

    #[test]
    fn regex_too_large_or_long_rejected() {
        let big = BASE.replace("(?i)^compra", r"(\\w{500}){500}");
        assert!(validate(&pat(&big), &map()).is_err());
        let long = BASE.replace("(?i)^compra", &"a".repeat(600));
        assert!(validate(&pat(&long), &map()).is_err());
    }

    #[test]
    fn catastrophic_looking_regex_is_linear() {
        let j = BASE.replace(r#"{"label":"Monto"}"#, r#"{"regex":"(a+)+$"}"#);
        let p = pat(&j);
        validate(&p, &map()).unwrap();
        let mut m = mail("");
        m.html = None;
        m.text = format!("{}!", "a".repeat(200_000));
        let t = std::time::Instant::now();
        assert!(msg(apply(&p, &m)).starts_with("amount"));
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
    }

    fn eml(from: &str, subject: &str, html: &str) -> Vec<u8> {
        format!("From: Banco <aviso{}{from}>\r\nSubject: {subject}\r\nContent-Type: text/html\r\n\r\n{html}\r\n", '@').into_bytes()
    }

    #[test]
    fn review_ignore_uses_the_literal_domain_and_decoded_subject() {
        let subject = "Aviso [Cuenta]+ (edición)";
        let raw = eml("banco.example", subject, "");
        let p = review_ignore(&decode(&raw).unwrap(), &Map::default()).unwrap();
        let rules = std::slice::from_ref(&p);
        assert!(matches!(
            classify_with(&raw, rules),
            Outcome::Ignored { .. }
        ));
        for (domain, other_subject) in [
            ("alerta.banco.example", subject),
            ("otro.example", subject),
            ("banco.example", "Aviso [Cuenta] (edición)"),
            ("banco.example", "Aviso [cuenta]+ (edición)"),
            ("banco.example", "Aviso [Cuenta]+ (edicio\u{301}n)"),
        ] {
            assert!(matches!(
                classify_with(&eml(domain, other_subject, ""), rules),
                Outcome::Unparsed { .. }
            ));
        }
        assert!(validate(&p, &Map::default()).is_err());
        for unsafe_subject in [
            "Aviso folio 1234",
            "Aviso para Demo Persona",
            "Aviso para Demo Persona\u{301}",
        ] {
            let map = Map {
                names: vec!["Demo".into()],
                ..Default::default()
            };
            assert!(
                review_ignore(
                    &decode(&eml("banco.example", unsafe_subject, "")).unwrap(),
                    &map
                )
                .is_err()
            );
        }
    }

    #[test]
    fn a_builtin_purchase_wins_even_with_the_same_literal_subject() {
        let purchase = include_bytes!("../tests/fixtures/bncr/purchase-crc.fixture.txt");
        let mail = decode(purchase).unwrap();
        let raw = eml(
            &mail.from_domain,
            &mail.literal_subject,
            "<p>Aviso de mantenimiento</p>",
        );
        let p = review_ignore(&decode(&raw).unwrap(), &Map::default()).unwrap();
        let rules = std::slice::from_ref(&p);
        // same sender and subject as a built-in format: the rule never hides it, Review sees it
        assert!(matches!(
            classify_with(&raw, rules),
            Outcome::Unparsed { .. }
        ));
        assert_eq!(
            txn(classify_with(purchase, rules)).template,
            "bncr.purchase"
        );
        assert!(!matches_review_ignore(&p, &mail));
        assert!(review_ignore(&mail, &Map::default()).is_err());
    }

    #[test]
    fn ignore_rules_never_hide_mail_a_built_in_format_claims() {
        let purchase = include_bytes!("../tests/fixtures/bncr/purchase-crc.fixture.txt");
        let known = decode(purchase).unwrap();
        // a purchase in a layout no template reads, under the built-in sender and subject
        let moved = eml(
            &known.from_domain,
            &known.literal_subject,
            "<p>Nuevo diseno</p>",
        );
        let exact = review_ignore(&decode(&moved).unwrap(), &Map::default()).unwrap();
        let regex = pat(&format!(
            r#"{{"domain":"{}","subject_regex":"^Voucher","money_format":"us","kind":"ignore","ignore_reason":"x","fields":null}}"#,
            known.from_domain
        ));
        for rule in [exact, regex] {
            let rules = std::slice::from_ref(&rule);
            assert!(matches!(
                classify_with(&moved, rules),
                Outcome::Unparsed { .. }
            ));
            assert_eq!(
                txn(classify_with(purchase, rules)).template,
                "bncr.purchase"
            );
        }
        // a learned (non-ignore) pattern may still read a claimed mail
        let learned = pat(&BASE
            .replace("banco.example", &known.from_domain)
            .replace("(?i)^compra", "^Voucher"));
        let body = eml(&known.from_domain, &known.literal_subject, HTML);
        assert_eq!(
            txn(classify_with(&body, std::slice::from_ref(&learned))).template,
            template_id(&learned)
        );
        // another sender and a subject no built-in claims are still ignored
        let other = eml("otro.example", &known.literal_subject, "");
        let quiet = eml(&known.from_domain, "Aviso de mantenimiento", "");
        for raw in [other, quiet] {
            let rule = review_ignore(&decode(&raw).unwrap(), &Map::default()).unwrap();
            assert!(matches!(
                classify_with(&raw, std::slice::from_ref(&rule)),
                Outcome::Ignored { .. }
            ));
        }
        assert!(may_have_built_in_match(&known));
    }

    #[test]
    fn classify_with_routes_and_built_in_wins() {
        let p = pat(BASE);
        let t = txn(classify_with(
            &eml("alertas.banco.example", "Compra aprobada", HTML),
            std::slice::from_ref(&p),
        ));
        assert_eq!(t.bank, "banco.example");
        // subject or domain mismatch: unparsed as today
        for (d, s) in [
            ("banco.example", "Otro"),
            ("otro.example", "Compra aprobada"),
        ] {
            assert!(
                matches!(
                    classify_with(&eml(d, s, HTML), std::slice::from_ref(&p)),
                    Outcome::Unparsed { .. }
                ),
                "{d}"
            );
        }
    }

    #[test]
    fn privacy_bypasses_rejected() {
        let m = map();
        let with = |from: &str, to: &str| pat(&BASE.replace(from, to));
        // plain-text fields: digits anywhere, including inside braces and brackets
        for l in ["Cuenta {12345678}", "[12345678]", "Cuenta 1234"] {
            let p = with(r#"{"label":"Comercio"}"#, &format!(r#"{{"label":"{l}"}}"#));
            assert!(validate(&p, &m).is_err(), "{l}");
        }
        let mut ig = pat(
            r#"{"domain":"banco.example","subject_regex":"^Promo","money_format":"us","kind":"ignore","ignore_reason":"{5068-8765-4321}","fields":null}"#,
        );
        assert!(validate(&ig, &m).is_err());
        ig.ignore_reason = Some("Zacarias".into());
        assert!(validate(&ig, &m).is_err());
        // regex forms that spell the same literal
        for r in [
            "1[2]34",
            "12(?:)34",
            "(?x)1 2 3 4",
            r"\\x{31}\\x{32}\\x{33}\\x{34}",
            "1{1}2{1}3{1}4{1}",
            "(1)(2)(3)(4)",
            "Zac[a]rias",
            "Z(?:)acarias",
            "(?i)ZACARIAS",
            "(?x) Z a c a r i a s",
            r"\\x5aacarias",
        ] {
            let p = with(r#"{"label":"Comercio"}"#, &format!(r#"{{"regex":"{r}"}}"#));
            assert!(validate(&p, &m).is_err(), "{r}");
        }
    }

    #[test]
    fn subject_must_not_be_a_catch_all() {
        for r in ["", ".*", "^", "(?i)^a", "ab|cd"] {
            let p = pat(&BASE.replace("(?i)^compra", r));
            assert!(validate(&p, &map()).is_err(), "{r:?}");
        }
    }

    #[test]
    fn registrable_subdomain_of_other_bank_allowed() {
        let p = pat(&BASE.replace("banco.example", "lafise.com"));
        validate(&p, &map()).unwrap();
    }

    #[test]
    fn two_matching_patterns_are_ambiguous_and_ids_unique() {
        let a = pat(BASE);
        let b = pat(&BASE.replace("(?i)^compra", "(?i)aprobada"));
        assert_ne!(template_id(&a), template_id(&b));
        let raw = eml("banco.example", "Compra aprobada", HTML);
        assert_eq!(
            classify_with(&raw, &[a.clone(), b]),
            Outcome::Error {
                template: "user".into(),
                message: "ambiguous_patterns".into()
            }
        );
        assert!(matches!(classify_with(&raw, &[a]), Outcome::Txn(_)));
    }

    #[test]
    fn own_layer_wins_only_where_it_matches() {
        let shared = pat(BASE);
        let own = pat(&BASE.replace("(?i)^compra", "(?i)^cargo"));
        let compra = eml("banco.example", "Compra aprobada", HTML);
        let cargo = eml("banco.example", "Cargo aprobado", HTML);
        // the shared pattern still serves the mails the own one does not match
        assert!(matches!(
            classify_layers(
                &compra,
                std::slice::from_ref(&own),
                std::slice::from_ref(&shared)
            ),
            Outcome::Txn(_)
        ));
        assert!(matches!(
            classify_layers(
                &cargo,
                std::slice::from_ref(&own),
                std::slice::from_ref(&shared)
            ),
            Outcome::Txn(_)
        ));
        // both match: the own layer decides instead of an ambiguity error
        let both = pat(&BASE.replace("(?i)^compra", "(?i)aprobada"));
        assert!(matches!(
            classify_layers(&compra, &[both], &[shared]),
            Outcome::Txn(_)
        ));
    }

    #[test]
    fn own_bank_pattern_reads_unparsed_bank_mail() {
        let own = pat(&BASE
            .replace("banco.example", "baccredomatic.cr")
            .replace("(?i)^compra", "(?i)^aviso desconocido"));
        let raw = eml("baccredomatic.cr", "Aviso desconocido", HTML);
        assert!(matches!(
            classify_layers(&raw, std::slice::from_ref(&own), &[]),
            Outcome::Txn(_)
        ));
    }

    #[test]
    fn own_bank_pattern_never_beats_builtin() {
        let own = pat(&BASE
            .replace("banco.example", "notificacionesbaccr.com")
            .replace("(?i)^compra", ".*"));
        assert!(matches!(
            classify_layers(
                include_bytes!("../tests/fixtures/bac/purchase-1.fixture.txt"),
                std::slice::from_ref(&own),
                &[],
            ),
            Outcome::Txn(t) if t.template == "bac.purchase"
        ));
    }

    #[test]
    fn shared_bank_pattern_is_not_applied() {
        let shared = pat(&BASE
            .replace("banco.example", "baccredomatic.cr")
            .replace("(?i)^compra", "(?i)^aviso desconocido"));
        let raw = eml("baccredomatic.cr", "Aviso desconocido", HTML);
        assert!(matches!(
            classify_layers(&raw, &[], std::slice::from_ref(&shared)),
            Outcome::Unparsed { .. }
        ));
    }

    #[test]
    fn claimable_rejects_bank_claimable_own_allows() {
        let bank = crate::senders::BANK_DOMAINS[0];
        assert!(claimable(bank).is_err());
        assert!(claimable_own(bank).is_ok());
        for domain in ["fi.cr", "gmail.com"] {
            assert!(claimable(domain).is_err(), "{domain}");
            assert!(claimable_own(domain).is_err(), "{domain}");
        }
    }

    #[test]
    fn parent_domain_own_pattern_never_claims_bank_mail() {
        let own = pat(&BASE
            .replace("banco.example", "cr")
            .replace("(?i)^compra", "(?i)^aviso desconocido"));
        let raw = eml("baccredomatic.cr", "Aviso desconocido", HTML);
        assert!(!matches!(
            classify_layers(&raw, std::slice::from_ref(&own), &[]),
            Outcome::Txn(_)
        ));
    }

    #[test]
    fn validate_own_allows_bank_domain_only() {
        let bank = pat(&BASE.replace("banco.example", crate::senders::BANK_DOMAINS[0]));
        assert!(validate(&bank, &map()).is_err());
        assert!(validate_own(&bank, &map()).is_ok());

        let parent = pat(&BASE.replace("banco.example", "cr"));
        assert!(validate(&parent, &map()).is_err());
        assert!(validate_own(&parent, &map()).is_err());
    }

    #[test]
    fn amount_overflow_and_card_hint() {
        let h = HTML.replace("1,234.50", "123,456,789,012,345,678.00");
        assert!(msg(apply(&pat(BASE), &mail(&h))).starts_with("amount"));
        let h = HTML.replace("terminada en 9876", "terminada en 9876 el 10/11/2026");
        assert_eq!(
            txn(apply(&pat(BASE), &mail(&h))).hint,
            Hint::Card("9876".into())
        );
    }

    #[test]
    fn non_ascii_digits_never_panic() {
        let h = HTML.replace(
            "terminada en 9876",
            "terminada en \u{966}\u{967}\u{968}\u{969}\u{96a}",
        );
        assert!(msg(apply(&pat(BASE), &mail(&h))).starts_with("hint"));
        // a pseudo-random sweep over mixed-width text: apply must return, never panic
        let alphabet = [
            '0', '9', '१', '٣', 'é', '€', '₡', ':', '/', '.', ',', ' ', 'p', '.', 'm', '-',
            '\u{301}',
        ];
        let mut x = 12345u64;
        for _ in 0..300 {
            let body: String = (0..60)
                .map(|_| {
                    x = x
                        .wrapping_mul(0x5851_F42D_4C95_7F2D)
                        .wrapping_add(0x1405_7B7E_F767_814F);
                    alphabet[(x >> 33) as usize % alphabet.len()]
                })
                .collect();
            let mut m = mail("");
            m.html = None;
            m.text = format!(
                "Monto: {body}\nFecha: {body}\nHora: {body}\nComercio: {body}\nterminada en {body}"
            );
            let _ = apply(&pat(BASE), &m);
        }
    }

    #[test]
    fn every_alternation_branch_needs_literals() {
        for r in ["abc|.+", r"\\w+|xyz", "compra|(?i)a+", "(abc|.+)"] {
            let p = pat(&BASE.replace("(?i)^compra", r));
            assert!(validate(&p, &map()).is_err(), "{r}");
        }
        for r in ["compra|cargo", "^(?:compra|cargo) aprobad", "x.*compra"] {
            validate(&pat(&BASE.replace("(?i)^compra", r)), &map()).unwrap();
        }
    }

    #[test]
    fn more_shared_providers_rejected() {
        for d in [
            "hotmail.es",
            "yahoo.es",
            "outlook.es",
            "live.com.mx",
            "yahoo.com.mx",
            "racsa.co.cr",
            "gob.mx",
            "mil.cr",
            "nom.mx",
        ] {
            assert!(
                validate(&pat(&BASE.replace("banco.example", d)), &map()).is_err(),
                "{d}"
            );
        }
    }
}
