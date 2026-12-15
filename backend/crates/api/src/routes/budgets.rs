//! Budgets: one per expense category, per financial month (see `period`), private to the owner (RLS). "Spent" is
//! `summary::count` over the budget's category and accounts, so it equals Resumen/Gastos.

use crate::{
    AppState,
    budgets::{Level, MonthState, chain, counted, spent_by_day},
    db::{as_user, as_user_snapshot},
    error::{ApiJson, ApiPath, ApiQuery, AppError},
    money,
    period::{label_of, period_bounds, period_start},
    routes::entries::EntryOut,
    session::{AuthUser, PlanUser, SessionUser},
    sharing::{self, Filter, ViewEntry},
    state::{local_date, local_midnight},
};
use axum::{Json, extract::State, http::StatusCode};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct MonthQuery {
    /// `YYYY-MM`: the financial period starting in that month; the current period when absent.
    month: Option<String>,
    /// Include planned expenses in period spending.
    include_planned: Option<bool>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CarryQuery {
    /// `YYYY-MM`.
    month: String,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HintQuery {
    category: Uuid,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct CategoryRef {
    pub id: Uuid,
    pub name: String,
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    Warn,
    Over,
}

/// Money fields are 2-decimal strings in the viewer's main currency.
#[derive(Serialize, utoipa::ToSchema)]
pub struct BudgetOut {
    pub id: Uuid,
    pub name: String,
    pub category: CategoryRef,
    /// Local dates `YYYY-MM-DD` of the financial period shown; `to` is exclusive.
    pub from: String,
    pub to: String,
    /// Carried in from earlier months (signed).
    pub carry: String,
    pub limit: String,
    /// `limit + carry`.
    pub available: String,
    pub spent: String,
    /// `available - spent`, negative when overspent.
    pub left: String,
    /// Whole percent of `available` spent.
    pub percent: i64,
    pub status: Status,
    /// Expenses counted in `spent` this month (`GET /budgets/{id}/expenses`).
    pub expense_count: usize,
}

/// All of the month's budgets added up, in the viewer's main currency.
#[derive(Serialize, utoipa::ToSchema)]
pub struct BudgetTotalOut {
    pub spent: String,
    pub available: String,
    /// `available - spent`, negative when overspent.
    pub left: String,
    pub percent: i64,
    pub status: Status,
    pub budget_count: usize,
    pub over_count: usize,
    /// The rates behind the foreign-currency expenses counted this month; empty without any. Each
    /// expense converts at its own date's rate, so this is the newest one per currency and source.
    pub rates: Vec<BudgetRateOut>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct BudgetRateOut {
    pub currency: String,
    /// Colones per unit of `currency`, as applied.
    pub rate: String,
    /// `bccr`, `json`, `hacienda` or `manual` (the rate table's, or typed on the entry).
    pub source: String,
    /// `dd/MM/yy`: the rate's day, or the entry's for a rate typed on it.
    pub date: String,
}

async fn rates_used(
    tx: &mut sqlx::PgConnection,
    tz: &str,
    expenses: impl Iterator<Item = &ViewEntry>,
) -> Result<Vec<BudgetRateOut>, AppError> {
    let mut newest: BTreeMap<(&str, bool), &ViewEntry> = BTreeMap::new();
    for e in expenses.filter(|e| e.currency != e.main_currency) {
        let base = if e.currency == "CRC" {
            &e.main_currency
        } else {
            &e.currency
        };
        let seen = newest.entry((base, e.fx_override.is_some())).or_insert(e);
        if seen.occurred_at < e.occurred_at {
            *seen = e;
        }
    }
    // A `manual` table rate and one typed on an entry are the same source to the reader: one row.
    let mut out: BTreeMap<(&str, String), (OffsetDateTime, BudgetRateOut)> = BTreeMap::new();
    for ((base, _), e) in newest {
        let (rate, source, day) = match e.fx_override {
            Some(rate) => (
                rate,
                "manual".to_string(),
                crate::tz::local_date(e.occurred_at, &zone(tz)),
            ),
            None => {
                let on = sharing::cr_date(e.occurred_at);
                let rates = sharing::load_rates_for(tx, on, on, &[base]).await?;
                let Some((day, hi, lo)) = sharing::rate_at(&rates, base, on) else {
                    continue;
                };
                let source = sqlx::query_scalar!(
                    "SELECT source FROM fx_rate WHERE base = $1 AND quote = 'CRC' AND day = $2",
                    base,
                    day
                )
                .fetch_one(&mut *tx)
                .await?;
                (if e.currency == "CRC" { lo } else { hi }, source, day)
            }
        };
        let row = BudgetRateOut {
            currency: base.to_string(),
            rate: money::fmt(rate),
            source: source.clone(),
            date: crate::dates::fmt_dmy(day),
        };
        let key = (base, source);
        if out.get(&key).is_none_or(|(at, _)| *at < e.occurred_at) {
            out.insert(key, (e.occurred_at, row));
        }
    }
    Ok(out.into_values().map(|(_, row)| row).collect())
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct BudgetMonthOut {
    /// `YYYY-MM`.
    pub month: String,
    pub limit: String,
    pub carry: String,
    pub available: String,
    pub spent: String,
    pub left: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct BudgetDayOut {
    pub date: String,
    pub spent: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct BudgetDetail {
    #[serde(flatten)]
    pub budget: BudgetOut,
    /// Whether the leftover carries over to the next month.
    pub carry_on: bool,
    /// None = all accounts.
    pub account_ids: Option<Vec<Uuid>>,
    /// `YYYY-MM`.
    pub start_month: String,
    /// Days of the month with spending.
    pub days: Vec<BudgetDayOut>,
    /// The 12 months ending at the shown month.
    pub history: Vec<BudgetMonthOut>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct HintOut {
    pub median: String,
    pub mean: String,
    /// How many complete months were averaged.
    pub months: i64,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct Created {
    pub id: Uuid,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetIn {
    pub name: String,
    pub category_id: Uuid,
    /// Monthly limit, 0 or more.
    pub limit: String,
    #[serde(default)]
    pub carry: bool,
    /// None = all accounts.
    pub account_ids: Option<Vec<Uuid>>,
    /// `YYYY-MM`; the current month when absent.
    pub start_month: Option<String>,
    /// A retry with the same key returns the budget already written.
    pub idempotency_key: Option<String>,
}

/// Absent field = unchanged; `account_ids: null` = all accounts.
#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BudgetPatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    category_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    account_ids: Option<Option<Vec<Uuid>>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    carry: Option<Option<bool>>,
    /// New limit from the current month on; earlier months keep theirs.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    limit: Option<Option<String>>,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CarryIn {
    /// Replaces the computed carry of that month; null removes the override.
    pub amount: Option<String>,
}

fn parse_month(s: &str) -> Result<Date, AppError> {
    crate::dates::try_parse_iso(&format!("{s}-01"))
        .ok()
        .filter(|d| crate::dates::fmt_ym(*d) == s && (2000..=2100).contains(&d.year()))
        .ok_or(AppError::Validation("invalid_date"))
}

/// Label of the financial period holding today.
fn this_month(now: OffsetDateTime, tz: &str, start_day: u32) -> Date {
    label_of(local_date(now, tz), start_day)
}

fn ym(d: Date) -> String {
    crate::dates::fmt_ym(d)
}

fn zone(tz: &str) -> crate::tz::Tz {
    crate::tz::Tz::parse_or_utc(tz)
}

fn plus_months(d: Date, n: i32) -> Result<Date, AppError> {
    crate::tz::add_months(d, n).ok_or(AppError::Validation("invalid_date"))
}

fn limit_amount(s: &str) -> Result<Decimal, AppError> {
    let d = money::parse_signed(s)?;
    if d.is_sign_negative() {
        return Err(AppError::Validation("invalid_amount"));
    }
    Ok(d)
}

pub(crate) struct Budget {
    pub id: Uuid,
    pub name: String,
    pub category_id: Uuid,
    pub category_name: String,
    pub account_ids: Option<Vec<Uuid>>,
    pub carry_on: bool,
    pub start: Date,
}

pub(crate) async fn load(
    tx: &mut sqlx::PgConnection,
    id: Option<Uuid>,
) -> Result<Vec<Budget>, AppError> {
    Ok(sqlx::query!(
        "SELECT b.id, b.name, b.category_id, c.name AS category_name, b.account_ids, b.carry,
                b.start_month
         FROM budget b JOIN category c ON c.id = b.category_id
         WHERE $1::uuid IS NULL OR b.id = $1 ORDER BY b.created_at, b.id",
        id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| Budget {
        id: r.id,
        name: r.name,
        category_id: r.category_id,
        category_name: r.category_name,
        account_ids: r.account_ids,
        carry_on: r.carry,
        start: r.start_month,
    })
    .collect())
}

pub(crate) struct Computed {
    /// From the first month needed to `until`; empty when the budget starts after `until`.
    pub states: Vec<MonthState>,
    pub days: Vec<(Date, Decimal)>,
    /// The entries counted in the last month, oldest first.
    pub expenses: Vec<ViewEntry>,
}

/// One row of `budget_limit`: everything in force from `from` on.
struct Version {
    from: Date,
    limit: Decimal,
    carry: bool,
    category_id: Uuid,
    account_ids: Option<Vec<Uuid>>,
}

/// Month states of each budget up to `until` (a first of month). Without carry-over a month does
/// not depend on earlier ones, so the chain starts at `since` instead of the budget's start.
pub(crate) async fn compute(
    tx: &mut sqlx::PgConnection,
    tz: &str,
    start_day: u32,
    now: OffsetDateTime,
    bs: &[Budget],
    months: std::ops::RangeInclusive<Date>,
    include_planned: bool,
) -> Result<Vec<Computed>, AppError> {
    let (since, until) = months.into_inner();
    let ids: Vec<Uuid> = bs.iter().map(|b| b.id).collect();
    let rows = sqlx::query!(
        "SELECT budget_id, from_month, amount, carry, category_id, account_ids
         FROM budget_limit WHERE budget_id = ANY($1) ORDER BY from_month",
        &ids
    )
    .fetch_all(&mut *tx)
    .await?;
    let versions: Vec<Vec<Version>> = bs
        .iter()
        .map(|b| {
            rows.iter()
                .filter(|r| r.budget_id == b.id)
                .map(|r| Version {
                    from: r.from_month,
                    limit: r.amount,
                    carry: r.carry,
                    category_id: r.category_id,
                    account_ids: r.account_ids.clone(),
                })
                .collect()
        })
        .collect();
    let starts: Vec<Date> = bs
        .iter()
        .zip(&versions)
        .map(|(b, v)| {
            if v.iter().any(|v| v.carry) {
                b.start
            } else {
                b.start.max(since)
            }
        })
        .collect();
    let Some(first) = starts.iter().filter(|s| **s <= until).min().copied() else {
        return Ok(bs
            .iter()
            .map(|_| Computed {
                states: vec![],
                days: vec![],
                expenses: vec![],
            })
            .collect());
    };
    let (from, to) = (
        local_midnight(period_start(first, start_day), tz),
        local_midnight(period_start(plus_months(until, 1)?, start_day), tz),
    );
    let (Some(from), Some(to)) = (from, to) else {
        return Err(AppError::Validation("invalid_date"));
    };
    let entries = super::planned_entries::load(
        tx,
        &Filter {
            from: Some(from),
            to: Some(to),
            ..Filter::default()
        },
        now,
        Some(include_planned),
    )
    .await?;
    let overrides = sqlx::query!(
        "SELECT budget_id, month, amount FROM budget_carry_override WHERE budget_id = ANY($1)",
        &ids
    )
    .fetch_all(&mut *tx)
    .await?;
    let zone = zone(tz);
    Ok(bs
        .iter()
        .zip(starts)
        .zip(&versions)
        .map(|((b, start), vs)| {
            // each version counts the days from its month until the next version's
            let mut days = Vec::new();
            let mut expenses = Vec::new();
            for (i, v) in vs.iter().enumerate() {
                let end = vs.get(i + 1).map(|n| n.from);
                let mut by_day: BTreeMap<Date, Decimal> = BTreeMap::new();
                for (e, day, amount) in counted(
                    &entries,
                    v.category_id,
                    v.account_ids.as_deref(),
                    &zone,
                    now,
                    include_planned,
                ) {
                    let l = label_of(day, start_day);
                    if l < v.from || end.is_some_and(|n| l >= n) {
                        continue;
                    }
                    *by_day.entry(day).or_default() += amount;
                    if l == until {
                        expenses.push(e.clone());
                    }
                }
                days.extend(by_day);
            }
            let l: Vec<_> = vs.iter().map(|v| (v.from, v.limit)).collect();
            let c: Vec<_> = vs.iter().map(|v| (v.from, v.carry)).collect();
            let o: Vec<_> = overrides
                .iter()
                .filter(|r| r.budget_id == b.id)
                .map(|r| (r.month, r.amount))
                .collect();
            let states = chain(&l, &o, &days, &c, start, until, start_day);
            Computed {
                states,
                days,
                expenses,
            }
        })
        .collect())
}

fn status(s: &MonthState) -> Status {
    match s.level() {
        Level::Ok => Status::Ok,
        Level::Warn => Status::Warn,
        Level::Over => Status::Over,
    }
}

fn out(b: &Budget, s: &MonthState, expense_count: usize, start_day: u32) -> BudgetOut {
    let (from, to) = period_bounds(s.month.year(), s.month.month() as u32, start_day)
        .unwrap_or((s.month, s.month));
    BudgetOut {
        from: from.to_string(),
        to: to.to_string(),
        id: b.id,
        name: b.name.clone(),
        category: CategoryRef {
            id: b.category_id,
            name: b.category_name.clone(),
        },
        carry: money::fmt2(s.carry),
        limit: money::fmt2(s.limit),
        available: money::fmt2(s.available),
        spent: money::fmt2(s.spent),
        left: money::fmt2(s.left),
        percent: s.percent(),
        status: status(s),
        expense_count,
    }
}

fn month_out(s: &MonthState) -> BudgetMonthOut {
    BudgetMonthOut {
        month: ym(s.month),
        limit: money::fmt2(s.limit),
        carry: money::fmt2(s.carry),
        available: money::fmt2(s.available),
        spent: money::fmt2(s.spent),
        left: money::fmt2(s.left),
    }
}

fn month_of(q: &MonthQuery, u: &AuthUser, now: OffsetDateTime) -> Result<Date, AppError> {
    match q.month.as_deref() {
        Some(m) => parse_month(m),
        None => Ok(this_month(now, &u.timezone, u.month_start_day)),
    }
}

/// The budgets (one, or all started by that month) with their math for the queried month.
async fn month_budgets(
    st: &AppState,
    u: &AuthUser,
    id: Option<Uuid>,
    q: &MonthQuery,
) -> Result<Vec<(Budget, Computed)>, AppError> {
    let now = OffsetDateTime::now_utc();
    let month = month_of(q, u, now)?;
    let mut tx = as_user_snapshot(&st.pool, u.id).await?;
    let bs = load(&mut tx, id).await?;
    if id.is_some() && bs.is_empty() {
        return Err(AppError::NotFound);
    }
    let comp = compute(
        &mut tx,
        &u.timezone,
        u.month_start_day,
        now,
        &bs,
        month..=month,
        q.include_planned.unwrap_or(false),
    )
    .await?;
    tx.commit().await?;
    Ok(bs.into_iter().zip(comp).collect())
}

/// `GET /api/budgets?month=YYYY-MM`: the budgets that have started by that month.
#[utoipa::path(get, path = "/budgets", params(MonthQuery), responses((status = 200, body = Vec<BudgetOut>)))]
pub async fn list(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<MonthQuery>,
) -> Result<Json<Vec<BudgetOut>>, AppError> {
    Ok(Json(
        month_budgets(&st, &u, None, &q)
            .await?
            .iter()
            .filter_map(|(b, c)| {
                Some(out(
                    b,
                    c.states.last()?,
                    c.expenses.len(),
                    u.month_start_day,
                ))
            })
            .collect(),
    ))
}

/// `GET /api/budgets/total?month=`: spent against available over the budgets the list shows.
#[utoipa::path(get, path = "/budgets/total", params(MonthQuery), responses((status = 200, body = BudgetTotalOut)))]
pub async fn total(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<MonthQuery>,
) -> Result<Json<BudgetTotalOut>, AppError> {
    let all = month_budgets(&st, &u, None, &q).await?;
    let states: Vec<&MonthState> = all.iter().filter_map(|(_, c)| c.states.last()).collect();
    let sum = |f: fn(&MonthState) -> Decimal| states.iter().map(|s| f(s)).sum::<Decimal>();
    let t = MonthState {
        month: month_of(&q, &u, OffsetDateTime::now_utc())?,
        limit: sum(|s| s.limit),
        carry: sum(|s| s.carry),
        available: sum(|s| s.available),
        spent: sum(|s| s.spent),
        left: sum(|s| s.left),
    };
    let mut tx = as_user(&st.pool, u.id).await?;
    let expenses = all.iter().flat_map(|(_, c)| &c.expenses);
    let rates = rates_used(&mut tx, &u.timezone, expenses).await?;
    tx.commit().await?;
    Ok(Json(BudgetTotalOut {
        rates,
        spent: money::fmt2(t.spent),
        available: money::fmt2(t.available),
        left: money::fmt2(t.left),
        percent: t.percent(),
        status: status(&t),
        budget_count: states.len(),
        over_count: states.iter().filter(|s| s.level() == Level::Over).count(),
    }))
}

/// `GET /api/budgets/{id}/expenses?month=`: the entries counted in that month's `spent`, newest first.
#[utoipa::path(get, path = "/budgets/{id}/expenses", params(("id" = Uuid, Path), MonthQuery), responses((status = 200, body = Vec<EntryOut>)))]
pub async fn expenses(
    State(st): State<AppState>,
    u: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiQuery(q): ApiQuery<MonthQuery>,
) -> Result<Json<Vec<EntryOut>>, AppError> {
    let now = OffsetDateTime::now_utc();
    let (_, c) = month_budgets(&st, &u, Some(id), &q)
        .await?
        .pop()
        .ok_or(AppError::NotFound)?;
    Ok(Json(
        c.expenses
            .into_iter()
            .rev()
            .map(|e| EntryOut::new(e, &u.timezone, now))
            .collect(),
    ))
}

/// `GET /api/budgets/{id}?month=`: the month plus its days and 12 months of history.
#[utoipa::path(get, path = "/budgets/{id}", params(("id" = Uuid, Path), MonthQuery), responses((status = 200, body = BudgetDetail)))]
pub async fn get_one(
    State(st): State<AppState>,
    u: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiQuery(q): ApiQuery<MonthQuery>,
) -> Result<Json<BudgetDetail>, AppError> {
    let now = OffsetDateTime::now_utc();
    let month = match q.month.as_deref() {
        Some(m) => parse_month(m)?,
        None => this_month(now, &u.timezone, u.month_start_day),
    };
    let mut tx = as_user_snapshot(&st.pool, u.id).await?;
    let bs = load(&mut tx, Some(id)).await?;
    let b = bs.first().ok_or(AppError::NotFound)?;
    let c = compute(
        &mut tx,
        &u.timezone,
        u.month_start_day,
        now,
        &bs,
        plus_months(month, -11)?..=month,
        q.include_planned.unwrap_or(false),
    )
    .await?
    .pop()
    .ok_or(AppError::Internal)?;
    tx.commit().await?;
    let s = c
        .states
        .last()
        .ok_or(AppError::Validation("before_start_month"))?;
    Ok(Json(BudgetDetail {
        budget: out(b, s, c.expenses.len(), u.month_start_day),
        carry_on: b.carry_on,
        account_ids: b.account_ids.clone(),
        start_month: ym(b.start),
        days: c
            .days
            .iter()
            .filter(|(d, _)| label_of(*d, u.month_start_day) == month)
            .map(|(d, a)| BudgetDayOut {
                date: d.to_string(),
                spent: money::fmt2(*a),
            })
            .collect(),
        history: c
            .states
            .iter()
            .rev()
            .take(12)
            .rev()
            .map(month_out)
            .collect(),
    }))
}

/// The category must be the caller's own expense category, the accounts visible to them.
async fn check_refs(
    tx: &mut sqlx::PgConnection,
    category: Option<Uuid>,
    accounts: Option<&[Uuid]>,
) -> Result<(), AppError> {
    if let Some(c) = category
        && sqlx::query_scalar!(
            "SELECT 1 FROM category WHERE id = $1 AND owner_id = pw_uid() AND kind = 'expense'",
            c
        )
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
    {
        return Err(AppError::Validation("invalid_category"));
    }
    if let Some(a) = accounts {
        if a.is_empty() {
            return Err(AppError::Validation("invalid_account"));
        }
        let mut distinct = a.to_vec();
        distinct.sort();
        distinct.dedup();
        let seen = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM account WHERE id = ANY($1)"#,
            &distinct
        )
        .fetch_one(&mut *tx)
        .await?;
        if seen != distinct.len() as i64 {
            return Err(AppError::Validation("invalid_account"));
        }
    }
    Ok(())
}

fn check_name(n: &str) -> Result<String, AppError> {
    let n = n.trim();
    if n.is_empty() || n.chars().count() > 100 {
        return Err(AppError::Validation("invalid_name"));
    }
    Ok(n.to_string())
}

/// `POST /api/budgets`
#[utoipa::path(post, path = "/budgets", request_body = BudgetIn, responses((status = 201, body = Created)))]
pub async fn create(
    State(st): State<AppState>,
    PlanUser(u): PlanUser,
    ApiJson(b): ApiJson<BudgetIn>,
) -> Result<(StatusCode, Json<Created>), AppError> {
    let name = check_name(&b.name)?;
    let limit = limit_amount(&b.limit)?;
    let start = match b.start_month.as_deref() {
        Some(m) => parse_month(m)?,
        None => this_month(OffsetDateTime::now_utc(), &u.timezone, u.month_start_day),
    };
    let mut tx = as_user(&st.pool, u.id).await?;
    // shortcut: check-then-insert; two simultaneous retries answer 409 for the loser (clients retry), upgrade to ON CONFLICT if it shows.
    if let Some(k) = &b.idempotency_key {
        super::entries::check_key(k)?;
        let id = sqlx::query_scalar!(
            "SELECT id FROM budget WHERE owner_id = pw_uid() AND idempotency_key = $1",
            k
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(id) = id {
            return Ok((StatusCode::OK, Json(Created { id })));
        }
    }
    check_refs(&mut tx, Some(b.category_id), b.account_ids.as_deref()).await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO budget (owner_id, name, category_id, account_ids, carry, start_month, idempotency_key)
         VALUES (pw_uid(), $1, $2, $3, $4, $5, $6) RETURNING id",
        name,
        b.category_id,
        b.account_ids.as_deref(),
        b.carry,
        start,
        b.idempotency_key
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id, account_ids)
         VALUES ($1, $2, $3, $4, $5, $6)",
        id,
        start,
        limit,
        b.carry,
        b.category_id,
        b.account_ids.as_deref()
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Created { id })))
}

/// `PATCH /api/budgets/{id}`: limit, category, accounts and the carry switch take effect with the
/// current month; earlier months keep their own version.
#[utoipa::path(patch, path = "/budgets/{id}", params(("id" = Uuid, Path)), request_body = BudgetPatch, responses((status = 200, body = super::OkOut)))]
pub async fn update(
    State(st): State<AppState>,
    PlanUser(u): PlanUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(p): ApiJson<BudgetPatch>,
) -> Result<Json<super::OkOut>, AppError> {
    use crate::util::present;
    let name = present(p.name)?.as_deref().map(check_name).transpose()?;
    let limit = present(p.limit)?.as_deref().map(limit_amount).transpose()?;
    let (category, carry) = (present(p.category_id)?, present(p.carry)?);
    let mut tx = as_user(&st.pool, u.id).await?;
    let start = sqlx::query_scalar!("SELECT start_month FROM budget WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    check_refs(
        &mut tx,
        category,
        p.account_ids.as_ref().and_then(|a| a.as_deref()),
    )
    .await?;
    sqlx::query!(
        "UPDATE budget SET name = COALESCE($2, name), category_id = COALESCE($3, category_id),
                account_ids = CASE WHEN $4 THEN $5 ELSE account_ids END, carry = COALESCE($6, carry)
         WHERE id = $1",
        id,
        name,
        category,
        p.account_ids.is_some(),
        p.account_ids.as_ref().and_then(|a| a.as_deref()),
        carry
    )
    .execute(&mut *tx)
    .await?;
    if limit.is_some() || category.is_some() || carry.is_some() || p.account_ids.is_some() {
        // everything else stays as it was in the version in force this month
        let from = this_month(OffsetDateTime::now_utc(), &u.timezone, u.month_start_day).max(start);
        let cur = sqlx::query!(
            "SELECT amount, carry, category_id, account_ids FROM budget_limit
             WHERE budget_id = $1 AND from_month <= $2 ORDER BY from_month DESC LIMIT 1",
            id,
            from
        )
        .fetch_one(&mut *tx)
        .await?;
        let accounts = match &p.account_ids {
            Some(a) => a.as_deref(),
            None => cur.account_ids.as_deref(),
        };
        sqlx::query!(
            "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id, account_ids)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (budget_id, from_month) DO UPDATE SET amount = EXCLUDED.amount,
                carry = EXCLUDED.carry, category_id = EXCLUDED.category_id,
                account_ids = EXCLUDED.account_ids",
            id,
            from,
            limit.unwrap_or(cur.amount),
            carry.unwrap_or(cur.carry),
            category.unwrap_or(cur.category_id),
            accounts
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(super::ok())
}

/// `DELETE /api/budgets/{id}`
#[utoipa::path(delete, path = "/budgets/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete(
    State(st): State<AppState>,
    PlanUser(u): PlanUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!("DELETE FROM budget WHERE id = $1", id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    tx.commit().await?;
    Ok(super::ok())
}

/// `PUT /api/budgets/{id}/carry?month=YYYY-MM`: sets (or with `amount: null` removes) the carry
/// of that month by hand.
#[utoipa::path(put, path = "/budgets/{id}/carry", params(("id" = Uuid, Path), CarryQuery), request_body = CarryIn, responses((status = 200, body = super::OkOut)))]
pub async fn put_carry(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiQuery(q): ApiQuery<CarryQuery>,
    ApiJson(c): ApiJson<CarryIn>,
) -> Result<Json<super::OkOut>, AppError> {
    let month = parse_month(&q.month)?;
    let amount = c.amount.as_deref().map(money::parse_signed).transpose()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query_scalar!("SELECT id FROM budget WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    match amount {
        Some(a) => {
            sqlx::query!(
                "INSERT INTO budget_carry_override (budget_id, month, amount) VALUES ($1, $2, $3)
                 ON CONFLICT (budget_id, month) DO UPDATE SET amount = EXCLUDED.amount",
                id,
                month,
                a
            )
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query!(
                "DELETE FROM budget_carry_override WHERE budget_id = $1 AND month = $2",
                id,
                month
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(super::ok())
}

const HINT_MONTHS: i32 = 6;

/// `GET /api/budgets/hint?category=<id>`: median and mean monthly spending of the category over
/// the last 6 complete months (zeros included), for the budget form.
#[utoipa::path(get, path = "/budgets/hint", params(HintQuery), responses((status = 200, body = HintOut)))]
pub async fn hint(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<HintQuery>,
) -> Result<Json<HintOut>, AppError> {
    let now = OffsetDateTime::now_utc();
    let cur = this_month(now, &u.timezone, u.month_start_day);
    let first = plus_months(cur, -HINT_MONTHS)?;
    let (Some(from), Some(to)) = (
        local_midnight(period_start(first, u.month_start_day), &u.timezone),
        local_midnight(period_start(cur, u.month_start_day), &u.timezone),
    ) else {
        return Err(AppError::Validation("invalid_date"));
    };
    let mut tx = as_user(&st.pool, u.id).await?;
    let entries = sharing::entries_where(
        &mut tx,
        &Filter {
            from: Some(from),
            to: Some(to),
            ..Filter::default()
        },
    )
    .await?;
    tx.commit().await?;
    let days = spent_by_day(&entries, q.category, None, &zone(&u.timezone), now, false);
    let mut sums = Vec::new();
    for i in 0..HINT_MONTHS {
        let m = plus_months(first, i)?;
        sums.push(
            days.iter()
                .filter(|(d, _)| label_of(*d, u.month_start_day) == m)
                .map(|(_, a)| *a)
                .sum::<Decimal>(),
        );
    }
    let mean = sums.iter().sum::<Decimal>() / Decimal::from(HINT_MONTHS);
    sums.sort();
    let mid = HINT_MONTHS as usize / 2;
    let median = (sums[mid - 1] + sums[mid]) / Decimal::from(2);
    Ok(Json(HintOut {
        median: money::fmt2(median),
        mean: money::fmt2(mean),
        months: HINT_MONTHS.into(),
    }))
}

#[cfg(test)]
mod tests {
    use crate::testutil::{self, Auth, Fx};
    use axum::http::{Method, StatusCode};
    use time::OffsetDateTime;

    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    async fn call(
        app: &axum::Router,
        a: &Auth,
        m: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        testutil::call_as(app.clone(), m, uri, a, body).await
    }

    async fn ok(app: &axum::Router, a: &Auth, m: Method, uri: &str, body: Option<Value>) -> Value {
        let (s, b) = call(app, a, m, uri, body).await;
        assert!(s.is_success(), "{uri}: {s} {b}");
        b
    }

    async fn setup(pool: PgPool) -> (axum::Router, Fx, Auth) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = Auth::Cookie(testutil::login(app.clone(), "owner@x.io", testutil::PW).await);
        (app, fx, o)
    }

    async fn budget(app: &axum::Router, o: &Auth, cat: Value, start: &str, carry: bool) -> String {
        let b = ok(
            app,
            o,
            Method::POST,
            "/api/budgets",
            Some(
                json!({"name": "Comida", "category_id": cat, "limit": "2000", "carry": carry,
                        "start_month": start}),
            ),
        )
        .await;
        b["id"].as_str().unwrap().to_string()
    }

    async fn spend(
        app: &axum::Router,
        o: &Auth,
        fx: &Fx,
        cat: Value,
        amount: &str,
        at: &str,
        key: &str,
    ) {
        ok(
            app,
            o,
            Method::POST,
            "/api/entries",
            Some(json!({"account_id": fx.acc, "kind": "expense", "amount": amount, "category_id": cat,
                        "occurred_at": at, "idempotency_key": key})),
        )
        .await;
    }

    async fn month(app: &axum::Router, o: &Auth, id: &str, m: &str) -> Value {
        ok(
            app,
            o,
            Method::GET,
            &format!("/api/budgets/{id}?month={m}"),
            None,
        )
        .await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn spent_equals_gastos_category(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        spend(
            &app,
            &o,
            &fx,
            json!(fx.own_cat),
            "500",
            "2026-10-20T12:00:00-06:00",
            "a",
        )
        .await;
        let id = budget(&app, &o, json!(fx.own_cat), "2026-09", true).await;
        let list = ok(&app, &o, Method::GET, "/api/budgets?month=2026-10", None).await;
        let sum = ok(&app, &o, Method::GET, "/api/summary?month=2026-10", None).await;
        let gastos = sum["categories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "Comida" && c["kind"] == "expense")
            .unwrap()["sum"]
            .clone();
        assert_eq!(gastos, "1500.00");
        assert_eq!(list[0]["spent"], gastos);
        assert_eq!(list[0]["id"], id.as_str());
        assert_eq!(list[0]["category"]["name"], "Comida");
        // limit 2000, September unspent: 2000 carries in, 4000 available, 1500 spent
        assert_eq!(list[0]["carry"], "2000.00");
        assert_eq!(list[0]["available"], "4000.00");
        assert_eq!(list[0]["left"], "2500.00");
        assert_eq!(
            (list[0]["percent"].as_i64(), list[0]["status"].as_str()),
            (Some(37), Some("ok"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn financial_month_starting_on_the_15th(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let me = ok(
            &app,
            &o,
            Method::PATCH,
            "/api/me",
            Some(json!({"month_start_day": 15})),
        )
        .await;
        assert_eq!(me["month_start_day"], 15);
        let id = budget(&app, &o, json!(fx.own_cat), "2026-09", false).await;
        let spent = |m: &'static str| {
            let (app, o, id) = (app.clone(), o.clone(), id.clone());
            async move {
                let d = month(&app, &o, &id, m).await;
                (d["spent"].as_str().unwrap().parse::<Decimal>().unwrap(), d)
            }
        };
        let (sep0, _) = spent("2026-09").await;
        let (oct0, _) = spent("2026-10").await;
        // 10 Oct is September's period; 20 Oct and 10 Nov are October's.
        for (k, at, amount) in [
            ("a", "2026-10-10T12:00:00-06:00", "11"),
            ("b", "2026-10-20T12:00:00-06:00", "22"),
            ("c", "2026-11-10T12:00:00-06:00", "33"),
        ] {
            spend(&app, &o, &fx, json!(fx.own_cat), amount, at, k).await;
        }
        let (sep1, _) = spent("2026-09").await;
        let (oct1, d) = spent("2026-10").await;
        assert_eq!((sep1 - sep0, oct1 - oct0), (11.into(), 55.into()));
        assert_eq!(
            (d["from"].as_str(), d["to"].as_str()),
            (Some("2026-10-15"), Some("2026-11-15"))
        );
        let days: Vec<_> = d["days"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["date"].as_str().unwrap())
            .collect();
        assert!(
            days.contains(&"2026-11-10")
                && days.contains(&"2026-10-20")
                && !days.contains(&"2026-10-10"),
            "{days:?}"
        );
        let list = ok(&app, &o, Method::GET, "/api/budgets?month=2026-10", None).await;
        assert_eq!(list[0]["from"], "2026-10-15");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entry_2359_last_day_counts(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        spend(
            &app,
            &o,
            &fx,
            json!(fx.own_cat),
            "70",
            "2026-10-31T23:59:00-06:00",
            "a",
        )
        .await;
        spend(
            &app,
            &o,
            &fx,
            json!(fx.own_cat),
            "5",
            "2026-11-01T00:00:00-06:00",
            "b",
        )
        .await;
        let id = budget(&app, &o, json!(fx.own_cat), "2026-10", false).await;
        assert_eq!(month(&app, &o, &id, "2026-10").await["spent"], "1070.00");
        let nov = month(&app, &o, &id, "2026-11").await;
        assert_eq!(nov["spent"], "5.00");
        assert_eq!(
            nov["days"],
            json!([{"date": "2026-11-01", "spent": "5.00"}])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn future_entry_not_spent(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        spend(
            &app,
            &o,
            &fx,
            json!(fx.own_cat),
            "999",
            "2036-11-20T12:00:00-06:00",
            "a",
        )
        .await;
        let id = budget(&app, &o, json!(fx.own_cat), "2036-11", false).await;
        let b = month(&app, &o, &id, "2036-11").await;
        assert_eq!(
            (b["spent"].as_str(), b["days"].clone()),
            (Some("0.00"), json!([]))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hint_median_mean(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let ocio = ok(
            &app,
            &o,
            Method::POST,
            "/api/categories",
            Some(json!({"name": "Ocio", "kind": "expense"})),
        )
        .await["id"]
            .clone();
        let ocio_id = ocio.as_str().unwrap().to_string();
        let cur = crate::state::local_date(OffsetDateTime::now_utc(), "America/Costa_Rica")
            .replace_day(1)
            .unwrap();
        let at = |k: i32| {
            format!(
                "{}-10T12:00:00-06:00",
                crate::dates::fmt_ym(crate::tz::add_months(cur, -k).unwrap())
            )
        };
        for (k, a) in [
            (1, "100"),
            (2, "100"),
            (3, "100"),
            (4, "100"),
            (5, "100"),
            (6, "1000"),
            (7, "9999"),
        ] {
            spend(&app, &o, &fx, ocio.clone(), a, &at(k), &format!("h{k}")).await;
        }
        // the running month is not a complete month; another category is not this one
        spend(
            &app,
            &o,
            &fx,
            ocio.clone(),
            "5000",
            &format!("{}-01T00:30:00-06:00", crate::dates::fmt_ym(cur)),
            "cur",
        )
        .await;
        let h = ok(
            &app,
            &o,
            Method::GET,
            &format!("/api/budgets/hint?category={ocio_id}"),
            None,
        )
        .await;
        assert_eq!(
            h,
            json!({"median": "100.00", "mean": "250.00", "months": 6})
        );
        let c = ok(
            &app,
            &o,
            Method::GET,
            &format!("/api/budgets/hint?category={}", fx.own_cat),
            None,
        )
        .await;
        assert_eq!(c["median"], "0.00");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn limit_edit_and_override(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let id = budget(&app, &o, json!(fx.own_cat), "2026-09", true).await;
        ok(
            &app,
            &o,
            Method::PATCH,
            &format!("/api/budgets/{id}"),
            Some(json!({"limit": "300"})),
        )
        .await;
        // the new limit starts this month; September and October keep 2000
        let oct = month(&app, &o, &id, "2026-10").await;
        assert_eq!(oct["limit"], "2000.00");
        assert_eq!(oct["history"].as_array().unwrap().len(), 2); // September and October
        let now = ok(&app, &o, Method::GET, "/api/budgets", None).await;
        assert_eq!(now[0]["limit"], "300.00");
        ok(
            &app,
            &o,
            Method::PUT,
            &format!("/api/budgets/{id}/carry?month=2026-10"),
            Some(json!({"amount": "50"})),
        )
        .await;
        let oct = month(&app, &o, &id, "2026-10").await;
        assert_eq!(
            (oct["carry"].as_str(), oct["available"].as_str()),
            (Some("50.00"), Some("2050.00"))
        );
        assert_eq!(month(&app, &o, &id, "2026-09").await["carry"], "0.00");
        ok(
            &app,
            &o,
            Method::PUT,
            &format!("/api/budgets/{id}/carry?month=2026-10"),
            Some(json!({"amount": null})),
        )
        .await;
        assert_eq!(month(&app, &o, &id, "2026-10").await["carry"], "2000.00");
        // 400s: bad month, negative limit, income category, empty name
        for (m, u, b) in [
            (Method::GET, "/api/budgets?month=2026-13", None),
            (
                Method::POST,
                "/api/budgets",
                Some(json!({"name": "x", "category_id": fx.own_cat, "limit": "-1"})),
            ),
            (
                Method::POST,
                "/api/budgets",
                Some(json!({"name": " ", "category_id": fx.own_cat, "limit": "1"})),
            ),
        ] {
            assert_eq!(
                call(&app, &o, m, u, b).await.0,
                StatusCode::BAD_REQUEST,
                "{u}"
            );
        }
        ok(
            &app,
            &o,
            Method::DELETE,
            &format!("/api/budgets/{id}"),
            None,
        )
        .await;
        assert_eq!(
            call(&app, &o, Method::GET, &format!("/api/budgets/{id}"), None)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn budgets_authz(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let id = budget(&app, &o, json!(fx.own_cat), "2026-10", true).await;
        let one = format!("/api/budgets/{id}");
        for (who, a) in testutil::principals(app.clone()).await {
            let read = call(&app, &a, Method::GET, &one, None).await.0;
            let list = call(&app, &a, Method::GET, "/api/budgets", None).await;
            let (want_read, sees) = match who {
                "owner" | "bearer_read" => (StatusCode::OK, true),
                "bearer_write" => (StatusCode::FORBIDDEN, false), // entries:write alone does not read
                "anon" => (StatusCode::UNAUTHORIZED, false),
                _ => (StatusCode::NOT_FOUND, false),
            };
            assert_eq!(read, want_read, "{who} read");
            if !["anon", "bearer_write"].contains(&who) {
                assert_eq!(
                    list.1.as_array().map(|l| !l.is_empty()),
                    Some(sees),
                    "{who} list"
                );
            }
            // writes: a cookie of the owner, or 404 for others' budgets; tokens never write budgets
            let want_write = match who {
                "owner" => StatusCode::OK,
                "anon" => StatusCode::UNAUTHORIZED,
                "bearer_read" | "bearer_write" => StatusCode::FORBIDDEN,
                _ => StatusCode::NOT_FOUND,
            };
            let carry = format!("{one}/carry?month=2026-10");
            for (m, u, b) in [
                (Method::PATCH, one.clone(), Some(json!({"name": "Z"}))),
                (Method::PUT, carry, Some(json!({"amount": "1"}))),
            ] {
                assert_eq!(call(&app, &a, m, &u, b).await.0, want_write, "{who} {u}");
            }
            if who != "owner" {
                assert_eq!(
                    call(&app, &a, Method::DELETE, &one, None).await.0,
                    want_write,
                    "{who} delete"
                );
                let make = json!({"name": "Mine", "category_id": fx.own_cat, "limit": "1"});
                let c = call(&app, &a, Method::POST, "/api/budgets", Some(make))
                    .await
                    .0;
                // someone else's category is refused, never read
                assert!(
                    c == StatusCode::BAD_REQUEST || c == want_write,
                    "{who} create {c}"
                );
            }
        }
        let b = month(&app, &o, &id, "2026-10").await;
        // only the owner's own PATCH landed, and nobody deleted or recreated it
        assert_eq!(b["name"], "Z");
        assert_eq!(b["carry"], "1.00");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn settings_apply_from_the_current_month(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let ocio = ok(
            &app,
            &o,
            Method::POST,
            "/api/categories",
            Some(json!({"name": "Ocio", "kind": "expense"})),
        )
        .await["id"]
            .clone();
        let otra = ok(
            &app,
            &o,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Otra", "currency": "CRC"})),
        )
        .await["id"]
            .clone();
        spend(
            &app,
            &o,
            &fx,
            json!(fx.own_cat),
            "500",
            "2026-09-10T12:00:00-06:00",
            "s",
        )
        .await;
        let id = budget(&app, &o, json!(fx.own_cat), "2026-09", false).await;
        let cur = crate::dates::fmt_ym(crate::state::local_date(
            OffsetDateTime::now_utc(),
            "America/Costa_Rica",
        ));
        let before = month(&app, &o, &id, "2026-10").await["history"].clone();
        let hist = |b: Value| b["history"].as_array().unwrap().clone();
        assert_eq!(before[0]["left"], "1500.00");
        assert_eq!(before[1]["left"], "1000.00");
        let uri = format!("/api/budgets/{id}");
        let patch = |b: Value| call(&app, &o, Method::PATCH, &uri, Some(b));
        // carry on: only the current month starts carrying, Sep/Oct stay as they were
        assert_eq!(patch(json!({"carry": true})).await.0, StatusCode::OK);
        assert_eq!(month(&app, &o, &id, "2026-10").await["history"], before);
        let now = hist(month(&app, &o, &id, &cur).await);
        let (prev, last) = (&now[now.len() - 2], &now[now.len() - 1]);
        assert_eq!(last["carry"], prev["left"]);
        // category and accounts change: past spent stays with the old ones
        let oct_spent = || async { month(&app, &o, &id, "2026-10").await["spent"].clone() };
        assert_eq!(oct_spent().await, "1000.00");
        assert_eq!(patch(json!({"category_id": ocio})).await.0, StatusCode::OK);
        assert_eq!(
            patch(json!({"account_ids": [otra]})).await.0,
            StatusCode::OK
        );
        assert_eq!(oct_spent().await, "1000.00");
        let b = month(&app, &o, &id, &cur).await;
        assert_eq!(
            (b["category"]["name"].as_str(), b["spent"].as_str()),
            (Some("Ocio"), Some("0.00"))
        );
        assert_eq!(b["account_ids"], json!([otra]));
        // an empty account list and an income category are refused
        assert_eq!(
            patch(json!({"account_ids": []})).await.0,
            StatusCode::BAD_REQUEST
        );
        let sueldo = ok(
            &app,
            &o,
            Method::POST,
            "/api/categories",
            Some(json!({"name": "Sueldo", "kind": "income"})),
        )
        .await["id"]
            .clone();
        let make = json!({"name": "x", "category_id": sueldo, "limit": "1"});
        assert_eq!(
            call(&app, &o, Method::POST, "/api/budgets", Some(make))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn account_filter_and_off_ignores_override(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let otra = ok(
            &app,
            &o,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Otra", "currency": "CRC"})),
        )
        .await["id"]
            .clone();
        let mk = |accs: Value| json!({"name": "B", "category_id": fx.own_cat, "limit": "2000", "start_month": "2026-10", "account_ids": accs});
        let only_other = ok(
            &app,
            &o,
            Method::POST,
            "/api/budgets",
            Some(mk(json!([otra]))),
        )
        .await["id"]
            .clone();
        let only_casa = ok(
            &app,
            &o,
            Method::POST,
            "/api/budgets",
            Some(mk(json!([fx.acc]))),
        )
        .await["id"]
            .clone();
        for (id, want) in [(only_other.clone(), "0.00"), (only_casa.clone(), "1000.00")] {
            assert_eq!(
                month(&app, &o, id.as_str().unwrap(), "2026-10").await["spent"],
                want
            );
        }
        // carry is off: a manual carry for the month is ignored
        let id = only_casa.as_str().unwrap();
        ok(
            &app,
            &o,
            Method::PUT,
            &format!("/api/budgets/{id}/carry?month=2026-10"),
            Some(json!({"amount": "50"})),
        )
        .await;
        assert_eq!(month(&app, &o, id, "2026-10").await["carry"], "0.00");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn shared_account_entry_with_editors_category_counts(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let e = Auth::Cookie(testutil::login(app.clone(), "editor@x.io", testutil::PW).await);
        let theirs = ok(
            &app,
            &e,
            Method::POST,
            "/api/categories",
            Some(json!({"name": "comida", "kind": "expense"})),
        )
        .await["id"]
            .clone();
        spend(
            &app,
            &e,
            &fx,
            theirs,
            "300",
            "2026-10-12T12:00:00-06:00",
            "e",
        )
        .await;
        let id = budget(&app, &o, json!(fx.own_cat), "2026-10", false).await;
        let sum = ok(&app, &o, Method::GET, "/api/summary?month=2026-10", None).await;
        let gastos = sum["categories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "Comida")
            .unwrap()["sum"]
            .clone();
        assert_eq!(gastos, "1300.00");
        assert_eq!(month(&app, &o, &id, "2026-10").await["spent"], gastos);
    }

    fn amounts(rows: &Value) -> Vec<&str> {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|e| e["amount"].as_str().unwrap())
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn lists_exactly_the_counted_expenses(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        // the fixture's 1000 is on 15 Oct; September is another period
        for (k, at, amount) in [
            ("a", "2026-10-20T12:00:00-06:00", "500"),
            ("b", "2026-09-30T23:59:00-06:00", "7"),
        ] {
            spend(&app, &o, &fx, json!(fx.own_cat), amount, at, k).await;
        }
        let id = budget(&app, &o, json!(fx.own_cat), "2026-10", false).await;
        let uri = format!("/api/budgets/{id}/expenses?month=2026-10");
        let rows = ok(&app, &o, Method::GET, &uri, None).await;
        assert_eq!(amounts(&rows), ["-500.0000", "-1000.0000"]); // newest first
        let list = ok(&app, &o, Method::GET, "/api/budgets?month=2026-10", None).await;
        assert_eq!(
            (list[0]["expense_count"].as_u64(), list[0]["spent"].as_str()),
            (Some(2), Some("1500.00"))
        );
        for row in rows.as_array().unwrap() {
            let one = format!("/api/entries/{}", row["id"].as_str().unwrap());
            assert_eq!(ok(&app, &o, Method::GET, &one, None).await["id"], row["id"]);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn total_adds_up_only_my_budgets(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let e = Auth::Cookie(testutil::login(app.clone(), "editor@x.io", testutil::PW).await);
        let cat = |a: Auth, name: &'static str| {
            let app = app.clone();
            async move {
                let body = json!({"name": name, "kind": "expense"});
                ok(&app, &a, Method::POST, "/api/categories", Some(body)).await["id"].clone()
            }
        };
        let (ocio, theirs) = (cat(o.clone(), "Ocio").await, cat(e.clone(), "Viajes").await);
        budget(&app, &o, json!(fx.own_cat), "2026-10", false).await; // 1000 of 2000
        budget(&app, &e, theirs, "2026-10", false).await;
        let uri = "/api/budgets/total?month=2026-10";
        assert_eq!(
            ok(&app, &o, Method::GET, uri, None).await,
            json!({"spent": "1000.00", "available": "2000.00", "left": "1000.00", "percent": 50,
                   "status": "ok", "budget_count": 1, "over_count": 0, "rates": []})
        );
        budget(&app, &o, ocio.clone(), "2026-10", false).await;
        spend(
            &app,
            &o,
            &fx,
            ocio,
            "3500",
            "2026-10-02T12:00:00-06:00",
            "o",
        )
        .await;
        assert_eq!(
            ok(&app, &o, Method::GET, uri, None).await,
            json!({"spent": "4500.00", "available": "4000.00", "left": "-500.00", "percent": 112,
                   "status": "over", "budget_count": 2, "over_count": 1, "rates": []})
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn expenses_authz_and_revoked_share(pool: PgPool) {
        let (app, fx, o) = setup(pool).await;
        let id = budget(&app, &o, json!(fx.own_cat), "2026-10", false).await;
        let uri = format!("/api/budgets/{id}/expenses?month=2026-10");
        let entry = format!("/api/entries/{}", fx.entry);
        for (who, a) in testutil::principals(app.clone()).await {
            let want = match who {
                "owner" | "bearer_read" => StatusCode::OK,
                "bearer_write" => StatusCode::FORBIDDEN,
                "anon" => StatusCode::UNAUTHORIZED,
                _ => StatusCode::NOT_FOUND,
            };
            assert_eq!(
                call(&app, &a, Method::GET, &uri, None).await.0,
                want,
                "{who}"
            );
            // the single entry follows the account share, not the budget
            let want = match who {
                "editor" | "viewer" => StatusCode::OK,
                _ => want,
            };
            assert_eq!(
                call(&app, &a, Method::GET, &entry, None).await.0,
                want,
                "{who}"
            );
        }
        // an editor's budget counts the shared expense by category name, until the share goes
        let e = Auth::Cookie(testutil::login(app.clone(), "editor@x.io", testutil::PW).await);
        let body = json!({"name": "comida", "kind": "expense"});
        let cat = ok(&app, &e, Method::POST, "/api/categories", Some(body)).await["id"].clone();
        let id = budget(&app, &e, cat, "2026-10", false).await;
        let uri = format!("/api/budgets/{id}/expenses?month=2026-10");
        assert_eq!(
            amounts(&ok(&app, &e, Method::GET, &uri, None).await),
            ["-1000.0000"]
        );
        let share = format!("/api/accounts/{}/shares/{}", fx.acc, fx.editor);
        ok(&app, &o, Method::DELETE, &share, None).await;
        assert_eq!(ok(&app, &e, Method::GET, &uri, None).await, json!([]));
        assert_eq!(
            call(&app, &e, Method::GET, &entry, None).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn total_shows_the_rate_behind_a_foreign_expense(pool: PgPool) {
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source)
             VALUES ('2026-10-09', 'USD', 'CRC', 500, 510, 'bccr')"
        )
        .execute(&pool)
        .await
        .unwrap();
        let (app, fx, o) = setup(pool).await;
        budget(&app, &o, json!(fx.own_cat), "2026-10", false).await;
        let body = json!({"name": "Dolares", "currency": "USD"});
        let usd = ok(&app, &o, Method::POST, "/api/accounts", Some(body)).await["id"].clone();
        let body = json!({"account_id": usd, "kind": "expense", "amount": "2",
                          "category_id": fx.own_cat, "occurred_at": "2026-10-10T12:00:00-06:00",
                          "idempotency_key": "usd"});
        ok(&app, &o, Method::POST, "/api/entries", Some(body)).await;
        let uri = "/api/budgets/total?month=2026-10";
        let total = ok(&app, &o, Method::GET, uri, None).await;
        assert_eq!(total["spent"], "2020.00");
        assert_eq!(
            total["rates"],
            json!([{"currency": "USD", "rate": "510.0000", "source": "bccr", "date": "09/10/26"}])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manual_table_rate_and_a_typed_one_make_one_row(pool: PgPool) {
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source)
             VALUES ('2026-10-09', 'USD', 'CRC', 500, 510, 'manual')"
        )
        .execute(&pool)
        .await
        .unwrap();
        let (app, fx, o) = setup(pool).await;
        budget(&app, &o, json!(fx.own_cat), "2026-10", false).await;
        let body = json!({"name": "Dolares", "currency": "USD"});
        let usd = ok(&app, &o, Method::POST, "/api/accounts", Some(body)).await["id"].clone();
        for (key, at, typed) in [
            ("table", "2026-10-10T12:00:00-06:00", None),
            ("typed", "2026-10-12T12:00:00-06:00", Some("520")),
        ] {
            let body = json!({"account_id": usd, "kind": "expense", "amount": "1",
                              "category_id": fx.own_cat, "occurred_at": at,
                              "fx_override": typed, "idempotency_key": key});
            ok(&app, &o, Method::POST, "/api/entries", Some(body)).await;
        }
        let uri = "/api/budgets/total?month=2026-10";
        let total = ok(&app, &o, Method::GET, uri, None).await;
        assert_eq!(total["spent"], "2030.00");
        assert_eq!(
            total["rates"],
            json!([{"currency": "USD", "rate": "520.0000", "source": "manual", "date": "12/10/26"}])
        );
    }
}
