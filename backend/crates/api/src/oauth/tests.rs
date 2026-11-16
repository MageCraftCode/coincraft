use super::*;
use crate::testutil::*;
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request},
};
use http_body_util::BodyExt;
use sqlx::PgPool;
use tower::ServiceExt;

const ISS: &str = "https://cc.example.test";
const CB: &str = "https://claude.ai/api/mcp/auth_callback";
const VERIFIER: &str = "a-pkce-verifier-of-at-least-43-characters-long-0123";

fn enabled(pool: PgPool) -> (AppState, Router) {
    let mut st = state(pool);
    st.public_url = Some(ISS.into());
    let app = crate::app(st.clone(), "/nonexistent");
    (st, app)
}
fn query(pairs: &[(&str, &str)]) -> String {
    let mut u = Url::parse("http://x/").unwrap();
    u.query_pairs_mut().extend_pairs(pairs);
    u.query().unwrap().to_owned()
}
async fn form(app: &Router, pairs: &[(&str, &str)]) -> (StatusCode, HeaderMap, Value) {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header("host", "localhost")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(query(pairs)))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let (s, h) = (res.status(), res.headers().clone());
    let b = res.into_body().collect().await.unwrap().to_bytes();
    (s, h, serde_json::from_slice(&b).unwrap_or(Value::Null))
}
async fn mcp(app: &Router, token: &str) -> (StatusCode, HeaderMap) {
    mcp_from(app, Some(token), "192.0.2.9").await
}
async fn mcp_from(app: &Router, token: Option<&str>, peer: &str) -> (StatusCode, HeaderMap) {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
        ))
        .unwrap();
    if let Some(t) = token {
        req.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {t}").parse().unwrap(),
        );
    }
    req.extensions_mut().insert(ConnectInfo(
        format!("{peer}:5").parse::<std::net::SocketAddr>().unwrap(),
    ));
    let res = app.clone().oneshot(req).await.unwrap();
    (res.status(), res.headers().clone())
}
async fn register_with(app: &Router, uris: Value) -> (StatusCode, Value) {
    let (s, _, b) = call(
        app.clone(),
        Method::POST,
        "/oauth/register",
        None,
        Some(json!({"client_name": "Claude", "redirect_uris": uris})),
    )
    .await;
    (s, b)
}
fn request(client: &str) -> Value {
    json!({"response_type": "code", "client_id": client, "redirect_uri": CB,
           "code_challenge": s256(VERIFIER), "code_challenge_method": "S256",
           "state": "xyz", "resource": format!("{ISS}/mcp")})
}
async fn decide(
    app: &Router,
    c: &str,
    req: Value,
    scopes: Value,
    allow: bool,
) -> (StatusCode, Value) {
    let (s, _, b) = call(
        app.clone(),
        Method::POST,
        "/api/oauth/authorize",
        Some(c),
        Some(json!({"request": req, "scopes": scopes, "allow": allow})),
    )
    .await;
    (s, b)
}
fn param(redirect: &str, name: &str) -> Option<String> {
    Url::parse(redirect)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}
async fn client(app: &Router) -> String {
    let (s, b) = register_with(app, json!([CB])).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    b["client_id"].as_str().unwrap().to_owned()
}
/// Registers, approves with `scopes`, returns (client id, code).
async fn code(app: &Router, c: &str, scopes: Value) -> (String, String) {
    let id = client(app).await;
    let (s, b) = decide(app, c, request(&id), scopes, true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let r = b["redirect"].as_str().unwrap();
    assert!(r.starts_with(CB));
    assert_eq!(param(r, "state").as_deref(), Some("xyz"));
    assert_eq!(param(r, "iss").as_deref(), Some(ISS));
    (id, param(r, "code").unwrap())
}
fn exchange<'a>(id: &'a str, code: &'a str, verifier: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("grant_type", "authorization_code"),
        ("client_id", id),
        ("code", code),
        ("redirect_uri", CB),
        ("code_verifier", verifier),
    ]
}
async fn tokens(app: &Router, c: &str, scopes: Value) -> (String, Value) {
    let (id, code) = code(app, c, scopes).await;
    let (s, _, b) = form(app, &exchange(&id, &code, VERIFIER)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    (id, b)
}
async fn refresh_with(app: &Router, id: &str, r: &str) -> (StatusCode, Value) {
    let (s, _, b) = form(
        app,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", id),
            ("refresh_token", r),
        ],
    )
    .await;
    (s, b)
}
fn str_of(b: &Value, k: &str) -> String {
    b[k].as_str().unwrap().to_owned()
}

