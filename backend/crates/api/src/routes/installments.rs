//! 0 % installment purchases: a plan owns N expense entries (cuotas). Create (`POST /entries` with
//! `installments`, in entries.rs), convert an existing expense, early payoff and its undo, edit and
//! delete the plan. Permissions are the entries' own (account edit/owner).

use super::entries::{
    self, EntryOut, check_key, locked_entry, map_category, map_tags, require_plan, view,
};
use super::rules::parse_day;
use crate::{
    AppState,
    db::as_user,
    error::{ApiJson, ApiPath, AppError},
    money,
    session::{AuthUser, WriteUser},
    state,
};
use axum::{Json, extract::State, http::StatusCode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use time::PrimitiveDateTime;
use time::{Date, OffsetDateTime, Time};
use uuid::Uuid;

pub(crate) fn check_n(n: i32) -> Result<(), AppError> {
    if !(2..=60).contains(&n) {
        return Err(AppError::Validation("invalid_installments"));
    }
    Ok(())
}

/// (cuota, last cuota): cuota = round(total / n, 2), the last one absorbs the rounding so the sum is
/// exact. Refused when either would be below 0.01.
pub(crate) fn split(total: Decimal, n: i32) -> Result<(Decimal, Decimal), AppError> {
    let cuota = (total / Decimal::from(n)).round_dp(2);
    let last = total - Decimal::from(n - 1) * cuota;
    let cent = Decimal::new(1, 2);
    if cuota < cent || last < cent {
        return Err(AppError::Validation("installment_too_small"));
    }
    Ok((cuota, last))
}

#[derive(Deserialize, Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Commission {
    /// Nonnegative decimal in account currency, or percentage points (3 means 3%).
    pub value: String,
    pub percent: bool,
    /// Charge on payment one instead of distributing across the plan.
    pub upfront: bool,
}

impl Commission {
    fn calculate(&self, price: Decimal) -> Result<(Decimal, Decimal), AppError> {
        let input = money::plain(&self.value)?;
        let amount = if self.percent {
            price
                .checked_mul(input)
                .and_then(|v| v.checked_div(Decimal::ONE_HUNDRED))
                .ok_or(AppError::Validation("invalid_amount"))?
                .round_dp(2)
        } else {
            input
        };
        if price + amount >= Decimal::from(1_000_000_000_000_000_i64) {
            return Err(AppError::Validation("invalid_amount"));
        }
        Ok((input, amount))
    }
}

/// Cuota `k` (1-based) of a plan, as a negative expense amount.
fn cuota_amount(total: Decimal, upfront: Decimal, n: i32, k: i32) -> Result<Decimal, AppError> {
    let (cuota, last) = split(total - upfront, n)?;
    Ok(money::signed(
        money::Kind::Expense,
        if k == n {
            last
        } else if k == 1 {
            cuota + upfront
        } else {
            cuota
        },
    ))
}

/// Cuota `k`: `first` plus k-1 months (day clamped to the month end, always counted from `first` so
/// 31 Jan gives 28 Feb then 31 Mar), at the purchase's local time.
fn due(first: Date, time: Time, k: i32, tz: &str) -> Result<OffsetDateTime, AppError> {
    crate::tz::add_months(first, k - 1)
        .and_then(|d| state::local_to_utc(d.with_time(time), tz))
        .ok_or(AppError::Validation("invalid_date"))
}

fn local_time(at: OffsetDateTime, tz: &str) -> Time {
    PrimitiveDateTime::parse(
        &state::fmt_local_input(at, tz),
        time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]"),
    )
    .map(|t| t.time())
    .unwrap_or(Time::MIDNIGHT)
}

/// Early payoff and plan deletion are `delete`-scope matters for tokens, on top of the write scopes.
fn require_delete(u: &AuthUser) -> Result<(), AppError> {
    if u.session_id.is_none() && !u.scopes.iter().any(|s| s == "delete") {
        return Err(AppError::Forbidden);
    }
    Ok(())
}

/// A copy of entry `src` as cuota `no` of `plan` (category, tags and the rest of the purchase carry over).
async fn clone_entry(
    tx: &mut sqlx::PgConnection,
    src: Uuid,
    plan: Uuid,
    no: i32,
    amount: Decimal,
    at: OffsetDateTime,
    by: Uuid,
) -> Result<Uuid, AppError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known, description,
                            category_id, foreign_category, fx_override, installment_plan_id,
                            installment_no, created_by, source)
         SELECT account_id, kind, $2, currency, $3, time_known, description,
                category_id, foreign_category, fx_override, $4, $5, $6, source
         FROM entry WHERE id = $1
         RETURNING id",
        src,
        amount,
        at,
        plan,
        no,
        by
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO entry_tag (entry_id, tag_id) SELECT $2, tag_id FROM entry_tag WHERE entry_id = $1",
        src,
        id
    )
    .execute(&mut *tx)
    .await?;
    Ok(id)
}

