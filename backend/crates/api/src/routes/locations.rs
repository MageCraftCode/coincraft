//! `GET /api/locations`: the visible entries that carry coordinates, newest first.

use crate::{
    AppState,
    db::as_user,
    error::{ApiQuery, AppError},
    money,
    routes::entries::{TagRef, parse_exclude, range},
    session::AuthUser,
    sharing::{self, Filter},
    summary::{Count, count},
};
use axum::{Json, extract::State};
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LocationsQuery {
    from: Option<String>,
    to: Option<String>,
    month: Option<String>,
    /// Comma-separated account ids to leave out.
    exclude: Option<String>,
    /// Include planned incomes and expenses with coordinates.
    include_planned: Option<bool>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct LocationCategory {
    pub id: Uuid,
    pub name: String,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct LocationEntry {
    pub id: Uuid,
    pub latitude: f64,
    pub longitude: f64,
    pub kind: String,
    /// Signed, in `currency`.
    pub amount: String,
    pub currency: String,
    pub occurred_at: String,
    pub planned: bool,
    pub description: String,
    pub category: Option<LocationCategory>,
    pub tags: Vec<TagRef>,
}

/// `GET /api/locations[?month=YYYY-MM | from&to][&exclude]`: no range = all time. Skips what
/// Resumen skips (adjustments, two-sided transfers, split parents).
#[utoipa::path(get, path = "/locations", params(LocationsQuery), responses((status = 200, body = Vec<LocationEntry>)))]
pub async fn locations(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<LocationsQuery>,
) -> Result<Json<Vec<LocationEntry>>, AppError> {
    let tz = &u.timezone;
    let (from, to) = if q.month.is_none() && q.from.is_none() && q.to.is_none() {
        (None, None)
    } else {
        let (f, t) = range(
            q.month.as_deref(),
            q.from.as_deref(),
            q.to.as_deref(),
            tz,
            u.month_start_day,
        )?;
        (Some(f), Some(t))
    };
    let mut tx = as_user(&st.pool, u.id).await?;
    let exclude = parse_exclude(&mut tx, q.exclude.as_deref()).await?;
    // shortcut: loads every visible entry, then keeps the located ones; push a
    // `latitude IS NOT NULL` filter into `entries_where` if this gets slow.
    let mut entries = sharing::entries_where(
        &mut tx,
        &Filter {
            from,
            to,
            exclude,
            ..Filter::default()
        },
    )
    .await?;
    tx.commit().await?;
    entries.sort_by_key(|e| std::cmp::Reverse(e.occurred_at));
    let now = OffsetDateTime::now_utc();
    let zone = crate::tz::Tz::parse_or_utc(tz);
    let out: Vec<_> = entries
        .into_iter()
        .filter(|e| {
            !matches!(
                count(e, &zone, now, q.include_planned.unwrap_or(false)),
                Count::Skip
            )
        })
        .filter_map(|e| Some((e.latitude?, e.longitude?, e)))
        .map(|(la, lo, e)| LocationEntry {
            id: e.id,
            latitude: la.to_f64().unwrap_or_default(),
            longitude: lo.to_f64().unwrap_or_default(),
            planned: e.is_planned(now),
            kind: e.kind,
            amount: money::fmt2(e.amount),
            currency: e.currency,
            occurred_at: crate::dates::rfc3339_si(e.occurred_at, true),
            description: e.description,
            category: e.category.map(|c| LocationCategory {
                id: c.id,
                name: c.name,
            }),
            tags: e
                .tags
                .into_iter()
                .map(|t| TagRef {
                    id: t.id,
                    name: t.name,
                })
                .collect(),
        })
        .collect();
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use crate::testutil::{self, Auth, Fx};
    use axum::http::Method;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    async fn cookie(app: &axum::Router, email: &str) -> Auth {
        Auth::Cookie(testutil::login(app.clone(), email, testutil::PW).await)
    }

    async fn post(app: &axum::Router, a: &Auth, acc: uuid::Uuid, at: &str, key: &str, loc: bool) {
        let mut b = json!({"account_id": acc, "kind": "expense", "amount": "10", "occurred_at": at,
            "description": key, "idempotency_key": key});
        if loc {
            b["location"] = json!({"latitude": "9.935", "longitude": "-84.08"});
        }
        let (s, r) = testutil::call_as(app.clone(), Method::POST, "/api/entries", a, Some(b)).await;
        assert!(s.is_success(), "{r}");
    }

    async fn get(app: &axum::Router, a: &Auth, q: &str) -> Vec<String> {
        let (s, b) = testutil::call_as(
            app.clone(),
            Method::GET,
            &format!("/api/locations?{q}"),
            a,
            None,
        )
        .await;
        assert!(s.is_success(), "{b}");
        b.as_array()
            .unwrap()
            .iter()
            .map(|e| e["description"].as_str().unwrap().to_string())
            .collect()
    }

    async fn setup(pool: PgPool) -> (axum::Router, Fx) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        (crate::app(st, "/nonexistent"), fx)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn locations_only_located_visible_entries(pool: PgPool) {
        let (app, fx) = setup(pool).await;
        let o = cookie(&app, "owner@x.io").await;
        post(&app, &o, fx.acc, "2026-10-01T12:00:00-06:00", "a", true).await;
        post(&app, &o, fx.acc, "2026-10-02T12:00:00-06:00", "b", true).await; // same coordinates
        post(
            &app,
            &o,
            fx.acc,
            "2026-10-03T12:00:00-06:00",
            "plain",
            false,
        )
        .await;
        let s = cookie(&app, "stranger@x.io").await;
        let sacc = {
            let (_, r) = testutil::call_as(
                app.clone(),
                Method::POST,
                "/api/accounts",
                &s,
                Some(json!({"name": "Mine", "currency": "CRC"})),
            )
            .await;
            r["id"].as_str().unwrap().parse().unwrap()
        };
        post(&app, &s, sacc, "2026-10-04T12:00:00-06:00", "theirs", true).await;
        // newest first; the view-only share sees the owner's, the stranger only their own
        for who in ["owner@x.io", "viewer@x.io"] {
            assert_eq!(
                get(&app, &cookie(&app, who).await, "").await,
                ["b", "a"],
                "{who}"
            );
        }
        assert_eq!(get(&app, &s, "").await, ["theirs"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn locations_all_time_without_range(pool: PgPool) {
        let (app, fx) = setup(pool).await;
        let o = cookie(&app, "owner@x.io").await;
        post(&app, &o, fx.acc, "2024-10-01T12:00:00-06:00", "old", true).await;
        post(&app, &o, fx.acc, "2026-10-01T12:00:00-06:00", "new", true).await;
        assert_eq!(get(&app, &o, "").await, ["new", "old"]);
        assert_eq!(get(&app, &o, "month=2026-10").await, ["new"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn locations_orders_by_instant_not_text(pool: PgPool) {
        let (app, fx) = setup(pool).await;
        let o = cookie(&app, "owner@x.io").await;
        // "...:00Z" vs "...:00.5Z" sort wrongly as text
        post(&app, &o, fx.acc, "2026-10-01T18:00:00.5Z", "later", true).await;
        post(&app, &o, fx.acc, "2026-10-01T18:00:00Z", "earlier", true).await;
        assert_eq!(get(&app, &o, "").await, ["later", "earlier"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn locations_respects_exclude(pool: PgPool) {
        let (app, fx) = setup(pool).await;
        let o = cookie(&app, "owner@x.io").await;
        post(&app, &o, fx.acc, "2026-10-01T12:00:00-06:00", "a", true).await;
        assert_eq!(get(&app, &o, "").await, ["a"]);
        assert!(
            get(&app, &o, &format!("exclude={}", fx.acc))
                .await
                .is_empty()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn locations_field_shapes(pool: PgPool) {
        let (app, fx) = setup(pool).await;
        let o = cookie(&app, "owner@x.io").await;
        post(&app, &o, fx.acc, "2026-10-01T12:00:00-06:00", "a", true).await;
        let (_, b) = testutil::call_as(app.clone(), Method::GET, "/api/locations", &o, None).await;
        let e: &Value = &b[0];
        assert_eq!(
            (
                e["amount"].as_str(),
                e["kind"].as_str(),
                e["latitude"].as_f64()
            ),
            (Some("-10.00"), Some("expense"), Some(9.935))
        );
        assert_eq!(e["occurred_at"], "2026-10-01T18:00:00Z");
    }
}