#[sqlx::test(migrations = "../../migrations")]
async fn metadata_and_challenge_only_with_public_url(pool: PgPool) {
    let off = crate::app(state(pool.clone()), "/nonexistent");
    for p in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server",
    ] {
        assert_eq!(
            call(off.clone(), Method::GET, p, None, None).await.0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        register_with(&off, json!([CB])).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        form(&off, &[("grant_type", "refresh_token")]).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        mcp(&off, "cc_nope").await.1[header::WWW_AUTHENTICATE],
        "Bearer"
    );

    let (_, app) = enabled(pool);
    for p in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
    ] {
        let (s, _, b) = call(app.clone(), Method::GET, p, None, None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["resource"], format!("{ISS}/mcp"));
        assert_eq!(b["authorization_servers"], json!([ISS]));
        assert_eq!(b["scopes_supported"], json!(SCOPES));
    }
    let (_, _, b) = call(
        app.clone(),
        Method::GET,
        "/.well-known/oauth-authorization-server",
        None,
        None,
    )
    .await;
    assert_eq!(b["issuer"], ISS);
    assert_eq!(
        b["authorization_endpoint"],
        format!("{ISS}/oauth/authorize")
    );
    assert_eq!(b["token_endpoint"], format!("{ISS}/oauth/token"));
    assert_eq!(b["registration_endpoint"], format!("{ISS}/oauth/register"));
    assert_eq!(b["response_types_supported"], json!(["code"]));
    assert_eq!(
        b["grant_types_supported"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(b["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(b["token_endpoint_auth_methods_supported"], json!(["none"]));
    assert_eq!(b["scopes_supported"], json!(SCOPES));
    assert_eq!(
        mcp(&app, "cc_nope").await.1[header::WWW_AUTHENTICATE],
        format!("Bearer resource_metadata=\"{ISS}/.well-known/oauth-protected-resource\"")
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn registration_accepts_only_known_redirects(pool: PgPool) {
    let (_, app) = enabled(pool);
    for ok in [
        json!([CB]),
        json!(["https://claude.com/api/mcp/auth_callback"]),
        json!(["http://127.0.0.1:8123/cb"]),
        json!(["http://localhost:9/callback"]),
    ] {
        assert_eq!(
            register_with(&app, ok.clone()).await.0,
            StatusCode::CREATED,
            "{ok}"
        );
    }
    for bad in [
        json!([]),
        json!(["https://evil.example/cb"]),
        json!(["https://claude.ai/api/mcp/auth_callback/"]),
        json!(["https://claude.ai.evil.example/api/mcp/auth_callback"]),
        json!([CB, "https://evil.example/cb"]),
        json!(["http://localhost/cb"]),
        json!(["http://127.0.0.1.evil.example:80/cb"]),
        json!(["https://127.0.0.1:80/cb"]),
        json!(["javascript:alert(1)"]),
    ] {
        let (s, b) = register_with(&app, bad.clone()).await;
        assert_eq!(
            (s, b["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_redirect_uri")),
            "{bad}"
        );
    }
    let (s, _, _) = call(
        app.clone(),
        Method::POST,
        "/oauth/register",
        None,
        Some(json!({"redirect_uris": [CB], "token_endpoint_auth_method": "client_secret_basic"})),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrations = "../../migrations")]
async fn registration_purges_unused_clients_but_keeps_used_ones(pool: PgPool) {
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    let c = login(app.clone(), "a@x.io", PW).await;
    let (used, _) = tokens(&app, &c, json!([])).await;
    let stale = client(&app).await;
    sqlx::query!("UPDATE oauth_client SET created_at = now() - interval '2 days'")
        .execute(&st.pool)
        .await
        .unwrap();
    client(&app).await;
    let ids: Vec<String> = sqlx::query_scalar!("SELECT id FROM oauth_client")
        .fetch_all(&st.pool)
        .await
        .unwrap();
    assert!(ids.contains(&used) && !ids.contains(&stale), "{ids:?}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn authorize_rejects_bad_requests_and_never_redirects(pool: PgPool) {
    let su = pool.clone();
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    let c = login(app.clone(), "a@x.io", PW).await;
    let id = client(&app).await;
    let get = |r: &Value| {
        let pairs: Vec<(String, String)> = r
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect();
        let refs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        format!("/api/oauth/authorize?{}", query(&refs))
    };
    let (s, _, b) = call(
        app.clone(),
        Method::GET,
        &get(&request(&id)),
        Some(&c),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["client_name"], "Claude");
    assert_eq!(b["redirect_host"], "claude.ai");
    assert_eq!(b["email"], "a@x.io");
    assert_eq!(
        call(app.clone(), Method::GET, &get(&request(&id)), None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let mut cases = vec![];
    for (k, v) in [
        ("code_challenge_method", Some("plain")),
        ("code_challenge_method", None),
        ("code_challenge", None),
        ("code_challenge", Some("short")),
        ("response_type", Some("token")),
        ("redirect_uri", Some("https://evil.example/cb")),
        ("redirect_uri", None),
        ("client_id", Some("unknown")),
        ("resource", Some("https://other.example/mcp")),
    ] {
        let mut r = request(&id);
        match v {
            Some(v) => r[k] = json!(v),
            None => {
                r.as_object_mut().unwrap().remove(k);
            }
        }
        cases.push(r);
    }
    for r in cases {
        let (s, _, _) = call(app.clone(), Method::GET, &get(&r), Some(&c), None).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
        let (s, b) = decide(&app, &c, r.clone(), json!([]), true).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{r} {b}");
        assert!(
            b.get("redirect").is_none(),
            "an invalid request is never redirected"
        );
    }
    let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM oauth_code"#)
        .fetch_one(&su)
        .await
        .unwrap();
    assert_eq!(n, 0);
    // Cancel goes back to the validated redirect with access_denied.
    let (s, b) = decide(&app, &c, request(&id), json!([]), false).await;
    assert_eq!(s, StatusCode::OK);
    let r = b["redirect"].as_str().unwrap();
    assert_eq!(param(r, "error").as_deref(), Some("access_denied"));
    assert_eq!(param(r, "state").as_deref(), Some("xyz"));
    assert_eq!(param(r, "code"), None);
    assert_eq!(
        decide(&app, &c, request(&id), json!(["admin"]), true)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn code_flow_scopes_and_hashed_storage(pool: PgPool) {
    let su = pool.clone();
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    let c = login(app.clone(), "a@x.io", PW).await;
    let (_, b) = tokens(&app, &c, json!(["entries:write", "entries:write"])).await;
    assert_eq!(b["token_type"], "Bearer");
    assert_eq!(b["expires_in"], 3600);
    assert_eq!(
        b["scope"], "read entries:write",
        "read is always granted, nothing else unasked"
    );
    let (access, refresh) = (str_of(&b, "access_token"), str_of(&b, "refresh_token"));
    assert_eq!(mcp(&app, &access).await.0, StatusCode::OK);
    let row = sqlx::query!(
        r#"SELECT scopes, expires_at < now() + interval '61 minutes' AS "short!", token_hash
           FROM api_token WHERE grant_id IS NOT NULL"#
    )
    .fetch_one(&su)
    .await
    .unwrap();
    assert_eq!(row.scopes, ["read", "entries:write"]);
    assert!(row.short);
    assert_eq!(row.token_hash, auth::hash_token(&access));
    let g = sqlx::query_scalar!("SELECT refresh_hash FROM oauth_grant")
        .fetch_one(&su)
        .await
        .unwrap();
    assert_eq!(g, auth::hash_token(&refresh), "only the SHA-256 is stored");
    let (_, b2) = tokens(&app, &c, json!([])).await;
    assert_eq!(b2["scope"], "read");
    // Granted apps are not plain API tokens.
    let (_, _, list) = call(app.clone(), Method::GET, "/api/me/tokens", Some(&c), None).await;
    assert_eq!(list, json!([]));
}

#[sqlx::test(migrations = "../../migrations")]
async fn code_is_single_use_and_bound(pool: PgPool) {
    let su = pool.clone();
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    let c = login(app.clone(), "a@x.io", PW).await;
    let bad = |b: &Value| assert_eq!(b["error"], "invalid_grant", "{b}");
    // Right code, wrong verifier: refused, and the code is burnt.
    let (id, code1) = code(&app, &c, json!([])).await;
    let wrong = "b-pkce-verifier-of-at-least-43-characters-long-0123";
    bad(&form(&app, &exchange(&id, &code1, wrong)).await.2);
    bad(&form(&app, &exchange(&id, &code1, VERIFIER)).await.2);
    // Single use.
    let (id, code2) = code(&app, &c, json!([])).await;
    assert_eq!(
        form(&app, &exchange(&id, &code2, VERIFIER)).await.0,
        StatusCode::OK
    );
    bad(&form(&app, &exchange(&id, &code2, VERIFIER)).await.2);
    // Bound to client and redirect.
    let (_, code3) = code(&app, &c, json!([])).await;
    let other = client(&app).await;
    bad(&form(&app, &exchange(&other, &code3, VERIFIER)).await.2);
    let (id, code4) = code(&app, &c, json!([])).await;
    let mut f = exchange(&id, &code4, VERIFIER);
    f[3] = ("redirect_uri", "https://claude.com/api/mcp/auth_callback");
    bad(&form(&app, &f).await.2);
    // Expired.
    let (id, code5) = code(&app, &c, json!([])).await;
    sqlx::query!("UPDATE oauth_code SET expires_at = now() - interval '1 second'")
        .execute(&su)
        .await
        .unwrap();
    bad(&form(&app, &exchange(&id, &code5, VERIFIER)).await.2);
    bad(&form(&app, &exchange(&id, "garbage", VERIFIER)).await.2);
    bad(&form(
        &app,
        &exchange(&id, &format!("{}.x", Uuid::new_v4()), VERIFIER),
    )
    .await
    .2);
    // A mismatching resource is refused too.
    let (id, code6) = code(&app, &c, json!([])).await;
    let mut f = exchange(&id, &code6, VERIFIER);
    f.push(("resource", "https://other.example/mcp"));
    assert_eq!(form(&app, &f).await.2["error"], "invalid_target");
    assert_eq!(
        form(&app, &[("grant_type", "password")]).await.2["error"],
        "unsupported_grant_type"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn refresh_rotates_and_a_replay_revokes_the_grant(pool: PgPool) {
    let su = pool.clone();
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    let c = login(app.clone(), "a@x.io", PW).await;
    let (id, b) = tokens(&app, &c, json!(["entries:write"])).await;
    let (a0, r0) = (str_of(&b, "access_token"), str_of(&b, "refresh_token"));
    sqlx::query!("UPDATE api_token SET expires_at = now() - interval '1 second'")
        .execute(&st.pool)
        .await
        .unwrap();
    assert_eq!(mcp(&app, &a0).await.0, StatusCode::UNAUTHORIZED);
    let other = client(&app).await;
    assert_eq!(
        refresh_with(&app, &other, &r0).await.1["error"],
        "invalid_grant"
    );
    let (s, b1) = refresh_with(&app, &id, &r0).await;
    assert_eq!(s, StatusCode::OK, "{b1}");
    assert_eq!(b1["scope"], "read entries:write");
    let (a1, r1) = (str_of(&b1, "access_token"), str_of(&b1, "refresh_token"));
    assert_ne!(r1, r0);
    assert_eq!(mcp(&app, &a1).await.0, StatusCode::OK);
    let n =
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM api_token WHERE grant_id IS NOT NULL"#)
            .fetch_one(&su)
            .await
            .unwrap();
    assert_eq!(n, 1, "expired access tokens are dropped on refresh");
    // The new refresh token keeps working; the old one is a replay.
    let (_, b2) = refresh_with(&app, &id, &r1).await;
    let a2 = str_of(&b2, "access_token");
    assert_eq!(mcp(&app, &a2).await.0, StatusCode::OK);
    assert_eq!(
        refresh_with(&app, &id, &r1).await.1["error"],
        "invalid_grant"
    );
    let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM oauth_grant"#)
        .fetch_one(&su)
        .await
        .unwrap();
    assert_eq!(n, 0, "replay revokes the grant");
    assert_eq!(
        mcp(&app, &a2).await.0,
        StatusCode::UNAUTHORIZED,
        "and its access tokens"
    );
    assert_eq!(
        refresh_with(&app, &id, &r1).await.1["error"],
        "invalid_grant"
    );
    // An expired grant is dead too.
    let (id, b) = tokens(&app, &c, json!([])).await;
    sqlx::query!("UPDATE oauth_grant SET expires_at = now() - interval '1 second'")
        .execute(&su)
        .await
        .unwrap();
    assert_eq!(
        refresh_with(&app, &id, &str_of(&b, "refresh_token"))
            .await
            .1["error"],
        "invalid_grant"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn grants_are_listed_revoked_and_owner_only(pool: PgPool) {
    let su = pool.clone();
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    make_user(&st, "b@x.io", PW, false).await;
    let (ca, cb) = (
        login(app.clone(), "a@x.io", PW).await,
        login(app.clone(), "b@x.io", PW).await,
    );
    let (_, b) = tokens(&app, &ca, json!(["entries:write"])).await;
    let access = str_of(&b, "access_token");
    let (_, _, list) = call(
        app.clone(),
        Method::GET,
        "/api/me/oauth-grants",
        Some(&ca),
        None,
    )
    .await;
    assert_eq!(list[0]["client_name"], "Claude");
    assert_eq!(list[0]["scopes"], json!(["read", "entries:write"]));
    assert!(list[0]["created"].as_str().unwrap().contains('/'));
    let uri = format!("/api/me/oauth-grants/{}", str_of(&list[0], "id"));
    assert_eq!(
        call(
            app.clone(),
            Method::GET,
            "/api/me/oauth-grants",
            Some(&cb),
            None
        )
        .await
        .2,
        json!([])
    );
    assert_eq!(
        call(app.clone(), Method::DELETE, &uri, Some(&cb), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(mcp(&app, &access).await.0, StatusCode::OK);
    assert_eq!(
        call(app.clone(), Method::DELETE, &uri, Some(&ca), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(mcp(&app, &access).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(
        call(app.clone(), Method::DELETE, &uri, Some(&ca), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    let kinds: Vec<String> =
        sqlx::query_scalar!("SELECT kind FROM audit_event WHERE kind LIKE 'oauth_%' ORDER BY at")
            .fetch_all(&su)
            .await
            .unwrap();
    assert_eq!(kinds, ["oauth_grant_created", "oauth_grant_revoked"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn password_change_revokes_grants(pool: PgPool) {
    let su = pool.clone();
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    let c = login(app.clone(), "a@x.io", PW).await;
    let (id, b) = tokens(&app, &c, json!([])).await;
    let (pending_id, pending) = code(&app, &c, json!([])).await;
    let (s, _, _) = call(
        app.clone(),
        Method::PUT,
        "/api/me/password",
        Some(&c),
        Some(json!({"current": PW, "new": "orange piano river ninety"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        mcp(&app, &str_of(&b, "access_token")).await.0,
        StatusCode::UNAUTHORIZED
    );
    let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM oauth_grant"#)
        .fetch_one(&su)
        .await
        .unwrap();
    assert_eq!(n, 0);
    assert_eq!(
        refresh_with(&app, &id, &str_of(&b, "refresh_token"))
            .await
            .1["error"],
        "invalid_grant"
    );
    let (s, _, e) = form(&app, &exchange(&pending_id, &pending, VERIFIER)).await;
    assert_eq!(
        (s, e["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_grant")),
        "a pending code dies too"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn concurrent_refresh_with_one_token_is_a_replay(pool: PgPool) {
    let su = pool.clone();
    let (st, app) = enabled(pool);
    make_user(&st, "a@x.io", PW, false).await;
    let c = login(app.clone(), "a@x.io", PW).await;
    let (id, b) = tokens(&app, &c, json!([])).await;
    let r0 = str_of(&b, "refresh_token");
    let tasks: Vec<_> = (0..16)
        .map(|_| {
            let (app, id, r0) = (app.clone(), id.clone(), r0.clone());
            tokio::spawn(async move { refresh_with(&app, &id, &r0).await })
        })
        .collect();
    let mut results = vec![];
    for t in tasks {
        results.push(t.await.unwrap());
    }
    let won = results.iter().filter(|(s, _)| *s == StatusCode::OK).count();
    assert_eq!(won, 1, "exactly one request wins: {results:?}");
    assert!(results.iter().any(|(_, b)| b["error"] == "invalid_grant"));
    let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM oauth_grant"#)
        .fetch_one(&su)
        .await
        .unwrap();
    assert_eq!(n, 0, "the losers are replays and revoke the grant");
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_app_cannot_be_framed(pool: PgPool) {
    let (_, app) = enabled(pool);
    for path in [
        "/oauth/authorize",
        "/oauth/authorize/",
        "//oauth/authorize",
        "/login",
        "/",
    ] {
        let res = app
            .clone()
            .oneshot(
                Request::get(path)
                    .header("host", "localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.headers()[header::X_FRAME_OPTIONS], "DENY", "{path}");
        assert_eq!(
            res.headers()[header::CONTENT_SECURITY_POLICY],
            "frame-ancestors 'none'",
            "{path}"
        );
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn tunnel_peers_reach_mcp_only_with_an_oauth_token(pool: PgPool) {
    const TUNNEL: &str = "172.30.0.2";
    let mut st = state(pool);
    st.public_url = Some(ISS.into());
    st.proxies.tunnel_peers = vec!["172.30.0.0/24".parse().unwrap()];
    make_user(&st, "a@x.io", PW, false).await;
    let app = crate::app(st.clone(), "/nonexistent");
    let c = login(app.clone(), "a@x.io", PW).await;
    let (_, b) = tokens(&app, &c, json!([])).await;
    let oauth = str_of(&b, "access_token");
    let (_, _, plain) = call(
        app.clone(),
        Method::POST,
        "/api/me/tokens",
        Some(&c),
        Some(json!({"name": "agent", "scopes": ["read"], "days": 30})),
    )
    .await;
    let plain = str_of(&plain, "token");
    let challenge =
        format!("Bearer resource_metadata=\"{ISS}/.well-known/oauth-protected-resource\"");

    let (s, _) = mcp_from(&app, Some(&oauth), TUNNEL).await;
    assert_eq!(s, StatusCode::OK, "OAuth token over the tunnel");
    let (s, _) = mcp_from(&app, Some(&plain), TUNNEL).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "plain API token over the tunnel");
    for t in [None, Some("cc_bogus")] {
        let (s, h) = mcp_from(&app, t, TUNNEL).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "{t:?}");
        assert_eq!(h[header::WWW_AUTHENTICATE], challenge.as_str());
    }
    // LAN is unchanged: both kinds work.
    assert_eq!(
        mcp_from(&app, Some(&oauth), "192.0.2.9").await.0,
        StatusCode::OK
    );
    assert_eq!(
        mcp_from(&app, Some(&plain), "192.0.2.9").await.0,
        StatusCode::OK
    );
    // A revoked grant is dead over the tunnel too.
    sqlx::query!("DELETE FROM api_token WHERE grant_id IS NOT NULL")
        .execute(&st.pool)
        .await
        .unwrap();
    assert_eq!(
        mcp_from(&app, Some(&oauth), TUNNEL).await.0,
        StatusCode::UNAUTHORIZED
    );
    // The instance switch still applies everywhere.
    let (_, b) = tokens(&app, &c, json!([])).await;
    sqlx::query!("UPDATE instance_setting SET mcp_enabled = false")
        .execute(&st.pool)
        .await
        .unwrap();
    assert_eq!(
        mcp_from(&app, Some(&str_of(&b, "access_token")), TUNNEL)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn tunnel_stays_closed_without_public_url(pool: PgPool) {
    let mut st = state(pool);
    st.proxies.tunnel_peers = vec!["172.30.0.0/24".parse().unwrap()];
    make_user(&st, "a@x.io", PW, false).await;
    let app = crate::app(st, "/nonexistent");
    for t in [None, Some("cc_bogus")] {
        assert_eq!(
            mcp_from(&app, t, "172.30.0.2").await.0,
            StatusCode::NOT_FOUND
        );
    }
}
