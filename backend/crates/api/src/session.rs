//! Session cookie, auth extractors, same-origin guard, client IP.
use crate::{AppState, error::AppError};
use axum::{
    extract::{ConnectInfo, FromRequestParts, Request},
    http::{HeaderMap, Method, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::net::SocketAddr;
use uuid::Uuid;

pub const COOKIE: &str = "__Host-cc_session";
/// 403 code of every request refused because the instance requires two-factor and the user has none.
pub const TOTP_REQUIRED_BY_POLICY: &str = "totp_required_by_policy";
/// Trusted-device cookie: a browser that skips the two-factor prompt at sign-in.
pub const TRUST_COOKIE: &str = "__Host-cc_trust";
pub const TRUST_DAYS: u32 = 30;
/// Cookie lifetime of a remembered session = its absolute limit, so no cookie refresh is needed.
const MAX_AGE: u32 = 30 * 24 * 3600;
const REMEMBER_MAX_AGE: u32 = 90 * 24 * 3600;

#[derive(Clone)]
pub struct AuthUser {
    pub id: Uuid,
    pub email: String,
    pub is_admin: bool,
    pub timezone: String,
    /// Day (1..=28) the financial month starts on; see `period`.
    pub month_start_day: u32,
    pub session_id: Option<Uuid>,
    pub scopes: Vec<String>,
}
/// Set by the in-process MCP dispatcher only (clients cannot set request extensions): the token's
/// user, already authenticated and scope-checked by `/mcp`, and the `source` label to record.
#[derive(Clone)]
pub struct McpCall {
    pub user: AuthUser,
    pub source: String,
}
/// Cookie session only; bearer tokens get 403.
pub struct SessionUser(pub AuthUser);
/// Cookie session, or bearer token with `entries:write` (plus `delete` on DELETE), or the MCP dispatcher.
pub struct WriteUser(pub AuthUser);
/// Budgets and recurring rules: cookie session, the MCP dispatcher, or a bearer token with `budgets:write`
/// (and `delete` on DELETE).
pub struct PlanUser(pub AuthUser);
/// Create and edit accounts: cookie session, the MCP dispatcher, or a bearer token with `accounts:write`.
pub struct AccountUser(pub AuthUser);
/// Create categories and tags: cookie session, the MCP dispatcher, or a bearer token with `categories:write`.
pub struct CategoryUser(pub AuthUser);
/// `mcp:<token name>` when the request comes from the MCP dispatcher.
pub struct Source(pub Option<String>);
/// Cookie session of an admin; else 403.
pub struct AdminUser(pub AuthUser);

pub fn set_cookie(token: &str, remember: bool) -> String {
    let age = if remember { REMEMBER_MAX_AGE } else { MAX_AGE };
    format!("{COOKIE}={token}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={age}")
}
pub fn trust_cookie(token: &str) -> String {
    let age = TRUST_DAYS * 24 * 3600;
    format!("{TRUST_COOKIE}={token}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={age}")
}
pub fn clear_cookie() -> String {
    format!("{COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0")
}

pub(crate) fn cookie_value(h: &HeaderMap, name: &str) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}
pub fn cookie_token(h: &HeaderMap) -> Option<String> {
    cookie_value(h, COOKIE)
}
pub fn trust_token(h: &HeaderMap) -> Option<String> {
    cookie_value(h, TRUST_COOKIE)
}

/// Drops every trusted device, OAuth grant (with its access tokens) and pending OAuth code of the user. Both tables are
/// RLS-guarded, so the transaction is pointed at the user first; call it wherever sessions are revoked for security.
pub async fn forget_trusted(tx: &mut sqlx::PgConnection, user: Uuid) -> Result<(), AppError> {
    crate::db::act_as(tx, user).await?;
    sqlx::query!("DELETE FROM trusted_device WHERE user_id = $1", user)
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM oauth_grant WHERE user_id = $1", user)
        .execute(&mut *tx)
        .await?;
    // A code minted from a stolen session must not be exchangeable after the revocation.
    sqlx::query!("DELETE FROM oauth_code WHERE user_id = $1", user)
        .execute(tx)
        .await?;
    Ok(())
}
pub fn bearer(h: &HeaderMap) -> Option<String> {
    h.get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::to_string)
}

