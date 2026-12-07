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
    /// Visible entries still to review, all time, whoever may edit them. Kept for API clients;
    /// what the user can act on is `review`.
    pub to_review: i64,
    pub review: ReviewCounts,
    /// Notifications neither read nor dismissed, whatever the period.
    pub unread: i64,
}

/// What the user can act on in Review, each item in exactly one place. Entries only count in accounts
/// the user may edit; bank-mail queues are capped at 200 like their lists.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ReviewCounts {
    /// The sidebar badge: `period` + `unparsed` + `unmapped` + `decide`.
    pub badge: i64,
    /// "To review" tab: this period, accounts not hidden.
    pub period: i64,
    /// "Not understood" tab.
    pub unparsed: i64,
    /// "Unassigned account" tab.
    pub unmapped: i64,
    /// "To decide" tab.
    pub decide: i64,
    /// Entries to review in other periods, accounts not hidden.
    pub other_periods: i64,
    /// Local dates spanning those entries (`other_to` exclusive), at most 398 days ending at the newest.
    pub other_from: Option<String>,
    pub other_to: Option<String>,
    /// Entries to review in hidden accounts, any date.
    pub hidden: i64,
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
            exclude: exclude.clone(),
            ..Filter::default()
        },
        now,
        q.include_planned,
    )
    .await?;
    let e = sqlx::query!(
        r#"SELECT count(*) AS "all!",
                  count(*) FILTER (WHERE w AND keep AND NOT h AND r) AS "period!",
                  count(*) FILTER (WHERE w AND keep AND NOT h AND NOT r) AS "other!",
                  count(*) FILTER (WHERE w AND keep AND h) AS "hidden!",
                  min(at) FILTER (WHERE w AND keep AND NOT h AND NOT r) AS "first?",
                  max(at) FILTER (WHERE w AND keep AND NOT h AND NOT r) AS "last?"
           FROM (SELECT e.occurred_at AS at, pw_can_write(e.account_id) AS w,
                        -- what `planned_entries::load` keeps with include_planned=false: no income or expense (or
                        -- one-sided transfer leg) dated in the future. Recurring previews are never recorded entries.
                        NOT ($4 AND e.occurred_at > $5 AND (e.kind IN ('expense', 'income')
                             OR (e.kind = 'transfer' AND NOT EXISTS (SELECT 1 FROM entry p WHERE p.id = e.transfer_pair_id)))) AS keep,
                        COALESCE(e.account_id = ANY($3), false) AS h,
                        e.occurred_at >= $1 AND e.occurred_at < $2 AS r
                 FROM entry e WHERE e.review_state <> 'none') x"#,
        from,
        to,
        exclude.as_deref(),
        q.include_planned == Some(false),
        now
    )
    .fetch_one(&mut *tx)
    .await?;
    // Same conditions as `GET /review/bank` for these three tabs (bank_import::review_items); the
    // drift test compares each count to its list. One pass over the owner's mails, capped at the list's
    // LIMIT 200 so a tab and the badge show the same number. The booked_at/flag line only narrows
    // the rows to those any of the three tabs can hold.
    let mail = sqlx::query!(
        r#"SELECT LEAST(200, count(*) FILTER (WHERE m.outcome IN ('unparsed', 'error') AND m.booked_at IS NULL)) AS "unparsed!",
                  LEAST(200, count(*) FILTER (WHERE m.outcome = 'txn' AND m.booked_at IS NULL AND m.flag IS NULL
                                        AND m.wait_reason IN ('unmapped', 'currency_mismatch')
                                        AND NOT COALESCE((m.occurred_at AT TIME ZONE $1)::date < bf.d, false))) AS "unmapped!",
                  LEAST(200, count(*) FILTER (WHERE m.outcome = 'txn' AND ((m.booked_at IS NULL AND m.wait_reason IN
                                        ('ambiguous_accounts', 'ambiguous_mirror', 'unpaired_transfer')
                                        AND NOT COALESCE((m.occurred_at AT TIME ZONE $1)::date < bf.d, false)) OR m.flag IS NOT NULL))) AS "decide!"
           FROM inbound_message m
           LEFT JOIN LATERAL (SELECT book_from AS d FROM mail_source WHERE owner_id = pw_uid()) bf ON true
           WHERE m.owner_id = pw_uid() AND m.dismissed_at IS NULL AND (m.booked_at IS NULL OR m.flag IS NOT NULL)"#,
        tz
    )
    .fetch_one(&mut *tx)
    .await?;
    let (unparsed, unmapped, decide) = (mail.unparsed, mail.unmapped, mail.decide);
    let to_review = e.all;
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
    // The newest entry ends the span. `GET /entries` refuses more than 400 days of real time and a
    // fall-back clock change adds an hour to 400 local days, so stay well under.
    let (other_from, other_to) = match e.first.zip(e.last) {
        Some((first, last)) => {
            let newest = local_date(last, tz);
            let oldest = local_date(first, tz).max(newest - time::Duration::days(397));
            (
                Some(oldest.to_string()),
                Some((newest + time::Duration::days(1)).to_string()),
            )
        }
        None => (None, None),
    };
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
        review: ReviewCounts {
            badge: e.period + unparsed + unmapped + decide,
            period: e.period,
            unparsed,
            unmapped,
            decide,
            other_periods: e.other,
            other_from,
            other_to,
            hidden: e.hidden,
        },
        unread,
    }))
}

