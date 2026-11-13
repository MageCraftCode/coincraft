//! `GET /api/planning`: the balance projection of the Planificación screen. Actuals are counted
//! like Resumen (`summary::count`); the future is planned entries + rule occurrences not created
//! yet + (optionally) a flat estimate.

use crate::{
    AppState,
    db::as_user,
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
use chrono::{Datelike, Days, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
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
    /// `expense` or `income`.
    pub kind: String,
    /// Positive magnitude in `currency`.
    pub amount: String,
    pub currency: String,
    pub name: String,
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

fn month_arg(s: &str) -> Result<NaiveDate, AppError> {
    NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d")
        .ok()
        .filter(|d| d.format("%Y-%m").to_string() == s)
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
    let zone: chrono_tz::Tz = tz.parse().unwrap_or(chrono_tz::UTC);
    let now = Utc::now();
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
    let window: Vec<NaiveDate> = (0..n as i32).filter_map(|i| add_months(from, i)).collect();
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
    let exclude = parse_exclude(q.exclude.as_deref())?;
    let horizon = today + Days::new(60);
    // Last day we need: the window's, or the 60-day upcoming list's.
    let end = add_months(last, 1)
        .and_then(|l| period_start(l, sd).pred_opt())
        .ok_or(bad_date())?
        .max(horizon);
    let window_lo = from.min(current);
    let est_from = period_start(add_months(current, -6).ok_or(AppError::Internal)?, sd);
    let (Some(fetch_from), Some(fetch_to)) = (
        local_midnight(est_from, tz),
        local_midnight(end + Days::new(1), tz),
    ) else {
        return Err(bad_date());
    };

    let mut tx = as_user(&st.pool, u.id).await?;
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
    let accounts: Vec<_> = account_out(&mut tx, None)
        .await?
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
    let occs = rule_occurrences(
        &mut tx,
        tz,
        exclude.as_deref(),
        None,
        local_date(fetch_from, tz),
        end,
    )
    .await?;
    let rates = sharing::load_rates(&mut tx, sharing::cr_date(now), sharing::cr_date(now)).await?;
    tx.commit().await?;

    let rule_entries: HashSet<Uuid> = made.iter().map(|m| m.id).collect();
    let mut agg: BTreeMap<NaiveDate, Agg> = BTreeMap::new();
    let mut upcoming = Vec::new();
    let name =
        |cat: Option<&str>, desc: &str| cat.filter(|c| !c.is_empty()).unwrap_or(desc).to_string();
    for e in &entries {
        let planned = e.occurred_at > now;
        // MAX_UTC: a planned entry counts in its month, converted at the latest rate.
        let at = if planned {
            chrono::DateTime::<Utc>::MAX_UTC
        } else {
            now
        };
        if let Count::Counted {
            day,
            expense,
            amount,
        } = count(e, &zone, at)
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
        let date = local_date(e.occurred_at, tz);
        let state = match (planned, e.review_state.as_str()) {
            (true, _) if date <= horizon => "planned",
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
    for o in &occs {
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
        let a = agg.entry(label_of(o.day, sd)).or_default();
        a.planned[if expense { EXPENSE } else { INCOME }] += main_amount;
        if o.day <= horizon {
            upcoming.push(UpcomingOut {
                entry_id: None,
                rule_id: Some(o.rule_id),
                date: o.day.to_string(),
                kind: o.kind.clone(),
                amount: money::fmt2(o.amount),
                currency: o.currency.clone(),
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
        q.estimates.unwrap_or(true),
    );
    Ok(Json(PlanningOut {
        currency: main,
        today: today.to_string(),
        start_balance: money::fmt2(start_balance),
        months: rows
            .iter()
            .map(|r| {
                let (from, to) =
                    period_bounds(r.month.year(), r.month.month(), sd).unwrap_or_default();
                PlanMonthOut {
                    month: r.month.format("%Y-%m").to_string(),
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
    pub day: NaiveDate,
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

/// Dates of the visible rules (RLS) from `from` to `end` (inclusive, local) whose entry does not exist
/// yet, in rule order. Never creates entries: the job does that on the day (ON CONFLICT rule_id, date).
pub(crate) async fn rule_occurrences(
    tx: &mut sqlx::PgConnection,
    tz: &str,
    exclude: Option<&[Uuid]>,
    account: Option<Uuid>,
    from: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<Occurrence>, AppError> {
    let made: HashSet<(Uuid, NaiveDate)> = sqlx::query!(
        "SELECT rule_id AS \"rule_id!\", occurrence_date AS \"day!\" FROM entry
         WHERE rule_id IS NOT NULL AND occurrence_date >= $1",
        from
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|m| (m.rule_id, m.day))
    .collect();
    let rules = sqlx::query!(
        r#"SELECT r.id, r.account_id, r.kind, r.amount, r.currency, r.description, r.variable,
                  r.freq, r.interval, r.anchor, r.end_date, r.created_at, r.done_through,
                  r.category_id, (SELECT c.name FROM category c WHERE c.id = r.category_id) AS "category?",
                  (SELECT e.amount FROM entry e WHERE e.rule_id = r.id
                   ORDER BY e.occurrence_date DESC LIMIT 1) AS "latest?"
           FROM recurrence_rule r
           WHERE ($1::uuid[] IS NULL OR NOT r.account_id = ANY($1))
             AND ($2::uuid IS NULL OR r.account_id = $2)"#,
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
        let mut start = r.anchor.max(local_date(r.created_at, tz)).max(from);
        if let Some(done) = r.done_through {
            start = start.max(done + Days::new(1));
        }
        let amount = r.latest.filter(|_| r.variable).unwrap_or(r.amount).abs();
        for day in occurrences(freq, r.interval as u32, r.anchor, r.end_date, start, end) {
            if made.contains(&(r.id, day)) {
                continue;
            }
            out.push(Occurrence {
                rule_id: r.id,
                account_id: r.account_id,
                day,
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
    use chrono::{Datelike, Days, Duration, Months, NaiveDate, Utc};
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    const TZ: chrono_tz::Tz = chrono_tz::America::Costa_Rica;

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

    fn today() -> NaiveDate {
        Utc::now().with_timezone(&TZ).date_naive()
    }

    fn first(back: i32) -> NaiveDate {
        let c = today().with_day(1).unwrap();
        if back >= 0 {
            c + Months::new(back as u32)
        } else {
            c - Months::new(back.unsigned_abs())
        }
    }

    /// A minute ago, but never before today's local midnight (the clock may be at 00:00).
    fn earlier() -> String {
        let mid = crate::state::local_midnight(today(), "America/Costa_Rica").unwrap();
        (Utc::now() - Duration::minutes(1)).max(mid).to_rfc3339()
    }

    fn noon(d: NaiveDate) -> String {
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
        let m7 = cur + Months::new(7);
        let m8 = cur + Months::new(8);
        // 14th of month M8 closes period M7; the 15th opens M8.
        add(
            &app,
            &o,
            &fx,
            "expense",
            "5000",
            &noon(m8.with_day(14).unwrap()),
        )
        .await;
        add(
            &app,
            &o,
            &fx,
            "expense",
            "7000",
            &noon(m8.with_day(15).unwrap()),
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
        let row = |m: NaiveDate| {
            let k = m.format("%Y-%m").to_string();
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
            format!("{}", m8.with_day(15).unwrap()).as_str()
        );
        assert_eq!(
            r["months"][3]["month"],
            cur.format("%Y-%m").to_string().as_str()
        );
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
                &noon(first(k).with_day(10).unwrap()),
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
            &noon(first(8).with_day(15).unwrap()),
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
            "anchor": first(1).with_day(5).unwrap().to_string()})),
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
            let from = first(-3).format("%Y-%m").to_string();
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
                assert_eq!(m["month"], first(k).format("%Y-%m").to_string());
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
        assert_eq!(rule["date"], first(1).with_day(5).unwrap().to_string());
        assert_eq!(
            (rule["state"].as_str(), rule["amount"].as_str()),
            (Some("planned"), Some("400.00"))
        );
        let last = today().checked_add_days(Days::new(60)).unwrap().to_string();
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
            first(0).format("%Y-%m")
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
        assert_eq!(recurring(&st, &u, Utc::now()).await.unwrap(), 1);
        assert_eq!(
            spend(&ok(&app, &o, Method::GET, &q, None).await),
            Decimal::from(500)
        );
        // the user deletes the created occurrence: it must not come back as a plan either
        let list = ok(
            &app,
            &o,
            Method::GET,
            &format!("/api/entries?month={}", first(0).format("%Y-%m")),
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
            &noon(today() + Days::new(3)),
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
            &noon(first(-1).with_day(10).unwrap()),
        )
        .await;
        let transfer = |amount: &str, at: String, key: &str| json!({"from_account": fx.acc, "to_account": other, "amount": amount, "occurred_at": at, "idempotency_key": key});
        ok(
            &app,
            &o,
            Method::POST,
            "/api/transfers",
            Some(transfer("300", noon(first(-1).with_day(12).unwrap()), "t1")),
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
            Utc::now() - Duration::seconds(1),
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let q = format!(
            "/api/planning?from={}&months=3&estimates=false&exclude={}",
            first(-2).format("%Y-%m"),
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
    async fn upcoming_states_planned_and_to_confirm(pool: PgPool) {
        let (st, app, fx, o) = setup(pool).await;
        add(
            &app,
            &o,
            &fx,
            "expense",
            "70",
            &noon(today() + Days::new(5)),
        )
        .await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        // an unreviewed bank import (no rule) is not "to confirm", nothing is "overdue"
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, review_state)
             VALUES ($1, 'expense', -9, 'CRC', $2, $3, 'unreviewed')",
            fx.acc, Utc::now() - Duration::days(2), fx.owner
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
        recurring(&st, &u, Utc::now()).await.unwrap();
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
        let day = first(1) + Days::new(12);
        let month = first(1).format("%Y-%m");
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
            &format!("/api/entries/projected?month={}", first(0).format("%Y-%m")),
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
            "freq": "weekly", "description": "Cinemax Demo", "anchor": (today() + Days::new(2)).to_string()})),
        )
        .await;
        ok(
            &app,
            &o,
            Method::POST,
            "/api/entries",
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "70",
            "description": "PLAZA EJEMPLO", "occurred_at": noon(today() + Days::new(4)),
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
        let from = first(-3).format("%Y-%m");
        for q in [
            "months=29".to_string(),
            "months=0".into(),
            format!("from={}", first(-4).format("%Y-%m")),
            format!("from={}&months=28", first(0).format("%Y-%m")),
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
}
