//! Per-user notification channel settings, Probar (test send) and Telegram chat detection.
//! Secrets never appear here: they live in `/me/secrets/{kind}` and only their date is shown.

use crate::{
    AppState,
    db::as_user,
    email::valid_email,
    error::{ApiJson, ApiPath, AppError},
    notify::{self, Channel, Kind, SendError, message, push, telegram},
    routes::{OkOut, ok},
    session::SessionUser,
    state::fmt_local,
};
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Serialize, ToSchema)]
pub struct DeviceOut {
    pub id: Uuid,
    pub label: String,
    pub created: String,
    pub last_delivery: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct PushKeyOut {
    pub key: String,
}

#[derive(Deserialize, ToSchema)]
pub struct SubscriptionIn {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub label: String,
}

#[derive(Serialize, ToSchema)]
pub struct ChannelOut {
    pub kind: String,
    pub enabled: bool,
    /// `unset` whenever the config or the secret is missing (push: no subscription).
    pub status: String,
    pub last_error_code: Option<String>,
    pub last_delivery: Option<String>,
    pub config: Value,
    pub secret_updated: Option<String>,
    /// Push subscriptions of this user.
    pub devices: Vec<DeviceOut>,
}

#[derive(Deserialize, ToSchema)]
pub struct ChannelIn {
    pub enabled: bool,
    pub config: Value,
}

#[derive(Serialize, ToSchema)]
pub struct TestOut {
    pub ok: bool,
    pub code: Option<String>,
    pub when: String,
}

#[derive(Serialize, ToSchema)]
pub struct DetectOut {
    pub chat_id: String,
    pub first_name: String,
}

/// Sender/recipient setting: `addr` or `Name <addr>`, stored as `addr` or `Name <addr>`. Controls are
/// rejected before trimming so an embedded line break cannot be hidden (header injection).
fn mail_setting(s: &str) -> Result<String, AppError> {
    let bad = || AppError::Validation("invalid_email");
    if s.chars().any(char::is_control) {
        return Err(bad());
    }
    let s = s.trim();
    let (name, addr) = match s.strip_suffix('>').and_then(|r| r.rsplit_once('<')) {
        Some((n, a)) => (n.trim(), a),
        None => ("", s),
    };
    let addr = valid_email(addr)?;
    let out = if name.is_empty() {
        addr
    } else {
        format!("{name} <{addr}>")
    };
    // Same parser the sender uses, so anything stored can be sent.
    out.parse::<lettre::message::Mailbox>().map_err(|_| bad())?;
    Ok(out)
}

fn channel(kind: &str) -> Result<Channel, AppError> {
    Channel::parse(kind).ok_or(AppError::NotFound)
}

fn secret_kind(c: Channel) -> Option<&'static str> {
    match c {
        Channel::Email => Some("smtp_password"),
        Channel::Telegram => Some("telegram_bot_token"),
        Channel::Push => None,
    }
}