/// New session row (hash only) after dropping the user's expired ones; returns the Set-Cookie value.
pub async fn start(
    st: &AppState,
    user_id: Uuid,
    user_agent: &str,
    remember: bool,
) -> Result<String, AppError> {
    let mut tx = st.pool.begin().await?;
    let cookie = start_in(&mut tx, user_id, user_agent, remember).await?;
    tx.commit().await?;
    Ok(cookie)
}

pub(crate) async fn start_in(
    db: &mut sqlx::PgConnection,
    user_id: Uuid,
    user_agent: &str,
    remember: bool,
) -> Result<String, AppError> {
    sqlx::query!(
        "DELETE FROM session WHERE user_id = $1
           AND (last_seen_at <= now() - CASE WHEN remember THEN interval '30 days' ELSE interval '7 days' END
                OR created_at <= now() - CASE WHEN remember THEN interval '90 days' ELSE interval '30 days' END)",
        user_id
    )
    .execute(&mut *db)
    .await?;
    let (token, hash) = auth::new_token("")?;
    let ua: String = user_agent.chars().take(200).collect();
    sqlx::query!(
        "INSERT INTO session (user_id, token_hash, user_agent, remember) VALUES ($1, $2, $3, $4)",
        user_id,
        hash,
        ua,
        remember
    )
    .execute(&mut *db)
    .await?;
    Ok(set_cookie(&token, remember))
}

