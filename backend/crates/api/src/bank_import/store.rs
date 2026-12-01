//! Rows of the bank import. Every function runs inside the caller's `as_user` transaction and still filters by
//! owner (`pw_uid()`), so a forgotten scope can neither read nor write another user's rows.
use crate::error::AppError;
use bank_mail::parse::{Hint, Kind, ParsedTxn};
use regex::{Regex, RegexBuilder};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::collections::{HashMap, HashSet};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

/// X-GM-MSGID is an unsigned 64-bit id; Postgres keeps the same bits in a bigint.
pub fn db_id(msgid: u64) -> i64 {
    msgid as i64
}

pub fn msg_id(id: i64) -> u64 {
    id as u64
}

pub struct Source {
    pub id: Uuid,
    pub address: String,
    pub state: String,
    pub paused_from: Option<String>,
    pub paused_secret_id: Option<Uuid>,
    pub since: Date,
    pub book_from: Option<Date>,
    pub last_ok_at: Option<OffsetDateTime>,
    pub last_error: Option<String>,
}

pub async fn source(tx: &mut PgConnection, id: Uuid) -> Result<Source, AppError> {
    sqlx::query_as!(
        Source,
        "SELECT id, address, state, paused_from, paused_secret_id, since, book_from, last_ok_at, last_error
         FROM mail_source WHERE id = $1 AND owner_id = pw_uid()",
        id
    )
    .fetch_optional(tx)
    .await?
    .ok_or(AppError::NotFound)
}

/// Id of the stored password: it changes whenever the user saves a new one.
pub async fn secret_id(pool: &PgPool, owner: Uuid) -> Result<Option<Uuid>, AppError> {
    Ok(sqlx::query_scalar!(
        "SELECT id FROM secret WHERE owner_id = $1 AND kind = 'imap_password'",
        owner
    )
    .fetch_optional(pool)
    .await?)
}

pub async fn pause(
    tx: &mut PgConnection,
    source: Uuid,
    from: &str,
    secret: Option<Uuid>,
) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE mail_source SET state = 'paused', paused_from = $2, paused_secret_id = $3
         WHERE id = $1 AND owner_id = pw_uid() AND state IN ('active', 'dry_run')",
        source,
        from,
        secret
    )
    .execute(tx)
    .await?;
    Ok(())
}

pub async fn resume(tx: &mut PgConnection, source: Uuid, to: &str) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE mail_source SET state = $2, paused_from = NULL, paused_secret_id = NULL
         WHERE id = $1 AND owner_id = pw_uid()",
        source,
        to
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// `error` is a fixed code (`[a-z_]{1,40}`), never server text.
pub async fn record_run(
    tx: &mut PgConnection,
    source: Uuid,
    now: OffsetDateTime,
    error: Option<&str>,
) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE mail_source SET last_run_at = $2, last_result = CASE WHEN $3::text IS NULL THEN 'ok' ELSE 'error' END,
                last_error = $3, last_ok_at = CASE WHEN $3::text IS NULL THEN $2 ELSE last_ok_at END
         WHERE id = $1 AND owner_id = pw_uid()",
        source,
        now,
        error
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// What the privacy gate must not let a pattern contain: the user's own addresses.
pub async fn user_map(tx: &mut PgConnection) -> Result<bank_mail::anonymize::Map, AppError> {
    let mut emails: Vec<String> =
        sqlx::query_scalar!("SELECT email FROM app_user WHERE id = pw_uid()")
            .fetch_all(&mut *tx)
            .await?;
    emails.extend(
        sqlx::query_scalar!(
            r#"SELECT unnest(former_emails) AS "e!" FROM app_user WHERE id = pw_uid()"#
        )
        .fetch_all(&mut *tx)
        .await?,
    );
    emails.extend(
        sqlx::query_scalar!("SELECT address FROM mail_source WHERE owner_id = pw_uid()")
            .fetch_all(&mut *tx)
            .await?,
    );
    Ok(bank_mail::anonymize::Map {
        emails,
        names: holder_names(&mut *tx).await?,
        ..Default::default()
    })
}

/// The words of a name worth hiding on their own: 3+ letters, punctuation trimmed.
pub fn name_words(n: &str) -> impl Iterator<Item = &str> {
    n.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphabetic()))
        .filter(|w| w.chars().count() >= 3)
}

/// The account holder's name as it may appear in bank mail: the display name plus the user's own variants
/// (comma-separated). Always hidden from the assistant, whatever the user decides about candidate words.
pub async fn holder_names(tx: &mut PgConnection) -> Result<Vec<String>, AppError> {
    let shown = sqlx::query_scalar!("SELECT display_name FROM app_user WHERE id = pw_uid()")
        .fetch_all(&mut *tx)
        .await?;
    let typed = sqlx::query_scalar!("SELECT names FROM bank_holder_name")
        .fetch_all(&mut *tx)
        .await?;
    let full: Vec<&str> = shown
        .iter()
        .map(String::as_str)
        .chain(typed.iter().flat_map(|n| n.split(',')))
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .collect();
    // Each word of a name is hidden on its own too, in any context ("Estimado JUAN:" greets by first name only):
    // privacy beats the false positives of an identical unrelated word.
    let mut out: Vec<String> = full.iter().map(|n| (*n).to_owned()).collect();
    for w in full.iter().flat_map(|n| name_words(n)) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(w)) {
            out.push(w.to_owned());
        }
    }
    Ok(out)
}

/// The patterns the job and the flow use for this user, split in two priority layers: their own and the shared
/// ones (not disabled, checked again with the real map: a pattern that no longer passes is skipped, never applied).
/// `classify_layers` lets an own pattern win only on the mails it matches, so a regenerated pattern never clashes
/// with the broken one yet the shared patterns of that domain keep serving the rest.
#[derive(Default)]
pub struct Active {
    pub own: Vec<bank_mail::pattern::Pattern>,
    pub shared: Vec<bank_mail::pattern::Pattern>,
}

impl Active {
    pub fn all(&self) -> impl Iterator<Item = &bank_mail::pattern::Pattern> {
        self.own.iter().chain(&self.shared)
    }
}

pub async fn active_patterns(
    tx: &mut PgConnection,
    map: &bank_mail::anonymize::Map,
) -> Result<Active, AppError> {
    let rows = sqlx::query!(
        r#"SELECT id, pattern, coalesce(created_by = pw_uid(), false) AS "mine!" FROM bank_pattern
           WHERE NOT disabled AND (shared OR created_by = pw_uid())
             AND id NOT IN (SELECT pattern_id FROM bank_pattern_disabled WHERE owner_id = pw_uid())
           ORDER BY created_at, id"#
    )
    .fetch_all(tx)
    .await?;
    let mut out = Active::default();
    for r in rows {
        match serde_json::from_value::<bank_mail::pattern::Pattern>(r.pattern) {
            // a shared row on a bank domain never applies; only its owner's own pattern may claim bank mail
            Ok(p) if r.mine && bank_mail::pattern::validate_own(&p, map).is_ok() => out.own.push(p),
            Ok(p) if !r.mine && bank_mail::pattern::validate(&p, map).is_ok() => out.shared.push(p),
            _ => tracing::warn!(pattern = %r.id, "stored bank pattern no longer valid, skipped"),
        }
    }
    Ok(out)
}

