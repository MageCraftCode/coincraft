//! Admin viewer of the audit log (filters + fixed-size pages). Reads run in the admin's own
//! `as_user` transaction: the table's RLS policy only shows rows to an admin.
use crate::{
    AppState,
    audit::Kind,
    db::as_user,
    error::{ApiQuery, AppError},
    session::AdminUser,
    state::fmt_local,
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use time::Date;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

const PER_PAGE: i64 = 10;

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditQuery {
    /// Actor or subject.
    user: Option<Uuid>,
    kind: Option<String>,
    /// `YYYY-MM-DD` in the admin's timezone, inclusive.
    from: Option<String>,
    to: Option<String>,
    /// 1-based.
    page: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub struct AuditRow {
    id: i64,
    at: String,
    /// Who did it; empty for a failed sign-in and for the operator's CLI.
    actor_email: Option<String>,
    /// Who it happened to (equal to the actor for self-service events).
    subject_email: Option<String>,
    kind: String,
    ip: Option<String>,
    /// Ids, names and counts only; the shape depends on `kind`.
    #[schema(value_type = Object)]
    detail: serde_json::Value,
}

#[derive(Serialize, ToSchema)]
pub struct AuditPage {
    items: Vec<AuditRow>,
    total: i64,
    page: i64,
    per_page: i64,
    /// Every kind the log can hold, for the filter.
    kinds: Vec<String>,
}

fn day(s: Option<&str>) -> Result<Option<Date>, AppError> {
    s.filter(|s| !s.is_empty())
        .map(|s| crate::dates::try_parse_iso(s).map_err(|_| AppError::Validation("invalid_date")))
        .transpose()
}

#[utoipa::path(get, path = "/admin/audit", params(AuditQuery), responses((status = 200, body = AuditPage)))]
pub async fn list(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ApiQuery(q): ApiQuery<AuditQuery>,
) -> Result<Json<AuditPage>, AppError> {
    let kind = match q.kind.as_deref().filter(|k| !k.is_empty()) {
        Some(k) => Some(
            Kind::parse(k)
                .ok_or(AppError::Validation("invalid_event_kind"))?
                .as_str(),
        ),
        None => None,
    };
    let (from, to) = (day(q.from.as_deref())?, day(q.to.as_deref())?);
    let page = q.page.unwrap_or(1).max(1);
    let mut tx = as_user(&st.pool, a.id).await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_event e
           WHERE ($1::uuid IS NULL OR e.actor_user_id = $1 OR e.subject_user_id = $1)
             AND ($2::text IS NULL OR e.kind = $2)
             AND ($3::date IS NULL OR e.at >= ($3::date)::timestamp AT TIME ZONE $5)
             AND ($4::date IS NULL OR e.at < (($4::date + 1)::timestamp AT TIME ZONE $5))"#,
        q.user,
        kind,
        from,
        to,
        a.timezone
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query!(
        r#"SELECT e.id, e.at, e.kind, host(e.ip) AS ip, e.detail, a.email AS "actor?", s.email AS "subject?"
           FROM audit_event e
           LEFT JOIN app_user a ON a.id = e.actor_user_id
           LEFT JOIN app_user s ON s.id = e.subject_user_id
           WHERE ($1::uuid IS NULL OR e.actor_user_id = $1 OR e.subject_user_id = $1)
             AND ($2::text IS NULL OR e.kind = $2)
             AND ($3::date IS NULL OR e.at >= ($3::date)::timestamp AT TIME ZONE $5)
             AND ($4::date IS NULL OR e.at < (($4::date + 1)::timestamp AT TIME ZONE $5))
           ORDER BY e.at DESC, e.id DESC LIMIT $6 OFFSET $7"#,
        q.user,
        kind,
        from,
        to,
        a.timezone,
        PER_PAGE,
        (page - 1).saturating_mul(PER_PAGE)
    )
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(AuditPage {
        items: rows
            .into_iter()
            .map(|r| AuditRow {
                id: r.id,
                at: fmt_local(r.at, &a.timezone),
                actor_email: r.actor,
                subject_email: r.subject,
                kind: r.kind,
                ip: r.ip,
                detail: r.detail,
            })
            .collect(),
        total,
        page,
        per_page: PER_PAGE,
        kinds: Kind::ALL.iter().map(|k| k.as_str().to_owned()).collect(),
    }))
}

#[cfg(test)]
mod tests {
    use crate::audit::{Event, Kind, record};
    use crate::testutil::*;
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    fn app(st: &crate::AppState) -> axum::Router {
        crate::app(st.clone(), "/nonexistent")
    }
    async fn get(st: &crate::AppState, c: &str, q: &str) -> (StatusCode, Value) {
        let (s, _, b) = call(
            app(st),
            Method::GET,
            &format!("/api/admin/audit{q}"),
            Some(c),
            None,
        )
        .await;
        (s, b)
    }
    async fn kinds(st: &crate::AppState, c: &str) -> Vec<String> {
        let (s, b) = get(st, c, "?page=1").await;
        assert_eq!(s, StatusCode::OK);
        b["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["kind"].as_str().unwrap().to_owned())
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admins_read_the_log_over_the_api_and_in_sql(pool: PgPool) {
        let st = state(pool);
        let admin = make_user(&st, "admin@x.io", PW, true).await;
        let user = make_user(&st, "u@x.io", PW, false).await;
        record(&st.pool, Event::new(Kind::SignIn).by(user))
            .await
            .unwrap();
        let (ca, cu) = (
            login(app(&st), "admin@x.io", PW).await,
            login(app(&st), "u@x.io", PW).await,
        );
        assert_eq!(get(&st, &cu, "").await.0, StatusCode::FORBIDDEN);
        let tok = token(app(&st), &ca, &["read"]).await;
        let (s, _) = call_as(
            app(&st),
            Method::GET,
            "/api/admin/audit",
            &Auth::Bearer(tok),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        assert_eq!(
            call_as(app(&st), Method::GET, "/api/admin/audit", &Auth::Anon, None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(get(&st, &ca, "").await.0, StatusCode::OK);
        // RLS itself: no user, a plain user and an admin on the same table
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM audit_event"#)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
        let mut tx = crate::db::as_user(&st.pool, user).await.unwrap();
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM audit_event"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, 0);
        let mut tx = crate::db::as_user(&st.pool, admin).await.unwrap();
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM audit_event"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert!(n >= 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_an_enabled_admin_reads_events_and_the_check_runs_once_per_query(pool: PgPool) {
        let st = state(pool);
        let admin = make_user(&st, "admin@x.io", PW, true).await;
        let off = make_user(&st, "off@x.io", PW, true).await;
        let user = make_user(&st, "u@x.io", PW, false).await;
        let mut tx = crate::db::as_user(&st.pool, admin).await.unwrap();
        let hit = sqlx::query("UPDATE app_user SET disabled = true WHERE id = $1")
            .bind(off)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(hit.rows_affected(), 1);
        tx.commit().await.unwrap();
        for _ in 0..3 {
            record(&st.pool, Event::new(Kind::SignOut)).await.unwrap();
        }
        for (who, want) in [(admin, 3), (off, 0), (user, 0)] {
            let mut tx = crate::db::as_user(&st.pool, who).await.unwrap();
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_event")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(n, want, "{who}");
        }
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_event")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(n, 0, "no user set");
        // A bare pw_is_admin() in the policy is re-run for every row; the sub-select makes it an InitPlan.
        let mut tx = crate::db::as_user(&st.pool, admin).await.unwrap();
        let plan: Vec<String> =
            sqlx::query_scalar("EXPLAIN (COSTS OFF) SELECT count(*) FROM audit_event")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        let plan = plan.join("\n");
        assert!(plan.contains("InitPlan"), "{plan}");
        assert!(!plan.contains("Filter: pw_is_admin()"), "{plan}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_app_role_can_append_but_never_change_or_delete(pool: PgPool) {
        let st = state(pool);
        record(&st.pool, Event::new(Kind::SignOut)).await.unwrap();
        for sql in [
            "UPDATE audit_event SET kind = 'sign_in'",
            "DELETE FROM audit_event",
            "TRUNCATE audit_event",
        ] {
            let e = sqlx::query(sql).execute(&st.pool).await.unwrap_err();
            assert_eq!(
                e.as_database_error().unwrap().code().as_deref(),
                Some("42501"),
                "{sql}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unknown_email_keeps_ip_and_a_peppered_hash_never_the_address(pool: PgPool) {
        let st = state(pool.clone());
        make_user(&st, "admin@x.io", PW, true).await;
        let peer: std::net::SocketAddr = "203.0.113.9:4000".parse().unwrap();
        let mut req = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/api/auth/login")
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                json!({"email": " Ghost@X.IO ", "password": "whatever whatever"}).to_string(),
            ))
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(peer));
        let res = tower::ServiceExt::oneshot(app(&st), req).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        type Row = (
            String,
            Option<String>,
            Option<uuid::Uuid>,
            Option<uuid::Uuid>,
            Option<Vec<u8>>,
            String,
        );
        let row: Row = sqlx::query_as(
            "SELECT kind, host(ip), actor_user_id, subject_user_id, email_hash, detail::text FROM audit_event",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (row.0.as_str(), row.1.as_deref()),
            ("sign_in_failed", Some("203.0.113.9"))
        );
        assert_eq!((row.2, row.3), (None, None));
        // normalized email, peppered: not the plain digest, and the same address always maps to the same hash
        let want = st.hasher.keyed_digest(b"audit-email|ghost@x.io");
        assert_eq!(row.4.as_deref(), Some(&want[..]));
        assert_ne!(want, auth::hash_token("ghost@x.io"));
        let all: String =
            sqlx::query_scalar("SELECT row_to_json(audit_event)::text FROM audit_event")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!all.to_lowercase().contains("ghost"), "{all}");
        // known user, wrong password: attributed to the user, no hash
        let res = call(
            app(&st),
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({"email": "admin@x.io", "password": "wrong wrong wrong"})),
        )
        .await;
        assert_eq!(res.0, StatusCode::UNAUTHORIZED);
        let (n_subject, n_hash): (i64, i64) = sqlx::query_as(
            "SELECT count(subject_user_id), count(email_hash) FROM audit_event WHERE detail->>'reason' = 'password'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((n_subject, n_hash), (1, 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn prune_drops_only_rows_older_than_twelve_months(pool: PgPool) {
        let st = state(pool.clone());
        for ago in ["13 months", "11 months", "1 day"] {
            sqlx::query(
                "INSERT INTO audit_event (at, kind) VALUES (now() - $1::interval, 'sign_out')",
            )
            .bind(ago)
            .execute(&pool)
            .await
            .unwrap();
        }
        assert_eq!(crate::audit::prune(&st).await.unwrap(), 1);
        assert_eq!(crate::audit::prune(&st).await.unwrap(), 0);
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_notification_tick_prunes_once_a_day(pool: PgPool) {
        let st = state(pool.clone());
        sqlx::query(
            "INSERT INTO audit_event (at, kind) VALUES (now() - interval '13 months', 'sign_out')",
        )
        .execute(&pool)
        .await
        .unwrap();
        crate::notify::tick(&st).await;
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn user_actions_leave_events_without_secrets(pool: PgPool) {
        let st = state(pool.clone());
        make_user(&st, "admin@x.io", PW, true).await;
        let ana = make_user(&st, "ana@x.io", PW, false).await;
        let ca = login(app(&st), "ana@x.io", PW).await;
        let (s, _, b) = call(
            app(&st),
            Method::POST,
            "/api/me/tokens",
            Some(&ca),
            Some(json!({"name": "agente", "scopes": ["read"], "days": 7})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (tok, id) = (
            b["token"].as_str().unwrap().to_owned(),
            b["id"].as_str().unwrap().to_owned(),
        );
        assert_eq!(
            call(
                app(&st),
                Method::DELETE,
                &format!("/api/me/tokens/{id}"),
                Some(&ca),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        let new_pw = "another long phrase 77";
        let (s, h, _) = call(
            app(&st),
            Method::PUT,
            "/api/me/password",
            Some(&ca),
            Some(json!({"current": PW, "new": new_pw})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let _ = h;
        let cadmin = login(app(&st), "admin@x.io", PW).await;
        let ks = kinds(&st, &cadmin).await;
        for k in [
            "sign_in",
            "token_created",
            "token_revoked",
            "password_changed",
        ] {
            assert!(ks.iter().any(|x| x == k), "{k} missing in {ks:?}");
        }
        let dump: String =
            sqlx::query_scalar("SELECT string_agg(row_to_json(a)::text, ' ') FROM audit_event a")
                .fetch_one(&pool)
                .await
                .unwrap();
        for secret in [tok.as_str(), PW, new_pw] {
            assert!(!dump.contains(secret), "secret leaked into the log");
        }
        // filters: user, kind, date range; pagination
        let (_, b) = get(&st, &cadmin, &format!("?user={ana}&kind=token_created")).await;
        assert_eq!(b["total"], 1);
        assert_eq!(b["items"][0]["actor_email"], "ana@x.io");
        assert_eq!(b["items"][0]["detail"]["name"], "agente");
        assert_eq!(
            get(&st, &cadmin, "?kind=nope").await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            get(&st, &cadmin, "?from=garbage").await.0,
            StatusCode::BAD_REQUEST
        );
        let (_, b) = get(&st, &cadmin, "?from=2000-01-01&to=2000-01-02").await;
        assert_eq!(b["total"], 0);
        // The filter is in the admin's timezone, so "today" must be too.
        let today: String = sqlx::query_scalar(
            "SELECT to_char(now() AT TIME ZONE timezone, 'YYYY-MM-DD') FROM app_user WHERE email = 'admin@x.io'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let (_, b) = get(&st, &cadmin, &format!("?from={today}&to={today}")).await;
        assert!(b["total"].as_i64().unwrap() >= 4);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn date_filter_uses_the_admins_local_day(pool: PgPool) {
        let st = state(pool.clone());
        make_user(&st, "admin@x.io", PW, true).await;
        // 23:30 local is already the next day in UTC.
        sqlx::query("INSERT INTO audit_event (at, kind) VALUES (timestamp '2026-03-10 23:30' AT TIME ZONE (SELECT timezone FROM app_user WHERE email = 'admin@x.io'), 'sign_out')")
            .execute(&pool)
            .await
            .unwrap();
        let cadmin = login(app(&st), "admin@x.io", PW).await;
        let (_, b) = get(&st, &cadmin, "?kind=sign_out&from=2026-03-10&to=2026-03-10").await;
        assert_eq!(b["total"], 1);
        let (_, b) = get(&st, &cadmin, "?kind=sign_out&from=2026-03-11&to=2026-03-11").await;
        assert_eq!(b["total"], 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn pages_are_ten_rows_newest_first(pool: PgPool) {
        let st = state(pool.clone());
        make_user(&st, "admin@x.io", PW, true).await;
        for i in 0..23 {
            sqlx::query("INSERT INTO audit_event (at, kind, detail) VALUES (now() - make_interval(mins => $1), 'sign_out', jsonb_build_object('n', $1::int))")
                .bind(i)
                .execute(&pool)
                .await
                .unwrap();
        }
        let c = login(app(&st), "admin@x.io", PW).await;
        let (_, p1) = get(&st, &c, "?page=1").await;
        let (_, p3) = get(&st, &c, "?page=3").await;
        assert_eq!(
            (p1["total"].as_i64(), p1["per_page"].as_i64()),
            (Some(24), Some(10))
        );
        assert_eq!(p1["items"].as_array().unwrap().len(), 10);
        // the admin's own sign-in is the newest row
        assert_eq!(p1["items"][0]["kind"], "sign_in");
        assert_eq!(p3["items"].as_array().unwrap().len(), 4);
        assert_eq!(p3["items"][3]["detail"]["n"], 22);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleting_a_user_keeps_their_rows_with_the_link_cleared(pool: PgPool) {
        let st = state(pool.clone());
        make_user(&st, "admin@x.io", PW, true).await;
        let ana = make_user(&st, "ana@x.io", PW, false).await;
        let c = login(app(&st), "ana@x.io", PW).await;
        let (s, ..) = call(
            app(&st),
            Method::POST,
            "/api/me/purge/user",
            Some(&c),
            Some(json!({"password": PW, "confirmation": "ELIMINAR"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (kept, linked): (i64, i64) = sqlx::query_as(
            "SELECT count(*), count(actor_user_id) FROM audit_event WHERE kind IN ('sign_in', 'purge_user')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((kept, linked), (2, 0));
        let email: String = sqlx::query_scalar(
            "SELECT detail->>'email' FROM audit_event WHERE kind = 'purge_user'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(email, "ana@x.io");
        let _ = ana;
    }
}
