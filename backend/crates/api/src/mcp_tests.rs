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

async fn rpc(
    app: &axum::Router,
    token: Option<&str>,
    host: &str,
    peer: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut r = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header("host", host)
        .header("content-type", "application/json");
    if let Some(t) = token {
        r = r.header("authorization", format!("Bearer {t}"));
    }
    let mut r = r.body(Body::from(body.to_string())).unwrap();
    if let Some(p) = Some(peer.unwrap_or("192.0.2.9")).filter(|p| *p != "none") {
        r.extensions_mut().insert(ConnectInfo(
            if p.contains(':') {
                format!("[{p}]:5000")
            } else {
                format!("{p}:5000")
            }
            .parse::<std::net::SocketAddr>()
            .unwrap(),
        ));
    }
    let res = app.clone().oneshot(r).await.unwrap();
    let s = res.status();
    let b = res.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
}

fn lan() -> ConnectInfo<std::net::SocketAddr> {
    ConnectInfo("192.0.2.9:5".parse().unwrap())
}

async fn call(app: &axum::Router, t: &str, name: &str, args: Value) -> (bool, Value) {
    let (s, b) = rpc(
        app,
        Some(t),
        "localhost",
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let text = b["result"]["content"][0]["text"].as_str().unwrap();
    (
        b["result"]["isError"].as_bool().unwrap(),
        serde_json::from_str(text).unwrap(),
    )
}

async fn setup(pool: PgPool) -> (axum::Router, Fx, String, String) {
    let st = state(pool);
    let fx = shared_fixture(&st).await;
    let app = crate::app(st, "/nonexistent");
    let c = login(app.clone(), "owner@x.io", PW).await;
    let read = token(app.clone(), &c, &["read"]).await;
    let c2 = login(app.clone(), "stranger@x.io", PW).await;
    let stranger = token(app.clone(), &c2, &["read"]).await;
    (app, fx, read, stranger)
}

#[sqlx::test(migrations = "../../migrations")]
async fn session_and_every_read_tool(pool: PgPool) {
    let (app, fx, t, _) = setup(pool).await;
    let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}});
    let (s, b) = rpc(&app, Some(&t), "localhost", None, init).await;
    assert_eq!(
        (s, b["result"]["protocolVersion"].as_str()),
        (StatusCode::OK, Some("2025-06-18"))
    );
    let note = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert_eq!(
        rpc(&app, Some(&t), "localhost", None, note).await.0,
        StatusCode::ACCEPTED
    );
    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    let (_, b) = rpc(&app, Some(&t), "localhost", None, list).await;
    assert_eq!(b["result"]["tools"].as_array().unwrap().len(), 14);

    let cases = [
        ("whoami", json!({})),
        ("accounts", json!({})),
        ("categories", json!({})),
        ("tags", json!({})),
        (
            "entries",
            json!({"month":"2026-10","kind":"expense","text":"","tag":fx.tag}),
        ),
        ("entry", json!({"id": fx.entry})),
        ("summary", json!({"month":"2026-10"})),
        ("graphs", json!({"month":"2026-10","kind":"expense"})),
        ("budgets", json!({"month":"2026-10"})),
        ("planning", json!({})),
        ("review", json!({"tab":"pending"})),
        ("recurring_rules", json!({})),
    ];
    let mut all = String::new();
    for (n, a) in cases {
        let (err, v) = call(&app, &t, n, a).await;
        assert!(!err, "{n}: {v}");
        all += &v.to_string();
    }
    let (_, v) = call(&app, &t, "entries", json!({"month":"2026-10","limit":1})).await;
    assert_eq!(
        (v["total"].as_u64(), v["items"][0]["amount"].as_str()),
        (Some(1), Some("-1000.0000"))
    );
    assert_eq!(
        call(&app, &t, "whoami", json!({})).await.1["scopes"],
        json!(["read"])
    );
    // no rate loaded: a clean not_found, not a crash
    assert_eq!(
        call(
            &app,
            &t,
            "fx_rate",
            json!({"currency":"USD","date":"2026-10-15"})
        )
        .await,
        (true, json!({"code":"not_found"}))
    );
    assert_eq!(
        call(&app, &t, "accounts", json!({"bogus":1})).await.1["code"],
        "bad_request"
    );
    for secret in [t.as_str(), "token_hash", "password", "excerpt"] {
        assert!(!all.contains(secret), "{secret}");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn summary_tool_leaves_out_the_accounts_the_user_switched_off(pool: PgPool) {
    let (app, fx, t, _) = setup(pool.clone()).await;
    sqlx::query("UPDATE app_user SET hidden_accounts = ARRAY[$2]::uuid[] WHERE id = $1")
        .bind(fx.owner)
        .bind(fx.acc)
        .execute(&pool)
        .await
        .unwrap();
    let (_, s) = call(&app, &t, "summary", json!({"month":"2026-10"})).await;
    assert_eq!(s["expenses"], "0.00");
    let (_, s) = call(&app, &t, "summary", json!({"month":"2026-10","exclude":""})).await;
    assert_eq!(s["expenses"], "1000.00");
    let (_, a) = call(&app, &t, "accounts", json!({})).await;
    assert_eq!(a[0]["hidden"], true);
}

#[sqlx::test(migrations = "../../migrations")]
async fn fx_rate_reads_the_rate_table(pool: PgPool) {
    let (app, _, t, _) = setup(pool.clone()).await;
    // test-only seed: rates are written by the admin/job paths
    sqlx::query("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ('2026-10-15', 'USD', 'CRC', 500, 510, 'manual')")
        .execute(&pool)
        .await
        .unwrap();
    let (err, v) = call(
        &app,
        &t,
        "fx_rate",
        json!({"currency":"USD","date":"2026-10-15"}),
    )
    .await;
    assert!(!err, "{v}");
    assert_eq!(
        (v["to_crc"].as_str(), v["from_crc"].as_str()),
        (Some("510"), Some("500"))
    );
    // BCCR reference currencies answer too
    sqlx::query("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ('2026-10-15', 'JPY', 'CRC', 3.1266, 3.1891, 'bccr')")
        .execute(&pool)
        .await
        .unwrap();
    let (err, v) = call(
        &app,
        &t,
        "fx_rate",
        json!({"currency":"JPY","date":"2026-10-15"}),
    )
    .await;
    assert!(!err, "{v}");
    assert_eq!(v["to_crc"], "3.1891");
}

#[sqlx::test(migrations = "../../migrations")]
async fn scopes_filter_the_tool_list(pool: PgPool) {
    let (app, _, _, _) = setup(pool).await;
    let c = login(app.clone(), "editor@x.io", PW).await;
    let w = token(app.clone(), &c, &["entries:write"]).await;
    let (_, b) = rpc(
        &app,
        Some(&w),
        "localhost",
        None,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )
    .await;
    // writes only: no read tool is listed
    let listed: Vec<&str> = b["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(
        listed.contains(&"create_entry")
            && !listed.contains(&"accounts")
            && !listed.contains(&"create_budget")
    );
    assert_eq!(
        call(&app, &w, "accounts", json!({})).await,
        (true, json!({"code":"forbidden"}))
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn other_users_data_is_invisible(pool: PgPool) {
    let (app, fx, _, stranger) = setup(pool).await;
    let (err, v) = call(&app, &stranger, "entry", json!({"id": fx.entry})).await;
    assert_eq!((err, v), (true, json!({"code":"not_found"})));
    assert_eq!(
        call(&app, &stranger, "entries", json!({"month":"2026-10"}))
            .await
            .1["total"],
        0
    );
    assert_eq!(
        call(&app, &stranger, "accounts", json!({})).await.1,
        json!([])
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn local_only_and_auth(pool: PgPool) {
    let mut st = state(pool);
    // the guard reads the peer CIDR whatever TRUST_PROXY says: `proxies.tunnel` (header trust) stays empty
    st.proxies.tunnel_peers = vec!["172.30.0.0/24".parse().unwrap()];
    make_user(&st, "a@x.io", PW, false).await;
    let app = crate::app(st, "/nonexistent");
    let c = login(app.clone(), "a@x.io", PW).await;
    let t = token(app.clone(), &c, &["read"]).await;
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    let go = |host: &'static str, peer: Option<&'static str>, tok: Option<&str>| {
        let (app, ping, tok) = (app.clone(), ping.clone(), tok.map(str::to_owned));
        async move { rpc(&app, tok.as_deref(), host, peer, ping).await.0 }
    };
    assert_eq!(
        go("localhost", Some("192.0.2.9"), Some(&t)).await,
        StatusCode::OK
    );
    assert_eq!(
        go("localhost", Some("172.30.0.2"), Some(&t)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        go("localhost", Some("::ffff:172.30.0.2"), Some(&t)).await,
        StatusCode::NOT_FOUND
    );
    // forged forwarding headers and any Host are irrelevant
    let mut r = Request::post("/mcp")
        .header("host", "wallet.example.org")
        .header("x-forwarded-for", "172.30.0.2")
        .header("authorization", format!("Bearer {t}"))
        .body(Body::from(ping.to_string()))
        .unwrap();
    r.extensions_mut().insert(ConnectInfo(
        "192.0.2.9:5".parse::<std::net::SocketAddr>().unwrap(),
    ));
    assert_eq!(
        app.clone().oneshot(r).await.unwrap().status(),
        StatusCode::OK
    );
    // no peer address at all: public, fail closed
    assert_eq!(
        go("localhost", Some("none"), Some(&t)).await,
        StatusCode::NOT_FOUND
    );
    assert_eq!(go("localhost", None, None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        go("localhost", None, Some("cc_nope")).await,
        StatusCode::UNAUTHORIZED
    );
    // a session cookie is not accepted
    let r = Request::post("/mcp")
        .header("host", "localhost")
        .header("cookie", c.clone())
        .body(Body::from("{}"))
        .unwrap();
    let mut r = r;
    r.extensions_mut().insert(lan());
    assert_eq!(
        app.clone().oneshot(r).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    // a foreign Origin is refused
    let r = Request::post("/mcp")
        .header("host", "localhost")
        .header("origin", "http://evil.example")
        .header("authorization", format!("Bearer {t}"))
        .body(Body::from(ping.to_string()))
        .unwrap();
    let mut r = r;
    r.extensions_mut().insert(lan());
    assert_eq!(
        app.clone().oneshot(r).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    // Origin: case-insensitive and default-port tolerant
    for (host, origin) in [
        ("localhost", "http://LocalHost:80"),
        ("app.example.lan:443", "https://App.example.lan"),
    ] {
        let mut r = Request::post("/mcp")
            .header("host", host)
            .header("origin", origin)
            .header("authorization", format!("Bearer {t}"))
            .body(Body::from(ping.to_string()))
            .unwrap();
        r.extensions_mut().insert(lan());
        assert_eq!(
            app.clone().oneshot(r).await.unwrap().status(),
            StatusCode::OK,
            "{origin}"
        );
    }
    // null id is an invalid request, not a notification
    let (_, b) = rpc(
        &app,
        Some(&t),
        "localhost",
        None,
        json!({"jsonrpc":"2.0","id":null,"method":"ping"}),
    )
    .await;
    assert_eq!(b["error"]["code"], -32600);
}

#[sqlx::test(migrations = "../../migrations")]
async fn proxies_parse_loads_tunnel_peers_without_trust_proxy(_pool: PgPool) {
    let p = crate::session::Proxies::parse(false, "", "172.40.61.250/32").unwrap();
    assert_eq!(p.tunnel_peers.len(), 1);
    assert!(p.tunnel.is_empty());
    let p = crate::session::Proxies::parse(true, "", "172.40.61.250/32").unwrap();
    assert_eq!((p.tunnel_peers.len(), p.tunnel.len()), (1, 1));
}

#[sqlx::test(migrations = "../../migrations")]
async fn more_isolation_and_expiry(pool: PgPool) {
    let (app, _, t, stranger) = setup(pool.clone()).await;
    let (_, v) = call(&app, &stranger, "review", json!({"tab":"pending"})).await;
    assert_eq!(v, json!([]));
    assert_eq!(
        call(
            &app,
            &stranger,
            "budgets",
            json!({"id": uuid::Uuid::new_v4()})
        )
        .await,
        (true, json!({"code":"not_found"}))
    );
    assert_eq!(
        call(&app, &t, "entries", json!({"month":"2026-10","text":5}))
            .await
            .1["code"],
        "bad_request"
    );
    // test-only: expire the tokens
    sqlx::query("UPDATE api_token SET expires_at = now() - interval '1 day'")
        .execute(&pool)
        .await
        .unwrap();
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    assert_eq!(
        rpc(&app, Some(&t), "localhost", None, ping).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[test]
fn raw_excerpts_are_stripped() {
    let mut v = json!([{"excerpt":"secret mail","related":[{"excerpt":"x","id":1}],"id":2}]);
    super::strip_excerpts(&mut v);
    assert_eq!(v, json!([{"related":[{"id":1}],"id":2}]));
}

/// Owner with `entries:write`/`budgets:write`/`delete` tokens in all combinations, plus the stranger.
struct W {
    app: axum::Router,
    fx: Fx,
    pool: PgPool,
    all: String,
    no_delete: String,
    read: String,
    stranger: String,
}

async fn wsetup(pool: PgPool) -> W {
    let st = state(pool.clone());
    let fx = shared_fixture(&st).await;
    let app = crate::app(st, "/nonexistent");
    let c = login(app.clone(), "owner@x.io", PW).await;
    let all = token(
        app.clone(),
        &c,
        &["read", "entries:write", "budgets:write", "delete"],
    )
    .await;
    let no_delete = token(app.clone(), &c, &["read", "entries:write", "budgets:write"]).await;
    let read = token(app.clone(), &c, &["read"]).await;
    let c2 = login(app.clone(), "stranger@x.io", PW).await;
    let stranger = token(
        app.clone(),
        &c2,
        &["read", "entries:write", "budgets:write", "delete"],
    )
    .await;
    W {
        app,
        fx,
        pool,
        all,
        no_delete,
        read,
        stranger,
    }
}

async fn names(app: &axum::Router, t: &str) -> Vec<String> {
    let (_, b) = rpc(
        app,
        Some(t),
        "localhost",
        None,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )
    .await;
    b["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap().to_owned())
        .collect()
}

#[sqlx::test(migrations = "../../migrations")]
async fn write_tools_are_listed_by_scope(pool: PgPool) {
    let w = wsetup(pool).await;
    let has = |v: &[String], n: &str| v.iter().any(|x| x == n);
    let r = names(&w.app, &w.read).await;
    assert!(
        !r.iter().any(|n| n.starts_with("create_")
            || n.starts_with("delete_")
            || n.starts_with("update_"))
    );
    let nd = names(&w.app, &w.no_delete).await;
    assert!(
        has(&nd, "create_entry")
            && has(&nd, "create_budget")
            && !has(&nd, "delete_entry")
            && !has(&nd, "delete_budget")
    );
    let a = names(&w.app, &w.all).await;
    assert_eq!(a.len(), 14 + 17);
    // scope refusal on call, not just on the list
    for (n, args) in [
        ("create_entry", json!({"account_id": w.fx.acc})),
        ("create_budget", json!({})),
        ("delete_entry", json!({"id": w.fx.entry})),
        ("delete_budget", json!({"id": w.fx.entry})),
        ("delete_recurring", json!({"id": w.fx.entry})),
    ] {
        let t = if n.starts_with("delete") {
            &w.no_delete
        } else {
            &w.read
        };
        assert_eq!(
            call(&w.app, t, n, args).await,
            (true, json!({"code":"forbidden"})),
            "{n}"
        );
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn mcp_writes_are_audited_with_tool_and_id_only(pool: PgPool) {
    let w = wsetup(pool).await;
    let e = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "25.50", "occurred_at": "2026-10-20T12:00",
                   "description": "cafe secreto", "idempotency_key": "k1"});
    let (err, a) = call(&w.app, &w.all, "create_entry", e).await;
    assert!(!err, "{a}");
    // a read leaves nothing, a refused write leaves nothing
    call(&w.app, &w.all, "accounts", json!({})).await;
    call(
        &w.app,
        &w.read,
        "create_entry",
        json!({"account_id": w.fx.acc}),
    )
    .await;
    let rows: Vec<(String, Value, Option<String>)> =
        sqlx::query_as("SELECT kind, detail, host(ip) FROM audit_event WHERE kind = 'mcp_write'")
            .fetch_all(&w.pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].1, json!({"tool": "create_entry", "id": a["id"]}));
    assert_eq!(rows[0].2.as_deref(), Some("192.0.2.9"));
    assert!(!rows[0].1.to_string().contains("secreto"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn entry_tools_write_through_the_api_rules(pool: PgPool) {
    let w = wsetup(pool).await;
    let t = &w.all;
    let e = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "25.50", "occurred_at": "2026-10-20T12:00",
                   "description": "cafe", "idempotency_key": "k1"});
    let (err, a) = call(&w.app, t, "create_entry", e.clone()).await;
    assert!(!err, "{a}");
    assert_eq!(
        (a["amount"].as_str(), a["source"].as_str()),
        (Some("-25.5000"), Some("mcp:t"))
    );
    // retry: same row
    let (_, b) = call(&w.app, t, "create_entry", e.clone()).await;
    assert_eq!(a["id"], b["id"]);
    // positive amounts only
    let neg = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "-5", "occurred_at": "2026-10-20T12:00", "idempotency_key": "k2"});
    assert!(call(&w.app, t, "create_entry", neg).await.0);
    // missing key is refused by the API
    let nokey = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "5", "occurred_at": "2026-10-20T12:00"});
    assert!(call(&w.app, t, "create_entry", nokey).await.0);
    // update + review tools
    let id = a["id"].as_str().unwrap();
    let (err, u) = call(
        &w.app,
        t,
        "update_entry",
        json!({"id": id, "description": "cafe 2"}),
    )
    .await;
    assert!(!err && u["description"] == "cafe 2", "{u}");
    let (err, u) = call(
        &w.app,
        t,
        "review_set_category",
        json!({"id": id, "category_id": w.fx.own_cat}),
    )
    .await;
    assert!(!err && u["category"]["id"] == json!(w.fx.own_cat), "{u}");
    let (err, u) = call(&w.app, t, "review_accept", json!({"id": id})).await;
    assert!(!err && u["review_state"] == "none", "{u}");
    // transfer (needs a second account)
    let acc2 = {
        let mut tx = crate::db::as_user(&state(w.pool.clone()).pool, w.fx.owner)
            .await
            .unwrap();
        let id = sqlx::query_scalar!("INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ahorro', 'CRC') RETURNING id", w.fx.owner)
            .fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        id
    };
    let tr = json!({"from_account": w.fx.acc, "to_account": acc2, "amount": "100", "occurred_at": "2026-10-20T12:00", "idempotency_key": "t1"});
    let (err, x) = call(&w.app, t, "create_transfer", tr.clone()).await;
    assert!(
        !err && x["out"]["amount"] == "-100.0000" && x["in"]["source"] == "mcp:t",
        "{x}"
    );
    let (_, y) = call(&w.app, t, "create_transfer", tr).await;
    assert_eq!(x["out"]["id"], y["out"]["id"]);
    // planned entry must be in the future
    let mut p = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "9", "occurred_at": "2026-10-20T12:00", "idempotency_key": "p1"});
    assert_eq!(
        call(&w.app, t, "create_planned_entry", p.clone()).await,
        (true, json!({"code":"not_future"}))
    );
    p["occurred_at"] = json!("2099-01-01T12:00");
    let (err, pe) = call(&w.app, t, "create_planned_entry", p).await;
    assert!(!err && pe["planned"] == true, "{pe}");
    // delete
    assert_eq!(
        call(&w.app, t, "delete_entry", json!({"id": id})).await,
        (false, json!({"ok": true}))
    );
    assert_eq!(
        call(&w.app, t, "entry", json!({"id": id})).await.1["code"],
        "not_found"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn budget_and_recurring_tools(pool: PgPool) {
    let w = wsetup(pool).await;
    let t = &w.all;
    let b = json!({"name": "Comida", "category_id": w.fx.own_cat, "limit": "50000", "idempotency_key": "b1"});
    let (err, a) = call(&w.app, t, "create_budget", b.clone()).await;
    assert!(!err, "{a}");
    assert_eq!(
        call(&w.app, t, "create_budget", b.clone()).await.1,
        a,
        "retry returns the same budget"
    );
    let mut nokey = b.clone();
    nokey.as_object_mut().unwrap().remove("idempotency_key");
    assert_eq!(
        call(&w.app, t, "create_budget", nokey).await,
        (true, json!({"code":"invalid_idempotency_key"}))
    );
    let id = a["id"].as_str().unwrap();
    let (err, u) = call(
        &w.app,
        t,
        "update_budget",
        json!({"id": id, "limit": "60000"}),
    )
    .await;
    assert!(!err, "{u}");
    let (_, d) = call(&w.app, t, "budgets", json!({"id": id})).await;
    assert!(d.to_string().contains("60000"), "{d}");
    // recurring
    let r = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "15000", "freq": "monthly", "anchor": "2026-11-01",
                   "description": "internet", "idempotency_key": "r1"});
    let (err, ra) = call(&w.app, t, "create_recurring", r.clone()).await;
    assert!(!err, "{ra}");
    assert_eq!(ra["match_days"], 5, "{ra}");
    assert_eq!(
        call(&w.app, t, "create_recurring", r.clone()).await.1["id"],
        ra["id"]
    );
    let rid = ra["id"].as_str().unwrap();
    let (err, ru) = call(
        &w.app,
        t,
        "update_recurring",
        json!({"id": rid, "description": "fibra"}),
    )
    .await;
    assert!(!err && ru["description"] == "fibra", "{ru}");
    // deletes refused without `delete`, allowed with it
    assert!(
        call(&w.app, &w.no_delete, "delete_budget", json!({"id": id}))
            .await
            .0
    );
    assert_eq!(
        call(&w.app, t, "delete_budget", json!({"id": id})).await,
        (false, json!({"ok": true}))
    );
    assert_eq!(
        call(&w.app, t, "delete_recurring", json!({"id": rid})).await,
        (false, json!({"ok": true}))
    );
    assert_eq!(
        call(&w.app, t, "delete_budget", json!({"id": id})).await,
        (true, json!({"code":"not_found"}))
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn writes_never_cross_users(pool: PgPool) {
    let w = wsetup(pool).await;
    let s = &w.stranger;
    let nf = (true, json!({"code":"not_found"}));
    let (own_budget, _) = {
        let (_, a) = call(
            &w.app,
            &w.all,
            "create_budget",
            json!({"name": "X", "category_id": w.fx.own_cat, "limit": "1", "idempotency_key": "x"}),
        )
        .await;
        (a["id"].clone(), ())
    };
    assert_eq!(
        call(
            &w.app,
            s,
            "update_entry",
            json!({"id": w.fx.entry, "description": "pwn"})
        )
        .await,
        nf
    );
    assert_eq!(
        call(&w.app, s, "delete_entry", json!({"id": w.fx.entry})).await,
        nf
    );
    assert_eq!(
        call(
            &w.app,
            s,
            "update_budget",
            json!({"id": own_budget, "name": "pwn"})
        )
        .await,
        nf
    );
    assert_eq!(
        call(&w.app, s, "delete_budget", json!({"id": own_budget})).await,
        nf
    );
    // creating in someone else's account: not visible
    let e = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "1", "occurred_at": "2026-10-20T12:00", "idempotency_key": "z"});
    assert_eq!(call(&w.app, s, "create_entry", e).await, nf);
    // the owner's entry is untouched
    assert_eq!(
        call(&w.app, &w.all, "entry", json!({"id": w.fx.entry}))
            .await
            .1["description"],
        ""
    );
}

async fn owner_token(w: &W, scopes: &[&str]) -> String {
    let c = login(w.app.clone(), "owner@x.io", PW).await;
    token(w.app.clone(), &c, scopes).await
}

fn bearer(t: &str) -> Auth {
    Auth::Bearer(t.to_owned())
}

#[sqlx::test(migrations = "../../migrations")]
async fn api_scopes_hold_for_direct_bearer_calls(pool: PgPool) {
    let w = wsetup(pool).await;
    let ent = owner_token(&w, &["read", "entries:write"]).await;
    let ent_del = owner_token(&w, &["read", "entries:write", "delete"]).await;
    let plan = owner_token(&w, &["read", "budgets:write"]).await;
    let plan_del = owner_token(&w, &["read", "budgets:write", "delete"]).await;
    let m = |s: &[u8]| Method::from_bytes(s).unwrap();
    let (del, post, patch) = (m(b"DELETE"), m(b"POST"), m(b"PATCH"));
    let go = |t: &str, method: Method, uri: String, body: Option<Value>| {
        let (app, t) = (w.app.clone(), t.to_owned());
        async move { call_as(app, method, &uri, &bearer(&t), body).await }
    };
    // entries: DELETE needs `delete` on top of entries:write
    let uri = format!("/api/entries/{}", w.fx.entry);
    assert_eq!(
        go(&ent, del.clone(), uri.clone(), None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(&ent_del, del.clone(), uri.clone(), None).await.0,
        StatusCode::OK
    );
    // rules: budgets:write, DELETE also `delete`
    let rule = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "5", "freq": "monthly", "anchor": "2026-12-01"});
    assert_eq!(
        go(&ent, post.clone(), "/api/rules".into(), Some(rule.clone()))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (s, r) = go(&plan, post.clone(), "/api/rules".into(), Some(rule)).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let ruri = format!("/api/rules/{}", r["id"].as_str().unwrap());
    let edit = || Some(json!({"description": "x"}));
    assert_eq!(
        go(&ent_del, patch.clone(), ruri.clone(), edit()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(&plan, patch, ruri.clone(), edit()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        go(&ent_del, del.clone(), ruri.clone(), None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(&plan, del.clone(), ruri.clone(), None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(&plan_del, del.clone(), ruri, None).await.0,
        StatusCode::OK
    );
    // budgets: same matrix
    let b = json!({"name": "B", "category_id": w.fx.own_cat, "limit": "10"});
    assert_eq!(
        go(
            &ent_del,
            post.clone(),
            "/api/budgets".into(),
            Some(b.clone())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (s, r) = go(&plan, post, "/api/budgets".into(), Some(b)).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let buri = format!("/api/budgets/{}", r["id"].as_str().unwrap());
    assert_eq!(
        go(&plan, del.clone(), buri.clone(), None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(go(&plan_del, del, buri, None).await.0, StatusCode::OK);
}

#[sqlx::test(migrations = "../../migrations")]
async fn planned_and_repeating_entries_need_budgets_write(pool: PgPool) {
    let w = wsetup(pool).await;
    let ent = owner_token(&w, &["read", "entries:write"]).await;
    let future = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "9", "occurred_at": "2099-01-01T12:00", "idempotency_key": "f1"});
    let refused = (true, json!({"code": "budgets_scope_required"}));
    assert_eq!(
        call(&w.app, &ent, "create_entry", future.clone()).await,
        refused
    );
    let repeat = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "9", "occurred_at": "2026-10-20T12:00",
                        "repeat": {"freq": "monthly"}, "idempotency_key": "f2"});
    assert_eq!(
        call(&w.app, &ent, "create_entry", repeat.clone()).await,
        refused
    );
    // moving an entry into the future is the same thing
    let past = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "9", "occurred_at": "2026-10-20T12:00", "idempotency_key": "f3"});
    let id = call(&w.app, &ent, "create_entry", past).await.1["id"].clone();
    assert_eq!(
        call(
            &w.app,
            &ent,
            "update_entry",
            json!({"id": id, "occurred_at": "2099-01-01T12:00"})
        )
        .await,
        refused
    );
    // with budgets:write both work
    assert!(!call(&w.app, &w.no_delete, "create_entry", future).await.0);
    assert!(!call(&w.app, &w.no_delete, "create_entry", repeat).await.0);
}

async fn own_account_and_category(pool: &PgPool, user: uuid::Uuid) -> (uuid::Uuid, uuid::Uuid) {
    let st = state(pool.clone());
    let mut tx = crate::db::as_user(&st.pool, user).await.unwrap();
    let acc = sqlx::query_scalar!(
        "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Mia', 'CRC') RETURNING id",
        user
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let cat = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Mia', 'expense') RETURNING id",
        user
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    (acc, cat)
}

#[sqlx::test(migrations = "../../migrations")]
async fn idempotency_keys_belong_to_the_creating_user(pool: PgPool) {
    let w = wsetup(pool.clone()).await;
    let c = login(w.app.clone(), "editor@x.io", PW).await;
    let editor = token(
        w.app.clone(),
        &c,
        &["read", "entries:write", "budgets:write"],
    )
    .await;
    // shared account, same key: two rows
    let e = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "5", "occurred_at": "2026-10-20T12:00", "idempotency_key": "same"});
    let a = call(&w.app, &w.all, "create_entry", e.clone()).await.1;
    let mut e2 = e.clone();
    e2["amount"] = json!("7");
    let b = call(&w.app, &editor, "create_entry", e2.clone()).await.1;
    assert_ne!(a["id"], b["id"]);
    assert_eq!(b["amount"], "-7.0000");
    // each user's own retry is still the same row
    assert_eq!(
        call(&w.app, &editor, "create_entry", e2).await.1["id"],
        b["id"]
    );
    assert_eq!(
        call(&w.app, &w.all, "create_entry", e).await.1["id"],
        a["id"]
    );
    // transfers
    let acc2 = own_account_and_category(&pool, w.fx.editor).await.0;
    let tr = |t: &str| json!({"from_account": w.fx.acc, "to_account": acc2, "amount": "1", "occurred_at": "2026-10-20T12:00", "idempotency_key": t});
    let t1 = call(&w.app, &editor, "create_transfer", tr("tk")).await.1;
    assert_eq!(
        call(&w.app, &editor, "create_transfer", tr("tk")).await.1["out"]["id"],
        t1["out"]["id"]
    );
    // budgets and recurring rules: per user
    let (sacc, scat) = own_account_and_category(&pool, w.fx.stranger).await;
    let s = &w.stranger;
    let bo = call(
        &w.app,
        &w.all,
        "create_budget",
        json!({"name": "A", "category_id": w.fx.own_cat, "limit": "1", "idempotency_key": "bk"}),
    )
    .await
    .1;
    let bs = call(
        &w.app,
        s,
        "create_budget",
        json!({"name": "B", "category_id": scat, "limit": "2", "idempotency_key": "bk"}),
    )
    .await
    .1;
    assert!(
        bo["id"].is_string() && bs["id"].is_string() && bo["id"] != bs["id"],
        "{bo} {bs}"
    );
    let r = |acc: uuid::Uuid| json!({"account_id": acc, "kind": "expense", "amount": "3", "freq": "monthly", "anchor": "2026-12-01", "idempotency_key": "rk"});
    let ro = call(&w.app, &w.all, "create_recurring", r(w.fx.acc))
        .await
        .1;
    let rs = call(&w.app, s, "create_recurring", r(sacc)).await.1;
    assert!(
        ro["id"].is_string() && rs["id"].is_string() && ro["id"] != rs["id"],
        "{ro} {rs}"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn schemas_carry_required_and_enums_the_server_accepts(pool: PgPool) {
    let w = wsetup(pool).await;
    let (_, b) = rpc(
        &w.app,
        Some(&w.all),
        "localhost",
        None,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )
    .await;
    let tools = b["result"]["tools"].as_array().unwrap();
    let of = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap()["inputSchema"].clone();
    let rec = of("create_recurring");
    assert_eq!(
        rec["properties"]["freq"]["enum"],
        json!(["weekly", "monthly", "yearly"])
    );
    assert_eq!(
        rec["properties"]["kind"]["enum"],
        json!(["expense", "income", "transfer"])
    );
    assert!(
        rec["required"]
            .as_array()
            .unwrap()
            .contains(&json!("idempotency_key"))
    );
    assert_eq!(
        of("update_entry")["properties"]["review_state"]["enum"],
        json!(["none", "unreviewed", "guessed"])
    );
    assert_eq!(of("delete_entry")["required"], json!(["id"]));
    // every enum value is accepted by the server
    for (n, freq) in ["weekly", "monthly", "yearly"].iter().enumerate() {
        let r = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "3", "freq": freq, "anchor": "2026-12-01", "idempotency_key": format!("e{n}")});
        let (err, v) = call(&w.app, &w.all, "create_recurring", r).await;
        assert!(!err, "{freq}: {v}");
    }
    // the old, wrong spelling gets a code, not a crash
    let bad = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "3", "freq": "month", "anchor": "2026-12-01", "idempotency_key": "bad"});
    assert!(call(&w.app, &w.all, "create_recurring", bad).await.0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn recurring_rules_are_listed_and_linked_to_a_bank_merchant(pool: PgPool) {
    let w = wsetup(pool).await;
    let t = &w.all;
    let r = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "15000", "freq": "monthly", "anchor": "2026-11-01",
                   "description": "internet", "idempotency_key": "bm1"});
    let rid = call(&w.app, t, "create_recurring", r).await.1["id"].clone();
    let listed = call(&w.app, &w.read, "recurring_rules", json!({})).await.1;
    assert_eq!(listed[0]["id"], rid);
    assert_eq!(listed[0]["bank_merchant"], Value::Null);
    // another user sees none of it
    assert_eq!(
        call(&w.app, &w.stranger, "recurring_rules", json!({}))
            .await
            .1,
        json!([])
    );
    // link, then unlink
    let (err, u) = call(
        &w.app,
        t,
        "update_recurring",
        json!({"id": rid, "bank_merchant": "Fibranet  Telecom"}),
    )
    .await;
    assert!(!err && u["bank_merchant"] == "fibranet telecom", "{u}");
    assert_eq!(
        call(&w.app, &w.read, "recurring_rules", json!({})).await.1[0]["bank_merchant"],
        "fibranet telecom"
    );
    let (err, u) = call(
        &w.app,
        t,
        "update_recurring",
        json!({"id": rid, "bank_merchant": null}),
    )
    .await;
    assert!(!err && u["bank_merchant"].is_null(), "{u}");
    // a read token cannot link; the rule of another user is not found
    let forbidden = (true, json!({"code": "forbidden"}));
    assert_eq!(
        call(
            &w.app,
            &w.read,
            "update_recurring",
            json!({"id": rid, "bank_merchant": "x"})
        )
        .await,
        forbidden
    );
    assert_eq!(
        call(
            &w.app,
            &w.stranger,
            "update_recurring",
            json!({"id": rid, "bank_merchant": "x"})
        )
        .await,
        (true, json!({"code": "not_found"}))
    );
    // an editor of the account is refused: only the owner links
    let c = login(w.app.clone(), "editor@x.io", PW).await;
    let ed = token(w.app.clone(), &c, &["read", "budgets:write"]).await;
    assert_eq!(
        call(
            &w.app,
            &ed,
            "update_recurring",
            json!({"id": rid, "bank_merchant": "x"})
        )
        .await,
        forbidden
    );
    // a transfer rule cannot be linked
    let acc2 = own_account_and_category(&w.pool, w.fx.owner).await.0;
    let tr = json!({"account_id": w.fx.acc, "to_account_id": acc2, "kind": "transfer", "amount": "10", "freq": "monthly",
                    "anchor": "2026-11-01", "idempotency_key": "bm2"});
    let (err, tr) = call(&w.app, t, "create_recurring", tr).await;
    assert!(!err, "{tr}");
    assert_eq!(
        call(
            &w.app,
            t,
            "update_recurring",
            json!({"id": tr["id"], "bank_merchant": "x"})
        )
        .await,
        (true, json!({"code": "invalid_transfer_rule"}))
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn recurring_rules_is_closed_on_the_public_tunnel(pool: PgPool) {
    let mut st = state(pool);
    st.proxies.tunnel_peers = vec!["172.30.0.0/24".parse().unwrap()];
    make_user(&st, "a@x.io", PW, false).await;
    let app = crate::app(st, "/nonexistent");
    let c = login(app.clone(), "a@x.io", PW).await;
    let t = token(app.clone(), &c, &["read"]).await;
    let (s, _) = rpc(
        &app,
        Some(&t),
        "localhost",
        Some("172.30.0.2"),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"recurring_rules","arguments":{}}}),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_recurring_rule_links_to_a_bank_pattern(pool: PgPool) {
    let w = wsetup(pool).await;
    let r = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "15000", "freq": "monthly", "anchor": "2026-11-01",
                   "description": "seguro", "idempotency_key": "bp1"});
    let rid = call(&w.app, &w.all, "create_recurring", r).await.1["id"].clone();
    let (err, u) = call(
        &w.app,
        &w.all,
        "update_recurring",
        json!({"id": rid, "bank_merchant": "Seguro .* plan a", "bank_merchant_pattern": true}),
    )
    .await;
    assert!(
        !err && u["bank_merchant"] == "Seguro .* plan a" && u["bank_merchant_pattern"] == true,
        "{u}"
    );
    let listed = call(&w.app, &w.read, "recurring_rules", json!({})).await.1;
    assert_eq!(
        (
            &listed[0]["bank_merchant"],
            &listed[0]["bank_merchant_pattern"]
        ),
        (&json!("Seguro .* plan a"), &json!(true))
    );
    assert_eq!(
        call(
            &w.app,
            &w.all,
            "update_recurring",
            json!({"id": rid, "bank_merchant": ".*", "bank_merchant_pattern": true})
        )
        .await,
        (true, json!({"code": "pattern_too_broad"}))
    );
    let args = json!({"id": rid, "bank_merchant": "x .*", "bank_merchant_pattern": true});
    assert_eq!(
        call(&w.app, &w.read, "update_recurring", args.clone()).await,
        (true, json!({"code": "forbidden"}))
    );
    assert_eq!(
        call(&w.app, &w.stranger, "update_recurring", args).await,
        (true, json!({"code": "not_found"}))
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn bank_rule_preview_reads_only_the_callers_mails(pool: PgPool) {
    let w = wsetup(pool).await;
    for (id, m) in [
        (1, "SEGURO VIDA PLAN A"),
        (2, "seguro  vida plan a"),
        (3, "COMERCIO PRUEBA 1"),
    ] {
        crate::testutil::parsed_mail(&w.pool, w.fx.owner, id, m, "2026-11-01T15:00:00Z").await;
    }
    crate::testutil::parsed_mail(
        &w.pool,
        w.fx.stranger,
        1,
        "SEGURO VIDA PLAN B",
        "2026-11-02T15:00:00Z",
    )
    .await;
    let (err, v) = call(
        &w.app,
        &w.read,
        "bank_rule_preview",
        json!({"pattern": "seguro .*"}),
    )
    .await;
    assert!(!err, "{v}");
    assert_eq!(
        v,
        json!({"more": false, "matches": [{"merchant": "seguro vida plan a", "mails": 2,
               "last_at": "01/11/26 09:00", "exact_wins": false, "overlaps": false}]})
    );
    let (_, v) = call(
        &w.app,
        &w.stranger,
        "bank_rule_preview",
        json!({"pattern": "seguro .*"}),
    )
    .await;
    assert_eq!(v["matches"].as_array().unwrap().len(), 1);
    assert_eq!(v["matches"][0]["merchant"], "seguro vida plan b");
    assert_eq!(
        call(
            &w.app,
            &w.read,
            "bank_rule_preview",
            json!({"pattern": ".*"})
        )
        .await,
        (true, json!({"code": "pattern_too_broad"}))
    );
    assert!(
        call(&w.app, &w.read, "bank_rule_preview", json!({}))
            .await
            .0
    );
    // read scope only
    let c = login(w.app.clone(), "owner@x.io", PW).await;
    let writer = token(w.app.clone(), &c, &["entries:write"]).await;
    assert_eq!(
        call(
            &w.app,
            &writer,
            "bank_rule_preview",
            json!({"pattern": "seguro .*"})
        )
        .await,
        (true, json!({"code": "forbidden"}))
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn bank_rule_preview_is_closed_on_the_public_tunnel(pool: PgPool) {
    let mut st = state(pool);
    st.proxies.tunnel_peers = vec!["172.30.0.0/24".parse().unwrap()];
    make_user(&st, "a@x.io", PW, false).await;
    let app = crate::app(st, "/nonexistent");
    let c = login(app.clone(), "a@x.io", PW).await;
    let t = token(app.clone(), &c, &["read"]).await;
    let (s, _) = rpc(
        &app,
        Some(&t),
        "localhost",
        Some("172.30.0.2"),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"bank_rule_preview","arguments":{"pattern":"x .*"}}}),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn adjust_balance_tool(pool: PgPool) {
    let w = wsetup(pool).await;
    let (_, b) = rpc(
        &w.app,
        Some(&w.all),
        "localhost",
        None,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    )
    .await;
    let tool = b["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "adjust_balance")
        .unwrap()
        .clone();
    assert_eq!(
        tool["inputSchema"]["required"],
        json!(["account_id", "target_balance", "idempotency_key"])
    );
    assert!(
        !names(&w.app, &w.read)
            .await
            .contains(&"adjust_balance".to_owned())
    );
    let args = json!({"account_id": w.fx.acc, "target_balance": "-20", "occurred_at": "2026-10-20T12:00", "idempotency_key": "ab1"});
    assert_eq!(
        call(&w.app, &w.read, "adjust_balance", args.clone()).await,
        (true, json!({"code":"forbidden"}))
    );
    // the stranger cannot see the account
    assert_eq!(
        call(&w.app, &w.stranger, "adjust_balance", args.clone()).await,
        (true, json!({"code":"not_found"}))
    );
    let (err, x) = call(&w.app, &w.all, "adjust_balance", args.clone()).await;
    assert!(
        !err && x["entry"]["amount"] == "980.0000"
            && x["entry"]["source"] == "mcp:t"
            && x["balance"] == "-20.0000",
        "{x}"
    );
    let (_, y) = call(&w.app, &w.all, "adjust_balance", args).await;
    assert_eq!(x["entry"]["id"], y["entry"]["id"]);
    let (_, l) = call(
        &w.app,
        &w.all,
        "entries",
        json!({"month": "2026-10", "kind": "adjustment"}),
    )
    .await;
    assert_eq!(
        (l["total"].as_u64(), &l["items"][0]["id"]),
        (Some(1), &x["entry"]["id"])
    );
}

#[test]
fn every_tool_maps_to_a_scope() {
    for (name, ..) in super::tools() {
        let s = super::scopes_of(name);
        assert_ne!(s, ["none"], "{name} has no scope line");
        let writes = [
            "create_", "update_", "delete_", "review_", "convert_", "pay_off_", "adjust_",
        ]
        .iter()
        .any(|p| name.starts_with(p));
        assert_eq!(writes, !s.contains(&"read"), "{name}");
    }
    assert_eq!(super::scopes_of("something_new"), ["none"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn delete_scope_alone_is_not_enough_and_other_users_stay_out(pool: PgPool) {
    let w = wsetup(pool.clone()).await;
    let only_delete = owner_token(&w, &["read", "delete"]).await;
    let forbidden = (true, json!({"code": "forbidden"}));
    for n in ["delete_entry", "delete_budget", "delete_recurring"] {
        assert_eq!(
            call(&w.app, &only_delete, n, json!({"id": w.fx.entry})).await,
            forbidden,
            "{n}"
        );
    }
    // cross-user: recurring, transfer, review
    let (rid, nf) = {
        let r = json!({"account_id": w.fx.acc, "kind": "expense", "amount": "3", "freq": "monthly", "anchor": "2026-12-01", "idempotency_key": "x"});
        (
            call(&w.app, &w.all, "create_recurring", r).await.1["id"].clone(),
            (true, json!({"code": "not_found"})),
        )
    };
    let s = &w.stranger;
    assert_eq!(
        call(
            &w.app,
            s,
            "update_recurring",
            json!({"id": rid, "description": "pwn"})
        )
        .await,
        nf
    );
    assert_eq!(
        call(&w.app, s, "delete_recurring", json!({"id": rid})).await,
        nf
    );
    assert_eq!(
        call(&w.app, s, "review_accept", json!({"id": w.fx.entry})).await,
        nf
    );
    assert_eq!(
        call(
            &w.app,
            s,
            "review_set_category",
            json!({"id": w.fx.entry, "category_id": w.fx.own_cat})
        )
        .await,
        nf
    );
    let acc2 = own_account_and_category(&pool, w.fx.owner).await.0;
    let tr = json!({"from_account": w.fx.acc, "to_account": acc2, "amount": "1", "occurred_at": "2026-10-20T12:00", "idempotency_key": "t"});
    assert_eq!(call(&w.app, s, "create_transfer", tr).await, nf);
    // the rule is untouched
    assert!(
        !call(
            &w.app,
            &w.all,
            "update_recurring",
            json!({"id": rid, "description": "mine"})
        )
        .await
        .0
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn planned_transfers_need_budgets_write(pool: PgPool) {
    let w = wsetup(pool.clone()).await;
    let ent = owner_token(&w, &["read", "entries:write"]).await;
    let acc2 = own_account_and_category(&pool, w.fx.owner).await.0;
    let tr = |at: &str, k: &str| json!({"from_account": w.fx.acc, "to_account": acc2, "amount": "1", "occurred_at": at, "idempotency_key": k});
    let refused = (true, json!({"code": "budgets_scope_required"}));
    // MCP create_transfer and the REST route both refuse a future date for entries:write only
    assert_eq!(
        call(
            &w.app,
            &ent,
            "create_transfer",
            tr("2099-01-01T12:00", "p1")
        )
        .await,
        refused
    );
    let (s, b) = call_as(
        w.app.clone(),
        Method::POST,
        "/api/transfers",
        &bearer(&ent),
        Some(tr("2099-01-01T12:00", "p2")),
    )
    .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("budgets_scope_required"))
    );
    // a past one is fine, and moving it into the future is refused (PATCH)
    let made = call(
        &w.app,
        &ent,
        "create_transfer",
        tr("2026-10-20T12:00", "p3"),
    )
    .await
    .1;
    let uri = format!("/api/transfers/{}", made["out"]["id"].as_str().unwrap());
    let (s, b) = call_as(
        w.app.clone(),
        Method::PATCH,
        &uri,
        &bearer(&ent),
        Some(json!({"occurred_at": "2099-01-01T12:00"})),
    )
    .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("budgets_scope_required"))
    );
    // with budgets:write both go through
    let plan = owner_token(&w, &["read", "entries:write", "budgets:write"]).await;
    assert!(
        !call(
            &w.app,
            &plan,
            "create_transfer",
            tr("2099-01-01T12:00", "p4")
        )
        .await
        .0
    );
    let (s, b) = call_as(
        w.app.clone(),
        Method::PATCH,
        &uri,
        &bearer(&plan),
        Some(json!({"occurred_at": "2099-01-01T12:00"})),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn installment_tools_need_their_scopes(pool: PgPool) {
    let w = wsetup(pool).await;
    let conv = json!({"id": w.fx.entry, "installments": 2, "idempotency_key": "m1"});
    // `all` has entries:write, budgets:write and delete; `read` has none
    assert_eq!(
        call(&w.app, &w.read, "convert_to_installments", conv.clone()).await,
        (true, json!({"code":"forbidden"}))
    );
    let (err, p) = call(&w.app, &w.all, "convert_to_installments", conv).await;
    assert!(!err, "{p}");
    assert_eq!(p["entries"].as_array().unwrap().len(), 2);
    let plan = p["id"].as_str().unwrap();
    let off = json!({"id": plan, "date": "2026-10-15"});
    assert_eq!(
        call(&w.app, &w.no_delete, "pay_off_installments", off.clone()).await,
        (true, json!({"code":"forbidden"}))
    );
    let (err, p) = call(&w.app, &w.all, "pay_off_installments", off).await;
    assert!(!err, "{p}");
    assert_eq!(p["paid_off_on"], "2026-10-15");
    let (err, p) = call(
        &w.app,
        &w.all,
        "delete_installment_plan",
        json!({"id": plan}),
    )
    .await;
    assert!(!err, "{p}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn categories_and_tags_by_id_or_name(pool: PgPool) {
    let w = wsetup(pool.clone()).await;
    let t = &w.all;
    let entry = |k: &str, cat: Value, tags: Value| {
        json!({"account_id": w.fx.acc, "kind": "expense", "amount": "5", "occurred_at": "2026-10-20T12:00",
               "idempotency_key": k, "category_id": cat, "tag_ids": tags})
    };
    // name, any case, padded; tag by name
    let (err, a) = call(
        &w.app,
        t,
        "create_entry",
        entry("n1", json!(" cOMIDA "), json!(["Super"])),
    )
    .await;
    assert!(!err, "{a}");
    assert_eq!(a["category"]["id"], json!(w.fx.own_cat.to_string()), "{a}");
    assert_eq!(a["tags"].as_array().map(Vec::len), Some(1), "{a}");
    // id still works; filters take names too
    let (err, b) = call(
        &w.app,
        t,
        "create_entry",
        entry("n2", json!(w.fx.own_cat), json!([])),
    )
    .await;
    assert!(!err, "{b}");
    let (_, l) = call(
        &w.app,
        t,
        "entries",
        json!({"month": "2026-10", "category": "comida", "tag": "SUPER"}),
    )
    .await;
    assert_eq!(
        (l["total"].as_u64(), l["items"][0]["id"].clone()),
        (Some(2), a["id"].clone()),
        "{l}"
    );
    // unknown: not_found, tags are not created
    for (c, g) in [(json!("Nada"), json!([])), (json!(null), json!(["nuevo"]))] {
        let (err, v) = call(&w.app, t, "create_entry", entry("n3", c, g)).await;
        assert_eq!((err, v), (true, json!({"code": "not_found"})));
    }
    // ambiguous: two categories of the same name (one per kind)
    let mut tx = crate::db::as_user(&state(pool.clone()).pool, w.fx.owner)
        .await
        .unwrap();
    sqlx::query!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'comida', 'income')",
        w.fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // a filter without kind matches both categories: no error
    let (err, v) = call(
        &w.app,
        t,
        "entries",
        json!({"month": "2026-10", "category": "Comida"}),
    )
    .await;
    assert!(!err && v["total"] == 3, "{v}");
    // a write with no kind to settle it stays ambiguous and lists the kinds
    let (err, v) = call(
        &w.app,
        t,
        "create_budget",
        json!({"name": "B", "category_id": "Comida", "limit": "1", "idempotency_key": "ab"}),
    )
    .await;
    assert!(err && v["code"] == "ambiguous_name", "{v}");
    let m = v["message"].as_str().unwrap();
    assert!(m.contains("expense") && m.contains("income"), "{v}");
    // another user's names are not visible
    let (err, v) = call(
        &w.app,
        &w.stranger,
        "review_set_category",
        json!({"id": a["id"], "category_id": "Comida"}),
    )
    .await;
    assert_eq!((err, v), (true, json!({"code": "not_found"})));
}

#[sqlx::test(migrations = "../../migrations")]
async fn names_need_no_read_scope_and_skip_archived(pool: PgPool) {
    let w = wsetup(pool.clone()).await;
    let c = login(w.app.clone(), "owner@x.io", PW).await;
    let wo = token(w.app.clone(), &c, &["entries:write"]).await;
    let e = |k: &str, cat: Value, tags: Value| {
        json!({"account_id": w.fx.acc, "kind": "expense", "amount": "5", "occurred_at": "2026-10-20T12:00",
               "idempotency_key": k, "category_id": cat, "tag_ids": tags})
    };
    let (err, v) = call(
        &w.app,
        &wo,
        "create_entry",
        e("w1", json!(w.fx.own_cat), json!([w.fx.tag])),
    )
    .await;
    assert!(!err, "{v}");
    let (err, v) = call(
        &w.app,
        &wo,
        "create_entry",
        e("w2", json!("comida"), json!(["super"])),
    )
    .await;
    assert!(!err, "{v}");
    let mut tx = crate::db::as_user(&state(pool).pool, w.fx.owner)
        .await
        .unwrap();
    sqlx::query!(
        "UPDATE category SET archived = true WHERE id = $1",
        w.fx.own_cat
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (err, v) = call(
        &w.app,
        &wo,
        "create_entry",
        e("w3", json!("Comida"), json!([])),
    )
    .await;
    assert_eq!((err, v), (true, json!({"code": "not_found"})));
}

#[sqlx::test(migrations = "../../migrations")]
async fn category_name_uses_the_entry_kind(pool: PgPool) {
    let w = wsetup(pool.clone()).await;
    let mut tx = crate::db::as_user(&state(pool).pool, w.fx.owner)
        .await
        .unwrap();
    let inc = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Comida', 'income') RETURNING id",
        w.fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let e = |k: &str, kind: &str| {
        json!({"account_id": w.fx.acc, "kind": kind, "amount": "5", "occurred_at": "2026-10-20T12:00",
               "idempotency_key": k, "category_id": "comida"})
    };
    let (err, a) = call(&w.app, &w.all, "create_entry", e("k1", "expense")).await;
    assert!(
        !err && a["category"]["id"] == json!(w.fx.own_cat.to_string()),
        "{a}"
    );
    let (err, b) = call(&w.app, &w.all, "create_entry", e("k2", "income")).await;
    assert!(!err && b["category"]["id"] == json!(inc.to_string()), "{b}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn same_named_categories_resolve_by_filter_entry_kind_and_owner(pool: PgPool) {
    let w = wsetup(pool.clone()).await;
    let st = state(pool);
    let mut tx = crate::db::as_user(&st.pool, w.fx.owner).await.unwrap();
    let inc = sqlx::query_scalar!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Comida', 'income') RETURNING id",
        w.fx.owner
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO tag (owner_id, name) VALUES ($1, 'T')",
        w.fx.owner
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    // the stranger owns a same-named category of its own: never matched for the owner
    let stranger = sqlx::query_scalar!("SELECT id FROM app_user WHERE email = 'stranger@x.io'")
        .fetch_one(&st.pool)
        .await
        .unwrap();
    let mut tx = crate::db::as_user(&st.pool, stranger).await.unwrap();
    sqlx::query!(
        "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Comida', 'income'), ($1, 'Solo', 'expense')",
        stranger
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mk = |k: &str, kind: &str, cat: Value| {
        json!({"account_id": w.fx.acc, "kind": kind, "amount": "5", "occurred_at": "2026-10-20T12:00",
               "idempotency_key": k, "category_id": cat})
    };
    let (_, ex) = call(
        &w.app,
        &w.all,
        "create_entry",
        mk("e", "expense", json!(w.fx.own_cat)),
    )
    .await;
    let (_, inc_e) = call(
        &w.app,
        &w.all,
        "create_entry",
        mk("i", "income", json!(inc)),
    )
    .await;
    // (1) filter by name returns entries of both kinds, not the other user's
    let (err, l) = call(
        &w.app,
        &w.all,
        "entries",
        json!({"month": "2026-10", "category": "comida"}),
    )
    .await;
    let got: Vec<&Value> = l["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["id"])
        .collect();
    assert!(
        !err && got.contains(&&ex["id"]) && got.contains(&&inc_e["id"]),
        "{l}"
    );
    // the stranger's category name is invisible to the owner
    let (err, v) = call(
        &w.app,
        &w.all,
        "entries",
        json!({"month": "2026-10", "category": "Solo"}),
    )
    .await;
    assert_eq!((err, v), (true, json!({"code": "not_found"})));
    // (2) update_entry without kind uses the entry's kind
    let (err, u) = call(
        &w.app,
        &w.all,
        "update_entry",
        json!({"id": inc_e["id"], "category_id": "Comida"}),
    )
    .await;
    assert!(!err && u["category"]["id"] == json!(inc.to_string()), "{u}");
    let (err, u) = call(
        &w.app,
        &w.all,
        "update_entry",
        json!({"id": ex["id"], "category_id": "Comida"}),
    )
    .await;
    assert!(
        !err && u["category"]["id"] == json!(w.fx.own_cat.to_string()),
        "{u}"
    );
    // (3) review_set_category likewise
    let (err, u) = call(
        &w.app,
        &w.all,
        "review_set_category",
        json!({"id": inc_e["id"], "category_id": "comida"}),
    )
    .await;
    assert!(!err && u["category"]["id"] == json!(inc.to_string()), "{u}");
    // (4) a tag name with no match is not_found
    let (err, v) = call(
        &w.app,
        &w.all,
        "entries",
        json!({"month": "2026-10", "tag": "nope"}),
    )
    .await;
    assert_eq!((err, v), (true, json!({"code": "not_found"})));
}

#[sqlx::test(migrations = "../../migrations")]
async fn account_tools_need_accounts_write_and_keep_ownership(pool: PgPool) {
    let w = wsetup(pool).await;
    let acc = owner_token(&w, &["read", "accounts:write"]).await;
    let a = json!({"name": "Ahorros", "currency": "USD", "type": "savings", "initial_balance": "10", "idempotency_key": "ac1"});
    // the other write scopes do not reach accounts, on the list or on call
    assert!(
        !names(&w.app, &w.all)
            .await
            .iter()
            .any(|n| n.ends_with("_account"))
    );
    assert_eq!(
        call(&w.app, &w.all, "create_account", a.clone()).await,
        (true, json!({"code":"forbidden"}))
    );
    let l = names(&w.app, &acc).await;
    assert!(l.contains(&"create_account".to_owned()) && l.contains(&"update_account".to_owned()));
    assert!(!l.contains(&"create_entry".to_owned()));
    // create; a retry with the same key returns the same account
    let (err, x) = call(&w.app, &acc, "create_account", a.clone()).await;
    assert!(
        !err && x["currency"] == "USD" && x["type"] == "savings",
        "{x}"
    );
    assert_eq!(call(&w.app, &acc, "create_account", a.clone()).await.1, x);
    let (_, list) = call(&w.app, &acc, "accounts", json!({})).await;
    let made = list
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["name"] == "Ahorros")
        .count();
    assert_eq!(made, 1, "one account despite the retry");
    // the key is required and the REST rules apply
    let mut nokey = a.clone();
    nokey.as_object_mut().unwrap().remove("idempotency_key");
    assert_eq!(
        call(&w.app, &acc, "create_account", nokey).await,
        (true, json!({"code":"invalid_idempotency_key"}))
    );
    let mut bad = a.clone();
    bad["currency"] = json!("XXX");
    bad["idempotency_key"] = json!("ac2");
    assert_eq!(
        call(&w.app, &acc, "create_account", bad).await,
        (true, json!({"code":"invalid_currency"}))
    );
    // update: edit, archive, set and clear the limit
    let id = x["id"].as_str().unwrap();
    let (err, u) = call(
        &w.app,
        &acc,
        "update_account",
        json!({"id": id, "name": "Ahorros USD", "archived": true, "balance_limit": "5", "sort_order": 3}),
    )
    .await;
    assert!(
        !err && u["name"] == "Ahorros USD"
            && u["archived"] == true
            && u["balance_limit"] == "5.0000"
            && u["sort_order"] == 3,
        "{u}"
    );
    let (_, u) = call(
        &w.app,
        &acc,
        "update_account",
        json!({"id": id, "balance_limit": null}),
    )
    .await;
    assert!(u["balance_limit"].is_null(), "{u}");
    // last4 and bank: set together, bank alone is refused, null clears
    let (err, u) = call(
        &w.app,
        &acc,
        "update_account",
        json!({"id": id, "last4": "4321", "bank": "BAC"}),
    )
    .await;
    assert!(!err && u["last4"] == "4321" && u["bank"] == "BAC", "{u}");
    let (_, u) = call(
        &w.app,
        &acc,
        "update_account",
        json!({"id": id, "last4": null, "bank": null}),
    )
    .await;
    assert!(u["last4"].is_null() && u["bank"].is_null(), "{u}");
    assert_eq!(
        call(
            &w.app,
            &acc,
            "update_account",
            json!({"id": id, "bank": "BAC"})
        )
        .await,
        (true, json!({"code":"bank_needs_last4"}))
    );
    let mut with4 = a.clone();
    with4["idempotency_key"] = json!("k-last4");
    with4["name"] = json!("Visa");
    with4["type"] = json!("card");
    with4["last4"] = json!("1111");
    let (err, v) = call(&w.app, &acc, "create_account", with4).await;
    assert!(!err && v["last4"] == "1111", "{v}");
    // the currency is not an argument
    assert_eq!(
        call(
            &w.app,
            &acc,
            "update_account",
            json!({"id": id, "currency": "CRC"})
        )
        .await,
        (true, json!({"code":"bad_request"}))
    );
    // an editor of a shared account is refused, a stranger does not see it
    let ec = login(w.app.clone(), "editor@x.io", PW).await;
    let editor = token(w.app.clone(), &ec, &["read", "accounts:write"]).await;
    let shared = json!({"id": w.fx.acc, "name": "Mia"});
    assert_eq!(
        call(&w.app, &editor, "update_account", shared.clone()).await,
        (true, json!({"code":"forbidden"}))
    );
    let sc = login(w.app.clone(), "stranger@x.io", PW).await;
    let stranger = token(w.app.clone(), &sc, &["read", "accounts:write"]).await;
    assert_eq!(
        call(&w.app, &stranger, "update_account", shared).await,
        (true, json!({"code":"not_found"}))
    );
    // the same key of another user makes its own account
    let (_, y) = call(&w.app, &stranger, "create_account", a).await;
    assert_ne!(y["id"], x["id"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn api_accounts_need_accounts_write_for_bearer_tokens(pool: PgPool) {
    let w = wsetup(pool).await;
    let ent = owner_token(&w, &["read", "entries:write", "budgets:write", "delete"]).await;
    let acc = owner_token(&w, &["read", "accounts:write"]).await;
    let go = |t: &str, method: Method, uri: String, body: Option<Value>| {
        let (app, t) = (w.app.clone(), t.to_owned());
        async move { call_as(app, method, &uri, &bearer(&t), body).await }
    };
    let new = json!({"name": "Caja", "currency": "CRC", "idempotency_key": "k"});
    let post = Method::POST;
    assert_eq!(
        go(
            &ent,
            post.clone(),
            "/api/accounts".into(),
            Some(new.clone())
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let (s, a) = go(
        &acc,
        post.clone(),
        "/api/accounts".into(),
        Some(new.clone()),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    let (s, b) = go(&acc, post, "/api/accounts".into(), Some(new)).await;
    assert_eq!((s, &b["id"]), (StatusCode::OK, &a["id"]));
    let uri = format!("/api/accounts/{}", a["id"].as_str().unwrap());
    let rename = Some(json!({"name": "Caja chica"}));
    let patch = Method::PATCH;
    assert_eq!(
        go(&ent, patch.clone(), uri.clone(), rename.clone()).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(go(&acc, patch, uri.clone(), rename).await.0, StatusCode::OK);
    // delete stays a cookie-session matter
    assert_eq!(
        go(&acc, Method::DELETE, uri, None).await.0,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn category_and_tag_tools_need_categories_write(pool: PgPool) {
    let w = wsetup(pool).await;
    let cat = owner_token(&w, &["read", "categories:write"]).await;
    let c = json!({"name": "Mascotas", "kind": "expense", "icon": "paw-print", "color": "#a1b2c3"});
    // other write scopes do not reach them, on the list or on call
    assert!(
        !names(&w.app, &w.all)
            .await
            .iter()
            .any(|n| n == "create_category" || n == "create_tag")
    );
    for (n, a) in [
        ("create_category", c.clone()),
        ("create_tag", json!({"name": "viaje"})),
    ] {
        assert_eq!(
            call(&w.app, &w.all, n, a).await,
            (true, json!({"code":"forbidden"})),
            "{n}"
        );
    }
    let l = names(&w.app, &cat).await;
    assert!(l.contains(&"create_category".to_owned()) && l.contains(&"create_tag".to_owned()));
    assert!(!l.contains(&"update_account".to_owned()));
    // create; a duplicate is name_taken, an invalid kind is refused
    let (err, x) = call(&w.app, &cat, "create_category", c.clone()).await;
    assert!(
        !err && x["name"] == "Mascotas" && x["kind"] == "expense" && x["color"] == "#a1b2c3",
        "{x}"
    );
    assert_eq!(
        call(&w.app, &cat, "create_category", c.clone()).await,
        (true, json!({"code":"name_taken"}))
    );
    assert_eq!(
        call(
            &w.app,
            &cat,
            "create_category",
            json!({"name": "Otra", "kind": "transfer"})
        )
        .await,
        (true, json!({"code":"invalid_kind"}))
    );
    let (err, g) = call(&w.app, &cat, "create_tag", json!({"name": "viaje"})).await;
    assert!(!err && g["name"] == "viaje", "{g}");
    assert_eq!(
        call(&w.app, &cat, "create_tag", json!({"name": "VIAJE"})).await,
        (true, json!({"code":"name_taken"}))
    );
    // uniqueness is per owner
    let sc = login(w.app.clone(), "stranger@x.io", PW).await;
    let stranger = token(w.app.clone(), &sc, &["read", "categories:write"]).await;
    let (err, _) = call(&w.app, &stranger, "create_category", c).await;
    assert!(!err);
    let (err, _) = call(&w.app, &stranger, "create_tag", json!({"name": "viaje"})).await;
    assert!(!err);
}

#[sqlx::test(migrations = "../../migrations")]
async fn api_categories_and_tags_need_categories_write_for_bearer_tokens(pool: PgPool) {
    let w = wsetup(pool).await;
    let cat = owner_token(&w, &["read", "categories:write", "delete"]).await;
    let other = owner_token(&w, &["read", "entries:write", "accounts:write"]).await;
    let go = |t: &str, method: Method, uri: String, body: Option<Value>| {
        let (app, t) = (w.app.clone(), t.to_owned());
        async move { call_as(app, method, &uri, &bearer(&t), body).await }
    };
    let c = json!({"name": "Mascotas", "kind": "expense"});
    let g = json!({"name": "viaje"});
    for (uri, b) in [("/api/categories", &c), ("/api/tags", &g)] {
        assert_eq!(
            go(&other, Method::POST, uri.into(), Some(b.clone()))
                .await
                .0,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
    }
    let (s, cr) = go(&cat, Method::POST, "/api/categories".into(), Some(c)).await;
    assert_eq!(s, StatusCode::CREATED, "{cr}");
    let (s, tr) = go(&cat, Method::POST, "/api/tags".into(), Some(g)).await;
    assert_eq!(s, StatusCode::CREATED, "{tr}");
    // edit and delete stay cookie-session only
    for (base, r) in [("categories", &cr), ("tags", &tr)] {
        let uri = format!("/api/{base}/{}", r["id"].as_str().unwrap());
        assert_eq!(
            go(&cat, Method::PATCH, uri.clone(), Some(json!({"name": "x"})))
                .await
                .0,
            StatusCode::FORBIDDEN,
            "{base}"
        );
        assert_eq!(
            go(&cat, Method::DELETE, uri, None).await.0,
            StatusCode::FORBIDDEN,
            "{base}"
        );
    }
}
