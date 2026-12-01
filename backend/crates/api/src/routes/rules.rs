//! Recurring entries' rules: anyone who sees the account sees its rules, owner and
//! editors change them (RLS). A PATCH is "this and future": past occurrences are plain entries.

use super::entries::{check_description, map_category, map_tags, writable_account};
use crate::{
    AppState,
    db::as_user,
    error::{ApiJson, ApiPath, AppError},
    money::{self, Kind},
    recurrence::Freq,
    session::{AuthUser, PlanUser},
};
use axum::{Json, extract::State, http::StatusCode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::Date;
use time::OffsetDateTime;
use uuid::Uuid;

/// Longest repeat gap accepted: 120 months, weeks or years.
const MAX_INTERVAL: i32 = 120;

/// `transfer` moves `amount` from `account_id` to `to_account_id` (same owner), no category, tags or variable amount.
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum RuleKind {
    Expense,
    Income,
    Transfer,
}

impl RuleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RuleKind::Expense => "expense",
            RuleKind::Income => "income",
            RuleKind::Transfer => "transfer",
        }
    }
}

impl From<Kind> for RuleKind {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Expense => RuleKind::Expense,
            Kind::Income => RuleKind::Income,
        }
    }
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct RuleOut {
    pub id: Uuid,
    pub account_id: Uuid,
    /// `expense`, `income` or `transfer`.
    pub kind: String,
    /// The receiving account of a `transfer`; `amount` is in the source account's currency.
    pub to_account_id: Option<Uuid>,
    /// Positive; the occurrence takes the sign from `kind`.
    pub amount: String,
    pub currency: String,
    /// As stored on the account (the owner's category when an editor made the rule).
    pub category_id: Option<Uuid>,
    pub tag_ids: Vec<Uuid>,
    pub description: String,
    pub variable: bool,
    pub freq: Freq,
    pub interval: i32,
    /// `YYYY-MM-DD`.
    pub anchor: String,
    pub end_date: Option<String>,
    /// Days around an occurrence's date a bank-imported movement may fall and still fulfil it (0-15).
    pub match_days: i16,
    /// Most a bank-imported amount may differ from the occurrence's and still fulfil it; `null` = no limit.
    pub amount_tolerance: Option<String>,
    /// The caller's merchant rule (bank import) whose movements fulfil this rule's occurrences; `null` when none
    /// or another user's.
    pub bank_rule_id: Option<Uuid>,
    /// That merchant rule's text (normalised), or its pattern when `bank_merchant_pattern`.
    pub bank_merchant: Option<String>,
    /// `bank_merchant` is a regex pattern, not an exact merchant.
    pub bank_merchant_pattern: bool,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleIn {
    pub account_id: Uuid,
    pub kind: RuleKind,
    /// Required for (and only for) `transfer`: the receiving account, same owner as `account_id`. A cross-currency
    /// transfer sends the fixed `amount`; the received amount is converted at each occurrence's date rate.
    pub to_account_id: Option<Uuid>,
    pub amount: String,
    pub category_id: Option<Uuid>,
    #[serde(default)]
    pub tag_ids: Vec<Uuid>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub variable: bool,
    pub freq: Freq,
    #[serde(default = "one")]
    pub interval: i32,
    /// `YYYY-MM-DD`: the first occurrence.
    pub anchor: String,
    pub end_date: Option<String>,
    /// Days around an occurrence's date a bank-imported movement may fall and still fulfil it (0-15, default 5).
    pub match_days: Option<i16>,
    /// Most a bank-imported amount may differ from the occurrence's and still fulfil it (`>= 0`); absent = no limit.
    pub amount_tolerance: Option<String>,
    /// A retry with the same key returns the rule already written.
    pub idempotency_key: Option<String>,
}

fn one() -> i32 {
    1
}

pub(crate) fn parse_day(s: &str) -> Result<Date, AppError> {
    crate::dates::try_parse_iso(s)
        .ok()
        .filter(|d| crate::dates::fmt_iso(*d) == s && (2000..=2100).contains(&d.year()))
        .ok_or(AppError::Validation("invalid_date"))
}

pub(crate) fn check_match_days(d: Option<i16>) -> Result<(), AppError> {
    if d.is_some_and(|d| !(0..=15).contains(&d)) {
        return Err(AppError::Validation("invalid_match_days"));
    }
    Ok(())
}

/// Like an amount, but `0` is allowed.
pub(crate) fn parse_tolerance(s: &str) -> Result<Decimal, AppError> {
    money::parse_signed(s)
        .ok()
        .filter(|d| !d.is_sign_negative())
        .ok_or(AppError::Validation("invalid_amount_tolerance"))
}

pub(crate) fn check_schedule(
    interval: i32,
    anchor: Date,
    end: Option<Date>,
) -> Result<(), AppError> {
    if !(1..=MAX_INTERVAL).contains(&interval) {
        return Err(AppError::Validation("invalid_interval"));
    }
    if end.is_some_and(|e| e < anchor) {
        return Err(AppError::Validation("invalid_end_date"));
    }
    Ok(())
}

/// Everything a rule row holds; callers have already mapped category/tags to the owner's.
pub(crate) struct NewRule {
    pub account_id: Uuid,
    pub kind: RuleKind,
    pub to_account_id: Option<Uuid>,
    pub amount: Decimal,
    pub currency: String,
    pub category_id: Option<Uuid>,
    pub tag_ids: Vec<Uuid>,
    pub description: String,
    pub variable: bool,
    pub freq: Freq,
    pub interval: i32,
    pub anchor: Date,
    pub end_date: Option<Date>,
    pub idempotency_key: Option<String>,
}

pub(crate) async fn insert_rule(
    tx: &mut sqlx::PgConnection,
    r: &NewRule,
) -> Result<Uuid, AppError> {
    Ok(sqlx::query_scalar!(
        "INSERT INTO recurrence_rule (account_id, kind, amount, currency, category_id, tag_ids,
                                      description, variable, freq, interval, anchor, end_date, created_by, idempotency_key,
                                      to_account_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, pw_uid(), $13, $14) RETURNING id",
        r.account_id,
        r.kind.as_str(),
        r.amount,
        r.currency,
        r.category_id,
        &r.tag_ids,
        r.description,
        r.variable,
        r.freq.as_str(),
        r.interval,
        r.anchor,
        r.end_date,
        r.idempotency_key,
        r.to_account_id
    )
    .fetch_one(&mut *tx)
    .await?)
}

