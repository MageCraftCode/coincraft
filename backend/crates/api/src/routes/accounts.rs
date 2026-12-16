//! Accounts visible to the caller and the owner's share management.

use crate::{
    AppState,
    bank_import::store::hint_of,
    db::as_user,
    error::{ApiJson, ApiPath, AppError},
    money, normalize_email,
    routes::bank_import::{HintKey, known_bank, lock_maps, release, set_map},
    routes::entries::{
        EntryOut, check_description, check_key, parse_time, view_one, writable_account,
    },
    session::{AccountUser, AuthUser, SessionUser, Source, WriteUser},
    sharing,
};
use axum::{Json, extract::State, http::StatusCode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Serialize, utoipa::ToSchema)]
pub struct AccountOut {
    pub id: Uuid,
    pub name: String,
    pub currency: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub initial_balance: String,
    pub balance: String,
    /// `balance` in the viewer's main currency at today's rate; null for the same currency or
    /// without a rate.
    pub balance_main: Option<String>,
    pub balance_limit: Option<String>,
    pub below_limit: bool,
    pub archived: bool,
    /// Tiebreak for accounts the viewer has not placed; the list itself comes in the viewer's own order.
    pub sort_order: i32,
    pub access: String,
    pub shared: bool,
    /// Switched off by the viewer: left out of totals and graphs unless `exclude` says otherwise.
    pub hidden: bool,
    /// Last 4 digits of the card (card) or IBAN (bank, savings); the bank-mail import uses them. Owner only: null for
    /// a shared account.
    pub last4: Option<String>,
    /// Bank of `last4` (`BAC`, `Promerica`, `DAVIbank` or a pattern bank's domain); owner only.
    pub bank: Option<String>,
}

