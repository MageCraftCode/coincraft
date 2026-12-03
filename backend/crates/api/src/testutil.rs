//! Shared test helpers; not every test module uses every helper.
#![allow(dead_code)]

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
};
use coincraft::AppState;
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;

pub const PW: &str = "violet tractor lagoon sixty";

/// Test state: fixed all-zero KEK, cheap Argon2 params, and a pool that runs every query as
/// `coincraft_app` (RLS and grants apply, as in production). `#[sqlx::test]` hands us a
/// superuser pool; keep using that one only for catalog checks and dumps.
pub fn state(pool: PgPool) -> AppState {
    // Same options as the given pool (sqlx::test's 1 s idle timeout, acquire timeouts).
    let app = pool
        .options()
        .clone()
        .after_connect(|c, _| {
            Box::pin(async move {
                // test-only raw SQL: role switch for the test pool
                sqlx::query("SET ROLE coincraft_app")
                    .execute(&mut *c)
                    .await?;
                coincraft::refuse_bypass(c).await
            })
        })
        .connect_lazy_with((*pool.connect_options()).clone());
    AppState {
        pool: app,
        keys: Arc::new(
            vault::KeyRing::parse("1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap(),
        ),
        hasher: Arc::new(auth::PasswordHasher::with_params(vec![9; 32], 1024, 1, 1).unwrap()),
        pw_permits: Arc::new(tokio::sync::Semaphore::new(coincraft::state::PW_PERMITS)),
        pw_inflight: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        proxies: Default::default(),
        // Per test; only tests that store files create it (and remove it).
        attachment_dir: std::env::temp_dir()
            .join(format!("coincraft-att-{}", uuid::Uuid::new_v4())),
        fx_allow_private: false,
        import_url: None,
        fx_hacienda_url: None,
        import_help_url: None,
        public_url: None,
        oidc: None,
        telegram_api: "https://api.telegram.org".into(),
        notify_allow_private: false,
        probes: Default::default(),
        audit_pruned: Default::default(),
    }
}

pub async fn call(
    app: Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder()
        .method(method.clone())
        .uri(uri)
        .header("host", "localhost");
    if method != Method::GET {
        req = req.header("origin", "http://localhost");
    }
    if let Some(c) = cookie {
        req = req.header("cookie", c);
    }
    let req = match body {
        Some(b) => req
            .header("content-type", "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

pub async fn make_user(st: &AppState, email: &str, pw: &str, admin: bool) -> uuid::Uuid {
    let h = st.hasher.hash(pw).unwrap();
    sqlx::query_scalar!(
        "INSERT INTO app_user (email, password_hash, is_admin) VALUES ($1, $2, $3) RETURNING id",
        email,
        h,
        admin
    )
    .fetch_one(&st.pool)
    .await
    .unwrap()
}

/// Logs in and returns the `name=value` cookie pair to send back.
pub async fn login(app: Router, email: &str, pw: &str) -> String {
    let (s, h, _) = call(
        app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(serde_json::json!({"email": email, "password": pw})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    h.get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

pub struct Fx {
    pub owner: uuid::Uuid,
    pub editor: uuid::Uuid,
    pub viewer: uuid::Uuid,
    pub stranger: uuid::Uuid,
    pub acc: uuid::Uuid,
    pub own_cat: uuid::Uuid,
    pub entry: uuid::Uuid,
    pub tag: uuid::Uuid,
}

/// owner has account "Casa" shared edit→editor, view→viewer; stranger has nothing.
/// One expense of -1000.0000 CRC in category "Comida" tagged "super".
pub async fn shared_fixture(st: &AppState) -> Fx {
    let owner = make_user(st, "owner@x.io", PW, false).await;
    let editor = make_user(st, "editor@x.io", PW, false).await;
    let viewer = make_user(st, "viewer@x.io", PW, false).await;
    let stranger = make_user(st, "stranger@x.io", PW, false).await;
    let mut tx = coincraft::db::as_user(&st.pool, owner).await.unwrap();
    let acc = sqlx::query_scalar!(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Casa', 'CRC') RETURNING id",
        owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO account_share (account_id, user_id, permission)
         VALUES ($1, $2, 'edit'), ($1, $3, 'view')",
        acc,
        editor,
        viewer
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let own_cat = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Comida', 'expense') RETURNING id",
        owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let entry = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, category_id, created_by)
         VALUES ($1, 'expense', -1000.0000, 'CRC', '2026-10-15T18:00:00Z', $2, $3) RETURNING id",
        acc,
        own_cat,
        owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let tag = sqlx::query_scalar!(
        "INSERT INTO tag (owner_id, name) VALUES ($1, 'super') RETURNING id",
        owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO entry_tag (entry_id, tag_id) VALUES ($1, $2)",
        entry,
        tag
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Fx {
        owner,
        editor,
        viewer,
        stranger,
        acc,
        own_cat,
        entry,
        tag,
    }
}

/// How a test request authenticates.
#[derive(Clone)]
pub enum Auth {
    Cookie(String),
    Bearer(String),
    Anon,
}

/// Like `call`, with a bearer token or no credentials as alternatives to a cookie.
pub async fn call_as(
    app: Router,
    method: Method,
    uri: &str,
    auth: &Auth,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method.clone())
        .uri(uri)
        .header("host", "localhost");
    match auth {
        Auth::Cookie(c) => req = req.header("cookie", c),
        Auth::Bearer(t) => req = req.header("authorization", format!("Bearer {t}")),
        Auth::Anon => {}
    }
    if method != Method::GET && !matches!(auth, Auth::Bearer(_)) {
        req = req.header("origin", "http://localhost");
    }
    let req = match body {
        Some(b) => req
            .header("content-type", "application/json")
            .body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// A new API token of the cookie's user with these scopes.
pub async fn token(app: Router, cookie: &str, scopes: &[&str]) -> String {
    let (s, _, b) = call(
        app,
        Method::POST,
        "/api/me/tokens",
        Some(cookie),
        Some(serde_json::json!({"name": "t", "scopes": scopes, "days": 30})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    b["token"].as_str().unwrap().to_string()
}

/// Every caller an authz test must cover (needs `shared_fixture`): the fixture's four users,
/// no credentials, and two bearer tokens of the owner (`read`, `entries:write`).
pub async fn principals(app: Router) -> Vec<(&'static str, Auth)> {
    let mut v = Vec::new();
    for (name, email) in [
        ("owner", "owner@x.io"),
        ("editor", "editor@x.io"),
        ("viewer", "viewer@x.io"),
        ("stranger", "stranger@x.io"),
    ] {
        v.push((name, Auth::Cookie(login(app.clone(), email, PW).await)));
    }
    let Some((_, Auth::Cookie(c))) = v.first().cloned() else {
        unreachable!()
    };
    v.push(("anon", Auth::Anon));
    v.push((
        "bearer_read",
        Auth::Bearer(token(app.clone(), &c, &["read"]).await),
    ));
    v.push((
        "bearer_write",
        Auth::Bearer(token(app, &c, &["entries:write"]).await),
    ));
    v
}

/// Expected status of a ledger write (`ok` on success) for a `principals` name.
pub fn write_status(who: &str, ok: StatusCode) -> StatusCode {
    match who {
        "owner" | "editor" | "bearer_write" => ok,
        "viewer" | "bearer_read" => StatusCode::FORBIDDEN,
        "stranger" => StatusCode::NOT_FOUND,
        _ => StatusCode::UNAUTHORIZED,
    }
}

/// Plaintext SMTP stub on 127.0.0.1: returns its port and a log with one `CONNECT` per
/// connection and the full text of each DATA section. AUTH answers 235, or `535 5.7.8`
/// when `auth_ok` is false.
pub fn smtp_stub(auth_ok: bool) -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    let log: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let seen = log.clone();
    tokio::spawn(async move {
        let l = tokio::net::TcpListener::from_std(l).unwrap();
        while let Ok((sock, _)) = l.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                seen.lock().unwrap().push("CONNECT".into());
                let (r, mut w) = sock.into_split();
                let mut r = BufReader::new(r);
                let _ = w.write_all(b"220 stub ESMTP\r\n").await;
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let cmd = line.trim_end().to_ascii_uppercase();
                    let reply: &[u8] = if cmd.starts_with("EHLO") {
                        b"250-stub\r\n250 AUTH PLAIN LOGIN\r\n"
                    } else if cmd.starts_with("AUTH") {
                        if auth_ok {
                            b"235 2.7.0 ok\r\n"
                        } else {
                            b"535 5.7.8 bad credentials\r\n"
                        }
                    } else if cmd == "DATA" {
                        let _ = w.write_all(b"354 go\r\n").await;
                        let mut data = String::new();
                        while !data.ends_with("\r\n.\r\n") {
                            let mut l = String::new();
                            if r.read_line(&mut l).await.unwrap_or(0) == 0 {
                                return;
                            }
                            data.push_str(&l);
                            if data == ".\r\n" {
                                break;
                            }
                        }
                        seen.lock().unwrap().push(data);
                        b"250 queued\r\n"
                    } else if cmd == "QUIT" {
                        let _ = w.write_all(b"221 bye\r\n").await;
                        return;
                    } else {
                        b"250 ok\r\n"
                    };
                    let _ = w.write_all(reply).await;
                }
            });
        }
    });
    (port, log)
}

/// `YYYY-MM-DD` as a date; panics on anything else (test input).
pub fn day(s: &str) -> time::Date {
    coincraft::dates::parse_iso(s).expect("YYYY-MM-DD")
}

/// RFC 3339 as an instant; panics on anything else (test input).
pub fn at(s: &str) -> time::OffsetDateTime {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        .expect("RFC 3339")
}

/// A parsed bank mail of `owner` with this merchant (as the importer stores it), keyed by `msgid`; the owner's mail
/// source is made on first use.
pub async fn parsed_mail(pool: &PgPool, owner: uuid::Uuid, msgid: i64, merchant: &str, when: &str) {
    let mut tx = coincraft::db::as_user(pool, owner).await.unwrap();
    let source = match sqlx::query_scalar!("SELECT id FROM mail_source")
        .fetch_optional(&mut *tx)
        .await
        .unwrap()
    {
        Some(id) => id,
        None => sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, since) VALUES (pw_uid(), 'm@x.io', '2026-01-01') RETURNING id"
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap(),
    };
    sqlx::query!(
        "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, parsed, occurred_at)
         VALUES (pw_uid(), $1, $2, $4, 'txn', jsonb_build_object('merchant', $3::text), $4)",
        source,
        msgid,
        merchant,
        at(when)
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