/// Exactly the allowed keys, each checked; returns the normalised config to store.
fn validate(c: Channel, config: &Value) -> Result<Value, AppError> {
    let bad = || AppError::Validation("bad_request");
    let obj = config.as_object().ok_or_else(bad)?;
    let only = |keys: &[&str]| obj.keys().all(|k| keys.contains(&k.as_str()));
    let text = |k: &str| obj.get(k).and_then(Value::as_str).unwrap_or_default();
    match c {
        Channel::Push if obj.is_empty() => Ok(json!({})),
        Channel::Telegram if only(&["chat_id"]) => {
            let id = text("chat_id");
            let digits = id.strip_prefix('-').unwrap_or(id);
            if (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()) {
                Ok(json!({"chat_id": id}))
            } else {
                Err(AppError::Validation("invalid_chat_id"))
            }
        }
        Channel::Email if only(&["host", "port", "username", "from", "to"]) => {
            let host = text("host");
            let host_ok = host.parse::<std::net::IpAddr>().is_ok()
                || ((1..=253).contains(&host.len())
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'));
            if !host_ok {
                return Err(AppError::Validation("invalid_host"));
            }
            let port = obj
                .get("port")
                .and_then(Value::as_u64)
                .filter(|p| (1..=65535).contains(p))
                .ok_or(AppError::Validation("invalid_port"))?;
            let user = text("username");
            if !(1..=254).contains(&user.chars().count()) || user.chars().any(char::is_control) {
                return Err(AppError::Validation("invalid_username"));
            }
            Ok(json!({
                "host": host, "port": port, "username": user,
                "from": mail_setting(text("from"))?, "to": mail_setting(text("to"))?,
            }))
        }
        _ => Err(bad()),
    }
}

/// Config saved complete (validated before it is stored, so non-empty = complete), the secret
/// set, and for push at least one subscription.
async fn complete(
    tx: &mut sqlx::PgConnection,
    owner: Uuid,
    c: Channel,
    config: &Value,
) -> Result<bool, AppError> {
    Ok(match c {
        Channel::Push => {
            sqlx::query_scalar!("SELECT count(*) FROM push_subscription")
                .fetch_one(&mut *tx)
                .await?
                .unwrap_or(0)
                > 0
        }
        _ => {
            config.as_object().is_some_and(|o| !o.is_empty())
                && sqlx::query_scalar!(
                    "SELECT 1 FROM secret WHERE owner_id = $1 AND kind = $2",
                    owner,
                    secret_kind(c)
                )
                .fetch_optional(&mut *tx)
                .await?
                .is_some()
        }
    })
}

async fn devices(tx: &mut sqlx::PgConnection, tz: &str) -> Result<Vec<DeviceOut>, AppError> {
    Ok(sqlx::query!(
        "SELECT id, label, created_at, last_delivery_at FROM push_subscription ORDER BY created_at, id"
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| DeviceOut {
        id: r.id,
        label: r.label,
        created: fmt_local(r.created_at, tz),
        last_delivery: r.last_delivery_at.map(|d| fmt_local(d, tz)),
    })
    .collect())
}

async fn load(
    st: &AppState,
    u: &crate::session::AuthUser,
    c: Channel,
) -> Result<ChannelOut, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let row = sqlx::query!(
        "SELECT enabled, config, status, last_error_code, last_delivery_at
         FROM notification_channel WHERE kind = $1",
        c.as_str()
    )
    .fetch_optional(&mut *tx)
    .await?;
    let config = row.as_ref().map_or(json!({}), |r| r.config.clone());
    let done = complete(&mut tx, u.id, c, &config).await?;
    let secret_updated = match secret_kind(c) {
        Some(k) => sqlx::query_scalar!(
            "SELECT updated_at FROM secret WHERE owner_id = $1 AND kind = $2",
            u.id,
            k
        )
        .fetch_optional(&mut *tx)
        .await?
        .map(|d| fmt_local(d, &u.timezone)),
        None => None,
    };
    let devices = if c == Channel::Push {
        devices(&mut tx, &u.timezone).await?
    } else {
        vec![]
    };
    tx.commit().await?;
    Ok(match row {
        Some(r) => ChannelOut {
            kind: c.as_str().into(),
            enabled: r.enabled,
            status: if done { r.status } else { "unset".into() },
            last_error_code: r.last_error_code,
            last_delivery: r.last_delivery_at.map(|d| fmt_local(d, &u.timezone)),
            config,
            secret_updated,
            devices,
        },
        None => ChannelOut {
            kind: c.as_str().into(),
            enabled: true,
            status: "unset".into(),
            last_error_code: None,
            last_delivery: None,
            config,
            secret_updated,
            devices,
        },
    })
}

#[utoipa::path(get, path = "/me/channels/{kind}", params(("kind" = String, Path)), responses((status = 200, body = ChannelOut)))]
pub async fn get_one(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(kind): ApiPath<String>,
) -> Result<Json<ChannelOut>, AppError> {
    Ok(Json(load(&st, &u, channel(&kind)?).await?))
}