/// Visible accounts (all, or just `id`). Balance = initial + entries, split parents excluded
/// (their parts count instead), via `pw_account_balance` (0009). `tx` must come from `db::as_user`.
pub(crate) async fn account_out(
    tx: &mut sqlx::PgConnection,
    id: Option<Uuid>,
) -> Result<Vec<AccountOut>, AppError> {
    let me = sqlx::query!(
        "SELECT main_currency, hidden_accounts, account_order FROM app_user WHERE id = pw_uid()"
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query!(
        r#"SELECT a.id, a.name, a.currency, a.type, a.initial_balance, a.balance_limit, a.archived,
                  a.sort_order, pw_account_access(a.id) AS "access!",
                  (a.owner_id <> pw_uid()
                   OR EXISTS (SELECT 1 FROM account_share s WHERE s.account_id = a.id)) AS "shared!",
                  pw_account_balance(a.id) AS "balance!",
                  CASE WHEN a.owner_id = pw_uid() THEN a.last4 END AS last4,
                  CASE WHEN a.owner_id = pw_uid() THEN a.bank END AS bank
           FROM account a WHERE ($1::uuid IS NULL OR a.id = $1)
           ORDER BY array_position($2::uuid[], a.id) NULLS LAST, a.sort_order, lower(a.name), a.id"#,
        id,
        &me.account_order
    )
    .fetch_all(&mut *tx)
    .await?;
    let main = me.main_currency;
    let now = OffsetDateTime::now_utc();
    let day = sharing::cr_date(now);
    let rates = if rows.iter().any(|r| r.currency != main) {
        sharing::load_rates(tx, day, day).await?
    } else {
        Default::default()
    };
    Ok(rows
        .into_iter()
        .map(|r| AccountOut {
            balance_main: (r.currency != main)
                .then(|| {
                    money::convert(
                        r.balance,
                        &r.currency,
                        &main,
                        None,
                        sharing::rate_on(&rates, &r.currency, &main, now),
                    )
                })
                .flatten()
                .map(|b| {
                    let mut b = b.round_dp(2);
                    b.rescale(2);
                    b.to_string()
                }),
            below_limit: r.balance_limit.is_some_and(|l| r.balance < l),
            hidden: me.hidden_accounts.contains(&r.id),
            id: r.id,
            name: r.name,
            currency: r.currency,
            kind: r.r#type,
            initial_balance: money::fmt(r.initial_balance),
            balance: money::fmt(r.balance),
            balance_limit: r.balance_limit.map(money::fmt),
            archived: r.archived,
            sort_order: r.sort_order,
            access: r.access,
            shared: r.shared,
            last4: r.last4,
            bank: r.bank,
        })
        .collect())
}

async fn one(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<AccountOut, AppError> {
    account_out(tx, Some(id))
        .await?
        .pop()
        .ok_or(AppError::NotFound)
}

#[utoipa::path(get, path = "/accounts", responses((status = 200, body = Vec<AccountOut>)))]
pub async fn list(
    State(st): State<AppState>,
    u: AuthUser,
) -> Result<Json<Vec<AccountOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    Ok(Json(account_out(&mut tx, None).await?))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OrderIn {
    ids: Vec<Uuid>,
}

/// `PUT /api/accounts/order`: the caller's own display order of the accounts they can see; accounts
/// left out sort last, by `sort_order` and then name. `sort_order` stays only as that tiebreak. Never
/// touches other users' order.
#[utoipa::path(put, path = "/accounts/order", request_body = OrderIn, responses((status = 204, description = "Saved")))]
pub async fn put_order(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(r): ApiJson<OrderIn>,
) -> Result<StatusCode, AppError> {
    let distinct: std::collections::HashSet<_> = r.ids.iter().collect();
    if distinct.len() != r.ids.len() || r.ids.len() > 500 {
        return Err(AppError::Validation("invalid_account_order"));
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    // RLS limits `account` to what the caller can see, so a foreign id is simply not counted.
    let seen = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM account WHERE id = ANY($1)"#,
        &r.ids
    )
    .fetch_one(&mut *tx)
    .await?;
    if seen != r.ids.len() as i64 {
        return Err(AppError::Validation("invalid_account_order"));
    }
    sqlx::query!(
        "UPDATE app_user SET account_order = $1 WHERE id = pw_uid()",
        &r.ids
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdjustIn {
    /// Signed decimal string (a card in debt is negative).
    target_balance: String,
    /// Local `YYYY-MM-DDTHH:MM` or RFC 3339; default now.
    occurred_at: Option<String>,
    note: Option<String>,
    idempotency_key: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct AdjustOut {
    /// False when the balance already matched: nothing was written.
    created: bool,
    entry: Option<EntryOut>,
    /// The account balance after the adjustment.
    balance: String,
}

/// `POST /api/accounts/{id}/adjust`: one `adjustment` entry of (target - current balance), so the
/// account lands on `target_balance`. Adjustments count in balances, never in expense/income totals.
#[utoipa::path(post, path = "/accounts/{id}/adjust", params(("id" = Uuid, Path)), request_body = AdjustIn, responses((status = 201, body = AdjustOut), (status = 200, description = "Zero difference, or a retry of an earlier key", body = AdjustOut)))]
pub async fn adjust(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    Source(source): Source,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<AdjustIn>,
) -> Result<(StatusCode, Json<AdjustOut>), AppError> {
    let target = money::parse_signed(&r.target_balance)?;
    let at = r
        .occurred_at
        .as_deref()
        .map(|s| parse_time(s, &u.timezone))
        .transpose()?
        .unwrap_or_else(OffsetDateTime::now_utc);
    // A correction to today's bank balance is never planned (and a due-day alert must not fire).
    if at > OffsetDateTime::now_utc() {
        return Err(AppError::Validation("adjust_in_future"));
    }
    let note = r.note.filter(|n| !n.trim().is_empty());
    note.as_deref().map(check_description).transpose()?;
    check_key(&r.idempotency_key)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let currency = writable_account(&mut tx, id).await?;
    let prior = sqlx::query!(
        "SELECT id, kind FROM entry WHERE account_id = $1 AND idempotency_key = $2 AND created_by = pw_uid()",
        id,
        r.idempotency_key
    )
    .fetch_optional(&mut *tx)
    .await?;
    let (status, entry) = match prior {
        Some(p) if p.kind != "adjustment" => {
            return Err(AppError::Conflict("idempotency_key_reused"));
        }
        Some(p) => (StatusCode::OK, Some(p.id)),
        None => {
            // Serializes adjusts of one account: the second sees the first one's entry.
            sqlx::query!(
                "SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0))",
                id.to_string()
            )
            .fetch_one(&mut *tx)
            .await?;
            let current = sqlx::query_scalar!(r#"SELECT pw_account_balance($1) AS "b!""#, id)
                .fetch_one(&mut *tx)
                .await?;
            let diff = target - current;
            if diff.abs() >= Decimal::from(1_000_000_000_000_000_i64) {
                return Err(AppError::Validation("invalid_amount"));
            }
            if diff.is_zero() {
                (StatusCode::OK, None)
            } else {
                // A racing retry with the same key waits for the first insert, then inserts nothing.
                let new = sqlx::query_scalar!(
                    "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, description,
                                        idempotency_key, created_by, source)
                     VALUES ($1, 'adjustment', $2, $3, $4, $5, $6, $7, $8)
                     ON CONFLICT (account_id, created_by, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING
                     RETURNING id",
                    id,
                    diff,
                    currency,
                    at,
                    note.unwrap_or_else(|| "Ajuste de saldo".into()),
                    r.idempotency_key,
                    u.id,
                    source
                )
                .fetch_optional(&mut *tx)
                .await?;
                match new {
                    Some(n) => (StatusCode::CREATED, Some(n)),
                    None => {
                        let n = sqlx::query_scalar!(
                            "SELECT id FROM entry WHERE account_id = $1 AND idempotency_key = $2 AND created_by = pw_uid()",
                            id,
                            r.idempotency_key
                        )
                        .fetch_one(&mut *tx)
                        .await?;
                        (StatusCode::OK, Some(n))
                    }
                }
            }
        }
    };
    let entry = match entry {
        Some(e) => Some(view_one(&mut tx, e, &u.timezone).await?),
        None => None,
    };
    let balance = sqlx::query_scalar!(r#"SELECT pw_account_balance($1) AS "b!""#, id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((
        status,
        Json(AdjustOut {
            created: entry.is_some(),
            entry,
            balance: money::fmt(balance),
        }),
    ))
}

fn check_name(n: &str) -> Result<(), AppError> {
    if n != n.trim() || n.is_empty() || n.chars().count() > 100 || n.contains('\0') {
        return Err(AppError::Validation("invalid_name"));
    }
    Ok(())
}

fn check_type(t: &str) -> Result<(), AppError> {
    if !matches!(t, "cash" | "bank" | "card" | "savings" | "other") {
        return Err(AppError::Validation("invalid_type"));
    }
    Ok(())
}

/// `last4` is 4 digits and only for types a mail can name (card, bank, savings); a bank needs `last4`.
async fn check_last4(
    tx: &mut sqlx::PgConnection,
    kind: &str,
    last4: Option<&str>,
    bank: Option<&str>,
) -> Result<(), AppError> {
    if let Some(l) = last4 {
        if l.len() != 4 || !l.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AppError::Validation("invalid_last4"));
        }
        if hint_of(kind).is_none() {
            return Err(AppError::Validation("last4_not_allowed"));
        }
    }
    if let Some(b) = bank {
        if last4.is_none() {
            return Err(AppError::Validation("bank_needs_last4"));
        }
        if !known_bank(tx, b).await? {
            return Err(AppError::Validation("invalid_bank"));
        }
    }
    Ok(())
}

/// The `account_map` row this account owns: only with both `last4` and `bank`, and not while archived.
fn map_key(a: &AcctCols) -> Option<HintKey> {
    let (hint, digits, bank) = (hint_of(&a.kind)?, a.last4.clone()?, a.bank.clone()?);
    (!a.archived).then(|| HintKey {
        bank,
        hint: hint.into(),
        digits,
        currency: a.currency.clone(),
    })
}

struct AcctCols {
    kind: String,
    currency: String,
    last4: Option<String>,
    bank: Option<String>,
    archived: bool,
}

/// Moves this account's `account_map` row from the old key to the new one (an explicit mapping on the new key
/// is overwritten); true when a row was written, so the caller releases waiting mails after the commit.
async fn sync_map(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    old: Option<HintKey>,
    new: Option<HintKey>,
) -> Result<bool, AppError> {
    if old == new {
        return Ok(false);
    }
    if let Some(k) = old {
        sqlx::query!(
            "DELETE FROM account_map WHERE owner_id = pw_uid() AND account_id = $1 AND bank = $2
               AND hint_kind = $3 AND digits = $4 AND currency = $5",
            id,
            k.bank,
            k.hint,
            k.digits,
            k.currency
        )
        .execute(&mut *tx)
        .await?;
    }
    let Some(k) = new else { return Ok(false) };
    lock_maps(tx).await?;
    // Never take over a key a manual mapping already holds; `set_map` refuses one another account holds by last4+bank.
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM account_map WHERE owner_id = pw_uid() AND bank = $2 AND hint_kind = $3
                            AND digits = $4 AND currency = $5 AND account_id <> $1) AS "taken!""#,
        id,
        k.bank,
        k.hint,
        k.digits,
        k.currency
    )
    .fetch_one(&mut *tx)
    .await?;
    if taken {
        return Err(AppError::Validation("last4_in_use"));
    }
    set_map(tx, &k, Some(id)).await?;
    Ok(true)
}

/// A failed release must not undo the save: the next import tick books those mails anyway.
async fn release_after_save(st: &AppState, owner: Uuid) {
    if let Err(e) = release(st, owner).await {
        tracing::warn!(error = ?e, "release after account save failed");
    }
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountIn {
    /// 4 digits of the card (card) or IBAN (bank, savings).
    last4: Option<String>,
    /// With `last4`: `BAC`, `Promerica`, `DAVIbank` or a pattern bank's domain. Writes the bank-import account map.
    bank: Option<String>,
    name: String,
    currency: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    initial_balance: Option<String>,
    balance_limit: Option<String>,
    /// A retry with the same key returns the account the first call made (200), whatever else changed.
    idempotency_key: Option<String>,
}

#[utoipa::path(post, path = "/accounts", request_body = AccountIn, responses((status = 201, body = AccountOut), (status = 200, description = "Retry of an earlier idempotency_key", body = AccountOut)))]
pub async fn create(
    State(st): State<AppState>,
    AccountUser(u): AccountUser,
    ApiJson(r): ApiJson<AccountIn>,
) -> Result<(StatusCode, Json<AccountOut>), AppError> {
    check_name(&r.name)?;
    if !money::CURRENCIES.contains(&r.currency.as_str()) {
        return Err(AppError::Validation("invalid_currency"));
    }
    let kind = r.kind.as_deref().unwrap_or("bank");
    check_type(kind)?;
    let initial = r
        .initial_balance
        .as_deref()
        .map(money::parse_signed)
        .transpose()?
        .unwrap_or_default();
    let limit = r
        .balance_limit
        .as_deref()
        .map(money::parse_signed)
        .transpose()?;
    r.idempotency_key.as_deref().map(check_key).transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    check_last4(&mut tx, kind, r.last4.as_deref(), r.bank.as_deref()).await?;
    // A racing retry waits for the first insert, then inserts nothing and reads that row.
    let new = sqlx::query_scalar!(
        "INSERT INTO account (owner_id, name, currency, type, initial_balance, balance_limit, idempotency_key, last4, bank)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (owner_id, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING
         RETURNING id",
        u.id,
        r.name,
        r.currency,
        kind,
        initial,
        limit,
        r.idempotency_key,
        r.last4,
        r.bank
    )
    .fetch_optional(&mut *tx)
    .await?;
    let mut mapped = false;
    let (status, id) = match new {
        Some(id) => {
            let key = map_key(&AcctCols {
                kind: kind.into(),
                currency: r.currency.clone(),
                last4: r.last4.clone(),
                bank: r.bank.clone(),
                archived: false,
            });
            mapped = sync_map(&mut tx, id, None, key).await?;
            (StatusCode::CREATED, id)
        }
        None => {
            let id = sqlx::query_scalar!(
                "SELECT id FROM account WHERE owner_id = pw_uid() AND idempotency_key = $1",
                r.idempotency_key
            )
            .fetch_one(&mut *tx)
            .await?;
            (StatusCode::OK, id)
        }
    };
    let out = one(&mut tx, id).await?;
    tx.commit().await?;
    if mapped {
        release_after_save(&st, u.id).await;
    }
    Ok((status, Json(out)))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountPatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    currency: Option<Option<String>>,
    #[serde(
        rename = "type",
        default,
        deserialize_with = "crate::util::double_option"
    )]
    kind: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    initial_balance: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    balance_limit: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    archived: Option<Option<bool>>,
    /// Tiebreak only; a user's own order is set with `PUT /accounts/order`.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    sort_order: Option<Option<i32>>,
    /// 4 digits of the card (card) or IBAN (bank, savings); null clears it (and `bank` with it).
    #[serde(default, deserialize_with = "crate::util::double_option")]
    last4: Option<Option<String>>,
    /// With `last4`: a known bank; null clears. Writes the bank-import account map.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    bank: Option<Option<String>>,
}

