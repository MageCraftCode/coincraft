//! `GET /api/summary`: the Resumen totals of a range, in the viewer's main currency.

use crate::{
    AppState,
    db::as_user,
    error::{ApiQuery, AppError},
    money,
    routes::entries::{parse_exclude, range},
    session::AuthUser,
    sharing::{self, Filter},
    summary::{summarize, today},
};
use axum::{Json, extract::State};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SummaryQuery {
    from: Option<String>,
    to: Option<String>,
    month: Option<String>,
    /// Comma-separated account ids to leave out.
    exclude: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct DayOut {
    pub date: String,
    pub expenses: String,
    pub incomes: String,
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

fn local_date(at: chrono::DateTime<chrono::Utc>, tz: &str) -> NaiveDate {
    at.with_timezone(&tz.parse().unwrap_or(chrono_tz::UTC))
        .date_naive()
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
    let exclude = parse_exclude(q.exclude.as_deref())?;
    let (from_day, to_day) = (local_date(from, tz), local_date(to, tz));
    let mut tx = as_user(&st.pool, u.id).await?;
    let entries = sharing::entries_where(
        &mut tx,
        &Filter {
            from: Some(from),
            to: Some(to),
            exclude,
            ..Filter::default()
        },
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
    let now = chrono::Utc::now();
    let s = summarize(&entries, from_day, to_day, tz, now);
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