async fn fetch(tx: &mut sqlx::PgConnection, id: Option<Uuid>) -> Result<Vec<RuleOut>, AppError> {
    let rows = sqlx::query!(
        r#"SELECT r.id, r.account_id, r.kind,
                  CASE WHEN pw_account_access(r.to_account_id) IS NOT NULL THEN r.to_account_id END AS "to_account_id?",
                  r.amount, r.currency, r.category_id, r.tag_ids, r.description,
                  r.variable, r.freq, r.interval, r.anchor, r.end_date, r.match_days, r.amount_tolerance,
                  b.id AS "bank_rule_id?", COALESCE(b.merchant_norm, b.merchant_pattern) AS "bank_merchant?",
                  b.merchant_pattern IS NOT NULL AS "bank_merchant_pattern!"
           FROM recurrence_rule r LEFT JOIN bank_rule b ON b.id = r.bank_rule_id AND b.owner_id = pw_uid()
           WHERE $1::uuid IS NULL OR r.id = $1 ORDER BY r.anchor, r.id"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(RuleOut {
                id: r.id,
                account_id: r.account_id,
                kind: r.kind,
                to_account_id: r.to_account_id,
                amount: money::fmt2(r.amount),
                currency: r.currency,
                category_id: r.category_id,
                tag_ids: r.tag_ids,
                description: r.description,
                variable: r.variable,
                freq: Freq::parse(&r.freq).ok_or(AppError::Internal)?,
                interval: r.interval,
                anchor: r.anchor.to_string(),
                end_date: r.end_date.map(|d| d.to_string()),
                match_days: r.match_days,
                amount_tolerance: r.amount_tolerance.map(money::fmt2),
                bank_rule_id: r.bank_rule_id,
                bank_merchant: r.bank_merchant,
                bank_merchant_pattern: r.bank_merchant_pattern,
            })
        })
        .collect()
}