pub fn user_agent(h: &HeaderMap) -> &str {
    h.get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

/// Peer ranges whose forwarded headers are believed (`TRUST_PROXY=1` only; empty = trust nobody).
#[derive(Clone, Default, Debug)]
pub struct Proxies {
    /// `TRUST_PROXY=1`: forwarded headers are believed from the CIDRs below.
    pub trust: bool,
    /// `COINCRAFT_CADDY_CIDR`: Caddy appends the visitor as the last X-Forwarded-For hop.
    pub caddy: Vec<ipnet::IpNet>,
    /// `COINCRAFT_TUNNEL_CIDR`: cloudflared forwards Cloudflare's CF-Connecting-IP.
    pub tunnel: Vec<ipnet::IpNet>,
    /// `COINCRAFT_TUNNEL_CIDR` whatever `TRUST_PROXY` says: peers that are the public tunnel. `/mcp`
    /// refuses them; unset = no tunnel configured, `/mcp` stays open to every peer.
    pub tunnel_peers: Vec<ipnet::IpNet>,
}

impl Proxies {
    pub fn from_env() -> Result<Self, String> {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let trust = std::env::var("TRUST_PROXY").is_ok_and(|v| v == "1");
        let p = Self::parse(
            trust,
            &var("COINCRAFT_CADDY_CIDR"),
            &var("COINCRAFT_TUNNEL_CIDR"),
        )?;
        if p.tunnel_peers.is_empty() {
            tracing::warn!("COINCRAFT_TUNNEL_CIDR is not set: /mcp is not refused for any peer");
        }
        if trust && p.caddy.is_empty() && p.tunnel.is_empty() {
            tracing::warn!(
                "TRUST_PROXY=1 but neither COINCRAFT_CADDY_CIDR nor COINCRAFT_TUNNEL_CIDR is set: no proxy is trusted, every visitor throttles as the proxy's IP"
            );
        }
        Ok(p)
    }

    pub(crate) fn parse(trust: bool, caddy: &str, tunnel: &str) -> Result<Self, String> {
        let list = |k: &str, v: &str| -> Result<Vec<ipnet::IpNet>, String> {
            v.split(',')
                .filter(|c| !c.trim().is_empty())
                .map(|c| c.trim().parse().map_err(|_| format!("{k}: bad CIDR {c:?}")))
                .collect()
        };
        let tunnel_peers = list("COINCRAFT_TUNNEL_CIDR", tunnel)?;
        if !trust {
            return Ok(Self {
                tunnel_peers,
                ..Self::default()
            });
        }
        Ok(Self {
            trust,
            caddy: list("COINCRAFT_CADDY_CIDR", caddy)?,
            tunnel: tunnel_peers.clone(),
            tunnel_peers,
        })
    }
}

/// Forwarded headers count only when the TCP peer is a configured proxy, so a LAN client hitting
/// the app port directly cannot pick its throttle IP. Caddy is checked first and its requests never
/// read CF-Connecting-IP (a LAN visitor could forge it through Caddy).
pub fn client_ip(
    headers: &HeaderMap,
    connect: Option<&ConnectInfo<SocketAddr>>,
    proxies: &Proxies,
) -> String {
    // ::ffff:a.b.c.d (dual-stack socket) must match v4 CIDRs and share one throttle key.
    let Some(peer) = connect.map(|c| c.0.ip().to_canonical()) else {
        return "unknown".into();
    };
    let header = |n: &str| headers.get(n).and_then(|v| v.to_str().ok());
    let forwarded = if proxies.caddy.iter().any(|n| n.contains(&peer)) {
        header("x-forwarded-for").and_then(|v| v.rsplit(',').next())
    } else if proxies.tunnel.iter().any(|n| n.contains(&peer)) {
        header("cf-connecting-ip")
    } else {
        None
    };
    forwarded
        .and_then(|v| v.trim().parse::<std::net::IpAddr>().ok())
        .map_or(peer, |ip| ip.to_canonical())
        .to_string()
}

/// Cookie session, or bearer token with `read` on GET/HEAD only (bearer writes go through `WriteUser`).
impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        let Some(t) = bearer(&parts.headers) else {
            return cookie_user(parts, st).await;
        };
        let u = require_scope(crate::tokens::authenticate(st, &t).await?, "read")?;
        if matches!(parts.method, Method::GET | Method::HEAD) {
            Ok(u)
        } else {
            Err(AppError::Forbidden)
        }
    }
}
/// Cookie session, or bearer token with `entries:write` (entry/transfer/split writes only).
impl FromRequestParts<AppState> for WriteUser {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        if let Some(c) = parts.extensions.get::<McpCall>() {
            return Ok(WriteUser(c.user.clone()));
        }
        let u = match bearer(&parts.headers) {
            Some(t) => {
                let u = require_scope(crate::tokens::authenticate(st, &t).await?, "entries:write")?;
                // Deleting is its own permission, on top of the write scope.
                if parts.method == Method::DELETE {
                    require_scope(u, "delete")?
                } else {
                    u
                }
            }
            None => cookie_user(parts, st).await?,
        };
        Ok(WriteUser(u))
    }
}
impl FromRequestParts<AppState> for PlanUser {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        if let Some(c) = parts.extensions.get::<McpCall>() {
            return Ok(PlanUser(c.user.clone()));
        }
        if let Some(t) = bearer(&parts.headers) {
            let u = require_scope(crate::tokens::authenticate(st, &t).await?, "budgets:write")?;
            let u = if parts.method == Method::DELETE {
                require_scope(u, "delete")?
            } else {
                u
            };
            return Ok(PlanUser(u));
        }
        let SessionUser(u) = SessionUser::from_request_parts(parts, st).await?;
        Ok(PlanUser(u))
    }
}
impl FromRequestParts<AppState> for AccountUser {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        if let Some(c) = parts.extensions.get::<McpCall>() {
            return Ok(AccountUser(c.user.clone()));
        }
        if let Some(t) = bearer(&parts.headers) {
            let u = require_scope(crate::tokens::authenticate(st, &t).await?, "accounts:write")?;
            return Ok(AccountUser(u));
        }
        let SessionUser(u) = SessionUser::from_request_parts(parts, st).await?;
        Ok(AccountUser(u))
    }
}
impl FromRequestParts<AppState> for CategoryUser {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        if let Some(c) = parts.extensions.get::<McpCall>() {
            return Ok(CategoryUser(c.user.clone()));
        }
        if let Some(t) = bearer(&parts.headers) {
            let u = require_scope(
                crate::tokens::authenticate(st, &t).await?,
                "categories:write",
            )?;
            return Ok(CategoryUser(u));
        }
        let SessionUser(u) = SessionUser::from_request_parts(parts, st).await?;
        Ok(CategoryUser(u))
    }
}
impl FromRequestParts<AppState> for Source {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, AppError> {
        Ok(Source(
            parts.extensions.get::<McpCall>().map(|c| c.source.clone()),
        ))
    }
}
fn require_scope(u: AuthUser, s: &str) -> Result<AuthUser, AppError> {
    if u.scopes.iter().any(|x| x == s) {
        Ok(u)
    } else {
        Err(AppError::Forbidden)
    }
}
/// What a user who must still set up two-factor may call: read their profile, set it up, sign out.
fn allowed_before_2fa(method: &Method, path: &str) -> bool {
    let path = path.strip_prefix("/api").unwrap_or(path);
    matches!(
        (method.as_str(), path),
        ("GET", "/me")
            | (
                "POST",
                "/me/totp/setup" | "/me/totp/enable" | "/auth/logout" | "/auth/oidc/reauth"
            )
    )
}
async fn cookie_user(parts: &Parts, st: &AppState) -> Result<AuthUser, AppError> {
    let token = cookie_token(&parts.headers).ok_or(AppError::Unauthorized)?;
    // shortcut: one row write per request; only write when older than ~60 s if this shows up in load
    let r = sqlx::query!(
            r#"UPDATE session s SET last_seen_at = now() FROM app_user u
               WHERE s.token_hash = $1 AND u.id = s.user_id AND NOT u.disabled
                 AND s.last_seen_at > now() - CASE WHEN s.remember THEN interval '30 days' ELSE interval '7 days' END
                 AND s.created_at > now() - CASE WHEN s.remember THEN interval '90 days' ELSE interval '30 days' END
               RETURNING s.id AS sid, u.id, u.email, u.is_admin, u.timezone, u.month_start_day,
                         (COALESCE((SELECT require_2fa FROM instance_setting), false)
                          AND NOT EXISTS (SELECT 1 FROM secret k WHERE k.owner_id = u.id AND k.kind = 'totp_seed')) AS "must_set_up_2fa!""#,
            auth::hash_token(&token)
        )
        .fetch_optional(&st.pool)
        .await?
        .ok_or(AppError::Unauthorized)?;
    // The policy leaves a signed-in user without two-factor only what it takes to set it up.
    if r.must_set_up_2fa && !(allowed_before_2fa(&parts.method, parts.uri.path())) {
        return Err(AppError::ForbiddenCode(TOTP_REQUIRED_BY_POLICY));
    }
    Ok(AuthUser {
        id: r.id,
        email: r.email,
        is_admin: r.is_admin,
        timezone: r.timezone,
        month_start_day: r.month_start_day as u32,
        session_id: Some(r.sid),
        scopes: vec![],
    })
}
impl FromRequestParts<AppState> for SessionUser {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        let u = AuthUser::from_request_parts(parts, st).await?;
        if u.session_id.is_none() {
            return Err(AppError::Forbidden);
        }
        Ok(SessionUser(u))
    }
}
impl FromRequestParts<AppState> for AdminUser {
    type Rejection = AppError;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, AppError> {
        let SessionUser(u) = SessionUser::from_request_parts(parts, st).await?;
        if !u.is_admin {
            return Err(AppError::Forbidden);
        }
        Ok(AdminUser(u))
    }
}

