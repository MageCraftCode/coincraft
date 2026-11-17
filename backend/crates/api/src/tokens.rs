//! Personal API tokens: `cc_` + 256-bit random, only the SHA-256 stored, shown once.
use crate::routes::{OkOut, ok};
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    error::{ApiJson, ApiPath, AppError},
    session::{AuthUser, SessionUser},
    state::{fmt_local, fmt_local_date},
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

/// `budgets:write` covers budgets, recurring rules and planned (future-dated or repeating) entries;
/// `accounts:write` creates and edits accounts (never deletes or shares them); `categories:write` only creates
/// categories and tags; `delete`
/// is off by default and needed, besides the write scope, for any DELETE. Enforced by the extractors, so it holds on
/// `/api` and `/mcp` alike.
pub const SCOPES: [&str; 6] = [
    "read",
    "entries:write",
    "budgets:write",
    "accounts:write",
    "categories:write",
    "delete",
];

/// Bearer lookup: unknown, revoked (deleted), expired or disabled-user tokens are 401.
/// Scope is checked by the caller (`AuthUser` / `WriteUser` extractors), per route.
pub async fn authenticate(st: &AppState, token: &str) -> Result<AuthUser, AppError> {
    // Pre-rename `pw_` tokens die here, before any lookup.
    if !token.starts_with("cc_") {
        return Err(AppError::Unauthorized);
    }
    // shortcut: one row write per request; only write when older than ~60 s if this shows up in load
    let r = sqlx::query!(
        r#"UPDATE api_token t SET last_used_at = now() FROM app_user u
           WHERE t.token_hash = $1 AND u.id = t.user_id AND NOT u.disabled AND t.expires_at > now()
           RETURNING u.id, u.email, u.is_admin, u.timezone, u.month_start_day, t.scopes,
                     (COALESCE((SELECT require_2fa FROM instance_setting), false)
                      AND NOT EXISTS (SELECT 1 FROM secret k WHERE k.owner_id = u.id AND k.kind = 'totp_seed')) AS "must_set_up_2fa!""#,
        auth::hash_token(token)
    )
    .fetch_optional(&st.pool)
    .await?
    .ok_or(AppError::Unauthorized)?;
    // Instance policy: tokens (and so MCP) stop until the owner has two-factor.
    if r.must_set_up_2fa {
        return Err(AppError::ForbiddenCode(
            crate::session::TOTP_REQUIRED_BY_POLICY,
        ));
    }
    Ok(AuthUser {
        id: r.id,
        email: r.email,
        is_admin: r.is_admin,
        timezone: r.timezone,
        month_start_day: r.month_start_day as u32,
        session_id: None,
        scopes: r.scopes,
    })
}

#[derive(Deserialize, ToSchema)]
pub struct NewToken {
    name: String,
    scopes: Vec<String>,
    days: i32,
}

/// The token is shown once; only its hash is stored.
#[derive(Serialize, ToSchema)]
pub struct CreatedToken {
    id: Uuid,
    token: String,
}

#[utoipa::path(post, path = "/me/tokens", request_body = NewToken, responses((status = 200, body = CreatedToken)))]
pub async fn create(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<NewToken>,
) -> Result<Json<CreatedToken>, AppError> {
    let name = r.name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.contains('\0') {
        return Err(AppError::Validation("invalid_name"));
    }
    if r.scopes.is_empty() || r.scopes.iter().any(|s| !SCOPES.contains(&s.as_str())) {
        return Err(AppError::Validation("invalid_scopes"));
    }
    if !(1..=365).contains(&r.days) {
        return Err(AppError::Validation("invalid_days"));
    }
    let (token, hash) = auth::new_token("cc_")?;
    let id = sqlx::query_scalar!(
        "INSERT INTO api_token (user_id, name, token_hash, scopes, expires_at)
         VALUES ($1, $2, $3, $4, now() + make_interval(days => $5)) RETURNING id",
        u.id,
        name,
        hash,
        &r.scopes,
        r.days
    )
    .fetch_one(&st.pool)
    .await?;
    audit::record_after(
        &st,
        Event::new(Kind::TokenCreated)
            .by(u.id)
            .ip(ip)
            .detail(serde_json::json!({ "name": name, "scopes": r.scopes, "days": r.days })),
    )
    .await;
    Ok(Json(CreatedToken { id, token }))
}