/// Built-in ignore rules (catalogue ids) the user sends to Review instead of Ignorados.
pub async fn review_templates(tx: &mut PgConnection) -> Result<HashSet<String>, AppError> {
    Ok(sqlx::query_scalar!(
        "SELECT template_id FROM bank_template_override WHERE owner_id = pw_uid() AND ignore_to_review"
    )
    .fetch_all(tx)
    .await?
    .into_iter()
    .collect())
}

/// The user's default category for the built-in rule `rule_id`, if it is still a usable one for `kind`
/// (same validity as `rule_for`).
pub async fn template_category(
    tx: &mut PgConnection,
    rule_id: &str,
    kind: &str,
) -> Result<Option<Uuid>, AppError> {
    Ok(sqlx::query_scalar!(
        "SELECT c.id FROM bank_template_override o JOIN category c ON c.id = o.default_category_id
         WHERE o.owner_id = pw_uid() AND o.template_id = $1 AND c.owner_id = pw_uid() AND c.kind = $2 AND NOT c.archived",
        rule_id,
        kind
    )
    .fetch_optional(tx)
    .await?)
}

pub async fn known_msgids(tx: &mut PgConnection) -> Result<Vec<u64>, AppError> {
    Ok(
        sqlx::query_scalar!("SELECT x_gm_msgid FROM inbound_message WHERE owner_id = pw_uid()")
            .fetch_all(tx)
            .await?
            .into_iter()
            .map(msg_id)
            .collect(),
    )
}

pub struct Inbound {
    pub msgid: u64,
    pub internal_date: OffsetDateTime,
    pub bank: Option<String>,
    pub template: Option<String>,
    pub outcome: &'static str,
    pub reason: Option<String>,
    pub excerpt: String,
    pub parsed: Option<Value>,
    pub occurred_at: Option<OffsetDateTime>,
}

/// False when the mail was already stored (a rerun over the same mails adds nothing).
pub async fn insert_message(
    tx: &mut PgConnection,
    source: Uuid,
    m: &Inbound,
) -> Result<bool, AppError> {
    Ok(sqlx::query!(
        "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, bank, template, outcome,
                                      reason, excerpt, parsed, occurred_at)
         VALUES (pw_uid(), $1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (owner_id, x_gm_msgid) DO NOTHING",
        source,
        db_id(m.msgid),
        m.internal_date,
        m.bank,
        m.template,
        m.outcome,
        m.reason,
        m.excerpt,
        m.parsed,
        m.occurred_at
    )
    .execute(tx)
    .await?
    .rows_affected()
        > 0)
}

fn kind_str(k: Kind) -> &'static str {
    match k {
        Kind::Expense => "expense",
        Kind::Refund => "refund",
        Kind::Income => "income",
        Kind::CardPayment => "card_payment",
        Kind::InternalTransfer => "internal_transfer",
    }
}

fn kind_of(s: &str) -> Option<Kind> {
    Some(match s {
        "expense" => Kind::Expense,
        "refund" => Kind::Refund,
        "income" => Kind::Income,
        "card_payment" => Kind::CardPayment,
        "internal_transfer" => Kind::InternalTransfer,
        _ => return None,
    })
}

/// The parsed fields as stored in `inbound_message.parsed`.
pub fn txn_json(p: &ParsedTxn) -> Value {
    let (hint, digits) = match &p.hint {
        Hint::Card(d) => ("card", Some(d)),
        Hint::Account(d) => ("account", Some(d)),
        Hint::None => ("none", None),
    };
    json!({
        "template": p.template, "kind": kind_str(p.kind), "bank": p.bank,
        "hint": hint, "digits": digits,
        "amount": p.amount.to_string(), "currency": p.currency,
        "occurred_at": crate::dates::rfc3339_si(p.occurred_at, false), "merchant": p.merchant, "payer": p.payer, "txn_key": p.txn_key,
        "instrument": p.instrument,
    })
}

/// A stored template id: a built-in (`bac.purchase`) or a user pattern (`user:<host>:<8 hex>`); anything else is refused.
fn template_ok(id: &str) -> bool {
    match id.strip_prefix("user:").and_then(|r| r.rsplit_once(':')) {
        Some((host, hash)) => {
            bank_mail::pattern::is_host(host)
                && hash.len() == 8
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
        }
        None => {
            !id.is_empty()
                && id.len() <= 60
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_')
        }
    }
}

/// The bank label of a txn: a built-in bank name or, for a user pattern, its sender host.
fn bank_ok(b: &str) -> bool {
    ["BAC", "Promerica", "DAVIbank"].contains(&b) || bank_mail::pattern::is_host(b)
}

/// Inverse of `txn_json`; None for a row this version cannot read (e.g. a retired template).
pub fn txn_from_json(v: &Value) -> Option<ParsedTxn> {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    let digits = || s("digits").map(str::to_owned);
    Some(ParsedTxn {
        template: Some(s("template")?)
            .filter(|t| template_ok(t))?
            .to_owned()
            .into(),
        kind: kind_of(s("kind")?)?,
        bank: Some(s("bank")?).filter(|b| bank_ok(b))?.to_owned().into(),
        hint: match s("hint")? {
            "card" => Hint::Card(digits()?),
            "account" => Hint::Account(digits()?),
            "none" => Hint::None,
            _ => return None,
        },
        amount: s("amount")?.parse().ok()?,
        currency: ["CRC", "USD", "EUR", "GBP"]
            .into_iter()
            .find(|c| Some(*c) == s("currency"))?,
        occurred_at: crate::dates::parse_rfc3339(s("occurred_at")?)?,
        merchant: s("merchant")?.to_owned(),
        payer: s("payer").map(str::to_owned),
        txn_key: s("txn_key").map(str::to_owned),
        instrument: s("instrument").map(str::to_owned),
    })
}

pub struct Stored {
    pub msgid: u64,
    pub txn: ParsedTxn,
}

fn stored(rows: Vec<(i64, Option<Value>)>) -> Vec<Stored> {
    rows.into_iter()
        .filter_map(|(id, parsed)| {
            Some(Stored {
                msgid: msg_id(id),
                txn: txn_from_json(&parsed?)?,
            })
        })
        .collect()
}

