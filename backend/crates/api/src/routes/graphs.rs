//! `GET /api/graphs`: expenses or incomes of a range by category, tag and month, counted
//! exactly like Resumen (`summary::count`).

use crate::{
    AppState,
    db::as_user_snapshot,
    error::{ApiQuery, AppError},
    graphs::{Kind, Sort, chart, movements},
    money,
    period::{label_of, period_start},
    routes::entries::{EntryOut, parse_exclude, range},
    session::AuthUser,
    sharing::Filter,
    state::local_midnight,
    summary::today,
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use time::Date;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct GraphsQuery {
    /// `expense` or `income`.
    kind: String,
    from: Option<String>,
    to: Option<String>,
    month: Option<String>,
    /// Comma-separated account ids to leave out.
    exclude: Option<String>,
    /// Include planned incomes and expenses and their amounts in totals.
    include_planned: Option<bool>,
    /// Narrow total, tags and months to this category.
    category: Option<Uuid>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SliceOut {
    /// None = no category / no tag.
    pub id: Option<Uuid>,
    pub name: String,
    /// Positive magnitude, 2 decimals.
    pub sum: String,
    pub count: i64,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct MonthOut {
    /// `YYYY-MM`.
    pub month: String,
    pub sum: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct GraphsOut {
    /// The viewer's main currency.
    pub currency: String,
    /// Local dates `YYYY-MM-DD`; `to` is exclusive.
    pub from: String,
    pub to: String,
    /// Of the selected category when given, else of everything.
    pub total: String,
    pub count: i64,
    /// Local days for per-day averages (at least 1): full range if the total includes plans, elapsed days otherwise.
    pub days: i64,
    /// All categories of the range, by sum descending, then name.
    pub categories: Vec<SliceOut>,
    /// Within the selection; an entry counts fully in each of its tags.
    pub tags: Vec<SliceOut>,
    /// The last six financial periods up to the range's last one, zeros included.
    pub months: Vec<MonthOut>,
    /// Entries of the range skipped for lack of an FX rate.
    pub missing_rate: i64,
}

fn local_date(at: OffsetDateTime, tz: &str) -> Date {
    crate::tz::local_date(at, &crate::tz::Tz::parse_or_utc(tz))
}

/// `GET /api/graphs?kind=expense|income&month=YYYY-MM` or `&from&to` `[&exclude][&category]`:
/// same range rules as `GET /api/entries`. A category the caller cannot see selects nothing.
#[utoipa::path(get, path = "/graphs", params(GraphsQuery), responses((status = 200, body = GraphsOut)))]
pub async fn graphs(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<GraphsQuery>,
) -> Result<Json<GraphsOut>, AppError> {
    let kind = match q.kind.as_str() {
        "expense" => Kind::Expense,
        "income" => Kind::Income,
        _ => return Err(AppError::Validation("bad_request")),
    };
    let tz = &u.timezone;
    let (from, to) = range(
        q.month.as_deref(),
        q.from.as_deref(),
        q.to.as_deref(),
        tz,
        u.month_start_day,
    )?;
    let (from_day, to_day) = (local_date(from, tz), local_date(to, tz));
    let last = to_day.previous_day().unwrap_or(to_day);
    let months_from = crate::tz::add_months(label_of(last, u.month_start_day), -5)
        .map(|l| period_start(l, u.month_start_day))
        .ok_or(AppError::Validation("invalid_date"))?;
    let fetch_from = local_midnight(months_from, tz).ok_or(AppError::Validation("invalid_date"))?;
    let now = OffsetDateTime::now_utc();
    let mut tx = as_user_snapshot(&st.pool, u.id).await?;
    let exclude = parse_exclude(&mut tx, q.exclude.as_deref()).await?;
    let entries = super::planned_entries::load(
        &mut tx,
        &Filter {
            from: Some(fetch_from.min(from)),
            to: Some(to),
            exclude,
            ..Filter::default()
        },
        now,
        q.include_planned,
    )
    .await?;
    let currency = sqlx::query_scalar!("SELECT main_currency FROM app_user WHERE id = $1", u.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    let c = chart(
        &entries,
        kind,
        from_day,
        to_day,
        months_from,
        today(tz, now),
        q.category,
        tz,
        u.month_start_day,
        now,
        q.include_planned.unwrap_or(false),
    );
    let slice = |id, name, sum, count| SliceOut {
        id,
        name,
        sum: money::fmt2(sum),
        count,
    };
    Ok(Json(GraphsOut {
        currency,
        from: from_day.to_string(),
        to: to_day.to_string(),
        total: money::fmt2(c.total),
        count: c.count,
        days: c.days,
        categories: c
            .categories
            .into_iter()
            .map(|x| slice(x.id, x.name, x.sum, x.count))
            .collect(),
        tags: c
            .tags
            .into_iter()
            .map(|x| slice(x.id, x.name, x.sum, x.count))
            .collect(),
        months: c
            .months
            .into_iter()
            .map(|m| MonthOut {
                month: m.month,
                sum: money::fmt2(m.sum),
            })
            .collect(),
        missing_rate: c.missing_rate,
    }))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct GraphsEntriesQuery {
    /// `expense` or `income`.
    kind: String,
    from: Option<String>,
    to: Option<String>,
    month: Option<String>,
    /// Comma-separated account ids to leave out.
    exclude: Option<String>,
    /// Include planned incomes and expenses and their amounts in totals.
    include_planned: Option<bool>,
    category: Option<Uuid>,
    tag: Option<Uuid>,
    /// `date` (default), `description`, `category`, `tag` or `amount`.
    sort: Option<String>,
    /// `asc` or `desc`; default `desc` for date and amount, `asc` otherwise.
    dir: Option<String>,
    /// Default 20, at most 100.
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct GraphsEntriesOut {
    pub currency: String,
    /// Of the whole selection (not just this page); equals `GraphsOut.total` for the same filters.
    pub total: String,
    pub count: i64,
    pub items: Vec<EntryOut>,
}

/// `GET /api/graphs/entries`: the entries behind `GET /api/graphs` (same range, exclusions and
/// counting rule), narrowed by `category` and `tag`, sorted and paged on the server.
#[utoipa::path(get, path = "/graphs/entries", params(GraphsEntriesQuery), responses((status = 200, body = GraphsEntriesOut)))]
pub async fn graph_entries(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<GraphsEntriesQuery>,
) -> Result<Json<GraphsEntriesOut>, AppError> {
    let kind = match q.kind.as_str() {
        "expense" => Kind::Expense,
        "income" => Kind::Income,
        _ => return Err(AppError::Validation("bad_request")),
    };
    let sort = match q.sort.as_deref().unwrap_or("date") {
        "date" => Sort::Date,
        "description" => Sort::Description,
        "category" => Sort::Category,
        "tag" => Sort::Tag,
        "amount" => Sort::Amount,
        _ => return Err(AppError::Validation("bad_request")),
    };
    let asc = match q.dir.as_deref() {
        Some("asc") => true,
        Some("desc") => false,
        None => !matches!(sort, Sort::Date | Sort::Amount),
        _ => return Err(AppError::Validation("bad_request")),
    };
    let limit = usize::try_from(q.limit.unwrap_or(20).clamp(1, 100)).unwrap_or(20);
    let offset = usize::try_from(q.offset.unwrap_or(0).max(0)).unwrap_or(0);
    let tz = &u.timezone;
    let (from, to) = range(
        q.month.as_deref(),
        q.from.as_deref(),
        q.to.as_deref(),
        tz,
        u.month_start_day,
    )?;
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
    let currency = sqlx::query_scalar!("SELECT main_currency FROM app_user WHERE id = $1", u.id)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    let m = movements(
        entries,
        kind,
        local_date(from, tz),
        local_date(to, tz),
        q.category,
        q.tag,
        sort,
        asc,
        tz,
        now,
        q.include_planned.unwrap_or(false),
    );
    Ok(Json(GraphsEntriesOut {
        currency,
        total: money::fmt2(m.total),
        count: m.count,
        items: m
            .rows
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|e| EntryOut::new(e, tz, now))
            .collect(),
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::testutil::{self, Auth, Fx};
    use axum::http::{Method, StatusCode};
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::collections::BTreeMap;

    pub(crate) async fn api(
        app: &axum::Router,
        a: &Auth,
        m: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Value {
        let (s, b) = testutil::call_as(app.clone(), m, uri, a, body).await;
        assert!(s.is_success(), "{uri}: {s} {b}");
        b
    }

    async fn get(app: &axum::Router, a: &Auth, q: &str) -> (StatusCode, Value) {
        testutil::call_as(
            app.clone(),
            Method::GET,
            &format!("/api/graphs?{q}"),
            a,
            None,
        )
        .await
    }

    pub(crate) async fn cookie(app: &axum::Router, email: &str) -> Auth {
        Auth::Cookie(testutil::login(app.clone(), email, testutil::PW).await)
    }

    /// On top of `shared_fixture` (owner: Casa CRC, Comida, super, -1000 on 2026-10-15): a USD
    /// account with a fixed rate, a split, a two-sided transfer, a one-sided transfer (the
    /// editor sends Casa money to an account the owner cannot see), an untagged entry at
    /// 23:59 local on Oct 31, one at 00:00 local on Nov 1, a September entry and an income.
    pub(crate) async fn seed(app: &axum::Router, fx: &Fx) -> Auth {
        let o = cookie(app, "owner@x.io").await;
        let e = cookie(app, "editor@x.io").await;
        let mk = |kind: &str, acc: Value, amount: &str, at: &str, key: &str| {
            json!({"account_id": acc, "kind": kind, "amount": amount, "occurred_at": at,
                   "idempotency_key": key})
        };
        let usd = api(
            app,
            &o,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Dolares", "currency": "USD"})),
        )
        .await["id"]
            .clone();
        let ocio = api(
            app,
            &o,
            Method::POST,
            "/api/categories",
            Some(json!({"name": "Ocio", "kind": "expense"})),
        )
        .await["id"]
            .clone();
        let sueldo = api(
            app,
            &o,
            Method::POST,
            "/api/categories",
            Some(json!({"name": "Sueldo", "kind": "income"})),
        )
        .await["id"]
            .clone();
        let fun = api(
            app,
            &o,
            Method::POST,
            "/api/tags",
            Some(json!({"name": "fun"})),
        )
        .await["id"]
            .clone();
        let acc = json!(fx.acc);
        let with = |mut b: Value, k: &str, v: Value| {
            b[k] = v;
            b
        };
        let entries = [
            // 3.00 USD at 512.345 = 1537.035 -> 1537.04 per entry (away from zero)
            with(
                with(
                    with(
                        mk(
                            "expense",
                            usd.clone(),
                            "3",
                            "2026-10-10T12:00:00-06:00",
                            "u1",
                        ),
                        "fx_override",
                        json!("512.345"),
                    ),
                    "category_id",
                    ocio.clone(),
                ),
                "tag_ids",
                json!([fun, fx.tag]),
            ),
            mk(
                "expense",
                acc.clone(),
                "250.50",
                "2026-10-31T23:59:00-06:00",
                "e3",
            ),
            mk(
                "expense",
                acc.clone(),
                "77",
                "2026-11-01T00:00:00-06:00",
                "e4",
            ),
            mk(
                "expense",
                acc.clone(),
                "55",
                "2026-09-20T12:00:00-06:00",
                "e5",
            ),
            with(
                mk(
                    "income",
                    acc.clone(),
                    "5000",
                    "2026-10-20T12:00:00-06:00",
                    "i1",
                ),
                "category_id",
                sueldo,
            ),
            with(
                with(
                    mk(
                        "expense",
                        acc.clone(),
                        "600",
                        "2026-10-12T12:00:00-06:00",
                        "s1",
                    ),
                    "category_id",
                    json!(fx.own_cat),
                ),
                "tag_ids",
                json!([fx.tag]),
            ),
        ];
        let mut split = Value::Null;
        for b in entries {
            let r = api(app, &o, Method::POST, "/api/entries", Some(b)).await;
            if r["amount"] == "-600.0000" {
                split = r["id"].clone();
            }
        }
        api(app, &o, Method::PUT, &format!("/api/entries/{}/split", split.as_str().unwrap()), Some(json!({"parts": [
            {"amount": "400", "category_id": ocio}, {"amount": "200", "category_id": fx.own_cat}]}))).await;
        api(app, &o, Method::POST, "/api/transfers", Some(json!({"from_account": fx.acc, "to_account": usd, "amount": "100",
            "amount_to": "0.20", "occurred_at": "2026-10-11T12:00:00-06:00", "idempotency_key": "t1"}))).await;
        let priv_acc = api(
            app,
            &e,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Priv", "currency": "CRC"})),
        )
        .await["id"]
            .clone();
        api(
            app,
            &e,
            Method::POST,
            "/api/transfers",
            Some(
                json!({"from_account": fx.acc, "to_account": priv_acc, "amount": "150",
            "occurred_at": "2026-10-13T12:00:00-06:00", "idempotency_key": "t2"}),
            ),
        )
        .await;
        o
    }

    /// Expense sums recomputed in SQL straight from the tables (no `entries_where`): the
    /// owner's accounts plus those shared with him, local dates in America/Costa_Rica.
    async fn raw(pool: &PgPool, user: uuid::Uuid) -> BTreeMap<(String, String), Decimal> {
        let rows: Vec<(String, String, Decimal)> = sqlx::query_as(
            r#"
            WITH vis AS (SELECT a.id FROM account a WHERE a.owner_id = $1
                 OR EXISTS (SELECT 1 FROM account_share s WHERE s.account_id = a.id AND s.user_id = $1)),
            x AS (
              SELECT e.id, e.category_id, e.kind = 'transfer' AS fgn,
                     (e.occurred_at AT TIME ZONE 'America/Costa_Rica')::date AS d,
                     round(-e.amount * CASE WHEN e.currency = 'CRC' THEN 1 ELSE coalesce(e.fx_override, 1) END, 2) AS amt
              FROM entry e JOIN vis ON vis.id = e.account_id 
              WHERE (e.kind = 'expense' OR (e.kind = 'transfer' AND e.amount < 0 AND NOT EXISTS (
                       SELECT 1 FROM entry p JOIN vis v ON v.id = p.account_id WHERE p.id = e.transfer_pair_id)))
                AND NOT EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id)
            ),
            r AS (SELECT * FROM x WHERE d >= '2026-10-01' AND d < '2026-11-01')
            SELECT 'total', '', coalesce(sum(amt), 0) FROM r
            UNION ALL SELECT 'cat', coalesce(c.name, CASE WHEN r.fgn THEN 'Shared' ELSE '' END), sum(r.amt) FROM r LEFT JOIN category c ON c.id = r.category_id GROUP BY 2
            UNION ALL SELECT 'tag', lower(t.name), sum(r.amt) FROM r JOIN entry_tag et ON et.entry_id = r.id JOIN tag t ON t.id = et.tag_id GROUP BY 2
            UNION ALL SELECT 'tag', '', sum(r.amt) FROM r WHERE NOT EXISTS (SELECT 1 FROM entry_tag et WHERE et.entry_id = r.id)
            UNION ALL SELECT 'month', to_char(d, 'YYYY-MM'), sum(amt) FROM x WHERE d >= '2026-05-01' AND d < '2026-11-01' GROUP BY 2
            "#,
        )
        .bind(user)
        .fetch_all(pool)
        .await
        .unwrap();
        rows.into_iter().map(|(g, k, s)| ((g, k), s)).collect()
    }

    fn got(b: &Value) -> BTreeMap<(String, String), Decimal> {
        let sum = |v: &Value| v["sum"].as_str().unwrap().parse::<Decimal>().unwrap();
        let mut m = BTreeMap::new();
        m.insert(
            ("total".to_string(), String::new()),
            b["total"].as_str().unwrap().parse().unwrap(),
        );
        for c in b["categories"].as_array().unwrap() {
            m.insert(("cat".into(), c["name"].as_str().unwrap().into()), sum(c));
        }
        for t in b["tags"].as_array().unwrap() {
            m.insert(
                ("tag".into(), t["name"].as_str().unwrap().to_lowercase()),
                sum(t),
            );
        }
        for t in b["months"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| sum(m) != Decimal::ZERO)
        {
            m.insert(
                ("month".into(), t["month"].as_str().unwrap().into()),
                sum(t),
            );
        }
        m
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn graphs_matches_independent_sql(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = seed(&app, &fx).await;
        let (s, b) = get(&app, &o, "kind=expense&month=2026-10").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(b["months"].as_array().unwrap().len(), 6);
        let want = raw(&pool, fx.owner).await;
        assert!(want[&("total".into(), String::new())] > Decimal::from(1000));
        assert_eq!(got(&b), want);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn graphs_total_equals_summary(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = seed(&app, &fx).await;
        let (_, sm) = testutil::call_as(
            app.clone(),
            Method::GET,
            "/api/summary?month=2026-10",
            &o,
            None,
        )
        .await;
        for (kind, total) in [("expense", "expenses"), ("income", "incomes")] {
            let (_, g) = get(&app, &o, &format!("kind={kind}&month=2026-10")).await;
            assert_eq!(g["total"], sm[total], "{kind}");
            let cats = |v: &Value, filter: bool| -> Vec<(Value, Value, Value)> {
                v.as_array()
                    .unwrap()
                    .iter()
                    .filter(|c| !filter || c["kind"] == kind)
                    .map(|c| (c["id"].clone(), c["sum"].clone(), c["count"].clone()))
                    .collect()
            };
            assert_eq!(
                cats(&g["categories"], false),
                cats(&sm["categories"], true),
                "{kind}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn graphs_authz(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        for (who, a) in testutil::principals(app.clone()).await {
            let (s, b) = get(&app, &a, "kind=expense&month=2026-10").await;
            match who {
                "owner" | "editor" | "viewer" | "bearer_read" => assert_eq!(
                    (s, b["total"].as_str(), b["categories"][0]["sum"].as_str()),
                    (StatusCode::OK, Some("1000.00"), Some("1000.00")),
                    "{who}"
                ),
                "bearer_write" => assert_eq!(s, StatusCode::FORBIDDEN, "{who}"),
                "stranger" => assert_eq!(
                    (
                        s,
                        b["total"].as_str(),
                        b["categories"].as_array().map(Vec::len)
                    ),
                    (StatusCode::OK, Some("0.00"), Some(0)),
                    "{who}"
                ),
                _ => assert_eq!(s, StatusCode::UNAUTHORIZED, "{who}"),
            }
        }
        // Someone else's category id selects nothing, and answers like an unknown one.
        let st_cookie = cookie(&app, "stranger@x.io").await;
        let theirs = api(
            &app,
            &st_cookie,
            Method::POST,
            "/api/categories",
            Some(json!({"name": "X", "kind": "expense"})),
        )
        .await["id"]
            .clone();
        let o = cookie(&app, "owner@x.io").await;
        for c in [
            theirs.as_str().unwrap().to_string(),
            uuid::Uuid::new_v4().to_string(),
        ] {
            let (s, b) = get(
                &app,
                &o,
                &format!("kind=expense&month=2026-10&category={c}"),
            )
            .await;
            assert_eq!(
                (s, b["total"].as_str(), b["count"].as_i64()),
                (StatusCode::OK, Some("0.00"), Some(0))
            );
        }
        let (_, b) = get(
            &app,
            &o,
            &format!("kind=expense&month=2026-10&category={}", fx.own_cat),
        )
        .await;
        assert_eq!(b["total"], "1000.00");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn graphs_bad_kind_is_400(pool: PgPool) {
        let st = testutil::state(pool);
        testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        for q in ["kind=transfer&month=2026-10", "month=2026-10"] {
            let (s, b) = get(&app, &o, q).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("bad_request")),
                "{q}"
            );
        }
    }

    async fn rows(app: &axum::Router, a: &Auth, q: &str) -> Value {
        let (s, b) = testutil::call_as(
            app.clone(),
            Method::GET,
            &format!(
                "/api/graphs/entries?kind=expense&month=2026-10&{}{q}",
                if q.contains("limit") {
                    ""
                } else {
                    "limit=100&"
                }
            ),
            a,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{q}: {b}");
        b
    }

    fn ids(b: &Value) -> Vec<String> {
        b["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entries_total_and_count_equal_graphs(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = seed(&app, &fx).await;
        let (_, g) = get(&app, &o, "kind=expense&month=2026-10").await;
        let cats = g["categories"].as_array().unwrap();
        let mut filters = vec![String::new()];
        for c in cats.iter().filter(|c| !c["id"].is_null()) {
            let id = c["id"].as_str().unwrap();
            filters.push(format!("category={id}"));
            let (_, gc) = get(
                &app,
                &o,
                &format!("kind=expense&month=2026-10&category={id}"),
            )
            .await;
            for t in gc["tags"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|t| !t["id"].is_null())
            {
                filters.push(format!("category={id}&tag={}", t["id"].as_str().unwrap()));
            }
        }
        assert!(filters.len() > 4);
        for f in filters {
            let (_, g) = get(&app, &o, &format!("kind=expense&month=2026-10&{f}")).await;
            let b = rows(&app, &o, &f).await;
            // A tag narrows the table only; graphs' tag slice carries the same sum.
            let want = match f.split_once("&tag=") {
                Some((_, t)) => g["tags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|x| x["id"] == t)
                    .map(|x| (x["sum"].clone(), x["count"].clone()))
                    .unwrap(),
                None => (g["total"].clone(), g["count"].clone()),
            };
            assert_eq!((b["total"].clone(), b["count"].clone()), want, "{f}");
            assert_eq!(
                b["items"].as_array().unwrap().len() as i64,
                b["count"].as_i64().unwrap(),
                "{f}"
            );
        }
        // Incomes too, and transfers/split parents/planned stay out.
        let (_, gi) = get(&app, &o, "kind=income&month=2026-10").await;
        let (_, bi) = testutil::call_as(
            app.clone(),
            Method::GET,
            "/api/graphs/entries?kind=income&month=2026-10",
            &o,
            None,
        )
        .await;
        assert_eq!((&bi["total"], &bi["count"]), (&gi["total"], &gi["count"]));
        let all = rows(&app, &o, "").await;
        for e in all["items"].as_array().unwrap() {
            assert!(e["kind"] == "expense" || e["one_sided_transfer"] == true);
            assert_eq!(e["is_split_parent"], false);
            assert_eq!(e["planned"], false);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entries_sort_each_column_both_directions_and_paging(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = seed(&app, &fx).await;
        let amount = |e: &Value| {
            e["amount_main"]
                .as_str()
                .unwrap_or_else(|| e["amount"].as_str().unwrap())
                .parse::<Decimal>()
                .unwrap()
                .abs()
        };
        type Key = Box<dyn Fn(&Value) -> String>;
        let keys: Vec<(&str, Key)> = vec![
            (
                "date",
                Box::new(|e| e["occurred_at"].as_str().unwrap().to_string()),
            ),
            (
                "description",
                Box::new(|e| e["description"].as_str().unwrap().to_lowercase()),
            ),
            (
                "category",
                Box::new(|e| e["category"]["name"].as_str().unwrap_or("").to_lowercase()),
            ),
            ("amount", Box::new(move |e| format!("{:>20}", amount(e)))),
        ];
        for (sort, key) in &keys {
            for dir in ["asc", "desc"] {
                let b = rows(&app, &o, &format!("sort={sort}&dir={dir}")).await;
                let k: Vec<String> = b["items"].as_array().unwrap().iter().map(key).collect();
                assert!(k.len() > 3);
                let mut want = k.clone();
                want.sort();
                if dir == "desc" {
                    want.reverse();
                }
                assert_eq!(k, want, "{sort} {dir}");
            }
        }
        // Tag: first tag name, untagged always last.
        for dir in ["asc", "desc"] {
            let b = rows(&app, &o, &format!("sort=tag&dir={dir}")).await;
            let first: Vec<Option<String>> = b["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["tags"][0]["name"].as_str().map(str::to_lowercase))
                .collect();
            let tagged: Vec<_> = first.iter().flatten().cloned().collect();
            assert!(first.iter().any(Option::is_none) && tagged.len() > 1);
            assert!(
                first[..tagged.len()].iter().all(Option::is_some),
                "{dir}: untagged last"
            );
            let mut want = tagged.clone();
            want.sort();
            if dir == "desc" {
                want.reverse();
            }
            assert_eq!(tagged, want, "tag {dir}");
        }
        // Default order is newest first; paging walks the same order without gaps.
        let full = rows(&app, &o, "sort=amount&dir=desc").await;
        let mut paged = Vec::new();
        for off in [0, 2, 4] {
            let p = rows(
                &app,
                &o,
                &format!("sort=amount&dir=desc&limit=2&offset={off}"),
            )
            .await;
            assert_eq!(p["count"], full["count"]);
            paged.extend(ids(&p));
        }
        assert_eq!(paged, ids(&full)[..paged.len()]);
        assert_eq!(paged.len(), 6.min(ids(&full).len()));
        let d = rows(&app, &o, "").await;
        let dates: Vec<_> = d["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["occurred_at"].as_str().unwrap().to_string())
            .collect();
        assert!(dates.windows(2).all(|w| w[0] >= w[1]));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entries_isolation_and_bad_params(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = seed(&app, &fx).await;
        let s = cookie(&app, "stranger@x.io").await;
        let b = rows(&app, &s, "").await;
        assert_eq!(
            (b["count"].as_i64(), b["total"].as_str()),
            (Some(0), Some("0.00"))
        );
        // Someone else's tag or category id selects nothing, even from the owner.
        let b = rows(&app, &o, &format!("tag={}", uuid::Uuid::new_v4())).await;
        assert_eq!(b["count"], 0);
        for q in [
            "kind=expense&sort=nope",
            "kind=expense&dir=up",
            "kind=transfer",
        ] {
            let (st, b) = testutil::call_as(
                app.clone(),
                Method::GET,
                &format!("/api/graphs/entries?month=2026-10&{q}"),
                &o,
                None,
            )
            .await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{q}: {b}");
        }
        let (st, _) = testutil::call_as(
            app.clone(),
            Method::GET,
            "/api/graphs/entries?kind=expense&month=2026-10",
            &Auth::Anon,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
}