#[derive(Serialize, ToSchema)]
pub struct TokenOut {
    id: Uuid,
    name: String,
    scopes: Vec<String>,
    created: String,
    expires: String,
    last_used: Option<String>,
    /// RFC 3339, for the client's relative "5 min ago".
    created_at: String,
    expires_at: String,
    last_used_at: Option<String>,
    /// Expires within 14 days.
    expires_soon: bool,
}

#[utoipa::path(get, path = "/me/tokens", responses((status = 200, body = Vec<TokenOut>)))]
pub async fn list(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<TokenOut>>, AppError> {
    let rows = sqlx::query!(
        "SELECT id, name, scopes, created_at, expires_at, last_used_at FROM api_token
         WHERE user_id = $1 AND grant_id IS NULL ORDER BY created_at DESC",
        u.id
    )
    .fetch_all(&st.pool)
    .await?;
    let tz = &u.timezone;
    Ok(Json(
        rows.into_iter()
            .map(|r| TokenOut {
                id: r.id,
                name: r.name,
                scopes: r.scopes,
                created: fmt_local_date(r.created_at, tz),
                expires: fmt_local_date(r.expires_at, tz),
                last_used: r.last_used_at.map(|d| fmt_local(d, tz)),
                created_at: crate::dates::rfc3339_si(r.created_at, false),
                expires_at: crate::dates::rfc3339_si(r.expires_at, false),
                last_used_at: r.last_used_at.map(|d| crate::dates::rfc3339_si(d, false)),
                expires_soon: r.expires_at < OffsetDateTime::now_utc() + time::Duration::days(14),
            })
            .collect(),
    ))
}

#[utoipa::path(delete, path = "/me/tokens/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn revoke(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let name = sqlx::query_scalar!(
        "DELETE FROM api_token WHERE id = $1 AND user_id = $2 AND grant_id IS NULL RETURNING name",
        id,
        u.id
    )
    .fetch_optional(&st.pool)
    .await?
    .ok_or(AppError::NotFound)?;
    audit::record_after(
        &st,
        Event::new(Kind::TokenRevoked)
            .by(u.id)
            .ip(ip)
            .detail(serde_json::json!({ "name": name })),
    )
    .await;
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use axum::{
        body::Body,
        http::{Method, Request, StatusCode},
    };
    use serde_json::json;
    use sqlx::PgPool;
    use tower::ServiceExt;

    fn app(st: &crate::AppState) -> axum::Router {
        crate::app(st.clone(), "/nonexistent")
    }
    async fn bearer(st: &crate::AppState, method: Method, uri: &str, t: &str) -> StatusCode {
        app(st)
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("host", "localhost")
                    .header("authorization", format!("Bearer {t}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }
    async fn new_token(st: &crate::AppState, c: &str, scopes: serde_json::Value) -> String {
        let (s, _, b) = call(
            app(st),
            Method::POST,
            "/api/me/tokens",
            Some(c),
            Some(json!({"name": "agent", "scopes": scopes, "days": 30})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        b["token"].as_str().unwrap().to_string()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn token_lifecycle(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let t = new_token(&st, &c, json!(["read"])).await;
        assert!(t.starts_with("cc_"));
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", &t).await,
            StatusCode::OK
        );
        assert_eq!(
            bearer(&st, Method::GET, "/api/me/secrets", &t).await,
            StatusCode::FORBIDDEN,
            "tokens cannot reach session-only endpoints"
        );
        assert_eq!(
            bearer(&st, Method::GET, "/api/me/tokens", &t).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", "cc_bogus").await,
            StatusCode::UNAUTHORIZED
        );
        // A live row whose plaintext starts `pw_` is still refused (prefix check, not just a miss).
        let old = "pw_".to_string() + &"a".repeat(43);
        sqlx::query!(
            "INSERT INTO api_token (user_id, name, token_hash, scopes, expires_at)
             SELECT user_id, 'old', $1, scopes, expires_at FROM api_token LIMIT 1",
            auth::hash_token(&old)
        )
        .execute(&st.pool)
        .await
        .unwrap();
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", &old).await,
            StatusCode::UNAUTHORIZED
        );
        sqlx::query!("DELETE FROM api_token WHERE name = 'old'")
            .execute(&st.pool)
            .await
            .unwrap();
        let stored: Vec<u8> = sqlx::query_scalar!("SELECT token_hash FROM api_token")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(stored, auth::hash_token(&t), "only the SHA-256 is stored");
        let (_, _, list) = call(app(&st), Method::GET, "/api/me/tokens", Some(&c), None).await;
        assert!(!list.to_string().contains(&t));
        assert_eq!(list[0]["name"], "agent");
        assert_eq!(list[0]["scopes"], json!(["read"]));
        assert!(list[0]["last_used"].as_str().unwrap().contains('/'));
        assert!(list[0]["expires"].as_str().unwrap().contains('/'));
        assert!(list[0]["created_at"].as_str().unwrap().contains('T'));
        assert!(list[0]["last_used_at"].as_str().unwrap().contains('T'));
        assert_eq!(list[0]["expires_soon"], false, "30 days out");
        sqlx::query!("UPDATE api_token SET expires_at = now() + interval '13 days'")
            .execute(&st.pool)
            .await
            .unwrap();
        let (_, _, soon) = call(app(&st), Method::GET, "/api/me/tokens", Some(&c), None).await;
        assert_eq!(soon[0]["expires_soon"], true);
        sqlx::query!("UPDATE api_token SET expires_at = now() - interval '1 second'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", &t).await,
            StatusCode::UNAUTHORIZED
        );
        let id = list[0]["id"].as_str().unwrap();
        assert_eq!(
            call(
                app(&st),
                Method::DELETE,
                &format!("/api/me/tokens/{id}"),
                Some(&c),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me/tokens", Some(&c), None)
                .await
                .2,
            json!([])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn revoked_disabled_and_out_of_scope_tokens_refused(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        make_user(&st, "b@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let cb = login(app(&st), "b@x.io", PW).await;
        let read = new_token(&st, &c, json!(["read"])).await;
        let write_only = new_token(&st, &c, json!(["entries:write"])).await;
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", &write_only).await,
            StatusCode::FORBIDDEN,
            "a GET needs the read scope"
        );
        // Another user can neither list nor revoke A's tokens.
        assert_eq!(
            call(app(&st), Method::GET, "/api/me/tokens", Some(&cb), None)
                .await
                .2,
            json!([])
        );
        let ids: Vec<uuid::Uuid> = sqlx::query_scalar!("SELECT id FROM api_token")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        for id in &ids {
            assert_eq!(
                call(
                    app(&st),
                    Method::DELETE,
                    &format!("/api/me/tokens/{id}"),
                    Some(&cb),
                    None
                )
                .await
                .0,
                StatusCode::NOT_FOUND
            );
        }
        sqlx::query!("UPDATE app_user SET disabled = true WHERE id = $1", u)
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", &read).await,
            StatusCode::UNAUTHORIZED
        );
        sqlx::query!("UPDATE app_user SET disabled = false WHERE id = $1", u)
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", &read).await,
            StatusCode::OK
        );
        let (s, _, _) = call(
            app(&st),
            Method::PUT,
            "/api/me/password",
            Some(&c),
            Some(json!({"current": PW, "new": "orange piano river ninety"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            bearer(&st, Method::GET, "/api/me", &read).await,
            StatusCode::UNAUTHORIZED,
            "password change revokes every token"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn token_validation(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        for body in [
            json!({"name": "x", "scopes": ["admin"], "days": 30}),
            json!({"name": "x", "scopes": [], "days": 30}),
            json!({"name": "x", "scopes": ["read"], "days": 0}),
            json!({"name": "x", "scopes": ["read"], "days": 366}),
            json!({"name": "", "scopes": ["read"], "days": 30}),
            json!({"name": "   ", "scopes": ["read"], "days": 30}),
            json!({"name": "x".repeat(101), "scopes": ["read"], "days": 30}),
            json!({"name": "x", "scopes": ["read"], "days": 1e12}),
        ] {
            let (s, _, b) = call(
                app(&st),
                Method::POST,
                "/api/me/tokens",
                Some(&c),
                Some(body.clone()),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
            assert!(b["code"].is_string());
        }
        for days in [1, 365] {
            let body = json!({"name": "x", "scopes": ["read", "entries:write"], "days": days});
            assert_eq!(
                call(
                    app(&st),
                    Method::POST,
                    "/api/me/tokens",
                    Some(&c),
                    Some(body)
                )
                .await
                .0,
                StatusCode::OK
            );
        }
    }
}