/// Upserts enabled/config; `status` and `last_error_code` are recomputed.
async fn save(
    st: &AppState,
    owner: Uuid,
    c: Channel,
    enabled: Option<bool>,
    config: Option<Value>,
) -> Result<(), AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    crate::secrets::lock_channel(&mut tx, c.as_str()).await?;
    let cur = sqlx::query!(
        "SELECT enabled, config FROM notification_channel WHERE kind = $1",
        c.as_str()
    )
    .fetch_optional(&mut *tx)
    .await?;
    let enabled = enabled.or(cur.as_ref().map(|r| r.enabled)).unwrap_or(true);
    let config = config.or(cur.map(|r| r.config)).unwrap_or(json!({}));
    let status = if complete(&mut tx, owner, c, &config).await? {
        "ok"
    } else {
        "unset"
    };
    sqlx::query!(
        "INSERT INTO notification_channel (owner_id, kind, enabled, config, status)
         VALUES (pw_uid(), $1, $2, $3, $4)
         ON CONFLICT (owner_id, kind) DO UPDATE SET enabled = $2, config = $3, status = $4,
             last_error_code = NULL, updated_at = now()",
        c.as_str(),
        enabled,
        config,
        status
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[utoipa::path(put, path = "/me/channels/{kind}", params(("kind" = String, Path)), request_body = ChannelIn, responses((status = 200, body = ChannelOut)))]
pub async fn put_one(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(kind): ApiPath<String>,
    ApiJson(b): ApiJson<ChannelIn>,
) -> Result<Json<ChannelOut>, AppError> {
    let c = channel(&kind)?;
    let config = validate(c, &b.config)?;
    save(&st, u.id, c, Some(b.enabled), Some(config)).await?;
    Ok(Json(load(&st, &u, c).await?))
}

#[utoipa::path(post, path = "/me/channels/{kind}/reactivate", params(("kind" = String, Path)), responses((status = 200, body = ChannelOut)))]
pub async fn reactivate(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(kind): ApiPath<String>,
) -> Result<Json<ChannelOut>, AppError> {
    let c = channel(&kind)?;
    save(&st, u.id, c, None, None).await?;
    Ok(Json(load(&st, &u, c).await?))
}

/// Sends a `test` notice through this channel only: synchronous, never stored, never changes
/// the channel's status.
#[utoipa::path(post, path = "/me/channels/{kind}/test", params(("kind" = String, Path)), responses((status = 200, body = TestOut)))]
pub async fn test(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(kind): ApiPath<String>,
) -> Result<Json<TestOut>, AppError> {
    let c = channel(&kind)?;
    if !st.probe_allowed(u.id, &kind) {
        return Err(AppError::TooManyAttempts);
    }
    let lang = sqlx::query_scalar!("SELECT language FROM app_user WHERE id = $1", u.id)
        .fetch_one(&st.pool)
        .await?;
    let out = message::outgoing(Kind::Test, "", &lang, st.public_url.as_deref());
    let r = notify::send(&st, u.id, c, &out).await;
    Ok(Json(TestOut {
        ok: r.is_ok(),
        code: r.err().map(|e| e.code().to_owned()),
        when: fmt_local(OffsetDateTime::now_utc(), &u.timezone),
    }))
}

/// Finds the chat that last wrote to the bot, so the user need not look up the id. Stores nothing.
#[utoipa::path(post, path = "/me/channels/telegram/detect", responses((status = 200, body = DetectOut)))]
pub async fn detect(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<DetectOut>, AppError> {
    if !st.probe_allowed(u.id, "telegram_detect") {
        return Err(AppError::TooManyAttempts);
    }
    let token = crate::secrets::get(&st, Some(u.id), "telegram_bot_token")
        .await?
        .ok_or(AppError::Validation("telegram_token_unset"))?;
    match telegram::detect(&st, &token).await {
        Ok(Some(d)) => Ok(Json(DetectOut {
            chat_id: d.chat_id,
            first_name: d.first_name,
        })),
        Ok(None) => Err(AppError::NotFoundCode("chat_not_found")),
        Err(SendError::Rejected(c)) => Err(AppError::Validation(c)),
        Err(e) => Err(AppError::BadGateway(e.code())),
    }
}

/// The key the browser passes to `pushManager.subscribe` (`applicationServerKey`).
#[utoipa::path(get, path = "/push/key", responses((status = 200, body = PushKeyOut)))]
pub async fn push_key(
    State(st): State<AppState>,
    SessionUser(_u): SessionUser,
) -> Result<Json<PushKeyOut>, AppError> {
    Ok(Json(PushKeyOut {
        key: push::public_key_b64(&push::vapid(&st).await?),
    }))
}

/// https (http only under the test flag), a host, no userinfo, and an IP-literal host must be
/// public; names are checked when resolved at send time.
fn endpoint_ok(st: &AppState, e: &str) -> bool {
    crate::fx::url_ok(e, st.notify_allow_private)
        && reqwest::Url::parse(e).is_ok_and(|u| {
            let host = u.host_str().unwrap_or_default();
            let ip = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
            ip.map_or(true, |ip| {
                st.notify_allow_private || !crate::fx::internal(ip)
            })
        })
}

#[utoipa::path(post, path = "/me/push-subscriptions", request_body = SubscriptionIn, responses((status = 201, body = DeviceOut), (status = 200, body = DeviceOut)))]
pub async fn subscribe(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<SubscriptionIn>,
) -> Result<(StatusCode, Json<DeviceOut>), AppError> {
    if !endpoint_ok(&st, &b.endpoint) {
        return Err(AppError::Validation("invalid_endpoint"));
    }
    if push::parse_p256dh(&b.p256dh).is_none() || !push::auth_ok(&b.auth) {
        return Err(AppError::Validation("invalid_key"));
    }
    if !(1..=100).contains(&b.label.chars().count()) || b.label.chars().any(char::is_control) {
        return Err(AppError::Validation("invalid_label"));
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    // RLS hides other users' rows, so "mine" is found by SELECT and "theirs" shows up as the
    // endpoint's unique violation on INSERT.
    let own = sqlx::query_scalar!(
        "SELECT id FROM push_subscription WHERE endpoint = $1",
        b.endpoint
    )
    .fetch_optional(&mut *tx)
    .await?;
    let (status, id) = match own {
        Some(id) => {
            sqlx::query!(
                "UPDATE push_subscription SET p256dh = $2, auth = $3, label = $4 WHERE id = $1",
                id,
                b.p256dh,
                b.auth,
                b.label
            )
            .execute(&mut *tx)
            .await?;
            (StatusCode::OK, id)
        }
        None => {
            let id = sqlx::query_scalar!(
                "INSERT INTO push_subscription (owner_id, endpoint, p256dh, auth, label)
                 VALUES (pw_uid(), $1, $2, $3, $4) RETURNING id",
                b.endpoint,
                b.p256dh,
                b.auth,
                b.label
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| match e.as_database_error() {
                Some(d) if d.is_unique_violation() => AppError::Conflict("push_endpoint_in_use"),
                _ => e.into(),
            })?;
            (StatusCode::CREATED, id)
        }
    };
    sqlx::query!(
        "INSERT INTO notification_channel (owner_id, kind, enabled, config, status)
         VALUES (pw_uid(), 'push', true, '{}', 'ok')
         ON CONFLICT (owner_id, kind) DO UPDATE SET enabled = true, status = 'ok',
             last_error_code = NULL, updated_at = now()"
    )
    .execute(&mut *tx)
    .await?;
    let d = devices(&mut tx, &u.timezone)
        .await?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or(AppError::Internal)?;
    tx.commit().await?;
    Ok((status, Json(d)))
}

#[utoipa::path(delete, path = "/me/push-subscriptions/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn unsubscribe(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!("DELETE FROM push_subscription WHERE id = $1", id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    push::unset_if_empty(&mut tx).await?;
    tx.commit().await?;
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use super::mail_setting;
    use crate::{
        error::AppError,
        notify::{Channel, SendError, telegram},
        testutil::{self, call},
    };
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::sync::{Arc, Mutex};
    use uuid::Uuid;

    const TOKEN: &str = "123456:canary-token_abcdefghij0123456789";
    type Seen = Arc<Mutex<Vec<(String, Value)>>>;

    /// Telegram stub: answers `status` with `body`, records (path, JSON body) of each call.
    async fn stub(status: u16, body: &'static str) -> (String, Seen) {
        let seen: Seen = Arc::default();
        let s = seen.clone();
        let app =
            axum::Router::new().fallback(move |uri: axum::http::Uri, b: axum::body::Bytes| {
                let s = s.clone();
                async move {
                    let v = serde_json::from_slice(&b).unwrap_or(Value::Null);
                    s.lock().unwrap().push((uri.path().to_string(), v));
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [("content-type", "application/json")],
                        body,
                    )
                }
            });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (base, seen)
    }

    async fn setup(pool: PgPool) -> (crate::AppState, axum::Router, Uuid, String, String) {
        let st = testutil::state(pool);
        let a = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        testutil::make_user(&st, "b@x.io", testutil::PW, false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let ca = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let cb = testutil::login(app.clone(), "b@x.io", testutil::PW).await;
        (st, app, a, ca, cb)
    }

    async fn req(
        app: &axum::Router,
        c: &str,
        m: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (s, _, b) = call(app.clone(), m, uri, Some(c), body).await;
        (s, b)
    }

    async fn telegram_ready(app: &axum::Router, c: &str) {
        let (s, _) = req(
            app,
            c,
            Method::PUT,
            "/api/me/channels/telegram",
            Some(json!({"enabled": true, "config": {"chat_id": "-100123"}})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = req(
            app,
            c,
            Method::PUT,
            "/api/me/secrets/telegram_bot_token",
            Some(json!({"value": TOKEN})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
    }

    /// A first config save racing the first secret save used to leave "unset" with both present.
    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_secret_and_config_end_ok(pool: PgPool) {
        let st = testutil::state(pool);
        let app = crate::app(st.clone(), "/nonexistent");
        for i in 0..8 {
            let email = format!("race{i}@x.io");
            testutil::make_user(&st, &email, testutil::PW, false).await;
            let c = testutil::login(app.clone(), &email, testutil::PW).await;
            let cfg = req(
                &app,
                &c,
                Method::PUT,
                "/api/me/channels/telegram",
                Some(json!({"enabled": true, "config": {"chat_id": "-100123"}})),
            );
            let sec = req(
                &app,
                &c,
                Method::PUT,
                "/api/me/secrets/telegram_bot_token",
                Some(json!({"value": TOKEN})),
            );
            let ((s1, _), (s2, _)) = tokio::join!(cfg, sec);
            assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK));
            assert_eq!(status_of(&app, &c).await["status"], "ok", "round {i}");
        }
    }

    /// DELETE and PUT of the same secret must not deadlock and must leave a consistent status.
    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_secret_delete_and_store_are_consistent(pool: PgPool) {
        let st = testutil::state(pool);
        let app = crate::app(st.clone(), "/nonexistent");
        testutil::make_user(&st, "del@x.io", testutil::PW, false).await;
        let c = testutil::login(app.clone(), "del@x.io", testutil::PW).await;
        telegram_ready(&app, &c).await;
        for i in 0..15 {
            let del = req(
                &app,
                &c,
                Method::DELETE,
                "/api/me/secrets/telegram_bot_token",
                None,
            );
            let put = req(
                &app,
                &c,
                Method::PUT,
                "/api/me/secrets/telegram_bot_token",
                Some(json!({"value": TOKEN})),
            );
            let ((s1, _), (s2, _)) = tokio::join!(del, put);
            assert!(s1.is_success() && s2.is_success(), "round {i}: {s1} {s2}");
            let (_, secrets) = req(&app, &c, Method::GET, "/api/me/secrets", None).await;
            let has = secrets
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["kind"] == "telegram_bot_token");
            let status = status_of(&app, &c).await["status"].clone();
            assert_eq!(
                status == "ok",
                has,
                "round {i}: secret {has}, status {status}"
            );
        }
    }

    async fn probar(app: &axum::Router, c: &str) -> (StatusCode, Value) {
        req(app, c, Method::POST, "/api/me/channels/telegram/test", None).await
    }

    async fn status_of(app: &axum::Router, c: &str) -> Value {
        req(app, c, Method::GET, "/api/me/channels/telegram", None)
            .await
            .1
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn telegram_send_ok(pool: PgPool) {
        let (mut st, _, a, _, _) = setup(pool).await;
        let (base, seen) = stub(200, r#"{"ok":true}"#).await;
        st.telegram_api = base;
        let app = crate::app(st.clone(), "/nonexistent");
        sqlx::query!("UPDATE app_user SET language = 'es' WHERE id = $1", a)
            .execute(&st.pool)
            .await
            .unwrap();
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        telegram_ready(&app, &c).await;
        let (s, b) = probar(&app, &c).await;
        assert_eq!((s, &b["ok"]), (StatusCode::OK, &json!(true)), "{b}");
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, format!("/bot{TOKEN}/sendMessage"));
        assert_eq!(
            seen[0].1["text"],
            "<b>✅ CoinCraft confirma: prueba</b>\nTelegram está conectado"
        );
        assert_eq!(seen[0].1["chat_id"], "-100123");
        assert_eq!(seen[0].1["parse_mode"], "HTML");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn probe_reply_carries_code(pool: PgPool) {
        let (mut st, _, a, _, _) = setup(pool).await;
        st.telegram_api = stub(401, "{}").await.0;
        let app = crate::app(st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        telegram_ready(&app, &c).await;
        let (_, b) = probar(&app, &c).await;
        assert_eq!(b["ok"], false);
        assert_eq!(b["code"], "telegram_token_rejected");
        assert_eq!(status_of(&app, &c).await["status"], "ok");
        let mut tx = crate::db::as_user(&st.pool, a).await.unwrap();
        let n = sqlx::query_scalar!("SELECT count(*) FROM notification")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, Some(0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn telegram_status_mapping(pool: PgPool) {
        let mut st = testutil::state(pool);
        let out = crate::notify::Outgoing {
            text: "x".into(),
            url: None,
            kind: crate::notify::Kind::Test,
            lang: "en".into(),
            page: None,
        };
        let tok = TOKEN.as_bytes();
        for (code, want) in [
            (400, SendError::Permanent("telegram_chat_invalid")),
            (500, SendError::Transient("telegram_unavailable")),
            (403, SendError::Rejected("telegram_token_rejected")),
            (404, SendError::Rejected("telegram_token_rejected")),
            (409, SendError::Permanent("telegram_webhook_set")),
        ] {
            st.telegram_api = stub(code, "{}").await.0;
            assert_eq!(telegram::send(&st, tok, "1", &out).await, Err(want));
        }
        // Closed port: bind, take the address, drop the listener.
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        st.telegram_api = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        assert_eq!(
            telegram::send(&st, tok, "1", &out).await,
            Err(SendError::Transient("telegram_unavailable"))
        );
        assert_eq!(Channel::parse("telegram"), Some(Channel::Telegram));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn redirect_is_not_followed(pool: PgPool) {
        let mut st = testutil::state(pool);
        let (second, seen) = stub(200, "{}").await;
        let target: &'static str = Box::leak(format!("{second}/x").into_boxed_str());
        let redirect = axum::Router::new()
            .fallback(move || async move { (StatusCode::FOUND, [("location", target)]) });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        st.telegram_api = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, redirect).await.unwrap() });
        let out = crate::notify::Outgoing {
            text: "x".into(),
            url: None,
            kind: crate::notify::Kind::Test,
            lang: "en".into(),
            page: None,
        };
        assert_eq!(
            telegram::send(&st, TOKEN.as_bytes(), "1", &out).await,
            Err(SendError::Transient("telegram_unavailable"))
        );
        assert!(seen.lock().unwrap().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn detect_counts_against_throttle(pool: PgPool) {
        let (_, app, _, ca, _) = setup(pool).await;
        for _ in 0..5 {
            assert_eq!(
                req(
                    &app,
                    &ca,
                    Method::POST,
                    "/api/me/channels/telegram/detect",
                    None
                )
                .await
                .0,
                StatusCode::BAD_REQUEST
            );
        }
        let (s, b) = req(
            &app,
            &ca,
            Method::POST,
            "/api/me/channels/telegram/detect",
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, Some("too_many_attempts"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn detect_picks_latest_private_chat(pool: PgPool) {
        let (mut st, _, _, _, _) = setup(pool).await;
        let upd = |id: i64, ty: &str, name: &str| json!({"update_id": id, "message": {"chat": {"id": id, "type": ty, "first_name": name}}});
        let body: &'static str = Box::leak(
            json!({"ok": true, "result": [upd(1, "group", "G"), upd(2, "private", "Ana"), upd(3, "private", "Pat")]})
                .to_string()
                .into_boxed_str(),
        );
        let only_group: &'static str = Box::leak(
            json!({"ok": true, "result": [upd(1, "group", "G")]})
                .to_string()
                .into_boxed_str(),
        );
        let detect = |app: axum::Router, c: String| async move {
            req(
                &app,
                &c,
                Method::POST,
                "/api/me/channels/telegram/detect",
                None,
            )
            .await
        };
        st.telegram_api = stub(200, body).await.0;
        let app = crate::app(st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let (s, b) = detect(app.clone(), c.clone()).await;
        assert_eq!(
            (s, b["first_name"].as_str()),
            (StatusCode::BAD_REQUEST, None)
        );
        assert_eq!(b["code"], "telegram_token_unset");
        req(
            &app,
            &c,
            Method::PUT,
            "/api/me/secrets/telegram_bot_token",
            Some(json!({"value": TOKEN})),
        )
        .await;
        let (s, b) = detect(app, c.clone()).await;
        assert_eq!(
            (s, b["first_name"].as_str(), b["chat_id"].as_str()),
            (StatusCode::OK, Some("Pat"), Some("3"))
        );
        st.telegram_api = stub(200, only_group).await.0;
        let app = crate::app(st.clone(), "/nonexistent");
        let (s, b) = detect(app, c).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("chat_not_found"))
        );
    }

    #[test]
    fn mail_setting_forms() {
        for (input, want) in [
            ("a@x.io", "a@x.io"),
            ("  A@X.io ", "a@x.io"),
            ("Ana Doe <A@x.io>", "Ana Doe <a@x.io>"),
            ("<a@x.io>", "a@x.io"),
        ] {
            assert_eq!(mail_setting(input).unwrap(), want, "{input:?}");
        }
        for bad in [
            "",
            "   ",
            "nope",
            "Ana <>",
            "Ana <nope>",
            "Ana <a@x.io",
            "a@x.io\n",
            "a@x.io\r\nBcc: z@x.io",
            "Ana\nDoe <a@x.io>",
            "Ana <a@x.io>\r",
        ] {
            assert_eq!(
                mail_setting(bad),
                Err(AppError::Validation("invalid_email")),
                "{bad:?}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn channel_put_validation(pool: PgPool) {
        let (_, app, _, c, _) = setup(pool).await;
        let email = |k: &str, v: Value| {
            let mut cfg = json!({"host": "smtp.example.com", "port": 587, "username": "u", "from": "a@x.io", "to": "b@x.io"});
            cfg[k] = v;
            cfg
        };
        let cases = [
            ("email", email("host", json!("bad host!")), "invalid_host"),
            ("email", email("port", json!(0)), "invalid_port"),
            ("email", email("port", json!(70000)), "invalid_port"),
            ("email", email("username", json!("")), "invalid_username"),
            (
                "email",
                email("username", json!("a\nb")),
                "invalid_username",
            ),
            ("email", email("to", json!("nope")), "invalid_email"),
            (
                "email",
                email("from", json!("a@x.io\r\nBcc: z@x.io")),
                "invalid_email",
            ),
            ("email", email("extra", json!(1)), "bad_request"),
            ("telegram", json!({"chat_id": "abc"}), "invalid_chat_id"),
            (
                "telegram",
                json!({"chat_id": "123456789012345678901"}),
                "invalid_chat_id",
            ),
            ("push", json!({"x": 1}), "bad_request"),
        ];
        for (kind, config, code) in cases {
            let (s, b) = req(
                &app,
                &c,
                Method::PUT,
                &format!("/api/me/channels/{kind}"),
                Some(json!({"enabled": true, "config": config})),
            )
            .await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{config}"
            );
        }
        let (s, _) = req(
            &app,
            &c,
            Method::PUT,
            "/api/me/channels/sms",
            Some(json!({"enabled": true, "config": {}})),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, _) = req(&app, &c, Method::GET, "/api/me/channels/sms", None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn channel_roundtrip_no_secret(pool: PgPool) {
        let (st, app, a, c, _) = setup(pool).await;
        let cfg = json!({"host": "smtp.example.com", "port": 587, "username": "u", "from": "a@x.io", "to": "b@x.io"});
        let get = || req(&app, &c, Method::GET, "/api/me/channels/email", None);
        let (_, b) = get().await;
        assert_eq!(
            (b["status"].as_str(), b["enabled"].as_bool()),
            (Some("unset"), Some(true))
        );
        let (s, b) = req(
            &app,
            &c,
            Method::PUT,
            "/api/me/channels/email",
            Some(json!({"enabled": true, "config": cfg})),
        )
        .await;
        assert_eq!((s, b["status"].as_str()), (StatusCode::OK, Some("unset")));
        req(
            &app,
            &c,
            Method::PUT,
            "/api/me/secrets/smtp_password",
            Some(json!({"value": "plaintext-canary-7f3a9c"})),
        )
        .await;
        let (_, b) = get().await;
        assert_eq!(b["status"], "ok");
        assert!(b["secret_updated"].is_string());
        assert_eq!(b["config"]["host"], "smtp.example.com");
        assert!(!b.to_string().contains("plaintext-canary-7f3a9c"));
        req(
            &app,
            &c,
            Method::DELETE,
            "/api/me/secrets/smtp_password",
            None,
        )
        .await;
        let (_, b) = get().await;
        assert_eq!(b["status"], "unset");
        assert!(b["secret_updated"].is_null());
        let mut tx = crate::db::as_user(&st.pool, a).await.unwrap();
        let stored =
            sqlx::query_scalar!("SELECT status FROM notification_channel WHERE kind = 'email'")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(stored, "unset");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn probe_throttle_5_per_min(pool: PgPool) {
        let (_, app, _, ca, cb) = setup(pool).await;
        for _ in 0..5 {
            assert_eq!(probar(&app, &ca).await.0, StatusCode::OK);
        }
        let (s, b) = probar(&app, &ca).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, Some("too_many_attempts"))
        );
        assert_eq!(probar(&app, &cb).await.0, StatusCode::OK);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn secret_replace_resets_failing(pool: PgPool) {
        let (st, app, a, c, _) = setup(pool).await;
        telegram_ready(&app, &c).await;
        let mut tx = crate::db::as_user(&st.pool, a).await.unwrap();
        sqlx::query!("UPDATE notification_channel SET status = 'failing', last_error_code = 'telegram_unavailable'")
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let b = status_of(&app, &c).await;
        assert_eq!(
            (b["status"].as_str(), b["last_error_code"].as_str()),
            (Some("failing"), Some("telegram_unavailable"))
        );
        req(
            &app,
            &c,
            Method::PUT,
            "/api/me/secrets/telegram_bot_token",
            Some(json!({"value": TOKEN})),
        )
        .await;
        let b = status_of(&app, &c).await;
        assert_eq!(
            (b["status"].as_str(), b["last_error_code"].is_null()),
            (Some("ok"), true)
        );
        // reactivate also clears it
        let mut tx = crate::db::as_user(&st.pool, a).await.unwrap();
        sqlx::query!("UPDATE notification_channel SET status = 'failing', last_error_code = 'x'")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (s, b) = req(
            &app,
            &c,
            Method::POST,
            "/api/me/channels/telegram/reactivate",
            None,
        )
        .await;
        assert_eq!(
            (s, b["status"].as_str(), b["last_error_code"].is_null()),
            (StatusCode::OK, Some("ok"), true)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn token_shape_validated(pool: PgPool) {
        let (_, app, _, c, _) = setup(pool).await;
        let (s, b) = req(
            &app,
            &c,
            Method::PUT,
            "/api/me/secrets/telegram_bot_token",
            Some(json!({"value": "12:abc/../x?y"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_value"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn channel_authz(pool: PgPool) {
        let (_, app, _, ca, cb) = setup(pool).await;
        telegram_ready(&app, &ca).await;
        let t = testutil::token(app.clone(), &ca, &["entries:write"]).await;
        for (m, p) in [
            (Method::GET, "/api/me/channels/telegram"),
            (Method::POST, "/api/me/channels/telegram/test"),
            (Method::POST, "/api/me/channels/telegram/detect"),
        ] {
            let (s, _) =
                testutil::call_as(app.clone(), m, p, &testutil::Auth::Bearer(t.clone()), None)
                    .await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{p}");
        }
        let b = status_of(&app, &cb).await;
        assert_eq!(
            (
                b["status"].as_str(),
                b["config"].clone(),
                b["secret_updated"].is_null()
            ),
            (Some("unset"), json!({}), true)
        );
    }

    fn sub(endpoint: &str, label: &str) -> Value {
        let k = p256::SecretKey::from_slice(&[7u8; 32]).unwrap();
        json!({
            "endpoint": endpoint, "label": label,
            "p256dh": base64::Engine::encode(
                &base64::engine::general_purpose::URL_SAFE_NO_PAD, k.public_key().to_sec1_bytes()),
            "auth": base64::Engine::encode(
                &base64::engine::general_purpose::URL_SAFE_NO_PAD, [1u8; 16]),
        })
    }

    async fn subscribe(app: &axum::Router, c: &str, b: Value) -> (StatusCode, Value) {
        req(app, c, Method::POST, "/api/me/push-subscriptions", Some(b)).await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn push_endpoint_rules(pool: PgPool) {
        let (_, app, _, ca, _) = setup(pool).await;
        for e in [
            "https://10.0.0.1/x",
            "https://127.0.0.1/x",
            "http://push.example/x",
        ] {
            let (s, b) = subscribe(&app, &ca, sub(e, "d")).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_endpoint")),
                "{e}"
            );
        }
        let mut bad = sub("https://push.example/x", "d");
        bad["p256dh"] = json!("AAAA");
        let (s, b) = subscribe(&app, &ca, bad).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_key"))
        );
        let (s, b) = subscribe(&app, &ca, sub("https://push.example/x", "")).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_label"))
        );
        let (s, b) = subscribe(&app, &ca, sub("https://push.example/x", "Phone")).await;
        assert_eq!(
            (s, b["label"].as_str()),
            (StatusCode::CREATED, Some("Phone"))
        );
        let (s, _) = subscribe(&app, &ca, sub("https://push.example/x", "Phone 2")).await;
        assert_eq!(s, StatusCode::OK, "same endpoint updates");
        let ch = req(&app, &ca, Method::GET, "/api/me/channels/push", None)
            .await
            .1;
        assert_eq!(
            (
                ch["status"].as_str(),
                ch["devices"].as_array().map(Vec::len)
            ),
            (Some("ok"), Some(1))
        );
        assert_eq!(ch["devices"][0]["label"], "Phone 2");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn push_endpoint_in_use_409(pool: PgPool) {
        let (_, app, _, ca, cb) = setup(pool).await;
        let e = "https://push.example/shared-laptop";
        assert_eq!(
            subscribe(&app, &ca, sub(e, "A")).await.0,
            StatusCode::CREATED
        );
        let (s, b) = subscribe(&app, &cb, sub(e, "B")).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("push_endpoint_in_use"))
        );
        let a = req(&app, &ca, Method::GET, "/api/me/channels/push", None)
            .await
            .1;
        assert_eq!(a["devices"][0]["label"], "A");
        let b = req(&app, &cb, Method::GET, "/api/me/channels/push", None)
            .await
            .1;
        assert_eq!(b["devices"], json!([]));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn subscription_authz(pool: PgPool) {
        let (_, app, _, ca, cb) = setup(pool).await;
        let (_, d) = subscribe(&app, &ca, sub("https://push.example/a", "A")).await;
        let uri = format!("/api/me/push-subscriptions/{}", d["id"].as_str().unwrap());
        let (s, _) = req(&app, &cb, Method::DELETE, &uri, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let t = testutil::token(app.clone(), &ca, &["entries:write"]).await;
        let bearer = testutil::Auth::Bearer(t);
        for (m, p) in [
            (Method::GET, "/api/push/key".to_string()),
            (Method::DELETE, uri.clone()),
        ] {
            let (s, _) = testutil::call_as(app.clone(), m, &p, &bearer, None).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{p}");
        }
        let (s, _) = req(&app, &ca, Method::DELETE, &uri, None).await;
        assert_eq!(s, StatusCode::OK);
        let ch = req(&app, &ca, Method::GET, "/api/me/channels/push", None)
            .await
            .1;
        assert_eq!(
            (ch["status"].as_str(), ch["devices"].clone()),
            (Some("unset"), json!([]))
        );
    }
}