#[utoipa::path(patch, path = "/accounts/{id}", params(("id" = Uuid, Path)), request_body = AccountPatch, responses((status = 200, body = AccountOut)))]
pub async fn update(
    State(st): State<AppState>,
    AccountUser(u): AccountUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<AccountPatch>,
) -> Result<Json<AccountOut>, AppError> {
    use crate::util::present;
    let (name, currency, kind) = (present(r.name)?, present(r.currency)?, present(r.kind)?);
    let (archived, sort_order) = (present(r.archived)?, present(r.sort_order)?);
    if let Some(n) = &name {
        check_name(n)?;
    }
    if let Some(k) = &kind {
        check_type(k)?;
    }
    let initial = present(r.initial_balance)?
        .as_deref()
        .map(money::parse_signed)
        .transpose()?;
    let limit = r
        .balance_limit
        .as_ref()
        .map(|l| l.as_deref().map(money::parse_signed).transpose())
        .transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    require_owner(&mut tx, id).await?;
    let cur = sqlx::query!(
        r#"SELECT type AS "kind!", currency AS "currency!", last4, bank, archived AS "archived!"
           FROM account WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if currency.is_some_and(|c| c != cur.currency) {
        return Err(AppError::Validation("currency_immutable"));
    }
    let old = AcctCols {
        kind: cur.kind,
        currency: cur.currency,
        last4: cur.last4,
        bank: cur.bank,
        archived: cur.archived,
    };
    let new = AcctCols {
        kind: kind.clone().unwrap_or_else(|| old.kind.clone()),
        currency: old.currency.clone(),
        last4: r.last4.unwrap_or_else(|| old.last4.clone()),
        bank: r.bank.unwrap_or_else(|| old.bank.clone()),
        archived: archived.unwrap_or(old.archived),
    };
    check_last4(
        &mut tx,
        &new.kind,
        new.last4.as_deref(),
        new.bank.as_deref(),
    )
    .await?;
    sqlx::query!(
        "UPDATE account SET name = COALESCE($2, name), type = COALESCE($3, type),
                initial_balance = COALESCE($4, initial_balance),
                balance_limit = CASE WHEN $5 THEN $6 ELSE balance_limit END,
                archived = COALESCE($7, archived), sort_order = COALESCE($8, sort_order),
                last4 = $9, bank = $10
         WHERE id = $1",
        id,
        name,
        kind,
        initial,
        limit.is_some(),
        limit.flatten(),
        archived,
        sort_order,
        new.last4,
        new.bank
    )
    .execute(&mut *tx)
    .await?;
    let mapped = sync_map(&mut tx, id, map_key(&old), map_key(&new)).await?;
    let out = one(&mut tx, id).await?;
    tx.commit().await?;
    if mapped {
        release_after_save(&st, u.id).await;
    }
    Ok(Json(out))
}

/// Entries, shares and tag links go with the account; the other leg of a transfer into another
/// account stays as a one-sided transfer (shown as expense/income).
#[utoipa::path(delete, path = "/accounts/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    require_owner(&mut tx, id).await?;
    sqlx::query!("DELETE FROM account WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(super::ok())
}

/// 404 when the caller can't see the account at all, 403 when they can but don't own it.
async fn require_owner(tx: &mut sqlx::PgConnection, acc: Uuid) -> Result<(), AppError> {
    match sqlx::query_scalar!("SELECT pw_account_access($1)", acc)
        .fetch_one(&mut *tx)
        .await?
        .as_deref()
    {
        Some("owner") => Ok(()),
        Some(_) => Err(AppError::Forbidden),
        None => Err(AppError::NotFound),
    }
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ShareOut {
    user_id: Uuid,
    email: String,
    display_name: String,
    permission: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct ShareSet {
    user_id: Uuid,
    permission: String,
}

#[utoipa::path(get, path = "/accounts/{id}/shares", params(("id" = Uuid, Path)), responses((status = 200, body = Vec<ShareOut>)))]
pub async fn shares(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(acc): ApiPath<Uuid>,
) -> Result<Json<Vec<ShareOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    require_owner(&mut tx, acc).await?;
    let rows = sqlx::query!(
        "SELECT s.user_id, u.email, u.display_name, s.permission FROM account_share s
         JOIN app_user u ON u.id = s.user_id WHERE s.account_id = $1 ORDER BY u.email",
        acc
    )
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| ShareOut {
                user_id: r.user_id,
                email: r.email,
                display_name: r.display_name,
                permission: r.permission,
            })
            .collect(),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ShareReq {
    email: String,
    permission: String,
}

/// The active user an email names, for a share; budget sharing uses it too.
pub(super) async fn share_target(
    tx: &mut sqlx::PgConnection,
    me: Uuid,
    email: &str,
) -> Result<Uuid, AppError> {
    // shortcut: tells the owner whether an email has an account; fine on an invite-only instance; return a uniform response if open sign-up is ever added.
    let target = sqlx::query_scalar!(
        "SELECT id FROM app_user WHERE email = $1 AND NOT disabled",
        normalize_email(email)
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFoundCode("user_not_found"))?;
    // After the lookup, so any spelling of the caller's own email is caught.
    if target == me {
        return Err(AppError::Validation("cannot_share_with_self"));
    }
    Ok(target)
}

#[utoipa::path(put, path = "/accounts/{id}/shares", params(("id" = Uuid, Path)), request_body = ShareReq, responses((status = 200, body = ShareSet)))]
pub async fn put_share(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(acc): ApiPath<Uuid>,
    ApiJson(r): ApiJson<ShareReq>,
) -> Result<Json<ShareSet>, AppError> {
    if !matches!(r.permission.as_str(), "view" | "edit") {
        return Err(AppError::Validation("invalid_permission"));
    }
    // Postgres text can't hold NUL; refuse it here with the field's own code.
    if r.email.contains('\0') {
        return Err(AppError::Validation("invalid_email"));
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    require_owner(&mut tx, acc).await?;
    let target = share_target(&mut tx, u.id, &r.email).await?;
    sqlx::query!(
        "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, $3)
         ON CONFLICT (account_id, user_id) DO UPDATE SET permission = EXCLUDED.permission",
        acc,
        target,
        r.permission
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(ShareSet {
        user_id: target,
        permission: r.permission,
    }))
}

#[utoipa::path(delete, path = "/accounts/{id}/shares/{user_id}", params(("id" = Uuid, Path), ("user_id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete_share(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath((acc, user)): ApiPath<(Uuid, Uuid)>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    require_owner(&mut tx, acc).await?;
    let n = sqlx::query!(
        "DELETE FROM account_share WHERE account_id = $1 AND user_id = $2",
        acc,
        user
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    tx.commit().await?;
    Ok(super::ok())
}

#[cfg(test)]
mod tests {
    use crate::testutil;
    use axum::{
        body::Body,
        http::{Method, Request, StatusCode},
    };
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use tower::ServiceExt;
    use uuid::Uuid;

    #[sqlx::test(migrations = "../../migrations")]
    async fn list_shows_access_levels(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        for (email, access) in [
            ("owner@x.io", "owner"),
            ("editor@x.io", "edit"),
            ("viewer@x.io", "view"),
        ] {
            let c = testutil::login(app.clone(), email, testutil::PW).await;
            let (s, _, b) =
                testutil::call(app.clone(), Method::GET, "/api/accounts", Some(&c), None).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(
                b,
                json!([{"id": fx.acc, "name": "Casa", "currency": "CRC", "type": "bank",
                        "initial_balance": "0.0000", "balance": "-1000.0000", "balance_main": null, "balance_limit": null,
                        "below_limit": false, "archived": false, "sort_order": 0,
                        "access": access, "shared": true, "hidden": false, "last4": null, "bank": null}]),
                "{email}"
            );
        }
        let c = testutil::login(app.clone(), "stranger@x.io", testutil::PW).await;
        let (_, _, b) = testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
        assert_eq!(b, json!([]));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn order_is_per_viewer_and_validated(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let owner = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let editor = testutil::login(app.clone(), "editor@x.io", testutil::PW).await;
        let stranger = testutil::login(app.clone(), "stranger@x.io", testutil::PW).await;
        let mut mine = vec![fx.acc.to_string()];
        for n in ["Ahorro", "Zeta"] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::POST,
                "/api/accounts",
                Some(&owner),
                Some(json!({"name": n, "currency": "CRC"})),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED);
            mine.push(b["id"].as_str().unwrap().to_string());
        }
        let names = |c: String, who: &'static str| {
            let app = app.clone();
            async move {
                let (_, _, b) =
                    testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
                let n: Vec<String> = b
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a["name"].as_str().unwrap().to_string())
                    .collect();
                (who, n)
            }
        };
        let put = |c: &str, ids: Vec<String>| {
            let app = app.clone();
            let c = c.to_string();
            async move {
                testutil::call(
                    app,
                    Method::PUT,
                    "/api/accounts/order",
                    Some(&c),
                    Some(json!({"ids": ids})),
                )
                .await
                .0
            }
        };
        // Default: alphabetical.
        assert_eq!(
            names(owner.clone(), "o").await.1,
            ["Ahorro", "Casa", "Zeta"]
        );
        // Own order wins; an unlisted account goes last.
        assert_eq!(
            put(&owner, vec![mine[2].clone(), mine[1].clone()]).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            names(owner.clone(), "o").await.1,
            ["Zeta", "Ahorro", "Casa"]
        );
        // The editor (shared Casa only) keeps its own order; the other users are unaffected.
        assert_eq!(names(editor.clone(), "e").await.1, ["Casa"]);
        assert_eq!(
            put(&editor, vec![mine[0].clone()]).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            names(owner.clone(), "o").await.1,
            ["Zeta", "Ahorro", "Casa"]
        );
        // Duplicates and ids the caller cannot see are refused and change nothing.
        assert_eq!(
            put(&owner, vec![mine[0].clone(), mine[0].clone()]).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            put(&stranger, vec![mine[0].clone()]).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            put(&editor, vec![mine[1].clone()]).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            put(&stranger, vec![Uuid::new_v4().to_string()]).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            names(owner.clone(), "o").await.1,
            ["Zeta", "Ahorro", "Casa"]
        );
        let (s, _, _) = testutil::call(
            app,
            Method::PUT,
            "/api/accounts/order",
            None,
            Some(json!({"ids": []})),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn order_edge_cases(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let owner = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let mut ids = vec![];
        for (n, so) in [("Ahorro", 2), ("Zeta", 1)] {
            let (_, _, b) = testutil::call(
                app.clone(),
                Method::POST,
                "/api/accounts",
                Some(&owner),
                Some(json!({"name": n, "currency": "CRC"})),
            )
            .await;
            let id = b["id"].as_str().unwrap().to_string();
            let (s, _, _) = testutil::call(
                app.clone(),
                Method::PATCH,
                &format!("/api/accounts/{id}"),
                Some(&owner),
                Some(json!({"sort_order": so})),
            )
            .await;
            assert_eq!(s, StatusCode::OK);
            ids.push(id);
        }
        let list = |c: String| {
            let app = app.clone();
            async move {
                let (_, _, b) =
                    testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
                b.as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a["name"].as_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            }
        };
        let put = |ids: Vec<String>| {
            let app = app.clone();
            let c = owner.clone();
            async move {
                testutil::call(
                    app,
                    Method::PUT,
                    "/api/accounts/order",
                    Some(&c),
                    Some(json!({"ids": ids})),
                )
                .await
                .0
            }
        };
        // Unlisted accounts: sort_order first (Casa 0, Zeta 1, Ahorro 2), then name.
        assert_eq!(list(owner.clone()).await, ["Casa", "Zeta", "Ahorro"]);
        // An archived account is still a visible account: accepted.
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/accounts/{}", ids[0]),
            Some(&owner),
            Some(json!({"archived": true})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            put(vec![ids[0].clone(), fx.acc.to_string()]).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(list(owner.clone()).await, ["Ahorro", "Casa", "Zeta"]);
        // More than 500 ids is refused.
        let many = (0..501).map(|_| Uuid::new_v4().to_string()).collect();
        assert_eq!(put(many).await, StatusCode::BAD_REQUEST);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_owner_manages_shares(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let path = format!("/api/accounts/{}/shares", fx.acc);
        for (email, status) in [
            ("editor@x.io", StatusCode::FORBIDDEN),
            ("viewer@x.io", StatusCode::FORBIDDEN),
            ("stranger@x.io", StatusCode::NOT_FOUND),
        ] {
            let c = testutil::login(app.clone(), email, testutil::PW).await;
            let (s, _, _) = testutil::call(app.clone(), Method::GET, &path, Some(&c), None).await;
            assert_eq!(s, status, "{email} list");
            let (s, _, _) = testutil::call(
                app.clone(),
                Method::PUT,
                &path,
                Some(&c),
                Some(json!({"email": "stranger@x.io", "permission": "view"})),
            )
            .await;
            assert_eq!(s, status, "{email} put");
            let (s, _, _) = testutil::call(
                app.clone(),
                Method::DELETE,
                &format!("{path}/{}", fx.viewer),
                Some(&c),
                None,
            )
            .await;
            assert_eq!(s, status, "{email} delete");
        }
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let (s, _, b) = testutil::call(app.clone(), Method::GET, &path, Some(&c), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            b.as_array()
                .unwrap()
                .iter()
                .map(|r| (
                    r["email"].as_str().unwrap(),
                    r["permission"].as_str().unwrap()
                ))
                .collect::<Vec<_>>(),
            [("editor@x.io", "edit"), ("viewer@x.io", "view")]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn share_upsert_validation_and_revoke(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        sqlx::query!("UPDATE app_user SET disabled = true WHERE email = 'stranger@x.io'")
            .execute(&st.pool)
            .await
            .unwrap();
        let _ = testutil::make_user(&st, "new@x.io", testutil::PW, false).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let path = format!("/api/accounts/{}/shares", fx.acc);
        for (body, status, code) in [
            (
                json!({"email": "OWNER@x.io ", "permission": "view"}),
                StatusCode::BAD_REQUEST,
                "cannot_share_with_self",
            ),
            (
                json!({"email": "nobody@x.io", "permission": "view"}),
                StatusCode::NOT_FOUND,
                "user_not_found",
            ),
            (
                json!({"email": "stranger@x.io", "permission": "view"}),
                StatusCode::NOT_FOUND,
                "user_not_found",
            ),
            (
                json!({"email": "new@x.io", "permission": "admin"}),
                StatusCode::BAD_REQUEST,
                "invalid_permission",
            ),
            (
                json!({"email": "new@x.io", "permission": "view", "x": 1}),
                StatusCode::BAD_REQUEST,
                "bad_request",
            ),
        ] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::PUT,
                &path,
                Some(&c),
                Some(body.clone()),
            )
            .await;
            assert_eq!((s, b["code"].as_str().unwrap()), (status, code), "{body}");
        }
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PUT,
            &path,
            Some(&c),
            Some(json!({"email": " New@X.io", "permission": "view"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let new_id = b["user_id"].clone();
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::PUT,
            &path,
            Some(&c),
            Some(json!({"email": "new@x.io", "permission": "edit"})),
        )
        .await;
        assert_eq!(b["permission"], "edit");
        let (s, _, b) = testutil::call(app.clone(), Method::GET, &path, Some(&c), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            b.as_array()
                .unwrap()
                .iter()
                .filter(|r| r["user_id"] == new_id)
                .count(),
            1,
            "upsert, not a second row"
        );
        let del = format!("{path}/{}", new_id.as_str().unwrap());
        let (s, _, _) = testutil::call(app.clone(), Method::DELETE, &del, Some(&c), None).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, b) = testutil::call(app, Method::DELETE, &del, Some(&c), None).await;
        assert_eq!(
            (s, b["code"].as_str().unwrap()),
            (StatusCode::NOT_FOUND, "not_found")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn malformed_ids_are_bad_request(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        for (m, uri, body) in [
            (Method::GET, "/api/accounts/nope/shares".to_string(), None),
            (
                Method::PUT,
                "/api/accounts/nope/shares".to_string(),
                Some(json!({"email": "viewer@x.io", "permission": "view"})),
            ),
            (
                Method::DELETE,
                format!("/api/accounts/{}/shares/nope", fx.acc),
                None,
            ),
        ] {
            let (s, _, b) = testutil::call(app.clone(), m.clone(), &uri, Some(&c), body).await;
            assert_eq!(
                (s, b["code"].as_str().unwrap()),
                (StatusCode::BAD_REQUEST, "bad_request"),
                "{m} {uri}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bearer_token_cannot_manage_shares(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/me/tokens",
            Some(&c),
            Some(json!({"name": "t", "scopes": ["read", "entries:write"], "days": 30})),
        )
        .await;
        let token = b["token"].as_str().unwrap().to_string();
        let bearer = |m: Method, uri: String, body: Option<Value>| {
            let mut r = Request::builder()
                .method(m)
                .uri(uri)
                .header("host", "localhost")
                .header("authorization", format!("Bearer {token}"));
            if body.is_some() {
                r = r.header("content-type", "application/json");
            }
            r.body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
                .unwrap()
        };
        let path = format!("/api/accounts/{}/shares", fx.acc);
        let s = app
            .clone()
            .oneshot(bearer(Method::GET, "/api/accounts".into(), None))
            .await
            .unwrap()
            .status();
        assert_eq!(s, StatusCode::OK);
        for (m, uri, body) in [
            (Method::GET, path.clone(), None),
            (
                Method::PUT,
                path.clone(),
                Some(json!({"email": "stranger@x.io", "permission": "view"})),
            ),
            (Method::DELETE, format!("{path}/{}", fx.viewer), None),
        ] {
            let s = app
                .clone()
                .oneshot(bearer(m.clone(), uri, body))
                .await
                .unwrap()
                .status();
            assert_eq!(s, StatusCode::FORBIDDEN, "{m}");
        }
    }

    async fn bearer_call(
        app: axum::Router,
        m: Method,
        uri: &str,
        t: &str,
        body: Option<Value>,
    ) -> StatusCode {
        let mut r = Request::builder()
            .method(m)
            .uri(uri)
            .header("host", "localhost")
            .header("authorization", format!("Bearer {t}"));
        if body.is_some() {
            r = r.header("content-type", "application/json");
        }
        let r = r
            .body(body.map_or(Body::empty(), |b| Body::from(b.to_string())))
            .unwrap();
        app.oneshot(r).await.unwrap().status()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_update_delete_account_with_balance(pool: PgPool) {
        let st = testutil::state(pool);
        let _ = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let (s, _, b) = testutil::call(app.clone(), Method::POST, "/api/accounts", Some(&c),
            Some(json!({"name": "BAC", "currency": "CRC", "type": "card", "initial_balance": "1500.5", "balance_limit": "-200000"}))).await;
        assert_eq!(s, StatusCode::CREATED);
        assert_eq!(
            (
                b["balance"].as_str(),
                b["initial_balance"].as_str(),
                b["balance_limit"].as_str(),
                b["below_limit"].as_bool(),
                b["type"].as_str()
            ),
            (
                Some("1500.5000"),
                Some("1500.5000"),
                Some("-200000.0000"),
                Some(false),
                Some("card")
            )
        );
        let id = b["id"].as_str().unwrap().to_string();
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/accounts/{id}"),
            Some(&c),
            Some(json!({"name": "BAC Visa", "balance_limit": null, "archived": true})),
        )
        .await;
        assert_eq!(
            (
                s,
                b["name"].as_str(),
                b["balance_limit"].is_null(),
                b["archived"].as_bool(),
                b["type"].as_str()
            ),
            (
                StatusCode::OK,
                Some("BAC Visa"),
                true,
                Some(true),
                Some("card")
            )
        );
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/accounts/{id}"),
            Some(&c),
            Some(json!({"currency": "CRC", "sort_order": 3, "initial_balance": "-2"})),
        )
        .await;
        assert_eq!(
            (s, b["sort_order"].as_i64(), b["balance"].as_str()),
            (StatusCode::OK, Some(3), Some("-2.0000")),
            "same currency is fine"
        );
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &format!("/api/accounts/{id}"),
            Some(&c),
            Some(json!({"currency": "USD"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("currency_immutable"))
        );
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::DELETE,
            &format!("/api/accounts/{id}"),
            Some(&c),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, _, b) = testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
        assert_eq!(b, json!([]));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unknown_fields_and_explicit_nulls_are_refused(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let acc = format!("/api/accounts/{}", fx.acc);
        let cat = format!("/api/categories/{}", fx.own_cat);
        let tag = format!("/api/tags/{}", fx.tag);
        let mut cases = vec![
            (
                Method::POST,
                "/api/accounts".to_string(),
                json!({"name": "X", "currency": "CRC", "owner_id": fx.editor}),
            ),
            (Method::PATCH, acc.clone(), json!({"owner_id": fx.editor})),
            (
                Method::POST,
                "/api/categories".to_string(),
                json!({"name": "X", "kind": "expense", "owner_id": fx.editor}),
            ),
            (Method::PATCH, cat.clone(), json!({"is_system": true})),
            (
                Method::POST,
                "/api/tags".to_string(),
                json!({"name": "X", "owner_id": fx.editor}),
            ),
            (Method::PATCH, tag.clone(), json!({"owner_id": fx.editor})),
        ];
        for f in [
            "name",
            "currency",
            "type",
            "initial_balance",
            "archived",
            "sort_order",
        ] {
            cases.push((Method::PATCH, acc.clone(), json!({ f: null })));
        }
        for f in ["name", "archived"] {
            cases.push((Method::PATCH, cat.clone(), json!({ f: null })));
            cases.push((Method::PATCH, tag.clone(), json!({ f: null })));
        }
        for (m, uri, body) in cases {
            let (s, _, b) =
                testutil::call(app.clone(), m.clone(), &uri, Some(&c), Some(body.clone())).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("bad_request")),
                "{m} {uri} {body}"
            );
            assert!(
                !b.to_string().contains("owner_id")
                    && !b.to_string().contains(&fx.editor.to_string()),
                "no echo"
            );
        }
        let (s, _, b) = testutil::call(
            app.clone(),
            Method::PATCH,
            &cat,
            Some(&c),
            Some(json!({"kind": null})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("kind_immutable"))
        );
        // nullable fields still clear with null
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::PATCH,
            &acc,
            Some(&c),
            Some(json!({"balance_limit": null})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::PATCH,
            &cat,
            Some(&c),
            Some(json!({"icon": null, "color": null})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, _, b) = testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
        assert_eq!(
            (b.as_array().unwrap().len(), b[0]["name"].as_str()),
            (1, Some("Casa")),
            "nothing changed"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn account_validation(pool: PgPool) {
        let st = testutil::state(pool);
        let _ = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let ok = json!({"name": "Cash", "currency": "CRC"});
        let with = |k: &str, v: Value| {
            let mut b = ok.clone();
            b[k] = v;
            b
        };
        for (body, code) in [
            (with("name", json!("")), "invalid_name"),
            (with("name", json!("x".repeat(101))), "invalid_name"),
            (with("name", json!("  x")), "invalid_name"),
            (with("currency", json!("crc")), "invalid_currency"),
            (with("currency", json!("CR")), "invalid_currency"),
            (with("type", json!("loan")), "invalid_type"),
            (with("initial_balance", json!("1e3")), "invalid_amount"),
            (with("initial_balance", json!("-0")), "invalid_amount"),
            (with("balance_limit", json!("1,5")), "invalid_amount"),
            (with("initial_balance", json!(5)), "bad_request"),
        ] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::POST,
                "/api/accounts",
                Some(&c),
                Some(body.clone()),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{body}"
            );
            assert!(
                !b.to_string().contains("1e3") && !b.to_string().contains("loan"),
                "no echo"
            );
        }
        // duplicate names are allowed (two "Cash" accounts in different currencies is normal)
        for cur in ["CRC", "USD"] {
            let (s, _, _) = testutil::call(
                app.clone(),
                Method::POST,
                "/api/accounts",
                Some(&c),
                Some(with("currency", json!(cur))),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED);
        }
        let (_, _, b) =
            testutil::call(app.clone(), Method::GET, "/api/accounts", Some(&c), None).await;
        let id = b[0]["id"].as_str().unwrap().to_string();
        for (body, code) in [
            (json!({"name": " Cash"}), "invalid_name"),
            (json!({"type": "loan"}), "invalid_type"),
            (json!({"balance_limit": "1e3"}), "invalid_amount"),
            (json!({"sort_order": "1"}), "bad_request"),
        ] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::PATCH,
                &format!("/api/accounts/{id}"),
                Some(&c),
                Some(body.clone()),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{body}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_owner_changes_or_deletes_account(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let path = format!("/api/accounts/{}", fx.acc);
        for (email, status) in [
            ("editor@x.io", StatusCode::FORBIDDEN),
            ("viewer@x.io", StatusCode::FORBIDDEN),
            ("stranger@x.io", StatusCode::NOT_FOUND),
        ] {
            let c = testutil::login(app.clone(), email, testutil::PW).await;
            let (s, _, _) = testutil::call(
                app.clone(),
                Method::PATCH,
                &path,
                Some(&c),
                Some(json!({"name": "Mia"})),
            )
            .await;
            assert_eq!(s, status, "{email} patch");
            let (s, _, _) =
                testutil::call(app.clone(), Method::DELETE, &path, Some(&c), None).await;
            assert_eq!(s, status, "{email} delete");
        }
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        for m in [Method::PATCH, Method::DELETE] {
            let (s, _, b) = testutil::call(
                app.clone(),
                m.clone(),
                "/api/accounts/nope",
                Some(&c),
                Some(json!({})),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("bad_request")),
                "{m}"
            );
        }
        // bearer tokens (even with both scopes) never write accounts
        let (_, _, b) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/me/tokens",
            Some(&c),
            Some(json!({"name": "t", "scopes": ["read", "entries:write"], "days": 30})),
        )
        .await;
        let t = b["token"].as_str().unwrap().to_string();
        for (m, uri, body) in [
            (
                Method::POST,
                "/api/accounts".to_string(),
                Some(json!({"name": "X", "currency": "CRC"})),
            ),
            (Method::PATCH, path.clone(), Some(json!({"name": "X"}))),
            (Method::DELETE, path.clone(), None),
        ] {
            assert_eq!(
                bearer_call(app.clone(), m.clone(), &uri, &t, body).await,
                StatusCode::FORBIDDEN,
                "{m}"
            );
        }
        let (_, _, b) = testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
        assert_eq!(
            (b.as_array().unwrap().len(), b[0]["name"].as_str()),
            (1, Some("Casa")),
            "nothing changed"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn balance_excludes_split_parents_and_counts_adjustments(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        for a in [
            rust_decimal::Decimal::new(-600, 0),
            rust_decimal::Decimal::new(-400, 0),
        ] {
            sqlx::query!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, split_parent_id, category_id, created_by)
                 VALUES ($1, 'expense', $2, 'CRC', now(), $3, $4, $5)",
                fx.acc, a, fx.entry, fx.own_cat, fx.owner
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'adjustment', 50, 'CRC', now(), $2)",
            fx.acc,
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let app = crate::app(st, "/nonexistent");
        for email in ["owner@x.io", "editor@x.io", "viewer@x.io"] {
            let c = testutil::login(app.clone(), email, testutil::PW).await;
            let (_, _, b) =
                testutil::call(app.clone(), Method::GET, "/api/accounts", Some(&c), None).await;
            assert_eq!(b[0]["balance"].as_str(), Some("-950.0000"), "{email}");
        }
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let (_, _, b) = testutil::call(
            app,
            Method::PATCH,
            &format!("/api/accounts/{}", fx.acc),
            Some(&c),
            Some(json!({"balance_limit": "-900"})),
        )
        .await;
        assert_eq!(
            (b["below_limit"].as_bool(), b["balance_limit"].as_str()),
            (Some(true), Some("-900.0000"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleting_account_leaves_other_transfer_leg_one_sided(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let temp = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Temp', 'CRC') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let out = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'transfer', -300, 'CRC', '2026-10-16T12:00:00Z', $2) RETURNING id",
            temp,
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let inn = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, transfer_pair_id, created_by)
             VALUES ($1, 'transfer', 300, 'CRC', '2026-10-16T12:00:00Z', $2, $3) RETURNING id",
            fx.acc, out, fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE entry SET transfer_pair_id = $1 WHERE id = $2",
            inn,
            out
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let app = crate::app(st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::DELETE,
            &format!("/api/accounts/{temp}"),
            Some(&c),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let pair = sqlx::query_scalar!("SELECT transfer_pair_id FROM entry WHERE id = $1", inn)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(pair, None, "the other leg survives, unpaired");
        let from = crate::testutil::at("2026-10-01T00:00:00Z");
        let to = crate::testutil::at("2026-11-01T00:00:00Z");
        let v = crate::sharing::entries_for(&mut tx, from, to)
            .await
            .unwrap();
        let e = v.iter().find(|e| e.id == inn).unwrap();
        assert_eq!((e.kind.as_str(), e.one_sided_transfer), ("income", true));
        let (_, _, b) = testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
        assert_eq!(b[0]["balance"].as_str(), Some("-700.0000"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn nul_is_refused_per_field(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let share = format!("/api/accounts/{}/shares", fx.acc);
        for (method, uri, body, code) in [
            (
                Method::POST,
                "/api/me/tokens",
                json!({"name": "t\u{0}", "scopes": ["read"], "days": 30}),
                "invalid_name",
            ),
            (
                Method::PUT,
                share.as_str(),
                json!({"email": "viewer@x.io\u{0}", "permission": "view"}),
                "invalid_email",
            ),
        ] {
            let (s, _, b) = testutil::call(app.clone(), method, uri, Some(&c), Some(body)).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{uri}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn balance_main_converted(pool: PgPool) {
        let st = testutil::state(pool);
        testutil::shared_fixture(&st).await;
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source)
             VALUES ('2026-10-10', 'USD', 'CRC', 500, 500, 'manual')"
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let (s, _, _) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/accounts",
            Some(&c),
            Some(json!({"name": "Dolares", "currency": "USD", "initial_balance": "10"})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let (_, _, b) = testutil::call(app, Method::GET, "/api/accounts", Some(&c), None).await;
        let by = |n: &str| {
            b.as_array()
                .unwrap()
                .iter()
                .find(|a| a["name"] == n)
                .unwrap()
                .clone()
        };
        assert_eq!(by("Dolares")["balance_main"], "5000.00");
        assert!(by("Casa")["balance_main"].is_null());
    }

    async fn adjust(
        app: &axum::Router,
        a: &testutil::Auth,
        acc: Uuid,
        body: Value,
    ) -> (StatusCode, Value) {
        testutil::call_as(
            app.clone(),
            Method::POST,
            &format!("/api/accounts/{acc}/adjust"),
            a,
            Some(body),
        )
        .await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn adjust_both_signs_zero_and_retry(pool: PgPool) {
        let db = pool.clone();
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o =
            testutil::Auth::Cookie(testutil::login(app.clone(), "owner@x.io", testutil::PW).await);
        // fixture balance is -1000
        let (s, b) = adjust(
            &app,
            &o,
            fx.acc,
            json!({"target_balance": "250.5", "idempotency_key": "k1"}),
        )
        .await;
        assert_eq!(
            (s, b["created"].as_bool(), b["balance"].as_str()),
            (StatusCode::CREATED, Some(true), Some("250.5000")),
            "{b}"
        );
        let e = &b["entry"];
        assert_eq!(
            (
                e["kind"].as_str(),
                e["amount"].as_str(),
                e["description"].as_str(),
                e["currency"].as_str()
            ),
            (
                Some("adjustment"),
                Some("1250.5000"),
                Some("Ajuste de saldo"),
                Some("CRC")
            )
        );
        // same key again: same entry, no second difference
        let (s, r) = adjust(
            &app,
            &o,
            fx.acc,
            json!({"target_balance": "250.5", "idempotency_key": "k1"}),
        )
        .await;
        assert_eq!(
            (s, &r["entry"]["id"], r["balance"].as_str()),
            (StatusCode::OK, &e["id"], Some("250.5000"))
        );
        // negative target, own note
        let (s, b) = adjust(
            &app,
            &o,
            fx.acc,
            json!({"target_balance": "-83.81", "note": "banco", "idempotency_key": "k2"}),
        )
        .await;
        assert_eq!(
            (
                s,
                b["entry"]["amount"].as_str(),
                b["entry"]["description"].as_str(),
                b["balance"].as_str()
            ),
            (
                StatusCode::CREATED,
                Some("-334.3100"),
                Some("banco"),
                Some("-83.8100")
            ),
            "{b}"
        );
        let (s, b) = adjust(&app, &o, fx.acc, json!({"target_balance": "1", "occurred_at": "2999-01-01T12:00", "idempotency_key": "kf"})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("adjust_in_future")),
            "{b}"
        );
        let (s, b) = adjust(
            &app,
            &o,
            fx.acc,
            json!({"target_balance": "999999999999999", "idempotency_key": "kbig"}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_amount")),
            "{b}"
        );
        // already there: nothing written
        let (s, b) = adjust(
            &app,
            &o,
            fx.acc,
            json!({"target_balance": "-83.81", "idempotency_key": "k3"}),
        )
        .await;
        assert_eq!(
            (
                s,
                b["created"].as_bool(),
                b["entry"].is_null(),
                b["balance"].as_str()
            ),
            (StatusCode::OK, Some(false), true, Some("-83.8100"))
        );
        let n =
            sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM entry WHERE kind = 'adjustment'"#)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(n, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn adjust_authorization(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        // a different target each, so every permitted writer (editor and bearer too) really inserts
        for (i, (who, auth)) in testutil::principals(app.clone())
            .await
            .into_iter()
            .enumerate()
        {
            let body = json!({"target_balance": (5 + i).to_string(), "idempotency_key": format!("auth-{who}")});
            let (s, b) = adjust(&app, &auth, fx.acc, body).await;
            let want = testutil::write_status(who, StatusCode::CREATED);
            assert_eq!(s, want, "{who}: {b}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn adjust_is_not_expense_or_income(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o =
            testutil::Auth::Cookie(testutil::login(app.clone(), "owner@x.io", testutil::PW).await);
        let get = |uri: String| {
            let (app, o) = (app.clone(), o.clone());
            async move { testutil::call_as(app, Method::GET, &uri, &o, None).await.1 }
        };
        let (s, b) = testutil::call_as(app.clone(), Method::POST, "/api/budgets", &o,
            Some(json!({"name": "Comida", "category_id": fx.own_cat, "limit": "2000", "carry": false, "start_month": "2026-10"}))).await;
        assert!(s.is_success(), "{b}");
        for (i, target) in ["5000", "-3000"].into_iter().enumerate() {
            let (s, b) = adjust(
                &app,
                &o,
                fx.acc,
                json!({"target_balance": target, "occurred_at": "2026-10-20T12:00",
                "idempotency_key": format!("x{i}")}),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{b}");
            assert_eq!(
                b["balance"].as_str(),
                Some(format!("{target}.0000").as_str())
            );
        }
        let sm = get("/api/summary?month=2026-10".into()).await;
        assert_eq!(
            (sm["expenses"].as_str(), sm["incomes"].as_str()),
            (Some("1000.00"), Some("0.00")),
            "{sm}"
        );
        for kind in ["expense", "income"] {
            let g = get(format!("/api/graphs?kind={kind}&month=2026-10")).await;
            assert_eq!(
                g["total"].as_str(),
                Some(if kind == "expense" { "1000.00" } else { "0.00" }),
                "{g}"
            );
        }
        let bl = get("/api/budgets?month=2026-10".into()).await;
        assert_eq!(bl[0]["spent"].as_str(), Some("1000.00"), "{bl}");
    }

    async fn maps(pool: &PgPool) -> Vec<(String, String, String, String)> {
        sqlx::query_as("SELECT bank, hint_kind, digits, currency FROM account_map ORDER BY digits")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    fn row(bank: &str, hint: &str, digits: &str) -> (String, String, String, String) {
        (bank.into(), hint.into(), digits.into(), "CRC".into())
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last4_and_bank_keep_the_account_map_in_sync(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let patch = |body: Value| {
            let (app, c) = (app.clone(), c.clone());
            async move {
                testutil::call(
                    app,
                    Method::PATCH,
                    &format!("/api/accounts/{}", fx.acc),
                    Some(&c),
                    Some(body),
                )
                .await
            }
        };
        let (s, _, b) = patch(json!({"type": "card", "last4": "1234", "bank": "BAC"})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!((&b["last4"], &b["bank"]), (&json!("1234"), &json!("BAC")));
        assert_eq!(maps(&pool).await, vec![row("BAC", "card", "1234")]);
        // an unrelated edit leaves the row alone
        assert_eq!(patch(json!({"name": "Casa 2"})).await.0, StatusCode::OK);
        assert_eq!(maps(&pool).await, vec![row("BAC", "card", "1234")]);
        // new digits replace the old key
        assert_eq!(patch(json!({"last4": "9999"})).await.0, StatusCode::OK);
        assert_eq!(maps(&pool).await, vec![row("BAC", "card", "9999")]);
        // a type change moves the hint kind
        assert_eq!(patch(json!({"type": "savings"})).await.0, StatusCode::OK);
        assert_eq!(maps(&pool).await, vec![row("BAC", "account", "9999")]);
        // archiving drops the row, unarchiving brings it back
        assert_eq!(patch(json!({"archived": true})).await.0, StatusCode::OK);
        assert!(maps(&pool).await.is_empty());
        assert_eq!(patch(json!({"archived": false})).await.0, StatusCode::OK);
        assert_eq!(maps(&pool).await, vec![row("BAC", "account", "9999")]);
        // a last4 without bank keeps the column but has no row; null clears
        let (_, _, b) = patch(json!({"bank": null})).await;
        assert_eq!((&b["last4"], &b["bank"]), (&json!("9999"), &Value::Null));
        assert!(maps(&pool).await.is_empty());
        let (_, _, b) = patch(json!({"bank": "BAC"})).await;
        assert_eq!(b["bank"], "BAC");
        let (s, _, b) = patch(json!({"last4": null, "bank": null})).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!((&b["last4"], &b["bank"]), (&Value::Null, &Value::Null));
        assert!(maps(&pool).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last4_is_validated(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        for (body, code) in [
            (json!({"last4": "12a4"}), "invalid_last4"),
            (json!({"last4": "123"}), "invalid_last4"),
            (json!({"last4": "12345"}), "invalid_last4"),
            (json!({"bank": "BAC"}), "bank_needs_last4"),
            (json!({"last4": "1234", "bank": "Nope"}), "invalid_bank"),
            (
                json!({"type": "cash", "last4": "1234"}),
                "last4_not_allowed",
            ),
            (
                json!({"type": "other", "last4": "1234"}),
                "last4_not_allowed",
            ),
        ] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::PATCH,
                &format!("/api/accounts/{}", fx.acc),
                Some(&c),
                Some(body.clone()),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{body}"
            );
        }
        // an account that carries last4 cannot become cash without clearing it
        let ok = json!({"last4": "1234"});
        let uri = format!("/api/accounts/{}", fx.acc);
        assert_eq!(
            testutil::call(app.clone(), Method::PATCH, &uri, Some(&c), Some(ok))
                .await
                .0,
            StatusCode::OK
        );
        let (s, _, b) = testutil::call(
            app,
            Method::PATCH,
            &uri,
            Some(&c),
            Some(json!({"type": "cash"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("last4_not_allowed"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_with_last4_and_bank_writes_the_map_once(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let body = json!({"name": "Visa", "currency": "CRC", "type": "card", "last4": "4321",
                          "bank": "Promerica", "idempotency_key": "k1"});
        for want in [StatusCode::CREATED, StatusCode::OK] {
            let (s, _, b) = testutil::call(
                app.clone(),
                Method::POST,
                "/api/accounts",
                Some(&c),
                Some(body.clone()),
            )
            .await;
            assert_eq!(s, want, "{b}");
            assert_eq!(b["last4"], "4321");
        }
        assert_eq!(maps(&pool).await, vec![row("Promerica", "card", "4321")]);
        let _ = fx;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last4_is_owner_only(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let uri = format!("/api/accounts/{}", fx.acc);
        let set = json!({"type": "card", "last4": "1234", "bank": "BAC"});
        assert_eq!(
            testutil::call(
                app.clone(),
                Method::PATCH,
                &uri,
                Some(&o),
                Some(set.clone())
            )
            .await
            .0,
            StatusCode::OK
        );
        for (email, status) in [
            ("editor@x.io", StatusCode::FORBIDDEN),
            ("viewer@x.io", StatusCode::FORBIDDEN),
            ("stranger@x.io", StatusCode::NOT_FOUND),
        ] {
            let c = testutil::login(app.clone(), email, testutil::PW).await;
            let (s, _, _) = testutil::call(
                app.clone(),
                Method::PATCH,
                &uri,
                Some(&c),
                Some(json!({"last4": "0000"})),
            )
            .await;
            assert_eq!(s, status, "{email}");
            let (_, _, list) =
                testutil::call(app.clone(), Method::GET, "/api/accounts", Some(&c), None).await;
            for a in list.as_array().unwrap() {
                assert_eq!(
                    (&a["last4"], &a["bank"]),
                    (&Value::Null, &Value::Null),
                    "{email}"
                );
            }
        }
        assert_eq!(maps(&pool).await, vec![row("BAC", "card", "1234")]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last4_and_bank_never_take_a_key_that_is_in_use(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let set = json!({"type": "card", "last4": "1234", "bank": "BAC"});
        let create = |name: &str, key: &str| {
            let mut b = set.clone();
            b["name"] = json!(name);
            b["currency"] = json!("CRC");
            b["idempotency_key"] = json!(key);
            testutil::call(
                app.clone(),
                Method::POST,
                "/api/accounts",
                Some(&c),
                Some(b),
            )
        };
        // a manual mapping to another account holds the key
        sqlx::query("INSERT INTO account_map (owner_id, bank, hint_kind, digits, currency, account_id) VALUES ($1, 'BAC', 'card', '1234', 'CRC', $2)")
            .bind(fx.owner)
            .bind(fx.acc)
            .execute(&pool)
            .await
            .unwrap();
        let (s, _, b) = create("Visa", "k1").await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("last4_in_use"))
        );
        sqlx::query("DELETE FROM account_map")
            .execute(&pool)
            .await
            .unwrap();
        // free key: the first takes it, a second account with the same bank, kind, digits and currency is refused
        assert_eq!(create("Visa", "k2").await.0, StatusCode::CREATED);
        let (s, _, b) = create("Visa 2", "k3").await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("last4_in_use"))
        );
        assert_eq!(maps(&pool).await, vec![row("BAC", "card", "1234")]);
        // the same digits on another bank are fine
        let mut other = set.clone();
        other["bank"] = json!("Promerica");
        let uri = format!("/api/accounts/{}", fx.acc);
        let (s, _, _) = testutil::call(app, Method::PATCH, &uri, Some(&c), Some(other)).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_saves_of_one_key_let_exactly_one_win(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let _fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let mk = |name: String| {
            let (app, c) = (app.clone(), c.clone());
            async move {
                let (_, _, b) = testutil::call(
                    app,
                    Method::POST,
                    "/api/accounts",
                    Some(&c),
                    Some(json!({"name": name, "type": "card", "currency": "CRC", "idempotency_key": name})),
                )
                .await;
                b["id"].as_str().unwrap().to_owned()
            }
        };
        let patch = |id: String, last4: String| {
            let (app, c) = (app.clone(), c.clone());
            async move {
                let (s, _, b) = testutil::call(
                    app,
                    Method::PATCH,
                    &format!("/api/accounts/{id}"),
                    Some(&c),
                    Some(json!({"last4": last4, "bank": "BAC"})),
                )
                .await;
                (s, b["code"].as_str().map(String::from))
            }
        };
        for i in 0..25 {
            let (x, y) = (mk(format!("X{i}")).await, mk(format!("Y{i}")).await);
            let d = format!("{:04}", 7000 + i);
            let (r1, r2) = tokio::join!(patch(x, d.clone()), patch(y, d.clone()));
            let mut got = [r1, r2];
            got.sort();
            assert_eq!(
                got,
                [
                    (StatusCode::OK, None),
                    (StatusCode::BAD_REQUEST, Some("last4_in_use".into()))
                ],
                "round {i}"
            );
            let holders: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM account WHERE last4 = $1 AND bank = 'BAC'",
            )
            .bind(&d)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(holders, 1, "round {i}");
        }
    }
}