#[cfg(test)]
mod tests {
    use crate::testutil::{self, Auth};
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use uuid::Uuid;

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

    /// Entries waiting for review, as the owner: (account, UTC instant, state).
    async fn review_entries(st: &crate::AppState, owner: Uuid, rows: &[(Uuid, &str, &str)]) {
        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        for (acc, at, state) in rows {
            sqlx::query!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, review_state, created_by)
                 VALUES ($1, 'expense', -5, 'CRC', $2, $3, $4)",
                acc,
                testutil::at(at),
                state,
                owner
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
    }

    /// `n` mails of the owner in the given queue shape (outcome, wait_reason, occurred_at).
    async fn mails(
        st: &crate::AppState,
        owner: Uuid,
        n: i64,
        shape: (&str, Option<&str>, &str),
        dismissed: bool,
    ) {
        let mut tx = crate::db::as_user(&st.pool, owner).await.unwrap();
        let source = sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, since, book_from) VALUES (pw_uid(), 'm@x.io', '2026-01-01', '2026-09-01')
             ON CONFLICT (owner_id) DO UPDATE SET address = 'm@x.io' RETURNING id"
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let next = sqlx::query_scalar!(
            r#"SELECT COALESCE(max(x_gm_msgid), 0) + 1 AS "n!" FROM inbound_message"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, wait_reason, occurred_at, dismissed_at)
             SELECT pw_uid(), $1, $2 + g, now(), $3, $4, $5, CASE WHEN $6 THEN now() END FROM generate_series(1, $7::bigint) g",
            source,
            next,
            shape.0,
            shape.1,
            testutil::at(shape.2),
            dismissed,
            n
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_counts_split_each_entry_into_one_bucket(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let hidden = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ahorro', 'CRC') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE app_user SET hidden_accounts = ARRAY[$2]::uuid[] WHERE id = $1",
            fx.owner,
            hidden
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        review_entries(
            &st,
            fx.owner,
            &[
                // this period (2026-10 in Costa Rica, UTC-6): the last local minute of the 31st is already 1 Nov in UTC
                (fx.acc, "2026-10-10T18:00:00Z", "unreviewed"),
                (fx.acc, "2026-11-01T05:59:00Z", "guessed"),
                // other periods: the first local minute of November, and September
                (fx.acc, "2026-11-01T06:00:00Z", "unreviewed"),
                (fx.acc, "2026-09-30T20:00:00Z", "guessed"),
                // hidden account, any date
                (hidden, "2026-10-10T18:00:00Z", "unreviewed"),
                (hidden, "2025-01-01T18:00:00Z", "unreviewed"),
            ],
        )
        .await;
        let app = crate::app(st, "/nonexistent");
        let want = |who: &'static str, period, other, hid, badge| (who, period, other, hid, badge);
        let mut got = vec![];
        for who in ["owner", "editor", "viewer", "stranger"] {
            let a = cookie(&app, &format!("{who}@x.io")).await;
            let r = &get(&app, &a, "month=2026-10").await.1["review"];
            got.push(want(
                who,
                r["period"].as_i64().unwrap(),
                r["other_periods"].as_i64().unwrap(),
                r["hidden"].as_i64().unwrap(),
                r["badge"].as_i64().unwrap(),
            ));
        }
        assert_eq!(
            got,
            // the editor shares Casa (edit) and has no hidden account; the viewer can see but not edit, the stranger sees nothing
            [
                ("owner", 2, 2, 2, 2),
                ("editor", 2, 2, 0, 2),
                ("viewer", 0, 0, 0, 0),
                ("stranger", 0, 0, 0, 0)
            ]
        );
        let o = cookie(&app, "owner@x.io").await;
        let r = &get(&app, &o, "month=2026-10").await.1["review"];
        // the span the Show button jumps to: local dates, `to` exclusive
        assert_eq!(
            (r["other_from"].as_str(), r["other_to"].as_str()),
            (Some("2026-09-30"), Some("2026-11-02"))
        );
        // asking for the other period moves the entries across the buckets
        let r = &get(&app, &o, "month=2026-09").await.1["review"];
        assert_eq!(
            (r["period"].as_i64(), r["other_periods"].as_i64()),
            (Some(1), Some(3))
        );
        // an explicit empty exclude shows the hidden account: nothing is hidden any more
        let r = &get(&app, &o, "month=2026-10&exclude=").await.1["review"];
        assert_eq!(
            (
                r["period"].as_i64(),
                r["other_periods"].as_i64(),
                r["hidden"].as_i64()
            ),
            (Some(3), Some(3), Some(0))
        );
        // `to_review` keeps its all-time meaning for existing clients
        assert_eq!(get(&app, &o, "month=2026-10").await.1["to_review"], 6);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_badge_adds_the_bank_tabs_and_agrees_with_their_lists(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        review_entries(
            &st,
            fx.owner,
            &[(fx.acc, "2026-10-10T18:00:00Z", "unreviewed")],
        )
        .await;
        let (o, tz) = (fx.owner, "2026-10-05T12:00:00Z");
        mails(&st, o, 2, ("unparsed", None, tz), false).await;
        mails(&st, o, 3, ("txn", Some("unmapped"), tz), false).await;
        mails(&st, o, 1, ("txn", Some("ambiguous_accounts"), tz), false).await;
        // not actionable: before the start date, ignored, dismissed
        mails(
            &st,
            o,
            4,
            ("txn", Some("unmapped"), "2026-08-01T12:00:00Z"),
            false,
        )
        .await;
        mails(&st, o, 5, ("ignored", None, tz), false).await;
        mails(&st, o, 6, ("unparsed", None, tz), true).await;
        let app = crate::app(st, "/nonexistent");
        let a = cookie(&app, "owner@x.io").await;
        let r = get(&app, &a, "month=2026-10").await.1["review"].clone();
        let lens = |tab: &'static str| {
            let (app, a) = (app.clone(), a.clone());
            async move {
                let (_, l) = testutil::call_as(
                    app,
                    Method::GET,
                    &format!("/api/review/bank?tab={tab}"),
                    &a,
                    None,
                )
                .await;
                l.as_array().unwrap().len() as i64
            }
        };
        assert_eq!(
            [
                r["unparsed"].as_i64(),
                r["unmapped"].as_i64(),
                r["decide"].as_i64()
            ],
            [
                Some(lens("unparsed").await),
                Some(lens("unmapped").await),
                Some(lens("ambiguous").await)
            ]
        );
        assert_eq!(
            (
                r["period"].as_i64(),
                r["unparsed"].as_i64(),
                r["unmapped"].as_i64(),
                r["decide"].as_i64(),
                r["badge"].as_i64()
            ),
            (Some(1), Some(2), Some(3), Some(1), Some(7))
        );
        // another user's mails never count
        let s = cookie(&app, "stranger@x.io").await;
        assert_eq!(get(&app, &s, "month=2026-10").await.1["review"]["badge"], 0);
    }

    /// The Review list is `GET /entries` with the Show planned choice: the counts must be what it lists.
    #[sqlx::test(migrations = "../../migrations")]
    async fn review_counts_follow_show_planned_like_the_list(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let hidden = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ahorro', 'CRC') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE app_user SET hidden_accounts = ARRAY[$2]::uuid[] WHERE id = $1",
            fx.owner,
            hidden
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        review_entries(
            &st,
            fx.owner,
            &[
                // recorded, long past: another period when looking at 2099
                (fx.acc, "2026-10-10T18:00:00Z", "unreviewed"),
                // planned (dated after now): this period, hidden account, and one for the other-periods line
                (fx.acc, "2099-01-10T18:00:00Z", "guessed"),
                (hidden, "2099-01-10T18:00:00Z", "unreviewed"),
                (fx.acc, "2098-06-10T18:00:00Z", "unreviewed"),
            ],
        )
        .await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        // a recurring preview is not a recorded entry: never counted, whatever the toggle
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/rules",
            &o,
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "500",
                        "freq": "monthly", "variable": true, "anchor": "2099-01-20"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED);
        let counts = |q: &'static str| {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let r = get(&app, &o, q).await.1["review"].clone();
                let (_, list) =
                    testutil::call_as(app, Method::GET, &format!("/api/entries?{q}"), &o, None)
                        .await;
                let listed = list
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|e| e["review_state"] != "none")
                    .count() as i64;
                (
                    r["period"].as_i64().unwrap(),
                    r["other_periods"].as_i64().unwrap(),
                    r["hidden"].as_i64().unwrap(),
                    listed,
                )
            }
        };
        // planned shown: the 2099 entry is this period's, the 2098 and 2026 ones are elsewhere, one is hidden
        assert_eq!(
            counts("month=2099-01&include_planned=true").await,
            (1, 2, 1, 1)
        );
        // planned off: only the recorded 2026 entry exists as far as Review is concerned
        assert_eq!(
            counts("month=2099-01&include_planned=false").await,
            (0, 1, 0, 0)
        );
        // asking for no filter (older clients) behaves like the list: everything recorded counts
        assert_eq!(counts("month=2099-01").await, (1, 2, 1, 1));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_bank_counts_match_the_lists_for_every_mail_shape(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let source = sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, since, book_from) VALUES (pw_uid(), 'm@x.io', '2026-01-01', '2026-09-01') RETURNING id"
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        // every combination of the columns the three queues look at; some are impossible in real data,
        // which only makes the comparison stricter
        sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, wait_reason, flag, booked_at, dismissed_at, occurred_at)
             SELECT pw_uid(), $1, row_number() OVER (), now(), o, w, f,
                    CASE WHEN b THEN now() END, CASE WHEN d THEN now() END, a
             FROM unnest(ARRAY['txn', 'unparsed', 'error', 'ignored']) o,
                  unnest(ARRAY[NULL, 'unmapped', 'currency_mismatch', 'ambiguous_accounts', 'ambiguous_mirror', 'unpaired_transfer']::text[]) w,
                  unnest(ARRAY[NULL, 'posible_duplicado']::text[]) f,
                  unnest(ARRAY[false, true]) b, unnest(ARRAY[false, true]) d,
                  unnest(ARRAY['2026-10-05T12:00:00Z', '2026-08-01T12:00:00Z']::timestamptz[]) a",
            source
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let app = crate::app(st, "/nonexistent");
        let a = cookie(&app, "owner@x.io").await;
        let r = get(&app, &a, "month=2026-10").await.1["review"].clone();
        for (field, tab) in [
            ("unparsed", "unparsed"),
            ("unmapped", "unmapped"),
            ("decide", "ambiguous"),
        ] {
            let (_, l) = testutil::call_as(
                app.clone(),
                Method::GET,
                &format!("/api/review/bank?tab={tab}"),
                &a,
                None,
            )
            .await;
            let n = l.as_array().unwrap().len() as i64;
            assert!(n > 0 && n < 200, "{tab}: {n}");
            assert_eq!(r[field].as_i64(), Some(n), "{tab}");
        }
    }

    /// Show must work for a user in a zone with clock changes, and must reach every entry.
    #[sqlx::test(migrations = "../../migrations")]
    async fn show_range_stays_under_the_entries_limit_and_reaches_every_entry(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "UPDATE app_user SET timezone = 'America/New_York' WHERE id = $1",
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        // three entries about a year apart, the newest first reached; the spans between them are over 400 days
        review_entries(
            &st,
            fx.owner,
            &[
                (fx.acc, "2028-03-15T15:00:00Z", "unreviewed"),
                (fx.acc, "2027-01-10T15:00:00Z", "unreviewed"),
                (fx.acc, "2025-11-05T15:00:00Z", "guessed"),
            ],
        )
        .await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let mut query = "month=2026-10".to_owned();
        let mut seen = 0;
        for _ in 0..3 {
            let r = get(&app, &o, &query).await.1["review"].clone();
            let (from, to) = (
                r["other_from"].as_str().unwrap().to_owned(),
                r["other_to"].as_str().unwrap().to_owned(),
            );
            query = format!("from={from}&to={to}");
            // the summary and the list both accept the range, and it holds at least one of the entries
            let (s, b) = get(&app, &o, &query).await;
            assert_eq!(s, StatusCode::OK, "{query}: {b}");
            let (s, l) = testutil::call_as(
                app.clone(),
                Method::GET,
                &format!("/api/entries?{query}"),
                &o,
                None,
            )
            .await;
            assert_eq!(s, StatusCode::OK, "{query}: {l}");
            let now = b["review"]["period"].as_i64().unwrap();
            assert!(now >= 1, "{query}");
            seen += now;
            if b["review"]["other_periods"] == 0 {
                break;
            }
        }
        assert_eq!(seen, 3);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_bank_counts_stop_at_the_lists_200(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        mails(
            &st,
            fx.owner,
            205,
            ("unparsed", None, "2026-10-05T12:00:00Z"),
            false,
        )
        .await;
        let app = crate::app(st, "/nonexistent");
        let a = cookie(&app, "owner@x.io").await;
        let r = &get(&app, &a, "month=2026-10").await.1["review"];
        let (_, l) = testutil::call_as(
            app.clone(),
            Method::GET,
            "/api/review/bank?tab=unparsed",
            &a,
            None,
        )
        .await;
        assert_eq!(
            (
                r["unparsed"].as_i64(),
                r["badge"].as_i64(),
                l.as_array().map(Vec::len)
            ),
            (Some(200), Some(200), Some(200))
        );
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
