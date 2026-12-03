//! Sealed credential storage (envelope encryption via `vault`) and its write-only HTTP API.
use crate::routes::{OkOut, ok};
use crate::{
    AppState,
    error::{ApiJson, ApiPath, AppError},
    session::{AdminUser, AuthUser, SessionUser},
    state::fmt_local,
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Kinds a user may set through the API; `totp_*` and instance kinds are never exposed here.
pub const USER_KINDS: [&str; 4] = [
    "imap_password",
    "smtp_password",
    "telegram_bot_token",
    "import_token",
];
const MAX_SECRET: usize = 4096;

#[derive(Deserialize, ToSchema)]
pub struct ValueReq {
    value: String,
}

fn user_kind(k: &str) -> Result<&'static str, AppError> {
    USER_KINDS
        .into_iter()
        .find(|x| *x == k)
        .ok_or(AppError::NotFound)
}

/// The notification channel a secret kind belongs to.
fn channel_of(kind: &str) -> Option<&'static str> {
    match kind {
        "smtp_password" => Some("email"),
        "telegram_bot_token" => Some("telegram"),
        _ => None,
    }
}

/// `^[0-9]{1,20}:[A-Za-z0-9_-]{20,100}$`; also keeps the token safe to put in a URL path.
fn telegram_token_ok(v: &str) -> bool {
    v.split_once(':').is_some_and(|(id, secret)| {
        (1..=20).contains(&id.len())
            && id.bytes().all(|b| b.is_ascii_digit())
            && (20..=100).contains(&secret.len())
            && secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

/// When a secret was set; the value itself never leaves.
#[derive(Serialize, ToSchema)]
pub struct SecretOut {
    kind: String,
    updated: String,
}

/// Serialises secret and channel-config saves of one (owner, kind): the row is created if missing,
/// then locked until commit, so whoever goes second sees the other's committed write when it
/// recomputes the status. Needs a `db::as_user` transaction.
pub(crate) async fn lock_channel(tx: &mut sqlx::PgConnection, kind: &str) -> Result<(), AppError> {
    sqlx::query!(
        "INSERT INTO notification_channel (owner_id, kind, enabled, config, status)
         VALUES (pw_uid(), $1, true, '{}', 'unset') ON CONFLICT (owner_id, kind) DO NOTHING",
        kind
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "SELECT 1 AS \"one!\" FROM notification_channel WHERE kind = $1 FOR UPDATE",
        kind
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok(())
}

/// Stores the value and answers `{kind, updated}`; the value itself never leaves.
async fn store(
    st: &AppState,
    u: &AuthUser,
    owner: Option<Uuid>,
    kind: &str,
    value: String,
) -> Result<Json<SecretOut>, AppError> {
    let value = Zeroizing::new(value);
    if value.is_empty() || value.len() > MAX_SECRET {
        return Err(AppError::Validation("invalid_value"));
    }
    // fx_token is sent as a header value: refuse at save time what could never be sent.
    if kind == "fx_token" && reqwest::header::HeaderValue::from_bytes(value.as_bytes()).is_err() {
        return Err(AppError::Validation("invalid_value"));
    }
    if kind == "telegram_bot_token" && !telegram_token_ok(&value) {
        return Err(AppError::Validation("invalid_value"));
    }
    let mut tx = match owner {
        Some(o) => crate::db::as_user(&st.pool, o).await?,
        None => st.pool.begin().await?,
    };
    if let (Some(ch), Some(_)) = (channel_of(kind), owner) {
        lock_channel(&mut tx, ch).await?;
    }
    put_in(&mut tx, &st.keys, owner, kind, value.as_bytes()).await?;
    if let Some(ch) = channel_of(kind) {
        // A new secret deserves a new try; `config <> '{}'` = the channel was saved complete.
        sqlx::query!(
            "UPDATE notification_channel SET status = 'ok', last_error_code = NULL, updated_at = now()
             WHERE kind = $1 AND status <> 'ok' AND config <> '{}'::jsonb",
            ch
        )
        .execute(&mut *tx)
        .await?;
    }
    if kind == "fx_token" {
        // A new token deserves a new try; same transaction as the write.
        crate::fx::unpause(&mut tx).await?;
    }
    tx.commit().await?;
    let updated = fmt_local(OffsetDateTime::now_utc(), &u.timezone);
    Ok(Json(SecretOut {
        kind: kind.into(),
        updated,
    }))
}

#[utoipa::path(get, path = "/me/secrets", responses((status = 200, body = Vec<SecretOut>)))]
pub async fn list(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<SecretOut>>, AppError> {
    let rows = sqlx::query!(
        "SELECT kind, updated_at FROM secret WHERE owner_id = $1 AND kind = ANY($2) ORDER BY kind",
        u.id,
        &USER_KINDS.map(String::from)[..]
    )
    .fetch_all(&st.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| SecretOut {
                kind: r.kind,
                updated: fmt_local(r.updated_at, &u.timezone),
            })
            .collect(),
    ))
}

#[utoipa::path(put, path = "/me/secrets/{kind}", params(("kind" = String, Path)), request_body = ValueReq, responses((status = 200, body = SecretOut)))]
pub async fn put_one(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(kind): ApiPath<String>,
    ApiJson(r): ApiJson<ValueReq>,
) -> Result<Json<SecretOut>, AppError> {
    let kind = user_kind(&kind)?;
    store(&st, &u, Some(u.id), kind, r.value).await
}

#[utoipa::path(delete, path = "/me/secrets/{kind}", params(("kind" = String, Path)), responses((status = 200, body = OkOut)))]
pub async fn delete_one(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(kind): ApiPath<String>,
) -> Result<Json<OkOut>, AppError> {
    delete(&st, Some(u.id), user_kind(&kind)?).await?;
    Ok(ok())
}

#[derive(Serialize, ToSchema)]
pub struct AdminSettings {
    fx_token: SecretState,
}

#[derive(Serialize, ToSchema)]
pub struct SecretState {
    set: bool,
    updated: Option<String>,
}

#[utoipa::path(get, path = "/admin/settings", responses((status = 200, body = AdminSettings)))]
pub async fn settings(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
) -> Result<Json<AdminSettings>, AppError> {
    let r = sqlx::query_scalar!(
        "SELECT updated_at FROM secret WHERE owner_id IS NULL AND kind = 'fx_token'"
    )
    .fetch_optional(&st.pool)
    .await?;
    Ok(Json(AdminSettings {
        fx_token: SecretState {
            set: r.is_some(),
            updated: r.map(|d| fmt_local(d, &a.timezone)),
        },
    }))
}

#[utoipa::path(put, path = "/admin/settings/fx_token", request_body = ValueReq, responses((status = 200, body = SecretOut)))]
pub async fn put_fx(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ApiJson(r): ApiJson<ValueReq>,
) -> Result<Json<SecretOut>, AppError> {
    store(&st, &a, None, "fx_token", r.value).await
}

#[utoipa::path(delete, path = "/admin/settings/fx_token", responses((status = 200, body = OkOut)))]
pub async fn delete_fx(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = st.pool.begin().await?;
    sqlx::query!("DELETE FROM secret WHERE owner_id IS NULL AND kind = 'fx_token'")
        .execute(&mut *tx)
        .await?;
    crate::fx::unpause(&mut tx).await?;
    tx.commit().await?;
    Ok(ok())
}

fn owner_label(owner: Option<Uuid>) -> String {
    owner.map_or_else(|| "instance".into(), |u| u.to_string())
}

/// Replaces any existing secret of this owner+kind (new id, new DEK).
pub async fn put(
    st: &AppState,
    owner: Option<Uuid>,
    kind: &str,
    value: &[u8],
) -> Result<(), AppError> {
    let mut tx = st.pool.begin().await?;
    put_in(&mut tx, &st.keys, owner, kind, value).await?;
    tx.commit().await?;
    Ok(())
}

/// `put` inside the caller's transaction, so it can commit together with other writes.
pub async fn put_in(
    conn: &mut sqlx::PgConnection,
    keys: &vault::KeyRing,
    owner: Option<Uuid>,
    kind: &str,
    value: &[u8],
) -> Result<(), AppError> {
    let id = Uuid::new_v4();
    let s = keys.seal(value, &owner_label(owner), kind, &id.to_string())?;
    sqlx::query!(
        "DELETE FROM secret WHERE owner_id IS NOT DISTINCT FROM $1 AND kind = $2",
        owner,
        kind
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO secret (id, owner_id, kind, ciphertext, nonce, wrapped_dek, dek_nonce, key_version) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        id,
        owner,
        kind,
        s.ciphertext,
        s.nonce,
        s.wrapped_dek,
        s.dek_nonce,
        s.key_version
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub async fn get(
    st: &AppState,
    owner: Option<Uuid>,
    kind: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
    get_in(&st.pool, &st.keys, owner, kind).await
}

pub(crate) async fn get_in(
    conn: impl sqlx::PgExecutor<'_>,
    keys: &vault::KeyRing,
    owner: Option<Uuid>,
    kind: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, AppError> {
    let Some(r) = sqlx::query!(
        "SELECT id, owner_id, ciphertext, nonce, wrapped_dek, dek_nonce, key_version FROM secret WHERE owner_id IS NOT DISTINCT FROM $1 AND kind = $2",
        owner,
        kind
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };
    let s = vault::Sealed {
        ciphertext: r.ciphertext,
        nonce: r.nonce,
        wrapped_dek: r.wrapped_dek,
        dek_nonce: r.dek_nonce,
        key_version: r.key_version,
    };
    // AAD uses the row's owner column, so a row moved to another user fails to open.
    Ok(Some(keys.open(
        &s,
        &owner_label(r.owner_id),
        kind,
        &r.id.to_string(),
    )?))
}

pub async fn delete(st: &AppState, owner: Option<Uuid>, kind: &str) -> Result<bool, AppError> {
    let mut tx = match owner {
        Some(o) => crate::db::as_user(&st.pool, o).await?,
        None => st.pool.begin().await?,
    };
    // Same lock order as `store`: channel row first, then the secret.
    if let (Some(ch), Some(_)) = (channel_of(kind), owner) {
        lock_channel(&mut tx, ch).await?;
    }
    let gone = sqlx::query!(
        "DELETE FROM secret WHERE owner_id IS NOT DISTINCT FROM $1 AND kind = $2",
        owner,
        kind
    )
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    if let (Some(ch), Some(_)) = (channel_of(kind), owner) {
        // Without its secret the channel cannot send: stop fan-out to it.
        sqlx::query!(
            "UPDATE notification_channel SET status = 'unset', updated_at = now() WHERE kind = $1",
            ch
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(gone)
}

/// Re-wraps every DEK not on the current KEK version; ciphertext untouched.
/// Each row is updated on its own, so a crash mid-run is safe to re-run.
pub async fn rotate_all(st: &AppState) -> Result<u64, AppError> {
    let rows = sqlx::query!(
        "SELECT id, owner_id, kind, ciphertext, nonce, wrapped_dek, dek_nonce, key_version FROM secret WHERE key_version <> $1",
        st.keys.current_version()
    )
    .fetch_all(&st.pool)
    .await?;
    let mut n = 0;
    for r in rows {
        let s = vault::Sealed {
            ciphertext: r.ciphertext,
            nonce: r.nonce,
            wrapped_dek: r.wrapped_dek,
            dek_nonce: r.dek_nonce,
            key_version: r.key_version,
        };
        let failed = || tracing::error!(secret_id = %r.id, "rotate: cannot re-wrap secret");
        let w = st
            .keys
            .rewrap(&s, &owner_label(r.owner_id), &r.kind, &r.id.to_string())
            .inspect_err(|_| failed())?;
        n += sqlx::query!(
            "UPDATE secret SET wrapped_dek = $2, dek_nonce = $3, key_version = $4 WHERE id = $1",
            r.id,
            w.wrapped_dek,
            w.dek_nonce,
            w.key_version
        )
        .execute(&st.pool)
        .await
        .inspect_err(|_| failed())?
        .rows_affected();
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use axum::http::{Method, StatusCode};
    use serde_json::json;
    use sqlx::PgPool;

    fn app(st: &crate::AppState) -> axum::Router {
        crate::app(st.clone(), "/nonexistent")
    }
    const PLAIN: &str = "plaintext-canary-7f3a9c";

    async fn put_kind(
        st: &crate::AppState,
        c: &str,
        kind: &str,
        v: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let (s, _, b) = call(
            app(st),
            Method::PUT,
            &format!("/api/me/secrets/{kind}"),
            Some(c),
            Some(json!({"value": v})),
        )
        .await;
        (s, b)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn write_only_api(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let (s, b) = put_kind(&st, &c, "imap_password", json!(PLAIN)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["kind"], "imap_password");
        assert!(b["updated"].as_str().unwrap().contains('/'));
        assert!(!b.to_string().contains(PLAIN));
        let (s, _, list) = call(app(&st), Method::GET, "/api/me/secrets", Some(&c), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(list[0]["kind"], "imap_password");
        assert!(!list.to_string().contains(PLAIN));
        assert_eq!(
            put_kind(&st, &c, "totp_seed", json!("x")).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            put_kind(&st, &c, "fx_token", json!("x")).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            put_kind(&st, &c, "imap_password", json!("")).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            put_kind(&st, &c, "imap_password", json!("x".repeat(4097)))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(
                app(&st),
                Method::DELETE,
                "/api/me/secrets/imap_password",
                Some(&c),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me/secrets", Some(&c), None)
                .await
                .2,
            json!([])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn users_cannot_see_each_others_or_instance_secrets(pool: PgPool) {
        let st = state(pool);
        let ua = make_user(&st, "a@x.io", PW, false).await;
        make_user(&st, "b@x.io", PW, false).await;
        let a = login(app(&st), "a@x.io", PW).await;
        let b = login(app(&st), "b@x.io", PW).await;
        call(
            app(&st),
            Method::PUT,
            "/api/me/secrets/import_token",
            Some(&a),
            Some(json!({"value": PLAIN})),
        )
        .await;
        assert_eq!(
            call(app(&st), Method::GET, "/api/me/secrets", Some(&b), None)
                .await
                .2,
            json!([])
        );
        // B deleting "its" import_token must not touch A's.
        call(
            app(&st),
            Method::DELETE,
            "/api/me/secrets/import_token",
            Some(&b),
            None,
        )
        .await;
        assert!(get(&st, Some(ua), "import_token").await.unwrap().is_some());
        for (m, uri) in [
            (Method::GET, "/api/admin/settings"),
            (Method::PUT, "/api/admin/settings/fx_token"),
            (Method::DELETE, "/api/admin/settings/fx_token"),
        ] {
            let body = (m == Method::PUT).then(|| json!({"value": "x"}));
            assert_eq!(
                call(app(&st), m, uri, Some(&b), body).await.0,
                StatusCode::FORBIDDEN,
                "{uri}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_fx_token(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "root@x.io", PW, true).await;
        let c = login(app(&st), "root@x.io", PW).await;
        let (_, _, s) = call(app(&st), Method::GET, "/api/admin/settings", Some(&c), None).await;
        assert_eq!(s, json!({"fx_token": {"set": false, "updated": null}}));
        let (st_code, _, b) = call(
            app(&st),
            Method::PUT,
            "/api/admin/settings/fx_token",
            Some(&c),
            Some(json!({"value": PLAIN})),
        )
        .await;
        assert_eq!(st_code, StatusCode::OK);
        assert_eq!(b["kind"], "fx_token");
        let (_, _, s) = call(app(&st), Method::GET, "/api/admin/settings", Some(&c), None).await;
        assert_eq!(s["fx_token"]["set"], true);
        assert!(!s.to_string().contains(PLAIN));
        assert_eq!(
            &*get(&st, None, "fx_token").await.unwrap().unwrap(),
            PLAIN.as_bytes()
        );
        assert_eq!(
            call(
                app(&st),
                Method::PUT,
                "/api/admin/settings/fx_token",
                Some(&c),
                Some(json!({"value": ""}))
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        // Not sendable as a header value: refused at save time, the stored token stays.
        let (code, _, b) = call(
            app(&st),
            Method::PUT,
            "/api/admin/settings/fx_token",
            Some(&c),
            Some(json!({"value": "a\r\nb"})),
        )
        .await;
        assert_eq!(
            (code, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_value"))
        );
        assert_eq!(
            &*get(&st, None, "fx_token").await.unwrap().unwrap(),
            PLAIN.as_bytes()
        );
        assert_eq!(
            call(
                app(&st),
                Method::DELETE,
                "/api/admin/settings/fx_token",
                Some(&c),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        assert!(get(&st, None, "fx_token").await.unwrap().is_none());
    }

    /// Gate: plaintext never reaches the DB. Test-only dynamic SQL over catalog table names.
    #[sqlx::test(migrations = "../../migrations")]
    async fn db_dump_has_no_plaintext(pool: PgPool) {
        // The dump reads as the superuser: the app role can't (and RLS would hide rows).
        let st = state(pool.clone());
        make_user(&st, "a@x.io", PW, true).await;
        let c = login(app(&st), "a@x.io", PW).await;
        for k in USER_KINDS {
            // The Telegram token has a fixed shape; PLAIN stays inside it.
            let v = if k == "telegram_bot_token" {
                format!("123456:{PLAIN}")
            } else {
                PLAIN.into()
            };
            let (s, _, _) = call(
                app(&st),
                Method::PUT,
                &format!("/api/me/secrets/{k}"),
                Some(&c),
                Some(json!({"value": v})),
            )
            .await;
            assert_eq!(s, StatusCode::OK);
        }
        let (s, _, _) = call(
            app(&st),
            Method::PUT,
            "/api/admin/settings/fx_token",
            Some(&c),
            Some(json!({"value": PLAIN})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let hex_plain: String = PLAIN.bytes().map(|b| format!("{b:02x}")).collect(); // bytea renders as \x<hex>
        let tables: Vec<String> =
            sqlx::query_scalar("SELECT tablename::text FROM pg_tables WHERE schemaname = 'public'")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(tables.iter().any(|t| t == "secret"));
        for t in tables {
            let dump: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT string_agg(row_to_json(x)::text, '') FROM \"{t}\" x"
            )))
            .fetch_one(&pool)
            .await
            .unwrap();
            let dump = dump.unwrap_or_default();
            assert!(
                !dump.contains(PLAIN) && !dump.contains(PW),
                "plaintext found in {t}"
            );
            assert!(!dump.contains(&hex_plain), "plaintext bytes found in {t}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn put_get_replace_delete(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        put(&st, Some(u), "imap_password", b"one").await.unwrap();
        put(&st, Some(u), "imap_password", b"two").await.unwrap();
        assert_eq!(
            &*get(&st, Some(u), "imap_password").await.unwrap().unwrap(),
            b"two"
        );
        assert!(delete(&st, Some(u), "imap_password").await.unwrap());
        assert!(get(&st, Some(u), "imap_password").await.unwrap().is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn row_moved_to_other_user_does_not_decrypt(pool: PgPool) {
        let st = state(pool);
        let a = make_user(&st, "a@x.io", PW, false).await;
        let b = make_user(&st, "b@x.io", PW, false).await;
        put(&st, Some(a), "imap_password", b"secret-a")
            .await
            .unwrap();
        sqlx::query!("UPDATE secret SET owner_id = $1", b)
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            get(&st, Some(b), "imap_password").await.unwrap_err(),
            AppError::Internal
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rotate_rewraps_to_new_version(pool: PgPool) {
        let mut st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        put(&st, Some(u), "imap_password", b"keep-me")
            .await
            .unwrap();
        put(&st, None, "fx_token", b"fx").await.unwrap();
        st.keys = std::sync::Arc::new(
            vault::KeyRing::parse(
                "1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\n2:AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .unwrap(),
        );
        assert_eq!(rotate_all(&st).await.unwrap(), 2);
        let versions: Vec<i32> = sqlx::query_scalar!("SELECT key_version FROM secret")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        assert_eq!(versions, vec![2, 2]);
        st.keys = std::sync::Arc::new(
            vault::KeyRing::parse("2:AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=").unwrap(),
        );
        assert_eq!(
            &*get(&st, Some(u), "imap_password").await.unwrap().unwrap(),
            b"keep-me"
        );
        assert_eq!(&*get(&st, None, "fx_token").await.unwrap().unwrap(), b"fx");
    }
}
