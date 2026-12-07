//! `GET /api/summary`: the Resumen totals of a range, in the viewer's main currency.

use crate::{
    AppState,
    db::as_user_snapshot,
    error::{ApiQuery, AppError},
    money,
    routes::entries::{parse_exclude, range},
    session::AuthUser,
    sharing::Filter,
    summary::{summarize, today},
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use time::Date;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SummaryQuery {
    from: Option<String>,
    to: Option<String>,
    month: Option<String>,
    /// Comma-separated account ids to leave out.
    exclude: Option<String>,
    /// Include planned incomes and expenses and their amounts in totals.
    include_planned: Option<bool>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct DayOut {
    pub date: String,
    pub expenses: String,
    pub incomes: String,
    /// The portion of expenses attributable to planned items.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planned_expenses: Option<String>,
    /// The portion of incomes attributable to planned items.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planned_incomes: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct CategorySum {
    pub id: Option<Uuid>,
    pub name: String,
    pub kind: String,
    pub sum: String,
    pub count: i64,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SummaryOut {
    /// The viewer's main currency.
    pub currency: String,
    /// Local dates `YYYY-MM-DD`; `to` is exclusive.
    pub from: String,
    pub to: String,
    pub today: String,
    /// Positive magnitude, 2 decimals.
    pub expenses: String,
    pub incomes: String,
    /// `incomes - expenses`, signed.
    pub left: String,
    /// Every local day of the range, zeros included.
    pub days: Vec<DayOut>,
    /// Sorted by sum descending, then name.
    pub categories: Vec<CategorySum>,
    /// Entries skipped for lack of an FX rate.
    pub missing_rate: i64,
    /// Visible entries still to review, all time.
    pub to_review: i64,
    /// Notifications neither read nor dismissed, whatever the period.
    pub unread: i64,
}

fn local_date(at: OffsetDateTime, tz: &str) -> Date {
    crate::tz::local_date(at, &crate::tz::Tz::parse_or_utc(tz))
}

/// `GET /api/summary?month=YYYY-MM` or `?from&to` `[&exclude=<account>,…]`: same range rules
/// as `GET /api/entries`.
#[utoipa::path(get, path = "/summary", params(SummaryQuery), responses((status = 200, body = SummaryOut)))]
pub async fn summary(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<SummaryQuery>,
) -> Result<Json<SummaryOut>, AppError> {
    let tz = &u.timezone;
    let (from, to) = range(
        q.month.as_deref(),
        q.from.as_deref(),
        q.to.as_deref(),
        tz,
        u.month_start_day,
    )?;
    let (from_day, to_day) = (local_date(from, tz), local_date(to, tz));
    let now = OffsetDateTime::now_utc();
    let mut tx = as_user_snapshot(&st.pool, u.id).await?;
    let exclude = parse_exclude(&mut tx, q.exclude.as_deref()).await?;
    let entries = super::planned_entries::load(
        &mut tx,
        &Filter {
            from: Some(from),
            to: Some(to),
            exclude,
            ..Filter::default()
        },
        now,
        q.include_planned,
    )
    .await?;
    let to_review =
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM entry WHERE review_state <> 'none'"#)
            .fetch_one(&mut *tx)
            .await?;
    let unread = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM notification WHERE read_at IS NULL AND dismissed_at IS NULL"#
    )
    .fetch_one(&mut *tx)
    .await?;
    let currency = sqlx::query_scalar!("SELECT main_currency FROM app_user WHERE id = $1", u.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    let s = summarize(
        &entries,
        from_day,
        to_day,
        tz,
        now,
        q.include_planned.unwrap_or(false),
    );
    Ok(Json(SummaryOut {
        currency,
        from: from_day.to_string(),
        to: to_day.to_string(),
        today: today(tz, now).to_string(),
        expenses: money::fmt2(s.expenses),
        incomes: money::fmt2(s.incomes),
        left: money::fmt2(s.incomes - s.expenses),
        days: s
            .days
            .into_iter()
            .map(|d| DayOut {
                date: d.date.to_string(),
                expenses: money::fmt2(d.expenses),
                incomes: money::fmt2(d.incomes),
                planned_expenses: (!d.planned_expenses.is_zero())
                    .then(|| money::fmt2(d.planned_expenses)),
                planned_incomes: (!d.planned_incomes.is_zero())
                    .then(|| money::fmt2(d.planned_incomes)),
            })
            .collect(),
        categories: s
            .categories
            .into_iter()
            .map(|c| CategorySum {
                id: c.id,
                name: c.name,
                kind: c.kind.into(),
                sum: money::fmt2(c.sum),
                count: c.count,
            })
            .collect(),
        missing_rate: s.missing_rate,
        to_review,
        unread,
    }))
}

#[cfg(test)]
mod tests {
    use crate::testutil::{self, Auth};
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    async fn get(app: &axum::Router, a: &Auth, q: &str) -> (StatusCode, Value) {
        testutil::call_as(
            app.clone(),
            Method::GET,
            &format!("/api/summary?{q}"),
            a,
            None,
        )
        .await
    }

    async fn cookie(app: &axum::Router, email: &str) -> Auth {
        Auth::Cookie(testutil::login(app.clone(), email, testutil::PW).await)
    }

    async fn post(app: &axum::Router, a: &Auth, body: Value) -> Value {
        let (s, b) =
            testutil::call_as(app.clone(), Method::POST, "/api/entries", a, Some(body)).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        b
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn summary_month_totals(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        post(
            &app,
            &o,
            json!({"account_id": fx.acc, "kind": "income", "amount": "5000",
            "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": "i1"}),
        )
        .await;
        let (s, b) = get(&app, &o, "month=2026-10").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            (
                b["currency"].as_str(),
                b["from"].as_str(),
                b["to"].as_str(),
                b["expenses"].as_str(),
                b["incomes"].as_str(),
                b["left"].as_str(),
                b["days"].as_array().map(Vec::len),
                b["categories"][1]["name"].as_str(),
                b["categories"][1]["sum"].as_str(),
            ),
            (
                Some("CRC"),
                Some("2026-10-01"),
                Some("2026-11-01"),
                Some("1000.00"),
                Some("5000.00"),
                Some("4000.00"),
                Some(31),
                Some("Comida"),
                Some("1000.00"),
            )
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn future_entry_is_listed_planned_but_not_summed(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let e = post(
            &app,
            &o,
            json!({"account_id": fx.acc, "kind": "expense", "amount": "70",
            "occurred_at": "2099-03-10T15:00:00Z", "idempotency_key": "fut"}),
        )
        .await;
        assert_eq!(e["planned"], true);
        let (_, b) = get(&app, &o, "month=2099-03").await;
        assert_eq!(b["expenses"].as_str(), Some("0.00"));
        let past = post(
            &app,
            &o,
            json!({"account_id": fx.acc, "kind": "expense", "amount": "7",
            "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": "pst"}),
        )
        .await;
        assert_eq!(past["planned"], false);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn summary_exclude_account(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, acc) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/accounts",
            &o,
            Some(json!({"name": "Otra", "currency": "CRC"})),
        )
        .await;
        post(
            &app,
            &o,
            json!({"account_id": acc["id"], "kind": "expense", "amount": "300",
            "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": "e2"}),
        )
        .await;
        let (_, all) = get(&app, &o, "month=2026-10").await;
        assert_eq!(all["expenses"], "1300.00");
        let (_, b) = get(
            &app,
            &o,
            &format!("month=2026-10&exclude={}", acc["id"].as_str().unwrap()),
        )
        .await;
        assert_eq!(b["expenses"], "1000.00");
        let (_, b) = get(&app, &o, &format!("month=2026-10&exclude={}", fx.acc)).await;
        assert_eq!(b["expenses"], "300.00");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn hidden_account_is_the_default_exclude_and_its_transfers_count(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let call = |m, p: &'static str, b| testutil::call_as(app.clone(), m, p, &o, b);
        let (_, acc) = call(
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Ahorro", "currency": "CRC"})),
        )
        .await;
        let ahorro = acc["id"].as_str().unwrap().to_owned();
        let tr = |from: &str, to: &str, amount: &str, key: &str| {
            json!({"from_account": from, "to_account": to, "amount": amount,
                   "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": key})
        };
        let fxacc = fx.acc.to_string();
        let (s, _) = call(
            Method::POST,
            "/api/transfers",
            Some(tr(&fxacc, &ahorro, "500", "a")),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let (s, _) = call(
            Method::POST,
            "/api/transfers",
            Some(tr(&ahorro, &fxacc, "200", "b")),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);

        // nothing hidden: both transfers are two-sided and skipped
        let (_, b) = get(&app, &o, "month=2026-10").await;
        assert_eq!(
            (b["expenses"].as_str(), b["incomes"].as_str()),
            (Some("1000.00"), Some("0.00"))
        );

        let (s, me) = call(
            Method::PATCH,
            "/api/me",
            Some(json!({"hidden_accounts": [ahorro]})),
        )
        .await;
        assert_eq!(
            (s, me["hidden_accounts"][0].as_str()),
            (StatusCode::OK, Some(ahorro.as_str()))
        );
        let (_, list) = call(Method::GET, "/api/accounts", None).await;
        let hidden: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|a| {
                (
                    a["name"].as_str().unwrap().to_owned(),
                    a["hidden"].as_bool().unwrap(),
                )
            })
            .collect();
        assert!(hidden.contains(&("Ahorro".into(), true)));
        assert!(hidden.iter().any(|(_, h)| !h));

        // no `exclude` param: the stored set applies; the legs to/from it count by sign
        let (_, b) = get(&app, &o, "month=2026-10").await;
        assert_eq!(
            (b["expenses"].as_str(), b["incomes"].as_str()),
            (Some("1500.00"), Some("200.00"))
        );
        // an explicit empty `exclude=` overrides it
        let (_, b) = get(&app, &o, "month=2026-10&exclude=").await;
        assert_eq!(
            (b["expenses"].as_str(), b["incomes"].as_str()),
            (Some("1000.00"), Some("0.00"))
        );

        let (_, g) = call(Method::GET, "/api/graphs?kind=expense&month=2026-10", None).await;
        let t = g["categories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "Transfers")
            .unwrap();
        assert_eq!(
            (t["id"].as_str(), t["sum"].as_str()),
            (Some("00000000-0000-0000-0000-000000000000"), Some("500.00"))
        );
        let (_, g) = call(
            Method::GET,
            "/api/graphs/entries?kind=expense&month=2026-10&category=00000000-0000-0000-0000-000000000000",
            None,
        )
        .await;
        assert_eq!(g["count"], 1);

        // the stored leg flag: only the visible side of a transfer into an excluded account
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let ex = Some(vec![ahorro.parse().unwrap()]);
        let f = |exclude| crate::sharing::Filter {
            exclude,
            ..Default::default()
        };
        let v = crate::sharing::entries_where(&mut tx, &f(ex))
            .await
            .unwrap();
        let t: Vec<_> = v.iter().filter(|e| e.kind == "transfer").collect();
        assert_eq!((t.len(), t.iter().all(|e| e.pair_excluded)), (2, true));
        let v = crate::sharing::entries_where(&mut tx, &f(None))
            .await
            .unwrap();
        assert!(v.iter().all(|e| !e.pair_excluded));
        tx.rollback().await.unwrap();

        // pruned: an empty set clears it
        let (_, me) = call(
            Method::PATCH,
            "/api/me",
            Some(json!({"hidden_accounts": []})),
        )
        .await;
        assert_eq!(me["hidden_accounts"], json!([]));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn summary_authz(pool: PgPool) {
        let st = testutil::state(pool);
        testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        for (who, a) in testutil::principals(app.clone()).await {
            let (s, b) = get(&app, &a, "month=2026-10").await;
            match who {
                "owner" | "editor" | "viewer" | "bearer_read" => {
                    assert_eq!(
                        (s, b["expenses"].as_str()),
                        (StatusCode::OK, Some("1000.00")),
                        "{who}"
                    )
                }
                "bearer_write" => assert_eq!(s, StatusCode::FORBIDDEN, "{who}"),
                "stranger" => {
                    assert_eq!(
                        (s, b["expenses"].as_str()),
                        (StatusCode::OK, Some("0.00")),
                        "{who}"
                    )
                }
                _ => assert_eq!(s, StatusCode::UNAUTHORIZED, "{who}"),
            }
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn summary_to_review_all_time(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, review_state, created_by)
             VALUES ($1, 'expense', -5, 'CRC', '2025-01-01T12:00:00Z', 'unreviewed', $2)",
            fx.acc,
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, b) = get(&app, &o, "month=2026-10").await;
        assert_eq!(
            (b["to_review"].as_i64(), b["expenses"].as_str()),
            (Some(1), Some("1000.00"))
        );
        let s = cookie(&app, "stranger@x.io").await;
        assert_eq!(get(&app, &s, "month=2026-10").await.1["to_review"], 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn summary_range_errors(pool: PgPool) {
        let st = testutil::state(pool);
        testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        for (q, code) in [
            ("month=2026-13", "invalid_date"),
            ("", "range_required"),
            ("month=2026-10&exclude=nope", "bad_request"),
        ] {
            let (s, b) = get(&app, &o, q).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{q}"
            );
        }
    }
}