/// `GET /api/rules`: the rules of every account the caller can see.
#[utoipa::path(get, path = "/rules", responses((status = 200, body = Vec<RuleOut>)))]
pub async fn list(State(st): State<AppState>, u: AuthUser) -> Result<Json<Vec<RuleOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let out = fetch(&mut tx, None).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// A transfer rule: a different receiving account the caller can write, of the same owner (the job runs as the
/// source's owner), no category/tags/variable amount, and a rate to convert with when the currencies differ.
async fn check_transfer_rule(
    tx: &mut sqlx::PgConnection,
    r: &RuleIn,
    from_currency: &str,
) -> Result<(), AppError> {
    let to = r
        .to_account_id
        .ok_or(AppError::Validation("to_account_required"))?;
    if to == r.account_id {
        return Err(AppError::Validation("same_account"));
    }
    if r.category_id.is_some() || !r.tag_ids.is_empty() || r.variable {
        return Err(AppError::Validation("invalid_transfer_rule"));
    }
    let to_currency = writable_account(&mut *tx, to).await?;
    // convert() only knows CRC against USD/EUR
    if to_currency != from_currency && from_currency != "CRC" && to_currency != "CRC" {
        return Err(AppError::Validation("transfer_rule_no_rate"));
    }
    let same_owner = sqlx::query_scalar!(
        r#"SELECT (SELECT owner_id FROM account WHERE id = $1) = (SELECT owner_id FROM account WHERE id = $2) AS "same!""#,
        r.account_id,
        to
    )
    .fetch_one(&mut *tx)
    .await?;
    if !same_owner {
        return Err(AppError::Validation("transfer_rule_same_owner"));
    }
    Ok(())
}

/// `POST /api/rules`: 404 account not visible, 403 view only.
#[utoipa::path(post, path = "/rules", request_body = RuleIn, responses((status = 201, body = RuleOut)))]
pub async fn create(
    State(st): State<AppState>,
    PlanUser(u): PlanUser,
    ApiJson(r): ApiJson<RuleIn>,
) -> Result<(StatusCode, Json<RuleOut>), AppError> {
    let amount = money::parse_amount(&r.amount)?;
    let (anchor, end_date) = (
        parse_day(&r.anchor)?,
        r.end_date.as_deref().map(parse_day).transpose()?,
    );
    check_schedule(r.interval, anchor, end_date)?;
    check_description(&r.description)?;
    check_match_days(r.match_days)?;
    let tolerance = r
        .amount_tolerance
        .as_deref()
        .map(parse_tolerance)
        .transpose()?;
    if let Some(k) = &r.idempotency_key {
        super::entries::check_key(k)?;
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    if let Some(k) = &r.idempotency_key {
        let id = sqlx::query_scalar!(
            "SELECT id FROM recurrence_rule WHERE created_by = pw_uid() AND idempotency_key = $1",
            k
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = id {
            let out = fetch(&mut tx, Some(id))
                .await?
                .pop()
                .ok_or(AppError::Internal)?;
            return Ok((StatusCode::OK, Json(out)));
        }
    }
    let currency = writable_account(&mut tx, r.account_id).await?;
    let (category_id, tag_ids) = if r.kind == RuleKind::Transfer {
        check_transfer_rule(&mut tx, &r, &currency).await?;
        (None, vec![])
    } else {
        if r.to_account_id.is_some() {
            return Err(AppError::Validation("to_account_unexpected"));
        }
        let category_id = match r.category_id {
            Some(c) => Some(
                map_category(&mut tx, r.account_id, c, r.kind.as_str())
                    .await?
                    .0,
            ),
            None => None,
        };
        (
            category_id,
            map_tags(&mut tx, r.account_id, &r.tag_ids).await?,
        )
    };
    let id = insert_rule(
        &mut tx,
        &NewRule {
            account_id: r.account_id,
            kind: r.kind,
            to_account_id: r.to_account_id,
            amount,
            currency,
            category_id,
            tag_ids,
            description: r.description,
            variable: r.variable,
            freq: r.freq,
            interval: r.interval,
            anchor,
            end_date,
            idempotency_key: r.idempotency_key,
        },
    )
    .await?;
    if r.match_days.is_some() || tolerance.is_some() {
        sqlx::query!(
            "UPDATE recurrence_rule SET match_days = COALESCE($2, match_days), amount_tolerance = $3 WHERE id = $1",
            id,
            r.match_days,
            tolerance
        )
        .execute(&mut *tx)
        .await?;
    }
    let out = fetch(&mut tx, Some(id))
        .await?
        .pop()
        .ok_or(AppError::Internal)?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(out)))
}

