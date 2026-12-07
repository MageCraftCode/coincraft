//! `GET /api/planning`: the balance projection of the Planificación screen. Actuals are counted
//! like Resumen (`summary::count`); the future is planned entries + rule occurrences not created
//! yet + (optionally) a flat estimate.

use crate::{
    AppState,
    db::as_user_snapshot,
    error::{ApiQuery, AppError},
    money,
    period::{label_of, period_bounds, period_start},
    planning::{Agg, EXPENSE, INCOME, add_months, project},
    recurrence::{Freq, occurrences},
    routes::{accounts::account_out, entries::parse_exclude},
    session::AuthUser,
    sharing::{self, Filter},
    state::{local_date, local_midnight},
    summary::{Count, count},
};
use axum::{Json, extract::State};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use time::OffsetDateTime;
use time::{Date, Duration};
use uuid::Uuid;

const MAX_MONTHS: u32 = 28;
const BACK: i32 = 3;
const AHEAD: i32 = 24;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PlanningQuery {
    /// First month `YYYY-MM`; at most 3 months back. Default: 3 months back.
    from: Option<String>,
    /// Months shown (1 to 28, default 10); the last one at most 24 months ahead.
    months: Option<u32>,
    /// Comma-separated account ids to leave out.
    exclude: Option<String>,
    /// Include the estimate (default true).
    estimates: Option<bool>,
    /// Include planned incomes and expenses. Defaults to true for the forecast.
    include_planned: Option<bool>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct FlowOut {
    /// Positive magnitudes, 2 decimals, main currency.
    pub actual: String,
    pub planned: String,
    pub estimated: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct PlanMonthOut {
    /// `YYYY-MM` of the financial period, named by its start month.
    pub month: String,
    /// Local dates `YYYY-MM-DD` of the period; `to` is exclusive.
    pub from: String,
    pub to: String,
    pub incomes: FlowOut,
    pub expenses: FlowOut,
    /// Projected total balance at the end of the month.
    pub balance: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct UpcomingOut {
    pub entry_id: Option<Uuid>,
    pub rule_id: Option<Uuid>,
    /// Local date `YYYY-MM-DD`.
    pub date: String,
    /// `expense`, `income` or `transfer`.
    pub kind: String,
    /// Positive magnitude in `currency` (what leaves the source account for a transfer).
    pub amount: String,
    pub currency: String,
    /// Transfer only: the account names (null when the caller cannot see that side).
    pub from_account: Option<String>,
    pub to_account: Option<String>,
    /// Transfer only, when the currencies differ: what the receiving account gets (an estimate at the latest rate
    /// until the occurrence exists, then the stored amount) and its currency.
    pub amount_to: Option<String>,
    pub currency_to: Option<String>,
    pub name: String,
    /// The category of an expense or income (the caller's own), for its icon and colour.
    pub category_id: Option<Uuid>,
    /// The entry's or the rule's description; null when empty.
    pub description: Option<String>,
    /// Set on an occurrence projected from a rule.
    pub freq: Option<Freq>,
    pub variable: bool,
    /// Set on a cuota of an installment plan.
    pub installment: Option<UpcomingInstallment>,
    /// `planned` or `to_confirm` (created from a rule, unreviewed).
    pub state: &'static str,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct UpcomingInstallment {
    /// k of `n`; 0 = the early-payoff entry.
    pub no: i32,
    pub n: i32,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct PlanningOut {
    pub currency: String,
    /// Local date `YYYY-MM-DD`.
    pub today: String,
    /// Today's balance of the included accounts, main currency.
    pub start_balance: String,
    pub months: Vec<PlanMonthOut>,
    pub upcoming: Vec<UpcomingOut>,
}

fn month_arg(s: &str) -> Result<Date, AppError> {
    crate::dates::try_parse_iso(&format!("{s}-01"))
        .ok()
        .filter(|d| crate::dates::fmt_ym(*d) == s)
        .ok_or(AppError::Validation("invalid_date"))
}

fn round2(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn flow(f: &crate::planning::Flow) -> FlowOut {
    FlowOut {
        actual: money::fmt2(f.actual),
        planned: money::fmt2(f.planned),
        estimated: money::fmt2(f.estimated),
    }
}

/// `GET /api/planning?from=YYYY-MM&months=N[&exclude][&estimates=false]`.
#[utoipa::path(get, path = "/planning", params(PlanningQuery), responses((status = 200, body = PlanningOut)))]
pub async fn planning(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<PlanningQuery>,
) -> Result<Json<PlanningOut>, AppError> {
    let tz = &u.timezone;
    let zone = crate::tz::Tz::parse_or_utc(tz);
    let now = OffsetDateTime::now_utc();
    let today = local_date(now, tz);
    let sd = u.month_start_day;
    let current = label_of(today, sd);
    let bad = AppError::Validation("invalid_range");
    let n = q.months.unwrap_or(10);
    if !(1..=MAX_MONTHS).contains(&n) {
        return Err(AppError::Validation("invalid_months"));
    }
    let from = match &q.from {
        Some(s) => month_arg(s)?,
        None => add_months(current, -BACK).ok_or(AppError::Internal)?,
    };
    let window: Vec<Date> = (0..n as i32).filter_map(|i| add_months(from, i)).collect();
    let (Some(&last), Some(lo), Some(hi)) = (
        window.last(),
        add_months(current, -BACK),
        add_months(current, AHEAD),
    ) else {
        return Err(bad);
    };
    if window.len() != n as usize || from < lo || last > hi {
        return Err(bad);
    }
    let horizon = today + Duration::days(60);
    let window_start = period_start(from, sd);
    let window_end = period_start(add_months(last, 1).ok_or(bad_date())?, sd);
    let in_upcoming = |day: Date, flow: bool| {
        if q.include_planned.is_some() && flow {
            window_start <= day && day < window_end
        } else {
            day <= horizon
        }
    };
    // Last day we need: the window's, or the 60-day upcoming list's.
    let end = window_end.previous_day().ok_or(bad_date())?.max(horizon);
    let window_lo = from.min(current);
    let est_from = period_start(add_months(current, -6).ok_or(AppError::Internal)?, sd);
    let (Some(fetch_from), Some(fetch_to)) = (
        local_midnight(est_from, tz),
        local_midnight(end + Duration::days(1), tz),
    ) else {
        return Err(bad_date());
    };

    let include_planned = q.include_planned.unwrap_or(true);
    let mut tx = as_user_snapshot(&st.pool, u.id).await?;
    let exclude = parse_exclude(&mut tx, q.exclude.as_deref()).await?;
    let entries = sharing::entries_where(
        &mut tx,
        &Filter {
            from: Some(fetch_from),
            to: Some(fetch_to),
            exclude: exclude.clone(),
            ..Filter::default()
        },
    )
    .await?;
    let main = sqlx::query_scalar!("SELECT main_currency FROM app_user WHERE id = $1", u.id)
        .fetch_one(&mut *tx)
        .await?;
    let visible = account_out(&mut tx, None).await?;
    let names: HashMap<Uuid, (String, String)> = visible
        .iter()
        .map(|a| (a.id, (a.name.clone(), a.currency.clone())))
        .collect();
    let accounts: Vec<_> = visible
        .into_iter()
        .filter(|a| !a.archived && !exclude.as_ref().is_some_and(|x| x.contains(&a.id)))
        .collect();
    let start_balance: Decimal = accounts
        .iter()
        .filter_map(|a| {
            let v = if a.currency == main {
                Some(a.balance.clone())
            } else {
                a.balance_main.clone()
            };
            v?.parse::<Decimal>().ok()
        })
        .sum();
    // Everything pw_account_balance counts (adjustments, transfer legs, even to excluded accounts'
    // counterparts), per account and local day (bucketed into periods below), so past-period
    // balances are exact.
    let moved = sqlx::query!(
        r#"SELECT e.account_id, (e.occurred_at AT TIME ZONE $2)::date AS "day!",
                  sum(e.amount) AS "sum!"
           FROM entry e
           WHERE e.occurred_at >= $1 AND e.occurred_at <= $3
             AND NOT EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id)
           GROUP BY 1, 2"#,
        local_midnight(period_start(window_lo, sd), tz),
        tz,
        now
    )
    .fetch_all(&mut *tx)
    .await?;
    // Occurrences already made: their entries are counted as entries, whatever their date.
    let made = sqlx::query!(
        "SELECT id FROM entry
         WHERE rule_id IS NOT NULL AND occurrence_date IS NOT NULL AND occurred_at >= $1",
        fetch_from
    )
    .fetch_all(&mut *tx)
    .await?;
    let occs =
        occurrences_in_range(&mut tx, exclude.as_deref(), None, fetch_from, fetch_to).await?;
    let rates = sharing::load_rates(&mut tx, sharing::cr_date(now), sharing::cr_date(now)).await?;
    tx.commit().await?;

    let rule_entries: HashSet<Uuid> = made.iter().map(|m| m.id).collect();
    let mut agg: BTreeMap<Date, Agg> = BTreeMap::new();
    let mut upcoming = Vec::new();
    let name =
        |cat: Option<&str>, desc: &str| cat.filter(|c| !c.is_empty()).unwrap_or(desc).to_string();
    let by_id: HashMap<Uuid, &crate::sharing::ViewEntry> =
        entries.iter().map(|e| (e.id, e)).collect();
    for e in &entries {
        let planned = e.is_planned(now);
        if !include_planned && planned && e.is_income_or_expense() {
            continue;
        }
        // MAX_UTC: a planned entry counts in its month, converted at the latest rate.
        let at = if planned && include_planned {
            time::PrimitiveDateTime::MAX.assume_utc()
        } else {
            now
        };
        if let Count::Counted {
            day,
            expense,
            amount,
        } = count(e, &zone, at, false)
        {
            let a = agg.entry(label_of(day, sd)).or_default();
            let k = if expense { EXPENSE } else { INCOME };
            if planned {
                a.planned[k] += amount;
            } else {
                a.actual[k] += amount;
                if !rule_entries.contains(&e.id) {
                    a.manual[k] += amount;
                }
            }
        }
        if e.kind == "transfer" && !e.one_sided_transfer {
            // Legs net to zero in the income/expense totals (count skips them); a planned one still moves the
            // balance of an included account, so a per-account view sees it.
            let date = local_date(e.occurred_at, tz);
            // A leg into a switched-off account is counted above as an expense or income, which already
            // moves the balance.
            if planned
                && (!e.pair_excluded || !include_planned)
                && let Some(v) = e.amount_main
            {
                agg.entry(label_of(date, sd)).or_default().transfer += v;
            }
            let pair = e.transfer_pair_id.and_then(|p| by_id.get(&p).copied());
            // One row per transfer: the outgoing leg's (the incoming one's only when the outgoing is not listed).
            if pair.is_some() && !e.amount.is_sign_negative() {
                continue;
            }
            let state = match (planned, e.review_state.as_str()) {
                (true, _) if date <= horizon => "planned",
                (false, "unreviewed") if rule_entries.contains(&e.id) => "to_confirm",
                _ => continue,
            };
            let out = e.amount.is_sign_negative();
            let (from_id, to_id) = if out {
                (Some(e.account_id), pair.map(|p| p.account_id))
            } else {
                (None, Some(e.account_id))
            };
            let cross = pair.filter(|p| p.currency != e.currency);
            upcoming.push(UpcomingOut {
                entry_id: Some(e.id),
                rule_id: None,
                date: date.to_string(),
                kind: "transfer".into(),
                amount: money::fmt2(e.amount.abs()),
                currency: e.currency.clone(),
                from_account: from_id.and_then(|i| names.get(&i)).map(|n| n.0.clone()),
                to_account: to_id.and_then(|i| names.get(&i)).map(|n| n.0.clone()),
                amount_to: cross.map(|p| money::fmt2(p.amount.abs())),
                currency_to: cross.map(|p| p.currency.clone()),
                name: String::new(),
                category_id: None,
                description: Some(e.description.clone()).filter(|d| !d.is_empty()),
                freq: None,
                variable: false,
                installment: None,
                state,
            });
            continue;
        }
        let date = local_date(e.occurred_at, tz);
        let state = match (planned, e.review_state.as_str()) {
            (true, _) if in_upcoming(date, e.is_income_or_expense()) => "planned",
            (false, "unreviewed") if rule_entries.contains(&e.id) => "to_confirm",
            _ => continue,
        };
        upcoming.push(UpcomingOut {
            entry_id: Some(e.id),
            rule_id: None,
            date: date.to_string(),
            kind: if e.amount.is_sign_negative() {
                "expense"
            } else {
                "income"
            }
            .into(),
            amount: money::fmt2(e.amount.abs()),
            currency: e.currency.clone(),
            from_account: None,
            to_account: None,
            amount_to: None,
            currency_to: None,
            category_id: e.category.as_ref().map(|c| c.id),
            name: name(e.category.as_ref().map(|c| c.name.as_str()), &e.description),
            description: Some(e.description.clone()).filter(|d| !d.is_empty()),
            freq: None,
            variable: false,
            installment: e
                .installment
                .as_ref()
                .map(|i| UpcomingInstallment { no: i.no, n: i.n }),
            state,
        });
    }
    for m in &moved {
        let Some(a) = accounts.iter().find(|a| a.id == m.account_id) else {
            continue;
        };
        // the rate the current balance uses
        let Some(v) = money::convert(
            m.sum,
            &a.currency,
            &main,
            None,
            sharing::latest_rate(&rates, &a.currency, &main),
        ) else {
            continue;
        };
        agg.entry(label_of(m.day, sd)).or_default().delta += v;
    }
    let included = |id: Uuid| !exclude.as_ref().is_some_and(|x| x.contains(&id));
    for o in &occs {
        if !include_planned && o.to_account_id.is_none() {
            continue;
        }
        let expense = o.kind == "expense";
        let Some(main_amount) = money::convert(
            o.amount,
            &o.currency,
            &main,
            None,
            sharing::latest_rate(&rates, &o.currency, &main),
        )
        .map(round2) else {
            continue;
        };
        let day = local_date(o.scheduled_at, tz);
        let a = agg.entry(label_of(day, sd)).or_default();
        let mut currency_to = None;
        let mut amount_to = None;
        if let Some(to) = o.to_account_id {
            // One side in a switched-off account: it is an expense (out) or income (in), like an actual
            // transfer; that already moves the balance. Both sides included: nothing counts.
            let (from_in, to_in) = (included(o.account_id), included(to));
            if from_in {
                if to_in || !include_planned {
                    a.transfer -= main_amount;
                } else {
                    a.planned[EXPENSE] += main_amount;
                }
            }
            if let Some((_, to_cur)) = names.get(&to) {
                let got = money::convert(
                    o.amount,
                    &o.currency,
                    to_cur,
                    None,
                    sharing::latest_rate(&rates, &o.currency, to_cur),
                );
                if to_cur != &o.currency {
                    amount_to = got.map(round2);
                    currency_to = Some(to_cur.clone());
                }
                let in_main = got.and_then(|g| {
                    money::convert(
                        g,
                        to_cur,
                        &main,
                        None,
                        sharing::latest_rate(&rates, to_cur, &main),
                    )
                });
                if to_in && let Some(v) = in_main {
                    if from_in || !include_planned {
                        a.transfer += round2(v);
                    } else {
                        a.planned[INCOME] += round2(v);
                    }
                }
            }
        } else {
            a.planned[if expense { EXPENSE } else { INCOME }] += main_amount;
        }
        if in_upcoming(day, o.to_account_id.is_none()) {
            upcoming.push(UpcomingOut {
                entry_id: None,
                rule_id: Some(o.rule_id),
                date: day.to_string(),
                kind: o.kind.clone(),
                amount: money::fmt2(o.amount),
                currency: o.currency.clone(),
                from_account: o
                    .to_account_id
                    .and_then(|_| names.get(&o.account_id))
                    .map(|n| n.0.clone()),
                to_account: o
                    .to_account_id
                    .and_then(|t| names.get(&t))
                    .map(|n| n.0.clone()),
                amount_to: amount_to.map(money::fmt2),
                currency_to,
                category_id: o.category_id,
                name: name(o.category.as_deref(), &o.description),
                description: Some(o.description.clone()).filter(|d| !d.is_empty()),
                freq: Some(o.freq),
                variable: o.variable,
                installment: None,
                state: "planned",
            });
        }
    }
    upcoming.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.name.cmp(&b.name)));

    let rows = project(
        &window,
        current,
        start_balance,
        &agg,
        include_planned && q.estimates.unwrap_or(true),
    );
    Ok(Json(PlanningOut {
        currency: main,
        today: today.to_string(),
        start_balance: money::fmt2(start_balance),
        months: rows
            .iter()
            .map(|r| {
                let (from, to) = period_bounds(r.month.year(), r.month.month() as u32, sd)
                    .unwrap_or((r.month, r.month));
                PlanMonthOut {
                    month: crate::dates::fmt_ym(r.month),
                    from: from.to_string(),
                    to: to.to_string(),
                    incomes: flow(&r.flows[INCOME]),
                    expenses: flow(&r.flows[EXPENSE]),
                    balance: money::fmt2(r.balance),
                }
            })
            .collect(),
        upcoming,
    }))
}

/// A rule occurrence not created yet, as Planning and the month lists both project it.
pub(crate) struct Occurrence {
    pub rule_id: Uuid,
    pub account_id: Uuid,
    /// The receiving account of a transfer rule.
    pub to_account_id: Option<Uuid>,
    pub day: Date,
    pub scheduled_at: OffsetDateTime,
    pub kind: String,
    /// Positive; a variable rule uses the amount of its latest occurrence.
    pub amount: Decimal,
    pub currency: String,
    pub description: String,
    pub category_id: Option<Uuid>,
    pub category: Option<String>,
    pub freq: Freq,
    pub variable: bool,
}

/// A viewer's bounds are instants, while rules recur on dates in their account owner's zone.
pub(super) async fn occurrences_in_range(
    tx: &mut sqlx::PgConnection,
    exclude: Option<&[Uuid]>,
    account: Option<Uuid>,
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> Result<Vec<Occurrence>, AppError> {
    let start = from.date().previous_day().unwrap_or(Date::MIN);
    let end = to.date().next_day().unwrap_or(Date::MAX);
    Ok(rule_occurrences(tx, exclude, account, start, end)
        .await?
        .into_iter()
        .filter(|o| from <= o.scheduled_at && o.scheduled_at < to)
        .collect())
}

/// Dates of the visible rules (RLS) from `from` to `end` (inclusive, local) whose entry does not exist
/// yet, in rule order. Never creates entries: the job does that on the day (ON CONFLICT rule_id, date).
pub(crate) async fn rule_occurrences(
    tx: &mut sqlx::PgConnection,
    exclude: Option<&[Uuid]>,
    account: Option<Uuid>,
    from: Date,
    end: Date,
) -> Result<Vec<Occurrence>, AppError> {
    let made: HashSet<(Uuid, Date)> = sqlx::query!(
        "SELECT rule_id AS \"rule_id!\", occurrence_date AS \"day!\" FROM entry
         WHERE rule_id IS NOT NULL AND occurrence_date BETWEEN $1 AND $2",
        from,
        end
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|m| (m.rule_id, m.day))
    .collect();
    let rules = sqlx::query!(
        r#"SELECT r.id, r.account_id, r.to_account_id, r.kind, r.amount, r.currency, r.description, r.variable,
                  r.freq, r.interval, r.anchor, r.end_date, r.created_at, r.done_through, u.timezone,
                  r.category_id, (SELECT c.name FROM category c WHERE c.id = r.category_id) AS "category?",
                  (SELECT e.amount FROM entry e WHERE e.rule_id = r.id
                   ORDER BY e.occurrence_date DESC LIMIT 1) AS "latest?"
           FROM recurrence_rule r
           JOIN account a ON a.id = r.account_id
           JOIN app_user u ON u.id = a.owner_id
           WHERE ($1::uuid[] IS NULL OR NOT (r.account_id = ANY($1) AND COALESCE(r.to_account_id = ANY($1), true)))
             AND ($2::uuid IS NULL OR r.account_id = $2 OR r.to_account_id = $2)"#,
        exclude,
        account
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut out = Vec::new();
    for r in rules {
        let Some(freq) = Freq::parse(&r.freq) else {
            continue;
        };
        // Same start as the job: dates up to done_through exist (or were deleted on purpose).
        let mut start = r
            .anchor
            .max(local_date(r.created_at, &r.timezone))
            .max(from);
        if let Some(done) = r.done_through {
            start = start.max(done + Duration::days(1));
        }
        let amount = r.latest.filter(|_| r.variable).unwrap_or(r.amount).abs();
        for day in occurrences(freq, r.interval as u32, r.anchor, r.end_date, start, end) {
            if made.contains(&(r.id, day)) {
                continue;
            }
            let Some(scheduled_at) = local_midnight(day, &r.timezone) else {
                continue;
            };
            out.push(Occurrence {
                rule_id: r.id,
                account_id: r.account_id,
                to_account_id: r.to_account_id,
                day,
                scheduled_at,
                kind: r.kind.clone(),
                amount,
                currency: r.currency.clone(),
                description: r.description.clone(),
                category_id: r.category_id,
                category: r.category.clone(),
                freq,
                variable: r.variable,
            });
        }
    }
    Ok(out)
}

fn bad_date() -> AppError {
    AppError::Validation("invalid_date")
}

#[cfg(test)]
mod tests {
    use crate::notify::triggers::{TickUser, recurring};
    use crate::testutil::{self, Auth, Fx};
    use axum::http::{Method, StatusCode};
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use time::{Date, Duration, OffsetDateTime};

    const TZ: &str = "America/Costa_Rica";

    async fn call(
        app: &axum::Router,
        a: &Auth,
        m: Method,
        uri: &str,
        b: Option<Value>,
    ) -> (StatusCode, Value) {
        testutil::call_as(app.clone(), m, uri, a, b).await
    }

    async fn ok(app: &axum::Router, a: &Auth, m: Method, uri: &str, b: Option<Value>) -> Value {
        let (s, b) = call(app, a, m, uri, b).await;
        assert!(s.is_success(), "{uri}: {s} {b}");
        b
    }

    async fn setup(pool: PgPool) -> (crate::AppState, axum::Router, Fx, Auth) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = Auth::Cookie(testutil::login(app.clone(), "owner@x.io", testutil::PW).await);
        // the fixture's October entry would drift in and out of the window
        ok(
            &app,
            &o,
            Method::DELETE,
            &format!("/api/entries/{}", fx.entry),
            None,
        )
        .await;
        (st, app, fx, o)
    }

    fn today() -> Date {
        crate::state::local_date(OffsetDateTime::now_utc(), TZ)
    }

    fn first(back: i32) -> Date {
        crate::tz::add_months(today().replace_day(1).unwrap(), back).unwrap()
    }

    /// A minute ago, but never before today's local midnight (the clock may be at 00:00).
    fn earlier() -> String {
        let mid = crate::state::local_midnight(today(), "America/Costa_Rica").unwrap();
        crate::dates::rfc3339((OffsetDateTime::now_utc() - Duration::minutes(1)).max(mid))
    }

    fn noon(d: Date) -> String {
        format!("{d}T12:00:00-06:00")
    }

    async fn add(app: &axum::Router, o: &Auth, fx: &Fx, kind: &str, amount: &str, at: &str) {
        ok(
            app,
            o,
            Method::POST,
            "/api/entries",
            Some(json!({
            "account_id": fx.acc, "kind": kind, "amount": amount, "occurred_at": at,
            "idempotency_key": format!("{kind}{amount}{at}")})),
        )
        .await;
    }

    fn dec(v: &Value) -> Decimal {
        v.as_str().unwrap().parse().unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn planned_entries_follow_the_financial_month(pool: PgPool) {
        let (_st, app, fx, o) = setup(pool).await;
        ok(
            &app,
            &o,
            Method::PATCH,
            "/api/me",
            Some(json!({"month_start_day": 15})),
        )
        .await;
        let cur = crate::period::label_of(today(), 15);
        let m7 = crate::tz::add_months(cur, 7).unwrap();
        let m8 = crate::tz::add_months(cur, 8).unwrap();
        // 14th of month M8 closes period M7; the 15th opens M8.
        add(
            &app,
            &o,
            &fx,
            "expense",
            "5000",
            &noon(m8.replace_day(14).unwrap()),
        )
        .await;
        add(
            &app,
            &o,
            &fx,
            "expense",
            "7000",
            &noon(m8.replace_day(15).unwrap()),
        )
        .await;
        let r = ok(
            &app,
            &o,
            Method::GET,
            "/api/planning?months=12&estimates=false",
            None,
        )
        .await;
        let row = |m: Date| {
            let k = crate::dates::fmt_ym(m);
            r["months"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["month"] == k.as_str())
                .unwrap()
                .clone()
        };
        assert_eq!(dec(&row(m7)["expenses"]["planned"]), Decimal::from(5000));
        assert_eq!(dec(&row(m8)["expenses"]["planned"]), Decimal::from(7000));
        assert_eq!(
            row(m8)["from"],
            format!("{}", m8.replace_day(15).unwrap()).as_str()
        );
        assert_eq!(r["months"][3]["month"], crate::dates::fmt_ym(cur).as_str());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn projection_matches_independent_recompute(pool: PgPool) {
        let (_st, app, fx, o) = setup(pool).await;
        // (month offset, kind, amount): C-5 and C-4... are outside / inside the window on purpose
        let seed = [
            (-5, "expense", 900),
            (-3, "expense", 300),
            (-2, "income", 3000),
            (-2, "expense", 600),
            (-1, "income", 3000),
            (-1, "expense", 1200),
        ];
        for (k, kind, amt) in seed {
            add(
                &app,
                &o,
                &fx,
                kind,
                &amt.to_string(),
                &noon(first(k).replace_day(10).unwrap()),
            )
            .await;
        }
        // earlier today, so it is actual and (almost always) in the current month
        add(&app, &o, &fx, "expense", "200", &earlier()).await;
        // a goal 8 months ahead
        add(
            &app,
            &o,
            &fx,
            "expense",
            "5000",
            &noon(first(8).replace_day(15).unwrap()),
        )
        .await;
        // monthly rule starting next month on the 5th
        ok(
            &app,
            &o,
            Method::POST,
            "/api/rules",
            Some(json!({
            "account_id": fx.acc, "kind": "expense", "amount": "400", "freq": "monthly",
            "anchor": first(1).replace_day(5).unwrap().to_string()})),
        )
        .await;

        // independent model, offsets from the current month C = 0
        let actual_exp = |k: i32| -> i64 {
            match k {
                -3 => 300,
                -2 => 600,
                -1 => 1200,
                0 => 200,
                _ => 0,
            }
        };
        let actual_inc = |k: i32| -> i64 {
            match k {
                -2 | -1 => 3000,
                _ => 0,
            }
        };
        let planned_exp = |k: i32| -> i64 { if k >= 1 { 400 } else { 0 } };
        let goal = |k: i32| -> i64 { if k == 8 { 5000 } else { 0 } };
        let mean_exp = (900 + 300 + 600 + 1200) / 6; // C-6..C-1 manual expenses
        let mean_inc = (3000 + 3000) / 6;
        let start = 3000 + 3000 - 900 - 300 - 600 - 1200 - 200;
        for estimates in [true, false] {
            let est_exp = |k: i32| -> i64 {
                if !estimates || k < 0 {
                    0
                } else if k == 0 {
                    mean_exp - 200
                } else {
                    mean_exp
                }
            };
            let est_inc = |k: i32| -> i64 { if !estimates || k < 0 { 0 } else { mean_inc } };
            let from = crate::dates::fmt_ym(first(-3));
            let r = ok(
                &app,
                &o,
                Method::GET,
                &format!("/api/planning?from={from}&months=14&estimates={estimates}"),
                None,
            )
            .await;
            assert_eq!(dec(&r["start_balance"]), Decimal::from(start));
            assert_eq!(r["currency"], "CRC");
            let months = r["months"].as_array().unwrap();
            assert_eq!(months.len(), 14);
            for (i, m) in months.iter().enumerate() {
                let k = i as i32 - 3;
                assert_eq!(m["month"], crate::dates::fmt_ym(first(k)));
                let e = &m["expenses"];
                assert_eq!(
                    dec(&e["actual"]),
                    Decimal::from(actual_exp(k)),
                    "exp actual {k}"
                );
                let pe = if k >= 0 { planned_exp(k) + goal(k) } else { 0 };
                assert_eq!(dec(&e["planned"]), Decimal::from(pe), "exp planned {k}");
                assert_eq!(
                    dec(&e["estimated"]),
                    Decimal::from(est_exp(k)),
                    "exp est {k}"
                );
                assert_eq!(dec(&m["incomes"]["actual"]), Decimal::from(actual_inc(k)));
                assert_eq!(dec(&m["incomes"]["estimated"]), Decimal::from(est_inc(k)));
                // balance: today's + future nets (k >= 0), or minus the actual net after that month
                let bal: i64 = if k >= 0 {
                    start
                        + (0..=k)
                            .map(|j| est_inc(j) - est_exp(j) - planned_exp(j) - goal(j))
                            .sum::<i64>()
                } else {
                    start
                        - (k + 1..=0)
                            .map(|j| actual_inc(j) - actual_exp(j))
                            .sum::<i64>()
                };
                assert_eq!(
                    dec(&m["balance"]),
                    Decimal::from(bal),
                    "balance {k} est={estimates}"
                );
            }
        }
        let r = ok(&app, &o, Method::GET, "/api/planning?months=1", None).await;
        let up = r["upcoming"].as_array().unwrap();
        let rule = up
            .iter()
            .find(|u| u["rule_id"].is_string())
            .expect("rule occurrence listed");
        assert_eq!(rule["date"], first(1).replace_day(5).unwrap().to_string());
        assert_eq!(
            (rule["state"].as_str(), rule["amount"].as_str()),
            (Some("planned"), Some("400.00"))
        );
        let last = (today() + Duration::days(60)).to_string();
        assert!(
            up.iter()
                .all(|u| u["date"].as_str().unwrap() <= last.as_str())
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rule_occurrence_not_double_counted_once_created(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        ok(
            &app,
            &o,
            Method::POST,
            "/api/rules",
            Some(json!({
            "account_id": fx.acc, "kind": "expense", "amount": "500", "freq": "monthly",
            "anchor": today().to_string()})),
        )
        .await;
        let q = format!(
            "/api/planning?from={}&months=1&estimates=false",
            crate::dates::fmt_ym(first(0))
        );
        let spend = |r: &Value| {
            dec(&r["months"][0]["expenses"]["actual"]) + dec(&r["months"][0]["expenses"]["planned"])
        };
        assert_eq!(
            spend(&ok(&app, &o, Method::GET, &q, None).await),
            Decimal::from(500)
        );
        let u = TickUser {
            id: fx.owner,
            timezone: "America/Costa_Rica".into(),
            language: "es".into(),
            monthly_report: false,
            month_start_day: 1,
        };
        assert_eq!(
            recurring(&st, &u, OffsetDateTime::now_utc()).await.unwrap(),
            1
        );
        assert_eq!(
            spend(&ok(&app, &o, Method::GET, &q, None).await),
            Decimal::from(500)
        );
        // the user deletes the created occurrence: it must not come back as a plan either
        let list = ok(
            &app,
            &o,
            Method::GET,
            &format!("/api/entries?month={}", crate::dates::fmt_ym(first(0))),
            None,
        )
        .await;
        let id = list
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["amount"] == "-500.0000")
            .unwrap()["id"]
            .clone();
        ok(
            &app,
            &o,
            Method::DELETE,
            &format!("/api/entries/{}", id.as_str().unwrap()),
            None,
        )
        .await;
        assert_eq!(
            spend(&ok(&app, &o, Method::GET, &q, None).await),
            Decimal::ZERO
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn planning_authz(pool: PgPool) {
        let (_st, app, fx, o) = setup(pool).await;
        add(&app, &o, &fx, "income", "700", &earlier()).await;
        add(
            &app,
            &o,
            &fx,
            "expense",
            "50",
            &noon(today() + Duration::days(3)),
        )
        .await;
        let (s, _, _) = testutil::call(app.clone(), Method::GET, "/api/planning", None, None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let stranger =
            Auth::Cookie(testutil::login(app.clone(), "stranger@x.io", testutil::PW).await);
        let r = ok(&app, &stranger, Method::GET, "/api/planning", None).await;
        assert_eq!(dec(&r["start_balance"]), Decimal::ZERO);
        assert!(r["upcoming"].as_array().unwrap().is_empty());
        assert!(
            r["months"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| dec(&m["expenses"]["planned"]).is_zero()
                    && dec(&m["incomes"]["actual"]).is_zero())
        );
        // a view-only share sees the shared account's money; excluding it hides it
        let v = Auth::Cookie(testutil::login(app.clone(), "viewer@x.io", testutil::PW).await);
        let r = ok(&app, &v, Method::GET, "/api/planning", None).await;
        assert_eq!(dec(&r["start_balance"]), Decimal::from(700));
        let r = ok(
            &app,
            &v,
            Method::GET,
            &format!("/api/planning?exclude={}", fx.acc),
            None,
        )
        .await;
        assert_eq!(dec(&r["start_balance"]), Decimal::ZERO);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn past_balances_are_exact_with_adjustment_and_transfer(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        let other = ok(
            &app,
            &o,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Otra", "currency": "CRC"})),
        )
        .await["id"]
            .clone();
        add(
            &app,
            &o,
            &fx,
            "income",
            "1000",
            &noon(first(-1).replace_day(10).unwrap()),
        )
        .await;
        let transfer = |amount: &str, at: String, key: &str| json!({"from_account": fx.acc, "to_account": other, "amount": amount, "occurred_at": at, "idempotency_key": key});
        ok(
            &app,
            &o,
            Method::POST,
            "/api/transfers",
            Some(transfer(
                "300",
                noon(first(-1).replace_day(12).unwrap()),
                "t1",
            )),
        )
        .await;
        ok(
            &app,
            &o,
            Method::POST,
            "/api/transfers",
            Some(transfer("100", earlier(), "t2")),
        )
        .await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'adjustment', -50, 'CRC', $2, $3)",
            fx.acc,
            OffsetDateTime::now_utc() - Duration::seconds(1),
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let q = format!(
            "/api/planning?from={}&months=3&estimates=false&exclude={}",
            crate::dates::fmt_ym(first(-2)),
            other.as_str().unwrap()
        );
        let r = ok(&app, &o, Method::GET, &q, None).await;
        // now 1000 - 300 - 100 - 50 = 550; end of last month 700; the month before 0
        assert_eq!(dec(&r["start_balance"]), Decimal::from(550));
        let bal: Vec<Decimal> = r["months"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| dec(&m["balance"]))
            .collect();
        assert_eq!(bal, [Decimal::ZERO, Decimal::from(700), Decimal::from(550)]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_to_a_switched_off_account_is_a_month_expense(pool: PgPool) {
        let (_st, app, fx, o) = setup(pool).await;
        let other = ok(
            &app,
            &o,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Otra", "currency": "CRC"})),
        )
        .await["id"]
            .clone();
        let body = json!({"from_account": fx.acc, "to_account": other, "amount": "300",
            "occurred_at": noon(first(-1).replace_day(12).unwrap()), "idempotency_key": "t1"});
        ok(&app, &o, Method::POST, "/api/transfers", Some(body)).await;
        let month = crate::dates::fmt_ym(first(-1));
        let actual = |ex: String| {
            let (app, o, month) = (app.clone(), o.clone(), month.clone());
            async move {
                let q = format!("/api/planning?from={month}&months=2&estimates=false&exclude={ex}");
                let r = ok(&app, &o, Method::GET, &q, None).await;
                dec(&r["months"][0]["expenses"]["actual"])
            }
        };
        assert_eq!(actual(String::new()).await, Decimal::ZERO);
        assert_eq!(
            actual(other.as_str().unwrap().into()).await,
            Decimal::from(300)
        );
        // a future-dated one counts as planned, in both directions
        let day = noon(today() + Duration::days(3));
        let planned_to = json!({"from_account": fx.acc, "to_account": other, "amount": "40",
            "occurred_at": day, "idempotency_key": "t2"});
        let planned_from = json!({"from_account": other, "to_account": fx.acc, "amount": "25",
            "occurred_at": day, "idempotency_key": "t3"});
        ok(&app, &o, Method::POST, "/api/transfers", Some(planned_to)).await;
        ok(&app, &o, Method::POST, "/api/transfers", Some(planned_from)).await;
        let q = format!(
            "/api/planning?estimates=false&exclude={}",
            other.as_str().unwrap()
        );
        let r = ok(&app, &o, Method::GET, &q, None).await;
        let sum = |k: &str| {
            r["months"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| dec(&m[k]["planned"]))
                .sum::<Decimal>()
        };
        assert_eq!(
            (sum("expenses"), sum("incomes")),
            (Decimal::from(40), Decimal::from(25))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn upcoming_states_planned_and_to_confirm(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        add(
            &app,
            &o,
            &fx,
            "expense",
            "70",
            &noon(today() + Duration::days(5)),
        )
        .await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        // an unreviewed bank import (no rule) is not "to confirm", nothing is "overdue"
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, review_state)
             VALUES ($1, 'expense', -9, 'CRC', $2, $3, 'unreviewed')",
            fx.acc, OffsetDateTime::now_utc() - Duration::days(2), fx.owner
        ).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        ok(
            &app,
            &o,
            Method::POST,
            "/api/rules",
            Some(json!({"account_id": fx.acc, "kind": "expense",
            "amount": "500", "freq": "monthly", "variable": true, "anchor": today().to_string()})),
        )
        .await;
        let u = TickUser {
            id: fx.owner,
            timezone: "America/Costa_Rica".into(),
            language: "es".into(),
            monthly_report: false,
            month_start_day: 1,
        };
        recurring(&st, &u, OffsetDateTime::now_utc()).await.unwrap();
        let r = ok(&app, &o, Method::GET, "/api/planning", None).await;
        let states: Vec<(&str, &str)> = r["upcoming"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| (u["state"].as_str().unwrap(), u["amount"].as_str().unwrap()))
            .collect();
        assert!(states.contains(&("planned", "70.00")), "{states:?}");
        assert!(states.contains(&("to_confirm", "500.00")), "{states:?}");
        assert!(
            states.iter().all(|(s, _)| *s != "overdue")
                && !states.iter().any(|(_, a)| *a == "9.00")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn projected_rule_occurrences_for_the_lists(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        let day = first(1) + Duration::days(12);
        let month = crate::dates::fmt_ym(first(1));
        ok(
            &app,
            &o,
            Method::POST,
            "/api/rules",
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "4790",
            "freq": "monthly", "category_id": fx.own_cat, "description": "Cinemax Demo",
            "anchor": day.to_string()}),
            ),
        )
        .await;
        let uri = format!("/api/entries/projected?month={month}");
        let p = ok(&app, &o, Method::GET, &uri, None).await;
        let p = p.as_array().unwrap();
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(p[0]["date"], json!(day.to_string()));
        assert_eq!(p[0]["amount"], "4790.00");
        assert_eq!(p[0]["freq"], "monthly");
        assert_eq!(p[0]["description"], "Cinemax Demo");
        assert_eq!(p[0]["category_id"], json!(fx.own_cat));
        let rule = p[0]["rule_id"].as_str().unwrap().to_string();
        // not in this month, nor in the real list, nor in any total
        let none = ok(
            &app,
            &o,
            Method::GET,
            &format!(
                "/api/entries/projected?month={}",
                crate::dates::fmt_ym(first(0))
            ),
            None,
        )
        .await;
        assert!(none.as_array().unwrap().is_empty());
        let real = ok(
            &app,
            &o,
            Method::GET,
            &format!("/api/entries?month={month}"),
            None,
        )
        .await;
        assert!(real.as_array().unwrap().is_empty());
        let sum = ok(
            &app,
            &o,
            Method::GET,
            &format!("/api/summary?month={month}"),
            None,
        )
        .await;
        assert_eq!(dec(&sum["expenses"]), Decimal::ZERO);
        // an excluded account hides it; a view-only share sees it; a stranger does not (RLS)
        let hidden = ok(
            &app,
            &o,
            Method::GET,
            &format!("{uri}&exclude={}", fx.acc),
            None,
        )
        .await;
        assert!(hidden.as_array().unwrap().is_empty());
        let v = Auth::Cookie(testutil::login(app.clone(), "viewer@x.io", testutil::PW).await);
        assert_eq!(
            ok(&app, &v, Method::GET, &uri, None)
                .await
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let x = Auth::Cookie(testutil::login(app.clone(), "stranger@x.io", testutil::PW).await);
        assert!(
            ok(&app, &x, Method::GET, &uri, None)
                .await
                .as_array()
                .unwrap()
                .is_empty()
        );
        // the job's entry for that day replaces the projection
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, rule_id, occurrence_date)
             VALUES ($1, 'expense', -4790, 'CRC', $2, $3, $4::text::uuid, $5)",
            fx.acc, crate::state::local_midnight(day, "America/Costa_Rica").unwrap(), fx.owner, rule, day
        ).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert!(
            ok(&app, &o, Method::GET, &uri, None)
                .await
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn upcoming_carries_description_and_chip(pool: PgPool) {
        let (_st, app, fx, o) = setup(pool).await;
        ok(
            &app,
            &o,
            Method::POST,
            "/api/rules",
            Some(json!({"account_id": fx.acc, "kind": "expense", "amount": "500",
            "freq": "weekly", "description": "Cinemax Demo", "anchor": (today() + Duration::days(2)).to_string()})),
        )
        .await;
        ok(
            &app,
            &o,
            Method::POST,
            "/api/entries",
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "70",
            "description": "PLAZA EJEMPLO", "occurred_at": noon(today() + Duration::days(4)),
            "idempotency_key": "v1", "installments": 2}),
            ),
        )
        .await;
        let r = ok(&app, &o, Method::GET, "/api/planning", None).await;
        let up = r["upcoming"].as_array().unwrap();
        let rule = up.iter().find(|u| u["rule_id"].is_string()).unwrap();
        assert_eq!(rule["description"], "Cinemax Demo");
        assert_eq!(rule["freq"], "weekly");
        let cuota = up
            .iter()
            .find(|u| u["description"] == "PLAZA EJEMPLO")
            .unwrap();
        assert_eq!(cuota["installment"], json!({"no": 1, "n": 2}));
        assert!(cuota["freq"].is_null());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn months_over_28_is_400(pool: PgPool) {
        let (_st, app, _fx, o) = setup(pool).await;
        let from = crate::dates::fmt_ym(first(-3));
        for q in [
            "months=29".to_string(),
            "months=0".into(),
            format!("from={}", crate::dates::fmt_ym(first(-4))),
            format!("from={}&months=28", crate::dates::fmt_ym(first(0))),
            "from=2026-13".into(),
            "exclude=nope".into(),
        ] {
            let (s, b) = call(&app, &o, Method::GET, &format!("/api/planning?{q}"), None).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{q}: {b}");
        }
        // the widest window is allowed: 3 back + current + 24 ahead = 28
        let (s, b) = call(
            &app,
            &o,
            Method::GET,
            &format!("/api/planning?from={from}&months=28"),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }

    // ---- recurring transfers ----

    fn tick_user(fx: &Fx) -> TickUser {
        TickUser {
            id: fx.owner,
            timezone: "America/Costa_Rica".into(),
            language: "es".into(),
            monthly_report: false,
            month_start_day: 1,
        }
    }

    async fn new_account(app: &axum::Router, o: &Auth, name: &str, currency: &str) -> String {
        let b = ok(
            app,
            o,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": name, "currency": currency, "initial_balance": "100000"})),
        )
        .await;
        b["id"].as_str().unwrap().to_string()
    }

    async fn transfer_rule(
        app: &axum::Router,
        o: &Auth,
        from: &str,
        to: &str,
    ) -> (StatusCode, Value) {
        call(
            app,
            o,
            Method::POST,
            "/api/rules",
            Some(
                json!({"account_id": from, "to_account_id": to, "kind": "transfer", "amount": "500",
                        "freq": "monthly", "anchor": today().to_string()}),
            ),
        )
        .await
    }

    async fn legs(app: &axum::Router, o: &Auth) -> Vec<Value> {
        let l = ok(
            app,
            o,
            Method::GET,
            &format!("/api/entries?month={}", crate::dates::fmt_ym(first(0))),
            None,
        )
        .await;
        l.as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "transfer")
            .cloned()
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_rule_job_writes_both_legs_once(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        let acc = fx.acc.to_string();
        let b = new_account(&app, &o, "Ahorros", "CRC").await;
        let (s, rule) = transfer_rule(&app, &o, &acc, &b).await;
        assert_eq!(s, StatusCode::CREATED, "{rule}");
        assert_eq!(rule["kind"], "transfer");
        assert_eq!(rule["to_account_id"], b.as_str());
        let u = tick_user(&fx);
        assert_eq!(
            recurring(&st, &u, OffsetDateTime::now_utc()).await.unwrap(),
            1
        );
        assert_eq!(
            recurring(&st, &u, OffsetDateTime::now_utc()).await.unwrap(),
            0
        );
        // even with the job's progress forgotten, the (rule, date) slot is taken: nothing is written twice
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!("UPDATE recurrence_rule SET done_through = NULL")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            recurring(&st, &u, OffsetDateTime::now_utc()).await.unwrap(),
            0
        );
        let l = legs(&app, &o).await;
        let mut amounts: Vec<_> = l
            .iter()
            .map(|e| e["amount"].as_str().unwrap().to_string())
            .collect();
        amounts.sort();
        assert_eq!(amounts, ["-500.0000", "500.0000"]);
        // the occurrence waits for confirmation on the outgoing leg
        assert_eq!(
            l.iter()
                .filter(|e| e["review_state"] == "unreviewed")
                .count(),
            1
        );
        // the rule link sits on the outgoing leg only
        assert_eq!(l.iter().filter(|e| !e["rule_id"].is_null()).count(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_rule_cross_currency_converts_and_confirms(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ($1, 'USD', 'CRC', 500, 510, 'manual')",
            today()
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let usd = new_account(&app, &o, "Dolares", "USD").await;
        let (s, _) = transfer_rule(&app, &o, &usd, &fx.acc.to_string()).await;
        assert_eq!(s, StatusCode::CREATED);
        // sent 500 USD -> received at the highest rate for the direction (510)
        recurring(&st, &tick_user(&fx), OffsetDateTime::now_utc())
            .await
            .unwrap();
        let l = legs(&app, &o).await;
        let inn = l
            .iter()
            .find(|e| !e["amount"].as_str().unwrap().starts_with('-'))
            .unwrap();
        assert_eq!(inn["amount"], "255000.0000");
        let out = l.iter().find(|e| e["amount"] == "-500.0000").unwrap();
        assert_eq!(out["review_state"], "unreviewed");
        let plan = ok(&app, &o, Method::GET, "/api/planning", None).await;
        let row = plan["upcoming"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["kind"] == "transfer")
            .unwrap();
        assert_eq!(row["state"], "to_confirm");
        assert_eq!(row["from_account"], "Dolares");
        assert_eq!(row["to_account"], "Casa");
        assert_eq!(row["amount_to"], "255000.00");
        assert_eq!(row["currency_to"], "CRC");
        // confirming with a corrected received amount edits the pair and clears the flag
        let id = row["entry_id"].as_str().unwrap();
        ok(
            &app,
            &o,
            Method::PATCH,
            &format!("/api/transfers/{id}"),
            Some(json!({"amount_to": "254000"})),
        )
        .await;
        let l = legs(&app, &o).await;
        assert!(l.iter().any(|e| e["amount"] == "254000.0000"));
        assert!(l.iter().all(|e| e["review_state"] == "none"));
        let plan = ok(&app, &o, Method::GET, "/api/planning", None).await;
        assert!(
            plan["upcoming"]
                .as_array()
                .unwrap()
                .iter()
                .all(|u| u["state"] != "to_confirm")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_rule_without_a_rate_retries_instead_of_skipping(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        let usd = new_account(&app, &o, "Dolares", "USD").await;
        let (s, _) = transfer_rule(&app, &o, &fx.acc.to_string(), &usd).await;
        assert_eq!(s, StatusCode::CREATED);
        assert_eq!(
            recurring(&st, &tick_user(&fx), OffsetDateTime::now_utc())
                .await
                .unwrap(),
            0
        );
        assert!(legs(&app, &o).await.is_empty());
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ($1, 'USD', 'CRC', 500, 510, 'manual')",
            today()
        )
        .execute(&st.pool)
        .await
        .unwrap();
        assert_eq!(
            recurring(&st, &tick_user(&fx), OffsetDateTime::now_utc())
                .await
                .unwrap(),
            1
        );
        assert_eq!(legs(&app, &o).await.len(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_rule_validation_and_authz(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        let acc = fx.acc.to_string();
        let b = new_account(&app, &o, "Ahorros", "CRC").await;
        let eur = new_account(&app, &o, "Euros", "EUR").await;
        let usd = new_account(&app, &o, "Dolares", "USD").await;
        let code = |v: &Value| v["code"].as_str().map(str::to_string);
        // shape errors
        for (body, want) in [
            (
                json!({"account_id": acc, "kind": "transfer", "amount": "5", "freq": "monthly", "anchor": "2026-11-20"}),
                "to_account_required",
            ),
            (
                json!({"account_id": acc, "to_account_id": acc, "kind": "transfer", "amount": "5", "freq": "monthly", "anchor": "2026-11-20"}),
                "same_account",
            ),
            (
                json!({"account_id": acc, "to_account_id": b, "kind": "expense", "amount": "5", "freq": "monthly", "anchor": "2026-11-20"}),
                "to_account_unexpected",
            ),
            (
                json!({"account_id": acc, "to_account_id": b, "kind": "transfer", "amount": "5", "freq": "monthly", "anchor": "2026-11-20", "variable": true}),
                "invalid_transfer_rule",
            ),
            (
                json!({"account_id": eur, "to_account_id": usd, "kind": "transfer", "amount": "5", "freq": "monthly", "anchor": "2026-11-20"}),
                "transfer_rule_no_rate",
            ),
        ] {
            let (s, e) = call(&app, &o, Method::POST, "/api/rules", Some(body)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
            assert_eq!(code(&e).as_deref(), Some(want), "{e}");
        }
        // the owner shares Ahorros view-only and Casa edit (fixture): the editor writes only one side
        let editor = Auth::Cookie(testutil::login(app.clone(), "editor@x.io", testutil::PW).await);
        let viewer = Auth::Cookie(testutil::login(app.clone(), "viewer@x.io", testutil::PW).await);
        let stranger =
            Auth::Cookie(testutil::login(app.clone(), "stranger@x.io", testutil::PW).await);
        ok(
            &app,
            &o,
            Method::PUT,
            &format!("/api/accounts/{b}/shares"),
            Some(json!({"email": "editor@x.io", "permission": "view"})),
        )
        .await;
        let (s, _) = transfer_rule(&app, &editor, &acc, &b).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "view-only destination");
        // an unshared destination does not exist for the editor
        let (s, _) = transfer_rule(&app, &editor, &acc, &usd).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = transfer_rule(&app, &viewer, &acc, &b).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = transfer_rule(&app, &stranger, &acc, &b).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // an editor's own account as destination: the owner's job could not write it, so it is refused
        let mine = new_account(&app, &editor, "Mio", "CRC").await;
        let (s, e) = transfer_rule(&app, &editor, &acc, &mine).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
        assert_eq!(code(&e).as_deref(), Some("transfer_rule_same_owner"));
        // a rule the editor sees but cannot write both sides of can be neither changed nor deleted by them
        let (_, rule) = transfer_rule(&app, &o, &acc, &b).await;
        let rid = rule["id"].as_str().unwrap();
        let (s, _) = call(
            &app,
            &editor,
            Method::PATCH,
            &format!("/api/rules/{rid}"),
            Some(json!({"amount": "9"})),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, _) = call(
            &app,
            &editor,
            Method::DELETE,
            &format!("/api/rules/{rid}"),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let _ = st;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_rule_never_counts_as_income_or_expense(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        let acc = fx.acc.to_string();
        let b = new_account(&app, &o, "Ahorros", "CRC").await;
        let q = "/api/planning?estimates=false";
        let before = ok(&app, &o, Method::GET, q, None).await;
        let last = |r: &Value| dec(&r["months"].as_array().unwrap().last().unwrap()["balance"]);
        let ex_b = format!("{q}&exclude={b}");
        let ex_a = format!("{q}&exclude={acc}");
        let (base_no_dest, base_no_src) = (
            last(&ok(&app, &o, Method::GET, &ex_b, None).await),
            last(&ok(&app, &o, Method::GET, &ex_a, None).await),
        );
        // one occurrence, three days from now (end_date = anchor)
        let day = (today() + Duration::days(3)).to_string();
        ok(
            &app,
            &o,
            Method::POST,
            "/api/rules",
            Some(
                json!({"account_id": acc, "to_account_id": b, "kind": "transfer", "amount": "700",
                        "freq": "monthly", "anchor": day, "end_date": day}),
            ),
        )
        .await;
        let after = ok(&app, &o, Method::GET, q, None).await;
        assert_eq!(
            before["months"], after["months"],
            "all accounts: nothing changes"
        );
        let rows = |r: &Value| {
            r["upcoming"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|u| u["kind"] == "transfer")
                .cloned()
                .collect::<Vec<_>>()
        };
        let row = rows(&after).pop().unwrap();
        assert_eq!(row["from_account"], "Casa");
        assert_eq!(row["to_account"], "Ahorros");
        assert!(row["amount_to"].is_null());
        assert_eq!(rows(&after).len(), 1);
        // per-account views still see the movement: the last month's projected balance moves by the amount
        let no_dest = ok(&app, &o, Method::GET, &ex_b, None).await;
        let no_src = ok(&app, &o, Method::GET, &ex_a, None).await;
        assert_eq!(base_no_dest - last(&no_dest), Decimal::from(700));
        assert_eq!(last(&no_src) - base_no_src, Decimal::from(700));
        assert_eq!(rows(&no_dest).len(), 1);
        assert_eq!(rows(&no_src).len(), 1);
        let _ = st;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_rule_with_one_side_switched_off_is_planned_expense_or_income(pool: PgPool) {
        let (_st, app, fx, o) = setup(pool).await;
        let acc = fx.acc.to_string();
        let b = new_account(&app, &o, "Ahorros", "CRC").await;
        let day = (today() + Duration::days(3)).to_string();
        for (from, to, amount) in [(&acc, &b, "700"), (&b, &acc, "300")] {
            ok(
                &app,
                &o,
                Method::POST,
                "/api/rules",
                Some(
                    json!({"account_id": from, "to_account_id": to, "kind": "transfer", "amount": amount,
                           "freq": "monthly", "anchor": day, "end_date": day}),
                ),
            )
            .await;
        }
        // (planned expenses, planned incomes, last projected balance) over the window
        let view = |exclude: String| {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let r = ok(
                    &app,
                    &o,
                    Method::GET,
                    &format!("/api/planning?estimates=false&exclude={exclude}"),
                    None,
                )
                .await;
                let sum = |k: &str| {
                    r["months"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|m| dec(&m[k]["planned"]))
                        .sum::<Decimal>()
                };
                let last = dec(&r["months"].as_array().unwrap().last().unwrap()["balance"])
                    - dec(&r["start_balance"]);
                (sum("expenses"), sum("incomes"), last)
            }
        };
        // both visible: neither rule counts
        let (e, i, all) = view(String::new()).await;
        assert_eq!((e, i), (Decimal::ZERO, Decimal::ZERO));
        // Ahorros switched off: the rule into it is an expense, the one out of it an income
        let (e, i, off) = view(b.clone()).await;
        assert_eq!((e, i), (Decimal::from(700), Decimal::from(300)));
        // and it moves the visible account's balance by the same net amount
        assert_eq!((off, all), (Decimal::from(-400), Decimal::ZERO));
        // both switched off: nothing left to count
        let (e, i, _) = view(format!("{acc},{b}")).await;
        assert_eq!((e, i), (Decimal::ZERO, Decimal::ZERO));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleting_a_transfer_rule_keeps_made_pairs_and_deleting_an_occurrence_takes_both_legs(
        pool: PgPool,
    ) {
        let (st, app, fx, o) = setup(pool).await;
        let b = new_account(&app, &o, "Ahorros", "CRC").await;
        let (_, rule) = transfer_rule(&app, &o, &fx.acc.to_string(), &b).await;
        recurring(&st, &tick_user(&fx), OffsetDateTime::now_utc())
            .await
            .unwrap();
        let rid = rule["id"].as_str().unwrap();
        ok(&app, &o, Method::DELETE, &format!("/api/rules/{rid}"), None).await;
        let l = legs(&app, &o).await;
        assert_eq!(l.len(), 2, "the pair stays as an ordinary transfer");
        assert!(l.iter().all(|e| e["rule_id"].is_null()));
        let id = l[0]["id"].as_str().unwrap();
        ok(
            &app,
            &o,
            Method::DELETE,
            &format!("/api/entries/{id}"),
            None,
        )
        .await;
        assert!(legs(&app, &o).await.is_empty());
    }
}