/// Mails that still need a movement: parsed, not booked, not flagged for Review. Includes the ones waiting for an
/// account or a partner, so they are paired again every run.
///
/// With `cutoff` (`book_from` and the user's timezone), mails of an earlier local day stay stored, never booked.
pub async fn pending(
    tx: &mut PgConnection,
    cutoff: Option<(Date, &str)>,
) -> Result<Vec<Stored>, AppError> {
    let (from, tz) = cutoff.unzip();
    let rows = sqlx::query!(
        "SELECT x_gm_msgid, parsed FROM inbound_message
         WHERE owner_id = pw_uid() AND outcome = 'txn' AND booked_at IS NULL AND flag IS NULL AND dismissed_at IS NULL
           AND ($1::date IS NULL OR (occurred_at AT TIME ZONE $2)::date >= $1)
         ORDER BY occurred_at, x_gm_msgid",
        from,
        tz
    )
    .fetch_all(tx)
    .await?;
    Ok(stored(
        rows.into_iter().map(|r| (r.x_gm_msgid, r.parsed)).collect(),
    ))
}

/// Booked mails within a day of any of `times` (the pairing window is ten minutes or one local day).
pub async fn recent(
    tx: &mut PgConnection,
    times: &[OffsetDateTime],
) -> Result<Vec<Stored>, AppError> {
    let rows = sqlx::query!(
        "SELECT x_gm_msgid, parsed FROM inbound_message m
         WHERE m.owner_id = pw_uid() AND m.outcome = 'txn' AND m.booked_at IS NOT NULL
           AND EXISTS (SELECT 1 FROM unnest($1::timestamptz[]) t
                       WHERE m.occurred_at BETWEEN t - interval '1 day' AND t + interval '1 day')
         ORDER BY m.occurred_at, m.x_gm_msgid",
        times
    )
    .fetch_all(tx)
    .await?;
    Ok(stored(
        rows.into_iter().map(|r| (r.x_gm_msgid, r.parsed)).collect(),
    ))
}

type MapKey = (String, String, String, String);

/// The owner's explicit mappings (bank, hint kind, digits, currency) -> (account, account currency), plus the
/// accounts that carry `last4` without a bank, which match any bank by (hint kind, digits, currency).
#[derive(Default)]
pub struct AccountMap {
    explicit: HashMap<MapKey, (Uuid, String)>,
    by_last4: HashMap<(String, String, String), (Uuid, String)>,
}

impl AccountMap {
    /// An explicit mapping always wins; the `last4` fallback answers only when no explicit row has the key.
    pub fn get(&self, k: &MapKey) -> Option<&(Uuid, String)> {
        self.explicit
            .get(k)
            .or_else(|| self.by_last4.get(&(k.1.clone(), k.2.clone(), k.3.clone())))
    }

    /// Explicit rows only (a key that is mapped, whatever the account's currency).
    pub fn contains_key(&self, k: &MapKey) -> bool {
        self.explicit.contains_key(k)
    }

    pub fn values(&self) -> impl Iterator<Item = &(Uuid, String)> {
        self.explicit.values().chain(self.by_last4.values())
    }
}

/// The hint kind a mail names for an account type; `None` for types that cannot carry `last4`.
pub fn hint_of(kind: &str) -> Option<&'static str> {
    match kind {
        "card" => Some("card"),
        "bank" | "savings" => Some("account"),
        _ => None,
    }
}

pub async fn account_map(tx: &mut PgConnection) -> Result<AccountMap, AppError> {
    let explicit = sqlx::query!(
        "SELECT m.bank, m.hint_kind, m.digits, m.currency, m.account_id, a.currency AS account_currency
         FROM account_map m JOIN account a ON a.id = m.account_id
         WHERE m.owner_id = pw_uid() AND a.owner_id = pw_uid()"
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| {
        (
            (r.bank, r.hint_kind, r.digits, r.currency),
            (r.account_id, r.account_currency),
        )
    })
    .collect();
    // Two accounts with the same hint kind, digits and currency are ambiguous: neither is used, the mail waits in Review.
    let rows = sqlx::query!(
        r#"SELECT id, type, last4 AS "last4!", currency FROM account
           WHERE owner_id = pw_uid() AND last4 IS NOT NULL AND bank IS NULL AND NOT archived"#
    )
    .fetch_all(tx)
    .await?;
    let mut by_last4: HashMap<_, Option<(Uuid, String)>> = HashMap::new();
    for r in rows {
        let Some(hint) = hint_of(&r.r#type) else {
            continue;
        };
        let slot = by_last4
            .entry((hint.to_owned(), r.last4, r.currency.clone()))
            .or_insert(Some((r.id, r.currency)));
        if slot.as_ref().is_some_and(|(id, _)| *id != r.id) {
            *slot = None;
        }
    }
    Ok(AccountMap {
        explicit,
        by_last4: by_last4
            .into_iter()
            .filter_map(|(k, v)| Some((k, v?)))
            .collect(),
    })
}

/// Exact match after this: lower case, single spaces.
pub fn normalise_merchant(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Most pattern rules one user may keep (enforced when one is saved), so the importer's linear scan stays cheap.
pub const MAX_PATTERNS: usize = 100;

/// Checks a user's merchant pattern and returns it trimmed with its matcher. The matcher takes the whole
/// normalised merchant (`\A(?:p)\z`, case-insensitive). Errors are the API's validation codes.
pub fn compile_pattern(raw: &str) -> Result<(String, Regex), AppError> {
    let p = raw.trim();
    if p.is_empty() || p.contains('\0') {
        return Err(AppError::Validation("invalid_pattern"));
    }
    if p.chars().count() > 200 {
        return Err(AppError::Validation("pattern_too_long"));
    }
    let build = |src: &str| {
        RegexBuilder::new(src)
            .case_insensitive(true)
            .size_limit(64 << 10)
            .dfa_size_limit(64 << 10)
            .build()
            .map_err(|e| match e {
                regex::Error::CompiledTooBig(_) => AppError::Validation("pattern_too_complex"),
                _ => AppError::Validation("invalid_pattern"),
            })
    };
    // alone first: wrapped, `a)|(b` would compile as `\A(?:a)|(b)\z` and escape the anchors
    build(p)?;
    let re = build(&format!(r"\A(?:{p})\z"))?;
    if re.is_match("") {
        return Err(AppError::Validation("pattern_too_broad"));
    }
    Ok((p.to_owned(), re))
}

/// `too_many_patterns` when saving a new pattern rule `pattern` would pass `MAX_PATTERNS`; an existing one is a
/// re-save, which always passes. Soft under concurrent saves of one user.
pub async fn check_pattern_cap(tx: &mut PgConnection, pattern: &str) -> Result<(), AppError> {
    let (n, has) = sqlx::query!(
        r#"SELECT count(*) AS "n!", COALESCE(bool_or(merchant_pattern = $1), false) AS "has!"
           FROM bank_rule WHERE owner_id = pw_uid() AND merchant_pattern IS NOT NULL"#,
        pattern
    )
    .fetch_one(tx)
    .await
    .map(|r| (r.n, r.has))?;
    if !has && n >= MAX_PATTERNS as i64 {
        return Err(AppError::Validation("too_many_patterns"));
    }
    Ok(())
}

/// A stored pattern rule, compiled.
pub struct PatternRule {
    pub id: Uuid,
    pub re: Regex,
}

/// The caller's pattern rules, compiled. One that no longer compiles (the rules of the engine changed) is skipped.
pub async fn merchant_patterns(tx: &mut PgConnection) -> Result<Vec<PatternRule>, AppError> {
    let rows = sqlx::query!(
        r#"SELECT id, merchant_pattern AS "pattern!" FROM bank_rule
           WHERE owner_id = pw_uid() AND merchant_pattern IS NOT NULL ORDER BY id"#
    )
    .fetch_all(tx)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| match compile_pattern(&r.pattern) {
            Ok((_, re)) => Some(PatternRule { id: r.id, re }),
            Err(_) => {
                tracing::warn!(rule = %r.id, "stored merchant pattern skipped: it does not compile");
                None
            }
        })
        .collect())
}