/// Absent field = unchanged; `null` only where the column is nullable.
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RulePatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    amount: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    category_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    tag_ids: Option<Option<Vec<Uuid>>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    description: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    variable: Option<Option<bool>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    freq: Option<Option<Freq>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    interval: Option<Option<i32>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    anchor: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    end_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    match_days: Option<Option<i16>>,
    /// `null` clears it (no limit).
    #[serde(default, deserialize_with = "crate::util::double_option")]
    amount_tolerance: Option<Option<String>>,
    /// The merchant as it appears in the bank mail (account owner only; not for a transfer): links this rule to the
    /// caller's merchant rule for it, made when missing, so imported movements fulfil the rule. That rule also
    /// categorises the merchant's future mails. `null` unlinks and keeps the merchant rule; absent leaves it.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    bank_merchant: Option<Option<String>>,
    /// `bank_merchant` is a regex matched against the whole normalised merchant (case-insensitive, at most 200
    /// characters, never empty-matching), not an exact merchant. Needs a `bank_merchant` text.
    #[serde(default)]
    bank_merchant_pattern: bool,
}

/// The rule when the caller may write its account; 404 not visible, 403 view only.
async fn writable_rule(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<(Uuid, String, Date, Option<Date>), AppError> {
    let r = sqlx::query!(
        r#"SELECT account_id, kind, anchor, end_date,
                  pw_can_write(account_id) AND (to_account_id IS NULL OR pw_can_write(to_account_id)) AS "w!"
           FROM recurrence_rule WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if !r.w {
        return Err(AppError::Forbidden);
    }
    Ok((r.account_id, r.kind, r.anchor, r.end_date))
}

/// `PATCH /api/rules/{id}`: this and future occurrences; entries already created stay as they are.
#[utoipa::path(patch, path = "/rules/{id}", params(("id" = Uuid, Path)), request_body = RulePatch, responses((status = 200, body = RuleOut)))]
pub async fn update(
    State(st): State<AppState>,
    PlanUser(u): PlanUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<RulePatch>,
) -> Result<Json<RuleOut>, AppError> {
    use crate::util::present;
    let amount = present(r.amount)?
        .as_deref()
        .map(money::parse_amount)
        .transpose()?;
    let (tags, description, variable, freq, interval) = (
        present(r.tag_ids)?,
        present(r.description)?,
        present(r.variable)?,
        present(r.freq)?,
        present(r.interval)?,
    );
    let match_days = present(r.match_days)?;
    check_match_days(match_days)?;
    let tolerance = r
        .amount_tolerance
        .map(|t| t.as_deref().map(parse_tolerance).transpose())
        .transpose()?;
    description.as_deref().map(check_description).transpose()?;
    let anchor = present(r.anchor)?.as_deref().map(parse_day).transpose()?;
    let end = r
        .end_date
        .as_ref()
        .map(|e| e.as_deref().map(parse_day).transpose())
        .transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let (acc, kind, cur_anchor, cur_end) = writable_rule(&mut tx, id).await?;
    if kind == "transfer"
        && (matches!(r.category_id, Some(Some(_)))
            || tags.as_ref().is_some_and(|t| !t.is_empty())
            || variable == Some(true))
    {
        return Err(AppError::Validation("invalid_transfer_rule"));
    }
    check_schedule(
        interval.unwrap_or(1),
        anchor.unwrap_or(cur_anchor),
        end.unwrap_or(cur_end),
    )?;
    let category = match r.category_id {
        Some(Some(c)) => Some(Some(map_category(&mut tx, acc, c, &kind).await?.0)),
        other => other,
    };
    let tags = match tags {
        Some(t) => Some(map_tags(&mut tx, acc, &t).await?),
        None => None,
    };
    // A new schedule starts today (done_through = yesterday): past dates are never backfilled.
    sqlx::query!(
        "UPDATE recurrence_rule SET amount = COALESCE($2, amount),
                category_id = CASE WHEN $3 THEN $4 ELSE category_id END,
                tag_ids = COALESCE($5, tag_ids), description = COALESCE($6, description),
                variable = COALESCE($7, variable), freq = COALESCE($8, freq),
                interval = COALESCE($9, interval), anchor = COALESCE($10, anchor),
                end_date = CASE WHEN $11 THEN $12 ELSE end_date END,
                done_through = CASE WHEN $13 THEN $14 ELSE done_through END,
                match_days = COALESCE($15, match_days),
                amount_tolerance = CASE WHEN $16 THEN $17 ELSE amount_tolerance END
         WHERE id = $1",
        id,
        amount,
        category.is_some(),
        category.flatten(),
        tags.as_deref(),
        description,
        variable,
        freq.map(Freq::as_str),
        interval,
        anchor,
        end.is_some(),
        end.flatten(),
        freq.is_some() || interval.is_some() || anchor.is_some() || end.is_some(),
        crate::state::local_date(OffsetDateTime::now_utc(), &u.timezone) - time::Duration::days(1),
        match_days,
        tolerance.is_some(),
        tolerance.flatten()
    )
    .execute(&mut *tx)
    .await?;
    if r.bank_merchant_pattern && !matches!(r.bank_merchant, Some(Some(_))) {
        return Err(AppError::Validation("invalid_merchant"));
    }
    if let Some(m) = &r.bank_merchant {
        crate::bank_import::store::own_rule(&mut tx, id).await?;
        let link = match m {
            Some(m) => {
                if kind == "transfer" {
                    return Err(AppError::Validation("invalid_transfer_rule"));
                }
                Some(
                    crate::bank_import::store::merchant_rule(
                        &mut tx,
                        m,
                        r.bank_merchant_pattern,
                        id,
                    )
                    .await?
                    .0,
                )
            }
            None => None,
        };
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = $2 WHERE id = $1",
            id,
            link
        )
        .execute(&mut *tx)
        .await?;
    }
    let out = fetch(&mut tx, Some(id))
        .await?
        .pop()
        .ok_or(AppError::Internal)?;
    tx.commit().await?;
    Ok(Json(out))
}

/// `DELETE /api/rules/{id}`: the occurrences already created stay (their `rule_id` is cleared).
#[utoipa::path(delete, path = "/rules/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete(
    State(st): State<AppState>,
    PlanUser(u): PlanUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    writable_rule(&mut tx, id).await?;
    sqlx::query!("DELETE FROM recurrence_rule WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(super::ok())
}