/// CSRF guard: unsafe requests not using a bearer token must come from our own origin.
pub async fn same_origin(req: Request, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if safe || bearer(req.headers()).is_some() {
        return next.run(req).await;
    }
    // Host header, or the URI authority under HTTP/2. Scheme is ignored on purpose: behind
    // Caddy the app sees http while browsers send an https Origin.
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| req.uri().authority().map(|a| a.as_str()));
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .and_then(|o| o.split_once("://"))
        .map(|(_, h)| h);
    if host.is_some() && host == origin {
        next.run(req).await
    } else {
        AppError::BadOrigin.into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_ip_trusts_headers_only_from_the_matching_proxy() {
        let proxies = Proxies {
            caddy: vec!["172.24.0.0/16".parse().unwrap()],
            tunnel: vec!["172.30.0.0/24".parse().unwrap()],
            ..Default::default()
        };
        let ip = |peer: [u8; 4], hs: &[(&str, &str)], p: &Proxies| {
            let mut h = HeaderMap::new();
            for (k, v) in hs {
                h.insert(
                    axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    v.parse().unwrap(),
                );
            }
            let ci = ConnectInfo(SocketAddr::from((peer, 9)));
            client_ip(&h, Some(&ci), p)
        };
        let forged = [
            ("x-forwarded-for", "6.6.6.6"),
            ("cf-connecting-ip", "6.6.6.6"),
        ];
        // Direct to the app port: headers ignored.
        assert_eq!(ip([192, 0, 2, 9], &forged, &proxies), "192.0.2.9");
        assert_eq!(
            ip([192, 0, 2, 9], &forged, &Proxies::default()),
            "192.0.2.9"
        );
        // Caddy: last XFF hop; forged CF-Connecting-IP is ignored.
        let via_caddy = [
            ("x-forwarded-for", "6.6.6.6, 192.0.2.20"),
            ("cf-connecting-ip", "6.6.6.6"),
        ];
        assert_eq!(ip([172, 24, 0, 5], &via_caddy, &proxies), "192.0.2.20");
        // Tunnel: CF-Connecting-IP; XFF ignored.
        let via_tunnel = [
            ("x-forwarded-for", "6.6.6.6"),
            ("cf-connecting-ip", "203.0.113.7"),
        ];
        assert_eq!(ip([172, 30, 0, 2], &via_tunnel, &proxies), "203.0.113.7");
        // Missing or garbage header from a trusted proxy falls back to the peer.
        assert_eq!(
            ip([172, 30, 0, 2], &[("cf-connecting-ip", "junk")], &proxies),
            "172.30.0.2"
        );
        assert_eq!(ip([172, 24, 0, 5], &[], &proxies), "172.24.0.5");
        assert_eq!(client_ip(&HeaderMap::new(), None, &proxies), "unknown");
    }

    #[test]
    fn client_ip_ignores_headers_from_the_edge_gateway() {
        let proxies = Proxies {
            caddy: vec!["172.40.60.250/32".parse().unwrap()],
            tunnel: vec![],
            ..Default::default()
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "1.2.3.4".parse().unwrap());
        let peer = ConnectInfo(SocketAddr::from(([172, 40, 60, 1], 9)));

        assert_eq!(client_ip(&headers, Some(&peer), &proxies), "172.40.60.1");
    }

    #[test]
    fn ipv4_mapped_peers_and_headers_are_canonicalised() {
        let proxies = Proxies {
            caddy: vec!["172.24.0.0/16".parse().unwrap()],
            tunnel: vec![],
            ..Default::default()
        };
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "::ffff:192.0.2.20".parse().unwrap());
        // Dual-stack socket: the peer shows as ::ffff:172.24.0.5 and must still match the v4 CIDR.
        let peer: SocketAddr = "[::ffff:172.24.0.5]:9".parse().unwrap();
        assert_eq!(
            client_ip(&h, Some(&ConnectInfo(peer)), &proxies),
            "192.0.2.20"
        );
        // Untrusted mapped peer: throttle key is the plain v4 form too.
        let peer: SocketAddr = "[::ffff:10.1.2.3]:9".parse().unwrap();
        assert_eq!(
            client_ip(&h, Some(&ConnectInfo(peer)), &proxies),
            "10.1.2.3"
        );
    }

    #[test]
    fn proxies_parse_only_with_trust_proxy_and_reject_bad_cidrs() {
        let p = Proxies::parse(true, "172.24.0.0/16, 10.0.0.0/8", "").unwrap();
        assert_eq!(p.caddy.len(), 2);
        assert!(p.tunnel.is_empty());
        assert!(
            Proxies::parse(false, "172.24.0.0/16", "172.30.0.0/24")
                .unwrap()
                .caddy
                .is_empty()
        );
        assert!(
            Proxies::parse(true, "", "nope")
                .unwrap_err()
                .contains("COINCRAFT_TUNNEL_CIDR")
        );
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods)] // stand-in route, test-only
    async fn same_origin_accepts_both_hostnames_and_refuses_others() {
        use axum::{Router, body::Body, http::Request as R, routing::post};
        use tower::ServiceExt;
        let app = Router::new()
            .route("/x", post(|| async { "ok" }))
            .layer(axum::middleware::from_fn(same_origin));
        let status = |host: &'static str, origin: &'static str| {
            let app = app.clone();
            async move {
                let r = R::post("/x")
                    .header("host", host)
                    .header("origin", origin)
                    .body(Body::empty())
                    .unwrap();
                app.oneshot(r).await.unwrap().status()
            }
        };
        for h in ["app.example.lan", "app.example.com"] {
            let origin: &'static str = Box::leak(format!("https://{h}").into_boxed_str());
            assert_eq!(status(h, origin).await, 200, "{h}");
        }
        assert_eq!(status("app.example.lan", "https://evil.example").await, 403);
        assert_eq!(
            status("app.example.com", "https://app.example.lan").await,
            403
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    #[allow(clippy::disallowed_methods)] // stand-in route below is test-only
    async fn token_scopes_are_per_route(pool: sqlx::PgPool) {
        use crate::testutil::{self, Auth};
        use axum::http::StatusCode;
        use serde_json::json;
        let st = testutil::state(pool);
        testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        // Stand-in: no real route takes AuthUser on a write, but the extractor must still refuse
        // a bearer token there (only GET/HEAD), in case one is ever added.
        let app = crate::app(st.clone(), "/nonexistent").merge(
            axum::Router::new()
                .route(
                    "/api/test/read",
                    axum::routing::post(|_: AuthUser| async { "ok" }),
                )
                .with_state(st),
        );
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let (_, _, acc) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/accounts",
            Some(&c),
            Some(json!({"name": "Cash", "currency": "CRC"})),
        )
        .await;
        let entry = |key: &str| {
            json!({"account_id": acc["id"], "kind": "expense", "amount": "5",
                   "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": key})
        };
        let read = Auth::Bearer(testutil::token(app.clone(), &c, &["read"]).await);
        let write = Auth::Bearer(testutil::token(app.clone(), &c, &["entries:write"]).await);
        let call = |m: Method, uri: &'static str, a: &Auth, body: Option<serde_json::Value>| {
            let (app, a) = (app.clone(), a.clone());
            async move { testutil::call_as(app, m, uri, &a, body).await.0 }
        };
        let list = "/api/entries?from=2026-10-01&to=2026-11-01";
        for (m, uri, a, body, want) in [
            (Method::GET, "/api/accounts", &read, None, StatusCode::OK),
            (Method::GET, list, &read, None, StatusCode::OK),
            (
                Method::GET,
                "/api/accounts",
                &write,
                None,
                StatusCode::FORBIDDEN,
            ),
            (Method::GET, list, &write, None, StatusCode::FORBIDDEN),
            (
                Method::POST,
                "/api/entries",
                &read,
                Some(entry("r")),
                StatusCode::FORBIDDEN,
            ),
            (
                Method::POST,
                "/api/entries",
                &write,
                Some(entry("w")),
                StatusCode::CREATED,
            ),
            // Account writes are cookie-only, whatever the token's scopes.
            (
                Method::POST,
                "/api/accounts",
                &read,
                Some(json!({"name": "X", "currency": "CRC"})),
                StatusCode::FORBIDDEN,
            ),
            (
                Method::POST,
                "/api/accounts",
                &write,
                Some(json!({"name": "X", "currency": "CRC"})),
                StatusCode::FORBIDDEN,
            ),
        ] {
            assert_eq!(call(m.clone(), uri, a, body).await, want, "{m} {uri}");
        }
        for t in [&read, &write] {
            let s = call(Method::POST, "/api/test/read", t, None).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "AuthUser refuses bearer writes");
        }
        let cookie = Auth::Cookie(c);
        assert_eq!(
            call(Method::POST, "/api/entries", &cookie, Some(entry("c"))).await,
            StatusCode::CREATED,
            "cookie session may write"
        );
    }
}