#[derive(Debug, PartialEq, Eq)]
pub enum RuleMatch {
    None,
    One(Uuid),
    /// Several patterns match and no exact rule does: nothing is guessed.
    Ambiguous,
}

/// An exact rule wins; else exactly one matching pattern; two or more are ambiguous. `matched` has no repeats.
pub fn pick_rule(exact: Option<Uuid>, matched: &[Uuid]) -> RuleMatch {
    match (exact, matched) {
        (Some(e), _) => RuleMatch::One(e),
        (None, []) => RuleMatch::None,
        (None, [p]) => RuleMatch::One(*p),
        (None, _) => RuleMatch::Ambiguous,
    }
}

/// `pick_rule` over the rules `linked` names as (id, is the exact rule for the merchant); `norm` is the normalised merchant.
// shortcut: linear scan over at most MAX_PATTERNS patterns, use a RegexSet if the cap grows.
pub fn pick_among(
    patterns: &[PatternRule],
    norm: &str,
    linked: impl Iterator<Item = (Uuid, bool)>,
) -> RuleMatch {
    let mut exact = None;
    let mut matched = Vec::new();
    for (id, is_exact) in linked {
        if is_exact {
            exact = Some(id);
        } else if !matched.contains(&id)
            && patterns.iter().any(|p| p.id == id && p.re.is_match(norm))
        {
            matched.push(id);
        }
    }
    pick_rule(exact, &matched)
}

/// The caller's rule for `merchant` among all their rules: its exact rule, else the one matching pattern.
async fn resolve(
    tx: &mut PgConnection,
    patterns: &[PatternRule],
    merchant: &str,
) -> Result<RuleMatch, AppError> {
    let norm = normalise_merchant(merchant);
    let exact = sqlx::query_scalar!(
        "SELECT id FROM bank_rule WHERE owner_id = pw_uid() AND merchant_norm = $1",
        norm
    )
    .fetch_optional(tx)
    .await?;
    let all = patterns
        .iter()
        .map(|p| (p.id, false))
        .chain(exact.map(|e| (e, true)));
    Ok(pick_among(patterns, &norm, all))
}