/// Makes entry `src` (an expense whose amount is the purchase total) cuota 1 of a new plan with `n`
/// cuotas and creates cuotas 2..n. `first` defaults to the entry's local date. None when the key
/// already has a plan (a racing retry).
pub(crate) async fn attach(
    tx: &mut sqlx::PgConnection,
    u: &AuthUser,
    src: Uuid,
    n: i32,
    first: Option<Date>,
    key: &str,
    commission: Option<&Commission>,
) -> Result<Option<Uuid>, AppError> {
    let e = sqlx::query!(
        "SELECT account_id, currency, occurred_at, -amount AS \"total!\" FROM entry WHERE id = $1",
        src
    )
    .fetch_one(&mut *tx)
    .await?;
    let first = first.unwrap_or_else(|| state::local_date(e.occurred_at, &u.timezone));
    let time = local_time(e.occurred_at, &u.timezone);
    let (input, fee) = commission
        .map(|c| c.calculate(e.total))
        .transpose()?
        .unwrap_or_default();
    let percent = commission.is_some_and(|c| c.percent);
    let upfront = commission.is_some_and(|c| c.upfront);
    let first_fee = if upfront { fee } else { Decimal::ZERO };
    let total = e.total + fee;
    let first_amount = cuota_amount(total, first_fee, n, 1)?;
    let plan = sqlx::query_scalar!(
        "INSERT INTO installment_plan (account_id, total, currency, n, first_date, idempotency_key, created_by,
            commission_input, commission_amount, commission_percent, commission_upfront)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         ON CONFLICT (created_by, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING
         RETURNING id",
        e.account_id,
        total,
        e.currency,
        n,
        first,
        key,
        u.id, input, fee, percent, upfront
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(plan) = plan else { return Ok(None) };
    sqlx::query!(
        "UPDATE entry SET installment_plan_id = $2, installment_no = 1, amount = $3, occurred_at = $4 WHERE id = $1",
        src,
        plan,
        first_amount,
        due(first, time, 1, &u.timezone)?
    )
    .execute(&mut *tx)
    .await?;
    for k in 2..=n {
        let amount = cuota_amount(total, first_fee, n, k)?;
        clone_entry(
            tx,
            src,
            plan,
            k,
            amount,
            due(first, time, k, &u.timezone)?,
            u.id,
        )
        .await?;
    }
    Ok(Some(plan))
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct PlanOut {
    pub id: Uuid,
    pub account_id: Uuid,
    pub purchase_price: String,
    pub commission: Commission,
    pub commission_amount: String,
    /// Total payable including commission.
    pub total: String,
    pub currency: String,
    pub n: i32,
    /// `YYYY-MM-DD`.
    pub first_date: String,
    /// `YYYY-MM-DD` once the plan was paid off early.
    pub paid_off_on: Option<String>,
    /// The plan's entries (cuotas, and the early-payoff entry), oldest first.
    pub entries: Vec<EntryOut>,
}

struct Plan {
    account_id: Uuid,
    total: Decimal,
    upfront: Decimal,
    n: i32,
    first_date: Date,
    paid_off_on: Option<Date>,
}

/// A plan the caller may write, row-locked: 404 not visible, 403 view only.
async fn writable_plan(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<Plan, AppError> {
    let r = sqlx::query!(
        r#"SELECT account_id, total, n, first_date, paid_off_on, pw_can_write(account_id) AS "w!"
           FROM installment_plan WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if !r.w {
        return Err(AppError::Forbidden);
    }
    // Separate statement so a viewer still gets 403, not FOR UPDATE's empty 404.
    let r = sqlx::query!(
        "SELECT account_id, total, commission_upfront, commission_amount, n, first_date, paid_off_on FROM installment_plan WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(Plan {
        account_id: r.account_id,
        total: r.total,
        upfront: if r.commission_upfront {
            r.commission_amount
        } else {
            Decimal::ZERO
        },
        n: r.n,
        first_date: r.first_date,
        paid_off_on: r.paid_off_on,
    })
}

async fn plan_out(tx: &mut sqlx::PgConnection, id: Uuid, tz: &str) -> Result<PlanOut, AppError> {
    let p = sqlx::query!(
        "SELECT account_id, total, commission_input, commission_amount, commission_upfront, commission_percent, currency, n, first_date, paid_off_on FROM installment_plan WHERE id = $1",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let ids = sqlx::query_scalar!("SELECT id FROM entry WHERE installment_plan_id = $1", id)
        .fetch_all(&mut *tx)
        .await?;
    Ok(PlanOut {
        id,
        account_id: p.account_id,
        purchase_price: money::fmt(p.total - p.commission_amount),
        commission_amount: money::fmt(p.commission_amount),
        commission: Commission {
            value: p.commission_input.normalize().to_string(),
            percent: p.commission_percent,
            upfront: p.commission_upfront,
        },
        total: money::fmt(p.total),
        currency: p.currency,
        n: p.n,
        first_date: p.first_date.to_string(),
        paid_off_on: p.paid_off_on.map(|d| d.to_string()),
        entries: view(tx, ids, tz).await?,
    })
}

/// `GET /api/installment-plans/{id}`: the plan and all its entries (any account member may read it).
#[utoipa::path(get, path = "/installment-plans/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = PlanOut)))]
pub async fn get_plan(
    State(st): State<AppState>,
    u: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<PlanOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query_scalar!(
        "SELECT 1 AS \"one!\" FROM installment_plan WHERE id = $1",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let out = plan_out(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(out))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConvertIn {
    /// 2-60.
    pub installments: i32,
    pub commission: Option<Commission>,
    /// `YYYY-MM-DD` of the first cuota; default the expense's own date.
    pub first_date: Option<String>,
    pub idempotency_key: String,
}

/// `POST /api/entries/{id}/installments`: the expense (its amount is the total) becomes cuota 1, keeping
/// its id, bank link and key; cuotas 2..n are created. 201 new, 200 retry.
#[utoipa::path(post, path = "/entries/{id}/installments", params(("id" = Uuid, Path)), request_body = ConvertIn,
    responses((status = 201, body = PlanOut), (status = 200, description = "Retry: the plan already written with this idempotency key", body = PlanOut)))]
pub async fn convert(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<ConvertIn>,
) -> Result<(StatusCode, Json<PlanOut>), AppError> {
    check_n(r.installments)?;
    check_key(&r.idempotency_key)?;
    let first = r.first_date.as_deref().map(parse_day).transpose()?;
    require_plan(&u)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let t = locked_entry(&mut tx, id).await?;
    let mine = sqlx::query!(
        "SELECT id FROM installment_plan WHERE created_by = pw_uid() AND idempotency_key = $1",
        r.idempotency_key
    )
    .fetch_optional(&mut *tx)
    .await?;
    let cur = sqlx::query!(
        "SELECT installment_plan_id, rule_id FROM entry WHERE id = $1",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let in_plan = cur.installment_plan_id;
    if let Some(p) = mine {
        if in_plan != Some(p.id) {
            return Err(AppError::Conflict("idempotency_key_reused"));
        }
        let out = plan_out(&mut tx, p.id, &u.timezone).await?;
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(out)));
    }
    if t.kind != "expense" {
        return Err(AppError::Conflict("not_installable"));
    }
    // A rule would keep adding full-price occurrences next to the cuotas.
    if cur.rule_id.is_some() {
        return Err(AppError::Conflict("not_installable"));
    }
    if in_plan.is_some() {
        return Err(AppError::Conflict("already_installment"));
    }
    if t.split_parent.is_some() || t.is_parent {
        return Err(AppError::Conflict("split_entry"));
    }
    // Cuotas are in the account's currency: the original the form set is dropped (an imported one in another currency stays).
    sqlx::query!(
        "UPDATE entry SET original_amount = NULL, original_currency = NULL
         WHERE id = $1 AND original_currency IN ('CRC', 'USD', 'EUR')",
        id
    )
    .execute(&mut *tx)
    .await?;
    let plan = attach(
        &mut tx,
        &u,
        id,
        r.installments,
        first,
        &r.idempotency_key,
        r.commission.as_ref(),
    )
    .await?
    .ok_or(AppError::Internal)?;
    let out = plan_out(&mut tx, plan, &u.timezone).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PayoffIn {
    /// `YYYY-MM-DD`: cuotas after it are replaced by one entry for what is left.
    pub date: String,
}

/// `POST /api/installment-plans/{id}/payoff`: deletes the cuotas dated after `date` and creates ONE entry
/// (no 0, same description; the clients label it "k/N" from `installment.paid`) for what is still owed, on that date.
#[utoipa::path(post, path = "/installment-plans/{id}/payoff", params(("id" = Uuid, Path)), request_body = PayoffIn, responses((status = 200, body = PlanOut)))]
pub async fn payoff(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<PayoffIn>,
) -> Result<Json<PlanOut>, AppError> {
    let day = parse_day(&r.date)?;
    require_plan(&u)?;
    require_delete(&u)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let p = writable_plan(&mut tx, id).await?;
    if p.paid_off_on.is_some() {
        return Err(AppError::Conflict("already_paid_off"));
    }
    if day < p.first_date {
        return Err(AppError::Validation("invalid_date"));
    }
    let cuotas = sqlx::query!(
        "SELECT id, occurred_at, amount FROM entry WHERE installment_plan_id = $1 AND installment_no >= 1
         ORDER BY installment_no FOR UPDATE",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let (kept, gone): (Vec<_>, Vec<_>) = cuotas
        .iter()
        .partition(|c| state::local_date(c.occurred_at, &u.timezone) <= day);
    let remaining = p.total + kept.iter().map(|c| c.amount).sum::<Decimal>();
    let src = cuotas.first().ok_or(AppError::Conflict("plan_empty"))?;
    if remaining <= Decimal::ZERO {
        return Err(AppError::Conflict("nothing_to_pay_off"));
    }
    let gone: Vec<Uuid> = gone.iter().map(|c| c.id).collect();
    sqlx::query!("DELETE FROM entry WHERE id = ANY($1)", &gone)
        .execute(&mut *tx)
        .await?;
    let at = due(
        day,
        local_time(src.occurred_at, &u.timezone),
        1,
        &u.timezone,
    )?;
    // Paid off today or earlier: it already happened, so never future-dated (planned).
    let at = if day <= state::local_date(OffsetDateTime::now_utc(), &u.timezone) {
        at.min(OffsetDateTime::now_utc())
    } else {
        at
    };
    clone_entry(
        &mut tx,
        src.id,
        id,
        0,
        money::signed(money::Kind::Expense, remaining),
        at,
        u.id,
    )
    .await?;
    sqlx::query!(
        "UPDATE installment_plan SET paid_off_on = $2 WHERE id = $1",
        id,
        day
    )
    .execute(&mut *tx)
    .await?;
    let out = plan_out(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// `DELETE /api/installment-plans/{id}/payoff`: undo — the payoff entry goes and the cuotas it replaced
/// come back (amounts and dates are derived from the plan).
#[utoipa::path(delete, path = "/installment-plans/{id}/payoff", params(("id" = Uuid, Path)), responses((status = 200, body = PlanOut)))]
pub async fn undo_payoff(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<PlanOut>, AppError> {
    require_plan(&u)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let p = writable_plan(&mut tx, id).await?;
    let off = sqlx::query!(
        "SELECT id, occurred_at FROM entry WHERE installment_plan_id = $1 AND installment_no = 0",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .filter(|_| p.paid_off_on.is_some())
    .ok_or(AppError::Conflict("not_paid_off"))?;
    let kept = sqlx::query!(
        "SELECT installment_no AS \"no!\", occurred_at FROM entry
         WHERE installment_plan_id = $1 AND installment_no >= 1 ORDER BY installment_no",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let last = kept.last().map_or(0, |c| c.no);
    // shortcut: with every cuota deleted by hand the payoff's own time is used.
    let time = local_time(
        kept.first().map_or(off.occurred_at, |c| c.occurred_at),
        &u.timezone,
    );
    for k in last + 1..=p.n {
        clone_entry(
            &mut tx,
            off.id,
            id,
            k,
            cuota_amount(p.total, p.upfront, p.n, k)?,
            due(p.first_date, time, k, &u.timezone)?,
            u.id,
        )
        .await?;
    }
    sqlx::query!("DELETE FROM entry WHERE id = $1", off.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "UPDATE installment_plan SET paid_off_on = NULL WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    let out = plan_out(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(out))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanPatch {
    /// `null` clears the category.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    category_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    tag_ids: Option<Option<Vec<Uuid>>>,
    /// Replaces the description of every entry of the plan.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    description: Option<Option<String>>,
}

/// `PATCH /api/installment-plans/{id}`: category, tags and description for all the plan's entries.
#[utoipa::path(patch, path = "/installment-plans/{id}", params(("id" = Uuid, Path)), request_body = PlanPatch, responses((status = 200, body = PlanOut)))]
pub async fn update_plan(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<PlanPatch>,
) -> Result<Json<PlanOut>, AppError> {
    use crate::util::present;
    let description = present(r.description)?;
    description
        .as_deref()
        .map(entries::check_description)
        .transpose()?;
    let tag_ids = present(r.tag_ids)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let p = writable_plan(&mut tx, id).await?;
    let (set_cat, cat, foreign) = match r.category_id {
        Some(Some(c)) => {
            let (c, f) = map_category(&mut tx, p.account_id, c, "expense").await?;
            (true, Some(c), f)
        }
        Some(None) => (true, None, None),
        None => (false, None, None),
    };
    sqlx::query!(
        "UPDATE entry SET category_id = CASE WHEN $2 THEN $3 ELSE category_id END,
                foreign_category = CASE WHEN $2 THEN $4 ELSE foreign_category END,
                description = COALESCE($5, description)
         WHERE installment_plan_id = $1",
        id,
        set_cat,
        cat,
        foreign,
        description
    )
    .execute(&mut *tx)
    .await?;
    if let Some(ids) = tag_ids {
        let tags = map_tags(&mut tx, p.account_id, &ids).await?;
        for e in sqlx::query_scalar!("SELECT id FROM entry WHERE installment_plan_id = $1", id)
            .fetch_all(&mut *tx)
            .await?
        {
            entries::set_tags(&mut tx, e, p.account_id, &tags).await?;
        }
    }
    let out = plan_out(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// `DELETE /api/installment-plans/{id}`: the plan and all its entries, past and future.
#[utoipa::path(delete, path = "/installment-plans/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete_plan(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    require_plan(&u)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    writable_plan(&mut tx, id).await?;
    sqlx::query!("DELETE FROM entry WHERE installment_plan_id = $1", id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM installment_plan WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(super::ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, Auth};
    use axum::http::Method;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::str::FromStr;

    fn d(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn commission_rounding_and_limits() {
        let percent = |v: &str| Commission {
            value: v.into(),
            percent: true,
            upfront: false,
        };
        for (price, fee) in [("0.50", "0"), ("1.50", "0.02"), ("2.50", "0.02")] {
            assert_eq!(percent("1").calculate(d(price)).unwrap().1, d(fee));
        }
        for bad in ["-1", "", "1e5", "1.00001", &"9".repeat(16), "0."] {
            assert!(percent(bad).calculate(d("100")).is_err());
        }
        for value in ["1", "999999999999999"] {
            assert!(percent(value).calculate(d("999999999999999")).is_err());
        }
        assert!(cuota_amount(d("1.01"), d("1"), 2, 1).is_err());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn commission_survives_retry_payoff_and_undo(pool: PgPool) {
        let (app, fx, o, ..) = setup(pool).await;
        for (key, upfront, first, remaining) in [
            ("first", true, "-136.0000", "-1100.0000"),
            ("spread", false, "-103.0000", "-1133.0000"),
        ] {
            let mut body = purchase(&fx, key, 12);
            body["amount"] = json!("1200");
            body["commission"] = json!({"value":"36","percent":false,"upfront":upfront});
            let (status, entry) =
                go(&app, Method::POST, "/api/entries", &o, Some(body.clone())).await;
            assert_eq!(status, StatusCode::CREATED, "{entry}");
            assert_eq!(entry["amount"], first);
            assert_eq!(entry["installment"]["total"], "1236.0000");
            let plan: Uuid = entry["installment"]["plan_id"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            let (status, retry) =
                go(&app, Method::POST, "/api/entries", &o, Some(body.clone())).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(retry["id"], entry["id"]);
            let before = plan_entries(&app, &o, plan).await;
            assert_eq!(before.len(), 12);
            let uri = format!("/api/installment-plans/{plan}/payoff");
            let (status, paid) = go(
                &app,
                Method::POST,
                &uri,
                &o,
                Some(json!({"date":"2026-01-31"})),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{paid}");
            assert_eq!(paid["purchase_price"], "1200.0000");
            assert_eq!(paid["commission"], body["commission"]);
            assert_eq!(paid["commission_amount"], "36.0000");
            assert_eq!(plan_entries(&app, &o, plan).await[0]["amount"], remaining);
            assert_eq!(
                go(&app, Method::DELETE, &uri, &o, None).await.0,
                StatusCode::OK
            );
            let after = plan_entries(&app, &o, plan).await;
            assert_eq!(after.len(), before.len());
            for (a, b) in before.iter().zip(after) {
                assert_eq!(a["amount"], b["amount"]);
                assert_eq!(a["when"], b["when"]);
            }
        }
    }

    #[test]
    fn rounding_puts_the_difference_in_the_last_cuota() {
        assert_eq!(
            split(d("512000"), 12).unwrap(),
            (d("42666.67"), d("42666.63"))
        );
        assert_eq!(split(d("100"), 3).unwrap(), (d("33.33"), d("33.34")));
        assert_eq!(split(d("0.02"), 2).unwrap(), (d("0.01"), d("0.01")));
        // below 0.01 * n, and a total whose rounded cuotas would leave the last one negative
        for (t, n) in [("0.01", 2), ("0.906", 60)] {
            assert!(matches!(
                split(d(t), n),
                Err(AppError::Validation("installment_too_small"))
            ));
        }
        let (c, l) = split(d("512000"), 12).unwrap();
        assert_eq!(c * Decimal::from(11) + l, d("512000"));
    }

    #[test]
    fn due_dates_clamp_to_month_end_from_the_first_date() {
        let t = Time::from_hms(9, 0, 0).unwrap();
        let tz = "America/Costa_Rica";
        let day = |first: &str, k| {
            state::local_date(due(crate::testutil::day(first), t, k, tz).unwrap(), tz).to_string()
        };
        assert_eq!(day("2027-01-31", 2), "2027-02-28");
        assert_eq!(day("2027-01-31", 3), "2027-03-31");
        assert_eq!(day("2028-01-31", 2), "2028-02-29");
        assert_eq!(day("2027-01-31", 13), "2028-01-31");
    }

    async fn setup(pool: PgPool) -> (axum::Router, testutil::Fx, Auth, Auth, Auth, Auth) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let mut who = Vec::new();
        for e in ["owner", "editor", "viewer", "stranger"] {
            let c = testutil::login(app.clone(), &format!("{e}@x.io"), testutil::PW).await;
            who.push(Auth::Cookie(c));
        }
        let [o, e, v, s]: [Auth; 4] = who.try_into().ok().unwrap();
        (app, fx, o, e, v, s)
    }

    async fn go(
        app: &axum::Router,
        m: Method,
        uri: &str,
        a: &Auth,
        b: Option<Value>,
    ) -> (StatusCode, Value) {
        testutil::call_as(app.clone(), m, uri, a, b).await
    }

    fn purchase(fx: &testutil::Fx, key: &str, n: i32) -> Value {
        json!({"account_id": fx.acc, "kind": "expense", "amount": "512000",
               "occurred_at": "2026-01-31T15:00:00Z", "description": "nevera",
               "category_id": fx.own_cat, "tag_ids": [fx.tag],
               "installments": n, "idempotency_key": key})
    }

    async fn plan_entries(app: &axum::Router, a: &Auth, plan: Uuid) -> Vec<Value> {
        let (s, b) = go(
            app,
            Method::GET,
            "/api/entries?from=2026-01-01&to=2027-01-31",
            a,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let mut v: Vec<Value> = b
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["installment"]["plan_id"] == json!(plan))
            .cloned()
            .collect();
        v.sort_by_key(|e| e["installment"]["no"].as_i64());
        v
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_makes_cuotas_and_a_retry_adds_nothing(pool: PgPool) {
        let (app, fx, o, ..) = setup(pool).await;
        let (s, e) = go(
            &app,
            Method::POST,
            "/api/entries",
            &o,
            Some(purchase(&fx, "k1", 12)),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let plan: Uuid = e["installment"]["plan_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(e["amount"], "-42666.6700");
        assert_eq!(e["installment"]["remaining_after"], "469333.3300");
        let all = plan_entries(&app, &o, plan).await;
        assert_eq!(all.len(), 12);
        let sum: Decimal = all.iter().map(|e| d(e["amount"].as_str().unwrap())).sum();
        assert_eq!(sum, d("-512000"));
        assert_eq!(all[11]["amount"], "-42666.6300");
        assert_eq!(all[11]["installment"]["remaining_after"], "0.0000");
        // 31 Jan, then clamped 28 Feb, then 31 Mar; time and category/tags carry over
        assert_eq!(all[1]["when"], "28/02/26 09:00");
        assert_eq!(all[2]["when"], "31/03/26 09:00");
        assert_eq!(all[2]["description"], "nevera");
        assert_eq!(all[2]["tags"], e["tags"]);
        assert_eq!(all[2]["category"]["id"], json!(fx.own_cat));
        let (s, again) = go(
            &app,
            Method::POST,
            "/api/entries",
            &o,
            Some(purchase(&fx, "k1", 12)),
        )
        .await;
        assert_eq!((s, &again["id"]), (StatusCode::OK, &e["id"]));
        assert_eq!(plan_entries(&app, &o, plan).await.len(), 12);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_refuses_bad_input(pool: PgPool) {
        let (app, fx, o, ..) = setup(pool).await;
        for (n, amount, kind, code) in [
            (1, "100", "expense", "invalid_installments"),
            (61, "100", "expense", "invalid_installments"),
            (2, "0.01", "expense", "installment_too_small"),
            (3, "100", "income", "installments_expense_only"),
        ] {
            let mut b = purchase(&fx, "k", n);
            b["amount"] = json!(amount);
            b["kind"] = json!(kind);
            b["category_id"] = Value::Null;
            b["tag_ids"] = json!([]);
            let (s, e) = go(&app, Method::POST, "/api/entries", &o, Some(b)).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code))
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn convert_keeps_the_entry_and_refuses_what_is_not_an_expense(pool: PgPool) {
        let (app, fx, o, _, v, s) = setup(pool.clone()).await;
        sqlx::query!(
            "UPDATE entry SET idempotency_key = 'bank-1' WHERE id = $1",
            fx.entry
        )
        .execute(&pool)
        .await
        .unwrap();
        let src = sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, since) VALUES ($1, 'a@x.io', '2026-01-01') RETURNING id",
            fx.owner
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, entry_id, booked_at)
             VALUES ($1, $2, 1, now(), 'txn', $3, now())",
            fx.owner,
            src,
            fx.entry
        )
        .execute(&pool)
        .await
        .unwrap();
        let uri = format!("/api/entries/{}/installments", fx.entry);
        let b = json!({"installments": 4, "idempotency_key": "c1", "commission": {"value":"3","percent":true,"upfront":true}});
        assert_eq!(
            go(&app, Method::POST, &uri, &s, Some(b.clone())).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            go(&app, Method::POST, &uri, &v, Some(b.clone())).await.0,
            StatusCode::FORBIDDEN
        );
        let (st, p) = go(&app, Method::POST, &uri, &o, Some(b.clone())).await;
        assert_eq!(st, StatusCode::CREATED, "{p}");
        let es = p["entries"].as_array().unwrap();
        assert_eq!(es.len(), 4);
        let first = es.iter().find(|e| e["installment"]["no"] == 1).unwrap();
        assert_eq!(
            (first["id"].as_str(), first["amount"].as_str()),
            (Some(fx.entry.to_string().as_str()), Some("-280.0000"))
        );
        assert_eq!(first["tags"].as_array().unwrap().len(), 1);
        let key = sqlx::query_scalar!("SELECT idempotency_key FROM entry WHERE id = $1", fx.entry)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(key.as_deref(), Some("bank-1"));
        let linked =
            sqlx::query_scalar!("SELECT entry_id FROM inbound_message WHERE x_gm_msgid = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            linked,
            Some(fx.entry),
            "the bank mail still points at cuota 1"
        );
        let (st, again) = go(&app, Method::POST, &uri, &o, Some(b.clone())).await;
        assert_eq!((st, &again["id"]), (StatusCode::OK, &p["id"]));
        assert_eq!(again["entries"].as_array().unwrap().len(), 4);
        // already in a plan; a different key must not convert it twice
        let b2 = json!({"installments": 4, "idempotency_key": "c2"});
        let (st, e) = go(&app, Method::POST, &uri, &o, Some(b2)).await;
        assert_eq!(
            (st, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("already_installment"))
        );
        // incomes are refused
        let (_, inc) = go(
            &app,
            Method::POST,
            "/api/entries",
            &o,
            Some(json!({"account_id": fx.acc, "kind": "income",
            "amount": "50", "occurred_at": "2026-10-01T15:00:00Z", "idempotency_key": "inc"})),
        )
        .await;
        let uri = format!("/api/entries/{}/installments", inc["id"].as_str().unwrap());
        let (st, e) = go(
            &app,
            Method::POST,
            &uri,
            &o,
            Some(json!({"installments": 2, "idempotency_key": "c3"})),
        )
        .await;
        assert_eq!(
            (st, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("not_installable"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn payoff_replaces_future_cuotas_and_undo_restores_them(pool: PgPool) {
        let (app, fx, o, _, v, s) = setup(pool).await;
        let mut b = purchase(&fx, "k1", 12);
        b["amount"] = json!("12000");
        let (_, e) = go(&app, Method::POST, "/api/entries", &o, Some(b)).await;
        let plan: Uuid = e["installment"]["plan_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let before = plan_entries(&app, &o, plan).await;
        let uri = format!("/api/installment-plans/{plan}/payoff");
        let day = json!({"date": "2026-03-31"});
        assert_eq!(
            go(&app, Method::POST, &uri, &s, Some(day.clone())).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            go(&app, Method::POST, &uri, &v, Some(day.clone())).await.0,
            StatusCode::FORBIDDEN
        );
        let (st, p) = go(&app, Method::POST, &uri, &o, Some(day.clone())).await;
        assert_eq!(st, StatusCode::OK, "{p}");
        assert_eq!(p["paid_off_on"], "2026-03-31");
        let after = plan_entries(&app, &o, plan).await;
        assert_eq!(after.len(), 4);
        let off = &after[0];
        assert_eq!(off["installment"]["no"], 0);
        assert_eq!(
            (off["amount"].as_str(), off["description"].as_str()),
            (Some("-9000.0000"), Some("nevera"))
        );
        assert_eq!(off["when"], "31/03/26 09:00");
        assert_eq!(off["installment"]["paid"], 3);
        // the payoff entry belongs to the plan: it cannot be deleted alone, nor can a cuota
        let one = |e: &Value| format!("/api/entries/{}", e["id"].as_str().unwrap());
        for e in [off, &after[1]] {
            let (st, b) = go(&app, Method::DELETE, &one(e), &o, None).await;
            assert_eq!(
                (st, b["code"].as_str()),
                (StatusCode::CONFLICT, Some("installment_use_plan"))
            );
        }
        assert_eq!(
            go(&app, Method::POST, &uri, &o, Some(day)).await.1["code"],
            "already_paid_off"
        );
        let (st, p) = go(&app, Method::DELETE, &uri, &o, None).await;
        assert_eq!(st, StatusCode::OK, "{p}");
        assert!(p["paid_off_on"].is_null());
        let back = plan_entries(&app, &o, plan).await;
        let key = |v: &Vec<Value>| {
            v.iter()
                .map(|e| {
                    (
                        e["amount"].clone(),
                        e["when"].clone(),
                        e["description"].clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(key(&back), key(&before));
        assert_eq!(
            go(&app, Method::DELETE, &uri, &o, None).await.1["code"],
            "not_paid_off"
        );
        // nothing left to pay once the last cuota is due
        let (st, e) = go(
            &app,
            Method::POST,
            &uri,
            &o,
            Some(json!({"date": "2026-12-31"})),
        )
        .await;
        assert_eq!(
            (st, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("nothing_to_pay_off"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn edit_and_delete_plan(pool: PgPool) {
        let (app, fx, o, _, v, s) = setup(pool).await;
        let (_, e) = go(
            &app,
            Method::POST,
            "/api/entries",
            &o,
            Some(purchase(&fx, "k1", 3)),
        )
        .await;
        let plan: Uuid = e["installment"]["plan_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let uri = format!("/api/installment-plans/{plan}");
        let (st, got) = go(&app, Method::GET, &uri, &v, None).await;
        assert_eq!(
            (st, got["entries"].as_array().map(Vec::len)),
            (StatusCode::OK, Some(3))
        );
        assert_eq!(
            go(&app, Method::GET, &uri, &s, None).await.0,
            StatusCode::NOT_FOUND
        );
        let patch = json!({"description": "lavadora", "category_id": null, "tag_ids": []});
        assert_eq!(
            go(&app, Method::PATCH, &uri, &s, Some(patch.clone()))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            go(&app, Method::PATCH, &uri, &v, Some(patch.clone()))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (st, p) = go(&app, Method::PATCH, &uri, &o, Some(patch)).await;
        assert_eq!(st, StatusCode::OK, "{p}");
        for e in p["entries"].as_array().unwrap() {
            assert_eq!(
                (
                    e["description"].as_str(),
                    e["category"].is_null(),
                    e["tags"].as_array().map(Vec::len)
                ),
                (Some("lavadora"), true, Some(0))
            );
        }
        assert_eq!(
            go(&app, Method::DELETE, &uri, &s, None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            go(&app, Method::DELETE, &uri, &v, None).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            go(&app, Method::DELETE, &uri, &o, None).await.0,
            StatusCode::OK
        );
        assert!(plan_entries(&app, &o, plan).await.is_empty());
        assert_eq!(
            go(&app, Method::DELETE, &uri, &o, None).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_cuotas_category_also_goes_to_later_cuotas_only(pool: PgPool) {
        let (app, fx, o, ..) = setup(pool).await;
        let mut plans = Vec::new();
        for k in ["k1", "k2"] {
            let (_, e) = go(
                &app,
                Method::POST,
                "/api/entries",
                &o,
                Some(purchase(&fx, k, 3)),
            )
            .await;
            plans.push(
                e["installment"]["plan_id"]
                    .as_str()
                    .unwrap()
                    .parse::<Uuid>()
                    .unwrap(),
            );
        }
        let a = plan_entries(&app, &o, plans[0]).await;
        let id = a[1]["id"].as_str().unwrap();
        let (st, b) = go(
            &app,
            Method::PATCH,
            &format!("/api/entries/{id}"),
            &o,
            Some(json!({"category_id": null})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{b}");
        let cats = |v: Vec<Value>| {
            v.iter()
                .map(|e| !e["category"].is_null())
                .collect::<Vec<_>>()
        };
        // past cuota keeps it, this and the next lose it; the other plan is untouched
        assert_eq!(
            cats(plan_entries(&app, &o, plans[0]).await),
            [true, false, false]
        );
        assert_eq!(
            cats(plan_entries(&app, &o, plans[1]).await),
            [true, true, true]
        );
        // an edit that resends the same category (the form always does) leaves later cuotas alone
        let c = plan_entries(&app, &o, plans[1]).await;
        let (c2, c3) = (c[1]["id"].as_str().unwrap(), c[2]["id"].as_str().unwrap());
        let clear = json!({"category_id": null});
        go(
            &app,
            Method::PATCH,
            &format!("/api/entries/{c3}"),
            &o,
            Some(clear),
        )
        .await;
        let same = json!({"description": "otra", "category_id": fx.own_cat});
        let (st, _) = go(
            &app,
            Method::PATCH,
            &format!("/api/entries/{c2}"),
            &o,
            Some(same),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            cats(plan_entries(&app, &o, plans[1]).await),
            [true, true, false]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn token_scopes_gate_installments(pool: PgPool) {
        let (app, fx, o, ..) = setup(pool).await;
        let Auth::Cookie(c) = &o else { unreachable!() };
        let tok = |scopes: &'static [&'static str]| {
            let (app, c) = (app.clone(), c.clone());
            async move { Auth::Bearer(testutil::token(app, &c, scopes).await) }
        };
        let w = tok(&["entries:write"]).await;
        let (st, e) = go(
            &app,
            Method::POST,
            "/api/entries",
            &w,
            Some(purchase(&fx, "t1", 3)),
        )
        .await;
        assert_eq!(
            (st, e["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("budgets_scope_required"))
        );
        let wb = tok(&["entries:write", "budgets:write"]).await;
        let (st, e) = go(
            &app,
            Method::POST,
            "/api/entries",
            &wb,
            Some(purchase(&fx, "t1", 3)),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{e}");
        let plan = e["installment"]["plan_id"].as_str().unwrap();
        let uri = format!("/api/installment-plans/{plan}");
        // payoff needs `delete` on top; deleting the plan too (DELETE route)
        let (st, _) = go(
            &app,
            Method::POST,
            &format!("{uri}/payoff"),
            &wb,
            Some(json!({"date": "2026-01-31"})),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
        assert_eq!(
            go(&app, Method::DELETE, &uri, &wb, None).await.0,
            StatusCode::FORBIDDEN
        );
        // plan deletion needs budgets:write like creation does, not just delete
        let ed = tok(&["entries:write", "delete"]).await;
        assert_eq!(
            go(&app, Method::DELETE, &uri, &ed, None).await.0,
            StatusCode::FORBIDDEN
        );
        let all = tok(&["entries:write", "budgets:write", "delete"]).await;
        let (st, p) = go(
            &app,
            Method::POST,
            &format!("{uri}/payoff"),
            &all,
            Some(json!({"date": "2026-01-31"})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{p}");
        // convert needs budgets:write as well
        let cu = format!("/api/entries/{}/installments", fx.entry);
        let body = json!({"installments": 2, "idempotency_key": "cv"});
        assert_eq!(
            go(&app, Method::POST, &cu, &w, Some(body.clone())).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            go(&app, Method::POST, &cu, &wb, Some(body)).await.0,
            StatusCode::CREATED
        );
        assert_eq!(
            go(&app, Method::DELETE, &uri, &all, None).await.0,
            StatusCode::OK
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn plan_rls_holds_in_raw_sql(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let ins = |who: Uuid| {
            let st = st.clone();
            async move {
                let mut tx = crate::db::as_user(&st.pool, who).await.unwrap();
                let r = sqlx::query!(
                    "INSERT INTO installment_plan (account_id, total, currency, n, first_date, created_by)
                     VALUES ($1, 100, 'CRC', 2, '2026-01-01', $2)",
                    fx.acc,
                    who
                )
                .execute(&mut *tx)
                .await;
                (
                    r.map_err(|e| {
                        e.as_database_error()
                            .and_then(|d| d.code())
                            .map(|c| c.into_owned())
                    }),
                    tx,
                )
            }
        };
        let (r, tx) = ins(fx.owner).await;
        r.unwrap();
        tx.commit().await.unwrap();
        for who in [fx.viewer, fx.stranger] {
            assert_eq!(ins(who).await.0.unwrap_err().as_deref(), Some("42501"));
        }
        for (who, sees, can_edit) in [
            (fx.owner, 1, true),
            (fx.editor, 1, true),
            (fx.viewer, 1, false),
            (fx.stranger, 0, false),
        ] {
            let mut tx = crate::db::as_user(&st.pool, who).await.unwrap();
            let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM installment_plan"#)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(n, sees, "{who} read");
            let hit = sqlx::query!("UPDATE installment_plan SET paid_off_on = '2026-02-01'")
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected();
            assert_eq!(hit == 1, can_edit, "{who} write");
            let gone = sqlx::query!("DELETE FROM installment_plan")
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected();
            assert_eq!(gone == 1, can_edit, "{who} delete");
            tx.rollback().await.unwrap();
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn convert_refuses_a_recurring_occurrence(pool: PgPool) {
        let (app, fx, o, ..) = setup(pool.clone()).await;
        let (s, r) = go(
            &app,
            Method::POST,
            "/api/rules",
            &o,
            Some(json!({"account_id": fx.acc, "kind": "expense",
            "amount": "1000", "freq": "monthly", "anchor": "2026-10-15"})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let rule: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        sqlx::query!(
            "UPDATE entry SET rule_id = $2, occurrence_date = '2026-10-15' WHERE id = $1",
            fx.entry,
            rule
        )
        .execute(&pool)
        .await
        .unwrap();
        let uri = format!("/api/entries/{}/installments", fx.entry);
        let (st, e) = go(
            &app,
            Method::POST,
            &uri,
            &o,
            Some(json!({"installments": 4, "idempotency_key": "r1"})),
        )
        .await;
        assert_eq!(
            (st, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("not_installable"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_editor_can_convert_pay_off_and_undo(pool: PgPool) {
        let (app, fx, _, ed, ..) = setup(pool).await;
        let uri = format!("/api/entries/{}/installments", fx.entry);
        let (st, p) = go(
            &app,
            Method::POST,
            &uri,
            &ed,
            Some(json!({"installments": 4, "idempotency_key": "e1"})),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{p}");
        let plan = p["id"].as_str().unwrap();
        let off = format!("/api/installment-plans/{plan}/payoff");
        let (st, p) = go(
            &app,
            Method::POST,
            &off,
            &ed,
            Some(json!({"date": "2026-11-15"})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{p}");
        assert_eq!(
            go(&app, Method::DELETE, &off, &ed, None).await.0,
            StatusCode::OK
        );
    }
}
