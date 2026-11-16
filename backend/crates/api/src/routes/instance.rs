//! Admin-only instance switches and proxy diagnostics. Nothing here returns a secret: CIDR lists
//! and IPs only.
use crate::{
    AppState,
    error::{ApiJson, AppError},
    session::{self, AdminUser},
};
use axum::{
    Json,
    extract::{ConnectInfo, Extension, State},
    http::HeaderMap,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct Diagnostics {
    /// The IP this server derived for the request (what throttling and the audit trail see).
    client_ip: String,
    /// The TCP peer, before any forwarded header; `none` when unknown.
    peer: String,
    /// `TRUST_PROXY=1`.
    trust_proxy: bool,
    /// Which trusted proxy the peer matched: `caddy`, `tunnel` or `none`.
    proxy_match: &'static str,
    /// `COINCRAFT_CADDY_CIDR`, as parsed (only with `TRUST_PROXY=1`).
    caddy_cidrs: Vec<String>,
    /// `COINCRAFT_TUNNEL_CIDR`, as parsed.
    tunnel_cidrs: Vec<String>,
    /// `/mcp` answers 404 to this request: the peer is the public tunnel and OAuth is off (`PUBLIC_URL` unset), or the MCP switch is off.
    /// With OAuth on, the tunnel reaches `/mcp` only with an OAuth-issued token.
    mcp_refused: bool,
}

#[utoipa::path(get, path = "/admin/diagnostics", responses((status = 200, body = Diagnostics)))]
pub async fn diagnostics(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
    headers: HeaderMap,
    ci: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Json<Diagnostics> {
    let ci = ci.as_ref().map(|e| &e.0);
    let peer = ci.map(|c| c.0.ip().to_canonical());
    let p = &st.proxies;
    let hit = |l: &[ipnet::IpNet]| peer.is_some_and(|ip| l.iter().any(|n| n.contains(&ip)));
    let cidrs = |l: &[ipnet::IpNet]| l.iter().map(ToString::to_string).collect();
    Json(Diagnostics {
        client_ip: session::client_ip(&headers, ci, p),
        peer: peer.map_or_else(|| "none".into(), |ip| ip.to_string()),
        trust_proxy: p.trust,
        proxy_match: if hit(&p.caddy) {
            "caddy"
        } else if hit(&p.tunnel) {
            "tunnel"
        } else {
            "none"
        },
        caddy_cidrs: cidrs(&p.caddy),
        tunnel_cidrs: cidrs(&p.tunnel_peers),
        mcp_refused: (crate::mcp::peer_is_public(&st, ci) && st.public_url.is_none())
            || !crate::mcp::enabled(&st).await,
    })
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct McpSetting {
    enabled: bool,
}

#[utoipa::path(get, path = "/admin/mcp", responses((status = 200, body = McpSetting)))]
pub async fn get_mcp(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<McpSetting>, AppError> {
    let enabled = sqlx::query_scalar!("SELECT mcp_enabled FROM instance_setting")
        .fetch_one(&st.pool)
        .await?;
    Ok(Json(McpSetting { enabled }))
}

#[utoipa::path(put, path = "/admin/mcp", request_body = McpSetting, responses((status = 200, body = McpSetting)))]
pub async fn put_mcp(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
    ApiJson(r): ApiJson<McpSetting>,
) -> Result<Json<McpSetting>, AppError> {
    sqlx::query!("UPDATE instance_setting SET mcp_enabled = $1", r.enabled)
        .execute(&st.pool)
        .await?;
    Ok(Json(r))
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Method, Request, StatusCode},
    };
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use tower::ServiceExt;

    async fn diag(
        st: &crate::AppState,
        cookie: &str,
        peer: &str,
        xff: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut r = Request::get("/api/admin/diagnostics")
            .header("host", "localhost")
            .header("cookie", cookie);
        if let Some(x) = xff {
            r = r.header("x-forwarded-for", x);
        }
        let mut r = r.body(Body::empty()).unwrap();
        r.extensions_mut().insert(ConnectInfo(
            format!("{peer}:5000")
                .parse::<std::net::SocketAddr>()
                .unwrap(),
        ));
        let res = crate::app(st.clone(), "/nonexistent")
            .oneshot(r)
            .await
            .unwrap();
        let s = res.status();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn diagnostics_are_admin_only_and_report_the_derived_ip(pool: PgPool) {
        let mut st = state(pool);
        make_user(&st, "root@x.io", PW, true).await;
        make_user(&st, "u@x.io", PW, false).await;
        let app = || crate::app(st.clone(), "/nonexistent");
        let (root, user) = (
            login(app(), "root@x.io", PW).await,
            login(app(), "u@x.io", PW).await,
        );
        assert_eq!(
            diag(&st, &user, "192.0.2.9", None).await.0,
            StatusCode::FORBIDDEN
        );

        // no proxy configured: forwarded headers are ignored, the peer is the client
        let (s, d) = diag(&st, &root, "192.0.2.9", Some("203.0.113.7")).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            d,
            json!({"client_ip": "192.0.2.9", "peer": "192.0.2.9", "trust_proxy": false,
                   "proxy_match": "none", "caddy_cidrs": [], "tunnel_cidrs": [], "mcp_refused": false})
        );

        // Caddy trusted: the last X-Forwarded-For hop is the client
        st.proxies =
            crate::session::Proxies::parse(true, "172.30.0.0/24", "172.40.0.0/24").unwrap();
        let (_, d) = diag(&st, &root, "172.30.0.2", Some("198.51.100.1, 203.0.113.7")).await;
        assert_eq!(d["client_ip"], "203.0.113.7");
        assert_eq!(d["peer"], "172.30.0.2");
        assert_eq!(
            (d["trust_proxy"].clone(), d["proxy_match"].clone()),
            (json!(true), json!("caddy"))
        );
        assert_eq!(d["mcp_refused"], false);

        // tunnel peer: its CF-Connecting-IP is not read from XFF, and /mcp is refused
        let (_, d) = diag(&st, &root, "172.40.0.5", Some("203.0.113.7")).await;
        assert_eq!(
            (d["client_ip"].clone(), d["proxy_match"].clone()),
            (json!("172.40.0.5"), json!("tunnel"))
        );
        assert_eq!(d["mcp_refused"], true);
        assert_eq!(d["tunnel_cidrs"], json!(["172.40.0.0/24"]));
    }

    async fn ping(st: &crate::AppState, tok: &str) -> StatusCode {
        let mut r = Request::post("/mcp")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
            ))
            .unwrap();
        r.extensions_mut().insert(ConnectInfo(
            "192.0.2.9:5000".parse::<std::net::SocketAddr>().unwrap(),
        ));
        crate::app(st.clone(), "/nonexistent")
            .oneshot(r)
            .await
            .unwrap()
            .status()
    }

    async fn put(st: &crate::AppState, c: &str, on: bool) -> StatusCode {
        let app = crate::app(st.clone(), "/nonexistent");
        call(
            app,
            Method::PUT,
            "/api/admin/mcp",
            Some(c),
            Some(json!({"enabled": on})),
        )
        .await
        .0
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn mcp_switch_is_admin_only_and_turns_the_endpoint_into_404(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "root@x.io", PW, true).await;
        make_user(&st, "u@x.io", PW, false).await;
        let app = || crate::app(st.clone(), "/nonexistent");
        let (root, user) = (
            login(app(), "root@x.io", PW).await,
            login(app(), "u@x.io", PW).await,
        );
        let tok = token(app(), &user, &["read"]).await;
        let (s, _, b) = call(app(), Method::GET, "/api/admin/mcp", Some(&root), None).await;
        assert_eq!((s, b), (StatusCode::OK, json!({"enabled": true})));
        assert_eq!(ping(&st, &tok).await, StatusCode::OK);

        assert_eq!(put(&st, &user, false).await, StatusCode::FORBIDDEN);
        assert_eq!(
            call(app(), Method::GET, "/api/admin/mcp", Some(&user), None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(ping(&st, &tok).await, StatusCode::OK);

        assert_eq!(put(&st, &root, false).await, StatusCode::OK);
        assert_eq!(ping(&st, &tok).await, StatusCode::NOT_FOUND);
        assert_eq!(
            diag(&st, &root, "192.0.2.9", None).await.1["mcp_refused"],
            true
        );
        let (_, _, me) = call(app(), Method::GET, "/api/me", Some(&root), None).await;
        assert!(me["commit"].is_string());
        // the REST API and its tokens are untouched
        assert_eq!(
            call(app(), Method::GET, "/api/me", Some(&user), None)
                .await
                .0,
            StatusCode::OK
        );

        assert_eq!(put(&st, &root, true).await, StatusCode::OK);
        assert_eq!(ping(&st, &tok).await, StatusCode::OK);
    }
}