/// 404 when the recurring rule is not visible, 403 when its account is not the caller's: only the account owner's
/// imports can ever fulfil it (`account_map` maps to own accounts only).
pub async fn own_rule(tx: &mut PgConnection, rule: Uuid) -> Result<(), AppError> {
    let own = sqlx::query_scalar!(
        r#"SELECT a.owner_id = pw_uid() AS "own!" FROM recurrence_rule r JOIN account a ON a.id = r.account_id
           WHERE r.id = $1"#,
        rule
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if own {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

/// The caller's merchant rule for `merchant` (or, with `pattern`, for that pattern) and, when it had to be made, the
/// category it got. An existing one is left as it is; a new one takes the category of recurring `rule` when that is
/// the caller's and not archived. Without one the rule only holds the link, which the importer accepts (it books by
/// link, not by category).
pub async fn merchant_rule(
    tx: &mut PgConnection,
    merchant: &str,
    pattern: bool,
    rule: Uuid,
) -> Result<(Uuid, Option<Option<Uuid>>), AppError> {
    let (norm, pat) = if pattern {
        (None, Some(compile_pattern(merchant)?.0))
    } else {
        let m = normalise_merchant(merchant);
        if m.is_empty() || m.chars().count() > 200 || m.contains('\0') {
            return Err(AppError::Validation("invalid_merchant"));
        }
        (Some(m), None)
    };
    let existing = sqlx::query_scalar!(
        "SELECT id FROM bank_rule WHERE owner_id = pw_uid()
           AND merchant_norm IS NOT DISTINCT FROM $1 AND merchant_pattern IS NOT DISTINCT FROM $2",
        norm,
        pat
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(id) = existing {
        return Ok((id, None));
    }
    if let Some(p) = &pat {
        check_pattern_cap(tx, p).await?;
    }
    let b = sqlx::query!(
        "INSERT INTO bank_rule (owner_id, merchant_norm, merchant_pattern, origin, category_id)
         VALUES (pw_uid(), $1, $2, 'manual',
                 (SELECT c.id FROM recurrence_rule r JOIN category c ON c.id = r.category_id
                  WHERE r.id = $3 AND c.owner_id = pw_uid() AND NOT c.archived))
         RETURNING id, category_id",
        norm,
        pat,
        rule
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok((b.id, Some(b.category_id)))
}

/// What the rules give a new entry of `kind`.
#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    /// No rule matches, or nothing of it applies.
    Nothing,
    /// A category of that kind (if still valid) and the tags that still exist.
    Rule {
        category: Option<Uuid>,
        tags: Vec<Uuid>,
    },
    /// Several patterns match: no category, not even the template's default.
    Ambiguous,
}

/// What the caller's rule for `merchant` contributes to a new entry of `kind`. `count_hit` bumps its hit counter.
pub async fn rule_for(
    tx: &mut PgConnection,
    patterns: &[PatternRule],
    merchant: &str,
    kind: &str,
    count_hit: bool,
) -> Result<Applied, AppError> {
    let id = match resolve(tx, patterns, merchant).await? {
        RuleMatch::None => return Ok(Applied::Nothing),
        RuleMatch::Ambiguous => return Ok(Applied::Ambiguous),
        RuleMatch::One(id) => id,
    };
    let Some(rule) = sqlx::query!(
        "SELECT category_id, tag_ids FROM bank_rule WHERE owner_id = pw_uid() AND id = $1",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    // deleted since the run loaded its patterns
    else {
        return Ok(Applied::Nothing);
    };
    let category = match rule.category_id {
        Some(c) => {
            sqlx::query_scalar!(
                "SELECT id FROM category WHERE id = $1 AND owner_id = pw_uid() AND kind = $2 AND NOT archived",
                c,
                kind
            )
            .fetch_optional(&mut *tx)
            .await?
        }
        None => None,
    };
    let tags = sqlx::query_scalar!(
        "SELECT id FROM tag WHERE owner_id = pw_uid() AND id = ANY($1) AND NOT archived",
        &rule.tag_ids
    )
    .fetch_all(&mut *tx)
    .await?;
    if category.is_none() && tags.is_empty() {
        return Ok(Applied::Nothing);
    }
    if count_hit {
        sqlx::query!(
            "UPDATE bank_rule SET hits = hits + 1 WHERE id = $1 AND owner_id = pw_uid()",
            id
        )
        .execute(tx)
        .await?;
    }
    Ok(Applied::Rule { category, tags })
}

pub struct NewEntry<'a> {
    pub account: Uuid,
    pub kind: &'a str,
    pub amount: Decimal,
    pub currency: &'a str,
    pub occurred_at: OffsetDateTime,
    pub description: &'a str,
    pub key: Option<String>,
    pub message: Option<Uuid>,
    pub category: Option<Uuid>,
    pub review_state: &'a str,
    /// What the mail charged, when it was in another currency than the account's.
    pub original: Option<(Decimal, &'a str)>,
}

pub async fn insert_entry(
    tx: &mut PgConnection,
    owner: Uuid,
    e: &NewEntry<'_>,
) -> Result<Uuid, AppError> {
    Ok(sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, description, category_id,
                            review_state, idempotency_key, inbound_message_id, created_by, original_amount, original_currency)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING id",
        e.account,
        e.kind,
        e.amount,
        e.currency,
        e.occurred_at,
        e.description,
        e.category,
        e.review_state,
        e.key,
        e.message,
        owner,
        e.original.map(|o| o.0),
        e.original.map(|o| o.1)
    )
    .fetch_one(tx)
    .await?)
}

pub async fn insert_tags(
    tx: &mut PgConnection,
    entry: Uuid,
    tags: &[Uuid],
) -> Result<(), AppError> {
    sqlx::query!(
        "INSERT INTO entry_tag (entry_id, tag_id) SELECT $1, t FROM unnest($2::uuid[]) t",
        entry,
        tags
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Insert, insert, link both ways in one statement: the deferred pair check sees them at commit.
pub async fn link_pair(tx: &mut PgConnection, out: Uuid, inn: Uuid) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE entry SET transfer_pair_id = CASE id WHEN $1 THEN $2 ELSE $1 END WHERE id IN ($1, $2)",
        out,
        inn
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Fingerprint of the entries as imported (see `pw_entry_sig`).
pub async fn seal(tx: &mut PgConnection, entries: &[Uuid]) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE entry SET import_sig = pw_entry_sig(id) WHERE id = ANY($1)",
        entries
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Message row ids for these msgids.
pub async fn message_ids(tx: &mut PgConnection, msgids: &[u64]) -> Result<Vec<Uuid>, AppError> {
    let ids: Vec<i64> = msgids.iter().copied().map(db_id).collect();
    Ok(sqlx::query_scalar!(
        "SELECT id FROM inbound_message WHERE owner_id = pw_uid() AND x_gm_msgid = ANY($1) ORDER BY x_gm_msgid",
        &ids
    )
    .fetch_all(tx)
    .await?)
}

/// The msgids among these that have no movement yet.
pub async fn unbooked(tx: &mut PgConnection, msgids: &[u64]) -> Result<Vec<u64>, AppError> {
    let ids: Vec<i64> = msgids.iter().copied().map(db_id).collect();
    Ok(sqlx::query_scalar!(
        "SELECT x_gm_msgid FROM inbound_message
         WHERE owner_id = pw_uid() AND x_gm_msgid = ANY($1) AND booked_at IS NULL",
        &ids
    )
    .fetch_all(tx)
    .await?
    .into_iter()
    .map(msg_id)
    .collect())
}

/// Takes the messages for one movement: still unbooked, or booked into an entry that is gone (an Upgrade just
/// deleted it). False when a concurrent run got one first; the caller then rolls its transaction back. The UPDATE
/// waits on a row another transaction holds and re-checks it afterwards.
pub async fn claim(
    tx: &mut PgConnection,
    messages: &[Uuid],
    now: OffsetDateTime,
) -> Result<bool, AppError> {
    let taken = sqlx::query!(
        "UPDATE inbound_message SET booked_at = $2
         WHERE owner_id = pw_uid() AND id = ANY($1) AND (booked_at IS NULL OR entry_id IS NULL)",
        messages,
        now
    )
    .execute(tx)
    .await?
    .rows_affected();
    Ok(taken == messages.len() as u64)
}

/// Marks messages as booked into `entry` (None: they merge into an entry the user has deleted).
pub async fn mark_booked(
    tx: &mut PgConnection,
    messages: &[Uuid],
    entry: Option<Uuid>,
    now: OffsetDateTime,
) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE inbound_message SET entry_id = $2, booked_at = COALESCE(booked_at, $3), wait_reason = NULL,
                related = '{}'
         WHERE owner_id = pw_uid() AND id = ANY($1)",
        messages,
        entry,
        now
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// The entry an already booked mail ended up in (None: not booked, or the user deleted the entry).
pub async fn entry_of(tx: &mut PgConnection, msgid: u64) -> Result<Option<Uuid>, AppError> {
    Ok(sqlx::query_scalar!(
        "SELECT entry_id FROM inbound_message WHERE owner_id = pw_uid() AND x_gm_msgid = $1",
        db_id(msgid)
    )
    .fetch_optional(tx)
    .await?
    .flatten())
}

pub async fn set_wait(
    tx: &mut PgConnection,
    msgid: u64,
    reason: &str,
    related: &[u64],
) -> Result<(), AppError> {
    let related: Vec<i64> = related.iter().copied().map(db_id).collect();
    sqlx::query!(
        "UPDATE inbound_message SET wait_reason = $2, related = $3
         WHERE owner_id = pw_uid() AND x_gm_msgid = $1
           AND (wait_reason IS DISTINCT FROM $2 OR related <> $3)",
        db_id(msgid),
        reason,
        &related
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Review shows flagged mails; they leave the pairing pool (`pending`) but a booked one keeps its entry.
pub async fn set_flag(
    tx: &mut PgConnection,
    msgid: u64,
    flag: &str,
    related: &[u64],
) -> Result<(), AppError> {
    let related: Vec<i64> = related.iter().copied().map(db_id).collect();
    sqlx::query!(
        "UPDATE inbound_message SET flag = $2, related = $3
         WHERE owner_id = pw_uid() AND x_gm_msgid = $1 AND flag IS NULL",
        db_id(msgid),
        flag,
        &related
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// A recurring rule of the account an imported movement may fulfil (see `importer::occurrence_for`).
pub struct RecurringRule {
    pub id: Uuid,
    pub amount: Decimal,
    pub variable: bool,
    pub freq: String,
    pub interval: i32,
    pub anchor: Date,
    pub end_date: Option<Date>,
    pub created_at: OffsetDateTime,
    pub done_through: Option<Date>,
    pub match_days: i16,
    /// Most a movement's amount may differ from the occurrence's and still fulfil it; `None` = no limit.
    pub amount_tolerance: Option<Decimal>,
    /// The amount of its newest occurrence: what a variable rule's next one takes.
    pub latest: Option<Decimal>,
}

/// The recurring rules a movement may fulfil.
pub enum Linked {
    Rules(Vec<RecurringRule>),
    /// Several linked pattern rules match the merchant and no exact one does.
    Ambiguous,
}

/// The recurring rules of `account` and `kind` linked by hand to the caller's rule for `merchant`: picked among the
/// merchant rules linked here only, so an exact rule nothing links to never hides a pattern's link.
pub async fn recurring_rules(
    tx: &mut PgConnection,
    patterns: &[PatternRule],
    account: Uuid,
    kind: &str,
    merchant: &str,
) -> Result<Linked, AppError> {
    let norm = normalise_merchant(merchant);
    let rows = sqlx::query!(
        r#"SELECT r.id, r.amount, r.variable, r.freq, r.interval, r.anchor, r.end_date, r.created_at,
                  r.done_through, r.match_days, r.amount_tolerance,
                  (SELECT e.amount FROM entry e WHERE e.rule_id = r.id ORDER BY e.occurrence_date DESC LIMIT 1) AS latest,
                  b.id AS bank_rule, COALESCE(b.merchant_norm = $3, false) AS "exact!"
           FROM recurrence_rule r JOIN account a ON a.id = r.account_id
           JOIN bank_rule b ON b.id = r.bank_rule_id AND b.owner_id = pw_uid()
           WHERE r.account_id = $1 AND r.kind = $2 AND a.owner_id = pw_uid()
           ORDER BY r.id"#,
        account,
        kind,
        norm
    )
    .fetch_all(tx)
    .await?;
    let chosen = match pick_among(patterns, &norm, rows.iter().map(|r| (r.bank_rule, r.exact))) {
        RuleMatch::None => return Ok(Linked::Rules(Vec::new())),
        RuleMatch::Ambiguous => return Ok(Linked::Ambiguous),
        RuleMatch::One(id) => id,
    };
    Ok(Linked::Rules(
        rows.into_iter()
            .filter(|r| r.bank_rule == chosen)
            .map(|r| RecurringRule {
                id: r.id,
                amount: r.amount,
                variable: r.variable,
                freq: r.freq,
                interval: r.interval,
                anchor: r.anchor,
                end_date: r.end_date,
                created_at: r.created_at,
                done_through: r.done_through,
                match_days: r.match_days,
                amount_tolerance: r.amount_tolerance,
                latest: r.latest,
            })
            .collect(),
    ))
}

/// An occurrence entry already made for one of these rules between `from` and `to`, as seen by a movement of
/// `account` and `kind`.
pub struct MadeOccurrence {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub day: Date,
    pub amount: Decimal,
    /// No bank mail fulfils it yet, it is not split and still has the movement's account and kind, so the movement
    /// may take it.
    pub open: bool,
}

pub async fn made_occurrences(
    tx: &mut PgConnection,
    rules: &[Uuid],
    from: Date,
    to: Date,
    account: Uuid,
    kind: &str,
) -> Result<Vec<MadeOccurrence>, AppError> {
    Ok(sqlx::query_as!(
        MadeOccurrence,
        r#"SELECT e.id, e.rule_id AS "rule_id!", e.occurrence_date AS "day!", e.amount,
                  (e.account_id = $4 AND e.kind = $5 AND e.inbound_message_id IS NULL
                   AND NOT EXISTS (SELECT 1 FROM inbound_message m WHERE m.owner_id = pw_uid() AND m.entry_id = e.id)
                   AND NOT EXISTS (SELECT 1 FROM entry s WHERE s.split_parent_id = e.id)) AS "open!"
           FROM entry e WHERE e.rule_id = ANY($1) AND e.occurrence_date BETWEEN $2 AND $3"#,
        rules,
        from,
        to,
        account,
        kind
    )
    .fetch_all(tx)
    .await?)
}

/// The real movement replaces what the occurrence planned; its description, category and tags stay the rule's.
pub async fn fulfil_occurrence(
    tx: &mut PgConnection,
    entry: Uuid,
    amount: Decimal,
    at: OffsetDateTime,
    message: Option<Uuid>,
    review_state: &str,
) -> Result<(), AppError> {
    sqlx::query!(
        "UPDATE entry SET amount = $2, occurred_at = $3, time_known = true, inbound_message_id = $4, review_state = $5
         WHERE id = $1",
        entry,
        amount,
        at,
        message,
        review_state
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// The occurrence of `rule` on `day`, made from the movement before the recurring job got to it (the job's
/// `ON CONFLICT (rule_id, occurrence_date)` then skips it). Category and tags are the rule's, as the job's would be.
#[allow(clippy::too_many_arguments)]
pub async fn insert_occurrence(
    tx: &mut PgConnection,
    rule: Uuid,
    day: Date,
    amount: Decimal,
    at: OffsetDateTime,
    key: Option<String>,
    message: Option<Uuid>,
    review_state: &str,
) -> Result<Uuid, AppError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, description, category_id, created_by,
                            rule_id, occurrence_date, review_state, idempotency_key, inbound_message_id)
         SELECT account_id, kind, $3, currency, $4, description, category_id, pw_uid(), id, $2, $5, $6, $7
         FROM recurrence_rule WHERE id = $1
         RETURNING id",
        rule,
        day,
        amount,
        at,
        review_state,
        key,
        message
    )
    .fetch_one(&mut *tx)
    .await?;
    // tags deleted since the rule was saved would fail the insert: leave them out, as the job does
    sqlx::query!(
        "INSERT INTO entry_tag (entry_id, tag_id)
         SELECT $1, t.id FROM recurrence_rule r JOIN tag t ON t.id = ANY(r.tag_ids) AND t.owner_id = pw_uid()
         WHERE r.id = $2",
        id,
        rule
    )
    .execute(tx)
    .await?;
    Ok(id)
}

pub struct Affected {
    pub id: Uuid,
    pub untouched: bool,
}

/// Entries of `messages` plus their transfer partners, locked, with whether each is still as imported.
/// `None` when a message has no entry left (the user deleted it).
pub async fn lock_imported(
    tx: &mut PgConnection,
    msgids: &[u64],
) -> Result<Option<Vec<Affected>>, AppError> {
    let ids: Vec<i64> = msgids.iter().copied().map(db_id).collect();
    let entries: Vec<Option<Uuid>> = sqlx::query_scalar!(
        "SELECT entry_id FROM inbound_message WHERE owner_id = pw_uid() AND x_gm_msgid = ANY($1)",
        &ids
    )
    .fetch_all(&mut *tx)
    .await?;
    if entries.iter().any(Option::is_none) {
        return Ok(None);
    }
    let entries: Vec<Uuid> = entries.into_iter().flatten().collect();
    let rows = sqlx::query!(
        r#"SELECT e.id, (e.import_sig IS NOT DISTINCT FROM pw_entry_sig(e.id)
                         AND e.review_state IN ('unreviewed', 'guessed')
                         AND e.installment_plan_id IS NULL
                         -- it fulfils a recurring rule's occurrence: replacing it would lose the link
                         AND e.rule_id IS NULL) AS "untouched!"
           FROM entry e
           WHERE e.id = ANY($1) OR e.id IN (SELECT transfer_pair_id FROM entry WHERE id = ANY($1))
           ORDER BY e.id FOR UPDATE"#,
        &entries
    )
    .fetch_all(tx)
    .await?;
    // A row a concurrent run deleted is missing here: do not treat "nothing left to check" as untouched.
    if entries.iter().any(|e| !rows.iter().any(|r| r.id == *e)) {
        return Ok(None);
    }
    Ok(Some(
        rows.into_iter()
            .map(|r| Affected {
                id: r.id,
                untouched: r.untouched,
            })
            .collect(),
    ))
}

/// Deletes entries and returns the messages that pointed at them (the FK clears their `entry_id`).
pub async fn delete_entries(
    tx: &mut PgConnection,
    entries: &[Uuid],
) -> Result<Vec<Uuid>, AppError> {
    let messages = sqlx::query_scalar!(
        "SELECT id FROM inbound_message WHERE owner_id = pw_uid() AND entry_id = ANY($1)",
        entries
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM entry WHERE id = ANY($1)", entries)
        .execute(tx)
        .await?;
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsed_json_round_trips() {
        let t = ParsedTxn {
            template: "bac.purchase".into(),
            kind: Kind::Refund,
            bank: "BAC".into(),
            hint: Hint::Card("1111".into()),
            amount: "1500.25".parse().unwrap(),
            currency: "CRC",
            occurred_at: time::macros::datetime!(2026-01-02 03:04:05 UTC),
            merchant: "Café".into(),
            payer: Some("Ana".into()),
            txn_key: None,
            instrument: None,
        };
        assert_eq!(txn_from_json(&txn_json(&t)), Some(t));
        assert_eq!(txn_from_json(&json!({"template": "No Way!"})), None);
    }

    /// A user-pattern txn (template `user:<host>:<hash>`, bank = host) survives storage, so pairing and the review
    /// routes can read it back.
    #[test]
    fn pattern_txn_round_trips() {
        use bank_mail::pattern::{Pattern, template_id};
        let p: Pattern = serde_json::from_value(json!({
            "domain": "banco-2.example", "subject_regex": "compra", "money_format": "us", "kind": "expense",
            "ignore_reason": null,
            "fields": {"amount": {"label": "Monto"}, "currency": {"fixed": "CRC"}, "date": {"label": "Fecha"}}
        }))
        .unwrap();
        let t = ParsedTxn {
            template: template_id(&p).into(),
            kind: Kind::Expense,
            bank: p.domain.clone().into(),
            hint: Hint::None,
            amount: "10.5".parse().unwrap(),
            currency: "CRC",
            occurred_at: time::macros::datetime!(2026-01-02 03:04:05 UTC),
            merchant: "x".into(),
            payer: None,
            txn_key: None,
            instrument: None,
        };
        assert_eq!(txn_from_json(&txn_json(&t)), Some(t.clone()));
        let mut j = txn_json(&t);
        j["template"] = json!("user:../etc:zzzzzzzz");
        assert_eq!(txn_from_json(&j), None);
    }

    #[test]
    fn merchant_normalisation_is_case_and_space_insensitive() {
        assert_eq!(normalise_merchant("  Super   MERCADO "), "super mercado");
    }

    use crate::{db::as_user, testutil};
    use sqlx::PgPool;

    fn denied(r: Result<impl Sized, sqlx::Error>) -> bool {
        r.err()
            .and_then(|e| {
                e.as_database_error()
                    .and_then(|d| d.code().map(|c| c.into_owned()))
            })
            .is_some_and(|c| c == "42501")
    }

    /// Raw SQL against the four tables as another user: nothing visible or changeable, nothing insertable
    /// into the owner's scope, and no foreign account, category, source or entry reachable through a FK.
    #[sqlx::test(migrations = "../../migrations")]
    async fn tables_are_owner_only(pool: PgPool) {
        let st = testutil::state(pool);
        let a = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let b = testutil::make_user(&st, "b@x.io", testutil::PW, false).await;
        let mut tx = as_user(&st.pool, a).await.unwrap();
        let src = sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, since) VALUES ($1, 'a@x.io', '2026-01-01') RETURNING id",
            a
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let acct = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'N', 'CRC') RETURNING id",
            a
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let cat = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'N', 'expense') RETURNING id",
            a
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let entry = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'expense', -1, 'CRC', now(), $2) RETURNING id",
            acct,
            a
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome)
             VALUES ($1, $2, 1, now(), 'ignored')",
            a,
            src
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO account_map (owner_id, bank, hint_kind, digits, currency, account_id) VALUES ($1, 'BAC', 'card', '1234', 'CRC', $2)",
            a,
            acct
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, origin) VALUES ($1, 'x', 'manual')",
            a
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_pattern, origin) VALUES ($1, 'x.*', 'manual')",
            a
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let mut tx = as_user(&st.pool, b).await.unwrap();
        let seen = sqlx::query!(
            r#"SELECT (SELECT count(*) FROM mail_source) AS "s!", (SELECT count(*) FROM inbound_message) AS "m!",
                      (SELECT count(*) FROM account_map) AS "a!", (SELECT count(*) FROM bank_rule) AS "r!""#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!((seen.s, seen.m, seen.a, seen.r), (0, 0, 0, 0));
        // changing or deleting A's rows touches nothing
        let n = sqlx::query!("UPDATE mail_source SET state = 'paused', paused_from = 'active'")
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected()
            + sqlx::query!("UPDATE inbound_message SET flag = 'posible_duplicado'")
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected()
            + sqlx::query!("DELETE FROM account_map")
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected()
            + sqlx::query!("DELETE FROM bank_rule")
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected();
        assert_eq!(n, 0);
        drop(tx);
        // writing into A's scope, or pointing B's rows at A's objects, is refused
        macro_rules! refused {
            ($q:expr) => {{
                let mut tx = as_user(&st.pool, b).await.unwrap();
                assert!(denied($q.execute(&mut *tx).await));
            }};
        }
        refused!(sqlx::query!(
            "INSERT INTO mail_source (owner_id, address, since) VALUES ($1, 'x@x.io', '2026-01-01')",
            a
        ));
        refused!(sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome) VALUES ($1, $2, 9, now(), 'ignored')",
            a,
            src
        ));
        refused!(sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome) VALUES ($1, $2, 9, now(), 'ignored')",
            b,
            src
        ));
        refused!(sqlx::query!(
            "INSERT INTO account_map (owner_id, bank, hint_kind, digits, currency, account_id) VALUES ($1, 'BAC', 'card', '9', 'CRC', $2)",
            b,
            acct
        ));
        refused!(sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, category_id, origin) VALUES ($1, 'y', $2, 'manual')",
            b,
            cat
        ));
        refused!(sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_pattern, origin) VALUES ($1, 'y.*', 'manual')",
            a
        ));
        // B's own source cannot adopt A's entry either
        let mut tx = as_user(&st.pool, b).await.unwrap();
        let mine = sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, since) VALUES ($1, 'b@x.io', '2026-01-01') RETURNING id",
            b
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        refused!(sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, entry_id) VALUES ($1, $2, 9, now(), 'txn', $3)",
            b,
            mine,
            entry
        ));
    }

    fn code(r: Result<impl Sized, AppError>) -> &'static str {
        match r {
            Err(AppError::Validation(c)) => c,
            Err(_) => "other",
            Ok(_) => "ok",
        }
    }

    #[test]
    fn a_pattern_matches_the_whole_normalised_merchant_ignoring_case() {
        let (_, re) = compile_pattern("  SEGURO .* plan a ").unwrap();
        assert!(re.is_match("seguro vida plan a"));
        assert!(!re.is_match("mi seguro vida plan a"));
        assert!(!re.is_match("seguro vida plan a2"));
        // alternation stays inside the anchors
        let (_, re) = compile_pattern("uno|dos").unwrap();
        assert!(re.is_match("dos") && !re.is_match("uno dos"));
        // inline flags cannot reach the anchors
        let (_, re) = compile_pattern("(?m)uno").unwrap();
        assert!(!re.is_match("x\nuno"));
    }

    #[test]
    fn a_pattern_cannot_break_out_of_its_group_or_be_degenerate() {
        assert_eq!(code(compile_pattern("a)|(b")), "invalid_pattern");
        assert_eq!(code(compile_pattern("(sin cerrar")), "invalid_pattern");
        assert_eq!(code(compile_pattern("")), "invalid_pattern");
        assert_eq!(code(compile_pattern("  ")), "invalid_pattern");
        assert_eq!(code(compile_pattern("a\0b")), "invalid_pattern");
        assert_eq!(code(compile_pattern(&"a".repeat(201))), "pattern_too_long");
        assert_eq!(code(compile_pattern(&"a".repeat(200))), "ok");
        assert_eq!(
            code(compile_pattern(r"(\w{50}){50}")),
            "pattern_too_complex"
        );
        assert_eq!(code(compile_pattern(".*")), "pattern_too_broad");
        assert_eq!(code(compile_pattern("a?")), "pattern_too_broad");
    }

    #[test]
    fn exact_wins_then_one_pattern_then_ambiguous() {
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        assert_eq!(pick_rule(None, &[]), RuleMatch::None);
        assert_eq!(pick_rule(Some(a), &[b, c]), RuleMatch::One(a));
        assert_eq!(pick_rule(None, &[b]), RuleMatch::One(b));
        assert_eq!(pick_rule(None, &[b, c]), RuleMatch::Ambiguous);
    }

    const DOWN: &str = include_str!("../../../../migrations/0055_bank_rule_pattern.down.sql");
    const UP: &str = include_str!("../../../../migrations/0055_bank_rule_pattern.up.sql");

    async fn rule_insert(
        pool: &PgPool,
        owner: Uuid,
        norm: Option<&str>,
        pattern: Option<&str>,
        origin: &str,
    ) -> bool {
        sqlx::query(
            "INSERT INTO bank_rule (owner_id, merchant_norm, merchant_pattern, origin) VALUES ($1, $2, $3, $4)",
        )
        .bind(owner)
        .bind(norm)
        .bind(pattern)
        .bind(origin)
        .execute(pool)
        .await
        .is_ok()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_table_enforces_one_matcher_manual_patterns_and_unique_patterns(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let a = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let b = testutil::make_user(&st, "b@x.io", testutil::PW, false).await;
        assert!(rule_insert(&pool, a, None, Some("x.*"), "manual").await);
        assert!(
            !rule_insert(&pool, a, None, Some("x.*"), "manual").await,
            "duplicate"
        );
        assert!(
            rule_insert(&pool, b, None, Some("x.*"), "manual").await,
            "other owner"
        );
        assert!(
            !rule_insert(&pool, a, Some("n"), Some("y.*"), "manual").await,
            "both"
        );
        assert!(
            !rule_insert(&pool, a, None, None, "manual").await,
            "neither"
        );
        assert!(
            !rule_insert(&pool, a, None, Some("z.*"), "learned").await,
            "learned pattern"
        );
        assert!(
            !rule_insert(&pool, a, None, Some(""), "manual").await,
            "empty"
        );
        assert!(
            !rule_insert(&pool, a, None, Some(&"a".repeat(201)), "manual").await,
            "too long"
        );
        assert!(rule_insert(&pool, a, Some("exacto"), None, "learned").await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_pattern_migration_goes_down_and_up_again(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let a = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        assert!(rule_insert(&pool, a, None, Some("x.*"), "manual").await);
        assert!(rule_insert(&pool, a, Some("exacto"), None, "learned").await);
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql(DOWN).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let left: Vec<String> = sqlx::query_scalar("SELECT merchant_norm FROM bank_rule")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(left, ["exacto"]);
        assert!(
            sqlx::query("INSERT INTO bank_rule (owner_id, origin) VALUES ($1, 'manual')")
                .bind(a)
                .execute(&pool)
                .await
                .is_err(),
            "merchant_norm is NOT NULL again"
        );
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql(UP).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(rule_insert(&pool, a, None, Some("x.*"), "manual").await);
    }
}
