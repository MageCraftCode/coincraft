//! Optional TOTP with 10 single-use recovery codes (hash only). The seed is sealed via `secrets`
//! and held in `Zeroizing` buffers here; totp-rs keeps its own copies it cannot zeroize.
use crate::routes::{OkOut, ok};
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    error::{ApiJson, AppError},
    routes::auth::verify_current,
    secrets,
    session::SessionUser,
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Shown once, to put in the authenticator app.
#[derive(Serialize, ToSchema)]
pub struct TotpSetup {
    otpauth_url: String,
    secret: String,
}

#[utoipa::path(post, path = "/me/totp/setup", responses((status = 200, body = TotpSetup)))]
pub async fn setup(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<TotpSetup>, AppError> {
    let mut tx = st.pool.begin().await?;
    let has_password = sqlx::query_scalar!(
        r#"SELECT (password_hash IS NOT NULL) AS "local!" FROM app_user WHERE id = $1 FOR UPDATE"#,
        u.id,
    )
    .fetch_one(&mut *tx)
    .await?;
    // Provider confirmation reloads forced setup in a new document.
    let pending = if has_password {
        None
    } else {
        secrets::get_in(&mut *tx, &st.keys, Some(u.id), "totp_pending").await?
    };
    let secret = match pending {
        Some(secret) => secret,
        None => {
            let secret = Zeroizing::new(auth::new_totp_secret()?.to_vec());
            secrets::put_in(&mut tx, &st.keys, Some(u.id), "totp_pending", &secret).await?;
            secret
        }
    };
    tx.commit().await?;
    let url = Zeroizing::new(auth::totp_url(&secret, &u.email)?);
    let b32 = Zeroizing::new(
        totp_rs::Secret::Raw(secret.to_vec())
            .to_encoded()
            .to_string(),
    );
    Ok(Json(TotpSetup {
        otpauth_url: url.to_string(),
        secret: b32.to_string(),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct EnableReq {
    code: String,
    password: String,
}

/// Shown once; only their hashes are stored.
#[derive(Serialize, ToSchema)]
pub struct RecoveryCodes {
    recovery_codes: Vec<String>,
}

#[utoipa::path(post, path = "/me/totp/enable", request_body = EnableReq, responses((status = 200, body = RecoveryCodes)))]
pub async fn enable(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<EnableReq>,
) -> Result<Json<RecoveryCodes>, AppError> {
    verify_current(&st, &u, &r.password).await?;
    // Replacing a live seed needs disable first, so a stolen session cannot swap it.
    if secrets::get(&st, Some(u.id), "totp_seed").await?.is_some() {
        return Err(AppError::Conflict("totp_already_enabled"));
    }
    let pending = secrets::get(&st, Some(u.id), "totp_pending")
        .await?
        .ok_or(AppError::Validation("no_pending_setup"))?;
    let Some(step) = auth::totp_step(&pending, &u.email, &r.code) else {
        return Err(AppError::Validation("invalid_code"));
    };
    let step = i64::try_from(step).map_err(|_| AppError::Internal)?;
    let codes = auth::new_recovery_codes()?;
    // One transaction: TOTP is never on without its recovery codes.
    let mut tx = st.pool.begin().await?;
    secrets::put_in(&mut tx, &st.keys, Some(u.id), "totp_seed", &pending).await?;
    sqlx::query!(
        "DELETE FROM secret WHERE owner_id = $1 AND kind = 'totp_pending'",
        u.id
    )
    .execute(&mut *tx)
    .await?;
    // The enable code is spent: it cannot log in afterwards.
    sqlx::query!(
        "UPDATE app_user SET totp_last_step = $2 WHERE id = $1",
        u.id,
        step
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM recovery_code WHERE user_id = $1", u.id)
        .execute(&mut *tx)
        .await?;
    crate::session::forget_trusted(&mut tx, u.id).await?;
    for c in &codes {
        sqlx::query!(
            "INSERT INTO recovery_code (user_id, code_hash) VALUES ($1, $2)",
            u.id,
            auth::hash_token(&auth::normalize_recovery(c))
        )
        .execute(&mut *tx)
        .await?;
    }
    audit::record(&mut *tx, Event::new(Kind::TotpEnabled).by(u.id).ip(ip)).await?;
    tx.commit().await?;
    Ok(Json(RecoveryCodes {
        recovery_codes: codes,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct DisableReq {
    password: String,
    /// A current authenticator code or a recovery code.
    totp_code: Option<String>,
}

/// For actions that must not work on a stolen session plus the password: when 2FA is on, a valid
/// code (or recovery code) is required. Wrong codes count under a per-user key that a correct
/// password does not clear, so codes cannot be guessed at hashing speed. The code is spent on
/// `db`, so the caller's transaction rolling back gives it back.
pub async fn require_second_factor(
    st: &AppState,
    db: &mut sqlx::PgConnection,
    u: &crate::session::AuthUser,
    code: Option<&str>,
) -> Result<(), AppError> {
    require_login_factor(st, db, u.id, &u.email, code).await
}

pub(crate) async fn require_login_factor(
    st: &AppState,
    db: &mut sqlx::PgConnection,
    user: uuid::Uuid,
    email: &str,
    code: Option<&str>,
) -> Result<(), AppError> {
    second_factor(st, db, user, email, code, false).await
}

/// `strict`: 2FA must be on and only an authenticator code counts (a recovery code is refused),
/// for the action that mints new recovery codes.
async fn second_factor(
    st: &AppState,
    db: &mut sqlx::PgConnection,
    user: uuid::Uuid,
    email: &str,
    code: Option<&str>,
    strict: bool,
) -> Result<(), AppError> {
    let Some(seed) = secrets::get(st, Some(user), "totp_seed").await? else {
        return if strict {
            Err(AppError::Validation("totp_not_enabled"))
        } else {
            Ok(())
        };
    };
    let key = format!("2fa:{}", user);
    crate::throttle::check(&st.pool, &key).await?;
    let Some(code) = code else {
        return Err(AppError::TotpRequired);
    };
    if !consume_totp(&mut *db, user, &seed, email, code).await? {
        if strict || !consume_recovery(&mut *db, user, code).await? {
            crate::throttle::fail(&st.pool, &key, crate::throttle::EMAIL).await?;
            return Err(AppError::Validation("totp_invalid"));
        }
        crate::session::forget_trusted(db, user).await?;
    }
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub struct RegenReq {
    password: String,
    /// A current authenticator code; a recovery code does not work here.
    totp_code: Option<String>,
}

/// New set of 10 recovery codes; the old ones, used or not, stop working in the same transaction.
#[utoipa::path(post, path = "/me/totp/recovery", request_body = RegenReq, responses((status = 200, body = RecoveryCodes)))]
pub async fn regenerate_recovery(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<RegenReq>,
) -> Result<Json<RecoveryCodes>, AppError> {
    verify_current(&st, &u, &r.password).await?;
    let codes = auth::new_recovery_codes()?;
    let mut tx = st.pool.begin().await?;
    second_factor(&st, &mut tx, u.id, &u.email, r.totp_code.as_deref(), true).await?;
    sqlx::query!("DELETE FROM recovery_code WHERE user_id = $1", u.id)
        .execute(&mut *tx)
        .await?;
    for c in &codes {
        sqlx::query!(
            "INSERT INTO recovery_code (user_id, code_hash) VALUES ($1, $2)",
            u.id,
            auth::hash_token(&auth::normalize_recovery(c))
        )
        .execute(&mut *tx)
        .await?;
    }
    audit::record(
        &mut *tx,
        Event::new(Kind::RecoveryRegenerated).by(u.id).ip(ip),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(RecoveryCodes {
        recovery_codes: codes,
    }))
}

#[utoipa::path(post, path = "/me/totp/disable", request_body = DisableReq, responses((status = 200, body = OkOut)))]
pub async fn disable(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<DisableReq>,
) -> Result<Json<OkOut>, AppError> {
    verify_current(&st, &u, &r.password).await?;
    let mut tx = st.pool.begin().await?;
    require_second_factor(&st, &mut tx, &u, r.totp_code.as_deref()).await?;
    sqlx::query!(
        "DELETE FROM secret WHERE owner_id = $1 AND kind IN ('totp_seed', 'totp_pending')",
        u.id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM recovery_code WHERE user_id = $1", u.id)
        .execute(&mut *tx)
        .await?;
    crate::session::forget_trusted(&mut tx, u.id).await?;
    sqlx::query!(
        "UPDATE app_user SET totp_last_step = NULL WHERE id = $1",
        u.id
    )
    .execute(&mut *tx)
    .await?;
    audit::record(&mut *tx, Event::new(Kind::TotpDisabled).by(u.id).ip(ip)).await?;
    tx.commit().await?;
    Ok(ok())
}

/// Accepts a TOTP code once: its time step must be newer than the last accepted one.
pub async fn consume_totp(
    db: impl sqlx::PgExecutor<'_>,
    user: Uuid,
    seed: &[u8],
    account: &str,
    code: &str,
) -> Result<bool, AppError> {
    let Some(step) = auth::totp_step(seed, account, code) else {
        return Ok(false);
    };
    let step = i64::try_from(step).map_err(|_| AppError::Internal)?;
    Ok(sqlx::query!(
        "UPDATE app_user SET totp_last_step = $2 WHERE id = $1 AND (totp_last_step IS NULL OR totp_last_step < $2)",
        user,
        step
    )
    .execute(db)
    .await?
    .rows_affected()
        == 1)
}

/// Marks a matching unused recovery code as used; true when one was consumed.
pub async fn consume_recovery(
    db: impl sqlx::PgExecutor<'_>,
    user: Uuid,
    code: &str,
) -> Result<bool, AppError> {
    let h = auth::hash_token(&auth::normalize_recovery(code));
    Ok(sqlx::query!(
        "UPDATE recovery_code SET used_at = now() WHERE user_id = $1 AND code_hash = $2 AND used_at IS NULL",
        user,
        h
    )
    .execute(db)
    .await?
    .rows_affected()
        == 1)
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use axum::http::{Method, StatusCode};
    use serde_json::json;
    use sqlx::PgPool;
    fn app(st: &crate::AppState) -> axum::Router {
        crate::app(st.clone(), "/nonexistent")
    }
    fn code_for(secret_b32: &str) -> String {
        code_at(secret_b32, 0)
    }
    /// Code for `offset` seconds from now (30 = next window, within the allowed skew).
    fn code_at(secret_b32: &str, offset: u64) -> String {
        let raw = totp_rs::Secret::Encoded(secret_b32.into())
            .to_bytes()
            .unwrap();
        totp_rs::TOTP::new(
            totp_rs::Algorithm::SHA1,
            6,
            1,
            30,
            raw,
            Some("CoinCraft".into()),
            "a@x.io".into(),
        )
        .unwrap()
        .generate(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + offset,
        )
    }
    /// Returns (secret, recovery codes, the code used to enable).
    async fn enable_totp(st: &crate::AppState, c: &str) -> (String, Vec<String>, String) {
        let (_, _, setup) = call(app(st), Method::POST, "/api/me/totp/setup", Some(c), None).await;
        assert!(
            setup["otpauth_url"]
                .as_str()
                .unwrap()
                .starts_with("otpauth://totp/")
        );
        let secret = setup["secret"].as_str().unwrap().to_string();
        let code = code_for(&secret);
        let (s, _, b) = call(
            app(st),
            Method::POST,
            "/api/me/totp/enable",
            Some(c),
            Some(json!({"code": code, "password": PW})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        (
            secret,
            serde_json::from_value(b["recovery_codes"].clone()).unwrap(),
            code,
        )
    }

    /// ≥5 recent failures, lock expired: the right password must not re-lock the account.
    #[sqlx::test(migrations = "../../migrations")]
    async fn expired_email_lock_does_not_relock_on_correct_password(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let (_, recovery, _) = enable_totp(&st, &c).await;
        let key = crate::throttle::email_key(&st, "a@x.io");
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures, locked_until) VALUES ($1, 6, now() - interval '1 second')",
            key
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let login_with = |totp: Option<&str>| {
            let mut body = json!({"email": "a@x.io", "password": PW});
            if let Some(t) = totp {
                body["totp"] = json!(t);
            }
            call(app(&st), Method::POST, "/api/auth/login", None, Some(body))
        };
        let (s, _, b) = login_with(None).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        let locked: bool = sqlx::query_scalar!(
            r#"SELECT COALESCE(locked_until > now(), false) AS "l!" FROM login_throttle WHERE key = $1"#,
            key
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert!(!locked, "totp prompt re-locked the account");
        let (s, _, _) = login_with(Some(&recovery[0])).await;
        assert_eq!(s, StatusCode::OK);
        // verify_current success clears the email key.
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures, locked_until) VALUES ($1, 6, now() - interval '1 second')",
            key
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let (s, _, _) = call(
            app(&st),
            Method::POST,
            "/api/me/totp/disable",
            Some(&c),
            Some(json!({"password": PW, "totp_code": recovery[1]})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let n: i64 = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM login_throttle WHERE key = $1"#,
            key
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(n, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn enable_then_login_requires_code_and_recovery_works_once(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let (s, _, b) = call(
            app(&st),
            Method::POST,
            "/api/me/totp/enable",
            Some(&c),
            Some(json!({"code": "000000", "password": PW})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("no_pending_setup"))
        );
        let (_, _, setup) =
            call(app(&st), Method::POST, "/api/me/totp/setup", Some(&c), None).await;
        let (s, _, b) = call(
            app(&st),
            Method::POST,
            "/api/me/totp/enable",
            Some(&c),
            Some(json!({"code": "000000", "password": PW})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_code"))
        );
        assert!(setup["secret"].is_string());
        let (s, _, b) = call(
            app(&st),
            Method::POST,
            "/api/me/totp/enable",
            Some(&c),
            Some(json!({"code": code_for(setup["secret"].as_str().unwrap()), "password": "wrong wrong wrong"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("invalid_credentials"))
        );
        let (secret, codes, enable_code) = enable_totp(&st, &c).await;
        assert_eq!(codes.len(), 10);
        let kinds: Vec<String> = sqlx::query_scalar!("SELECT kind FROM secret")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            kinds,
            ["totp_seed"],
            "pending seed is consumed with the enable"
        );

        let try_ = |totp: Option<String>| {
            let st = st.clone();
            async move {
                let mut body = json!({"email": "a@x.io", "password": PW});
                if let Some(t) = totp {
                    body["totp"] = json!(t);
                }
                let (s, _, b) =
                    call(app(&st), Method::POST, "/api/auth/login", None, Some(body)).await;
                (s, b["code"].clone())
            }
        };
        assert_eq!(
            try_(None).await,
            (StatusCode::UNAUTHORIZED, json!("totp_required"))
        );
        assert_eq!(
            try_(Some("123456".into())).await.1,
            json!("invalid_credentials")
        );
        assert_eq!(
            try_(Some(enable_code)).await,
            (StatusCode::UNAUTHORIZED, json!("invalid_credentials")),
            "the code that enabled TOTP cannot log in"
        );
        let code = code_at(&secret, 30);
        assert_eq!(try_(Some(code.clone())).await.0, StatusCode::OK);
        assert_eq!(
            try_(Some(code)).await,
            (StatusCode::UNAUTHORIZED, json!("invalid_credentials")),
            "a TOTP code is accepted once"
        );
        assert_eq!(try_(Some(codes[0].to_uppercase())).await.0, StatusCode::OK);
        assert_eq!(
            try_(Some(codes[0].clone())).await.0,
            StatusCode::UNAUTHORIZED,
            "recovery code is single-use"
        );
        let (_, _, me) = call(app(&st), Method::GET, "/api/me", Some(&c), None).await;
        assert_eq!(me["totp_enabled"], true);
        let stored: Vec<Vec<u8>> = sqlx::query_scalar!("SELECT code_hash FROM recovery_code")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        assert!(stored.contains(&auth::hash_token(&auth::normalize_recovery(&codes[1]))));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn live_seed_cannot_be_replaced_without_disable(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        enable_totp(&st, &c).await;
        let (_, _, setup) =
            call(app(&st), Method::POST, "/api/me/totp/setup", Some(&c), None).await;
        let (s, _, b) = call(
            app(&st),
            Method::POST,
            "/api/me/totp/enable",
            Some(&c),
            Some(json!({"code": code_for(setup["secret"].as_str().unwrap()), "password": PW})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("totp_already_enabled"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disable_needs_password_and_a_code(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let (_, recovery, _) = enable_totp(&st, &c).await;
        assert_eq!(
            call(
                app(&st),
                Method::POST,
                "/api/me/totp/disable",
                Some(&c),
                Some(json!({"password": "wrong wrong wrong"}))
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        let fails: i32 = sqlx::query_scalar!(
            "SELECT failures FROM login_throttle WHERE key = $1",
            crate::throttle::email_key(&st, "a@x.io")
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(fails, 1, "wrong password on disable counts toward lockout");
        let disable = |body: serde_json::Value| {
            call(
                app(&st),
                Method::POST,
                "/api/me/totp/disable",
                Some(&c),
                Some(body),
            )
        };
        let (s, _, b) = disable(json!({"password": PW})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        let (s, _, b) = disable(json!({"password": PW, "totp_code": "000000"})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("totp_invalid"))
        );
        assert_eq!(
            disable(json!({"password": PW, "totp_code": recovery[0]}))
                .await
                .0,
            StatusCode::OK
        );
        login(app(&st), "a@x.io", PW).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn regenerate_replaces_every_code_after_password_and_an_authenticator_code(pool: PgPool) {
        let st = state(pool.clone());
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let regen = |body: serde_json::Value| {
            call(
                app(&st),
                Method::POST,
                "/api/me/totp/recovery",
                Some(&c),
                Some(body),
            )
        };
        // without two-factor there is nothing to regenerate
        let (s, _, b) = regen(json!({"password": PW, "totp_code": "123456"})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("totp_not_enabled"))
        );
        let (secret, old, _) = enable_totp(&st, &c).await;
        let (_, _, me) = call(app(&st), Method::GET, "/api/me", Some(&c), None).await;
        assert_eq!(me["recovery_codes_left"], 10);
        let (s, _, b) =
            regen(json!({"password": "wrong wrong wrong", "totp_code": code_at(&secret, 30)}))
                .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("invalid_credentials"))
        );
        let (s, _, b) = regen(json!({"password": PW})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        // a recovery code is not accepted and stays unspent
        let (s, _, b) = regen(json!({"password": PW, "totp_code": old[0]})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("totp_invalid"))
        );
        let unused: i64 =
            sqlx::query_scalar("SELECT count(*) FROM recovery_code WHERE used_at IS NULL")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(unused, 10);
        let code = code_at(&secret, 30);
        let (s, _, b) = regen(json!({"password": PW, "totp_code": code})).await;
        assert_eq!(s, StatusCode::OK);
        let new: Vec<String> = serde_json::from_value(b["recovery_codes"].clone()).unwrap();
        assert_eq!(new.len(), 10);
        assert!(new.iter().all(|n| !old.contains(n)));
        // exactly the new set is stored; the spent authenticator code cannot be replayed
        let hashes: Vec<Vec<u8>> = sqlx::query_scalar("SELECT code_hash FROM recovery_code")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(hashes.len(), 10);
        assert!(hashes.contains(&auth::hash_token(&auth::normalize_recovery(&new[3]))));
        assert!(!hashes.contains(&auth::hash_token(&auth::normalize_recovery(&old[3]))));
        let (s, ..) = regen(json!({"password": PW, "totp_code": code})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        // old codes no longer sign in, a new one does
        let login_with = |totp: &str| {
            call(
                app(&st),
                Method::POST,
                "/api/auth/login",
                None,
                Some(json!({"email": "a@x.io", "password": PW, "totp": totp})),
            )
        };
        assert_eq!(login_with(&old[4]).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(login_with(&new[4]).await.0, StatusCode::OK);
        let kinds: Vec<String> =
            sqlx::query_scalar("SELECT kind FROM audit_event WHERE kind = 'recovery_regenerated'")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(kinds.len(), 1);
        // a token cannot do it
        let tok = token(app(&st), &c, &["read", "entries:write"]).await;
        let (s, _) = call_as(
            app(&st),
            Method::POST,
            "/api/me/totp/recovery",
            &Auth::Bearer(tok),
            Some(json!({"password": PW})),
        )
        .await;
        assert_eq!(s, StatusCode::FORBIDDEN);
    }

    /// Login with a fresh code every time (the spent step is cleared first).
    async fn sign_in(
        st: &crate::AppState,
        email: &str,
        secret: Option<&str>,
        trust: bool,
        cookie: Option<&str>,
    ) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
        sqlx::query!("UPDATE app_user SET totp_last_step = NULL")
            .execute(&st.pool)
            .await
            .unwrap();
        let mut body = json!({"email": email, "password": PW, "trust_device": trust});
        if let Some(sec) = secret {
            body["totp"] = json!(code_for(sec));
        }
        call(app(st), Method::POST, "/api/auth/login", cookie, Some(body)).await
    }
    fn set_cookies(h: &axum::http::HeaderMap) -> Vec<String> {
        h.get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect()
    }
    /// The `name=value` pair of the cookie called `name`.
    fn pair(h: &axum::http::HeaderMap, name: &str) -> String {
        let c = set_cookies(h)
            .into_iter()
            .find(|c| c.starts_with(&format!("{name}=")))
            .unwrap();
        c.split(';').next().unwrap().to_string()
    }
    struct Trusted {
        secret: String,
        recovery: Vec<String>,
        session: String,
        trust: String,
    }
    /// A user with two-factor, signed in once with "trust this device" checked.
    async fn trusted(st: &crate::AppState, email: &str) -> Trusted {
        make_user(st, email, PW, false).await;
        let c = login(app(st), email, PW).await;
        let (secret, recovery, _) = enable_totp(st, &c).await;
        let (s, h, _) = sign_in(st, email, Some(&secret), true, None).await;
        assert_eq!(s, StatusCode::OK);
        Trusted {
            secret,
            recovery,
            session: pair(&h, "__Host-cc_session"),
            trust: pair(&h, "__Host-cc_trust"),
        }
    }
    async fn asks_for_code(st: &crate::AppState, email: &str, trust: &str) -> bool {
        let (s, _, b) = sign_in(st, email, None, false, Some(trust)).await;
        match (s, b["code"].as_str()) {
            (StatusCode::OK, _) => false,
            (StatusCode::UNAUTHORIZED, Some("totp_required")) => true,
            other => panic!("{other:?}"),
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn trusted_device_skips_the_code_only_for_its_user(pool: PgPool) {
        let st = state(pool.clone());
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let (secret, _, _) = enable_totp(&st, &c).await;
        // Unchecked: no trust cookie, no row.
        let (s, h, _) = sign_in(&st, "a@x.io", Some(&secret), false, None).await;
        assert_eq!((s, set_cookies(&h).len()), (StatusCode::OK, 1));
        let (s, h, _) = sign_in(&st, "a@x.io", Some(&secret), true, None).await;
        assert_eq!(s, StatusCode::OK);
        let raw = set_cookies(&h)
            .into_iter()
            .find(|c| c.starts_with("__Host-cc_trust="))
            .unwrap();
        for flag in [
            "Path=/",
            "Secure",
            "HttpOnly",
            "SameSite=Strict",
            "Max-Age=2592000",
        ] {
            assert!(raw.contains(flag), "{raw}");
        }
        let trust = pair(&h, "__Host-cc_trust");
        let token = trust.trim_start_matches("__Host-cc_trust=");
        let stored: Vec<u8> = sqlx::query_scalar!("SELECT token_hash FROM trusted_device")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored, auth::hash_token(token));
        assert!(!stored.windows(token.len()).any(|w| w == token.as_bytes()));
        // Same user, no code: in, and the row notes the use.
        assert!(!asks_for_code(&st, "a@x.io", &trust).await);
        let used =
            sqlx::query_scalar!(r#"SELECT last_used_at IS NOT NULL AS "u!" FROM trusted_device"#)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(used);
        // Another user with two-factor: A's cookie does not help.
        make_user(&st, "b@x.io", PW, false).await;
        let cb = login(app(&st), "b@x.io", PW).await;
        enable_totp(&st, &cb).await;
        assert!(asks_for_code(&st, "b@x.io", &trust).await);
        // A wrong code is not forgiven by the cookie.
        let (s, _, _) = call(
            app(&st),
            Method::POST,
            "/api/auth/login",
            Some(&trust),
            Some(json!({"email": "a@x.io", "password": PW, "totp": "000000"})),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        // Expired row: asked again.
        sqlx::query!("UPDATE trusted_device SET expires_at = now() - interval '1 second'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(asks_for_code(&st, "a@x.io", &trust).await);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn wrong_password_with_a_trust_cookie_still_counts(pool: PgPool) {
        let st = state(pool.clone());
        let t = trusted(&st, "a@x.io").await;
        let (s, _, _) = call(
            app(&st),
            Method::POST,
            "/api/auth/login",
            Some(&t.trust),
            Some(json!({"email": "a@x.io", "password": "nope nope nope"})),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let n = sqlx::query_scalar!(
            r#"SELECT failures AS "n!" FROM login_throttle WHERE key = $1"#,
            crate::throttle::email_key(&st, "a@x.io")
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(n, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn trust_ends_on_password_change_recovery_use_and_totp_off(pool: PgPool) {
        let st = state(pool.clone());
        let rows = |pool: &PgPool| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM trusted_device"#)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        // password change
        let t = trusted(&st, "a@x.io").await;
        assert_eq!(rows(&pool).await, 1);
        let (s, _, _) = call(
            app(&st),
            Method::PUT,
            "/api/me/password",
            Some(&t.session),
            Some(json!({"current": PW, "new": "amber falcon river nine"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(rows(&pool).await, 0);
        // recovery code at sign-in
        let t = trusted(&st, "b@x.io").await;
        assert!(!asks_for_code(&st, "b@x.io", &t.trust).await);
        let (s, _, _) = call(
            app(&st),
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({"email": "b@x.io", "password": PW, "totp": t.recovery[0]})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(rows(&pool).await, 0);
        assert!(asks_for_code(&st, "b@x.io", &t.trust).await);
        // two-factor turned off
        let t = trusted(&st, "c@x.io").await;
        sqlx::query!("UPDATE app_user SET totp_last_step = NULL")
            .execute(&st.pool)
            .await
            .unwrap();
        let (s, _, _) = call(
            app(&st),
            Method::POST,
            "/api/me/totp/disable",
            Some(&t.session),
            Some(json!({"password": PW, "totp_code": code_for(&t.secret)})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(rows(&pool).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn trusted_device_list_and_removal_are_owner_only(pool: PgPool) {
        let st = state(pool);
        let t = trusted(&st, "a@x.io").await;
        let list = |cookie: String| {
            let st = st.clone();
            async move {
                call(
                    app(&st),
                    Method::GET,
                    "/api/me/trusted-devices",
                    Some(&cookie),
                    None,
                )
                .await
                .2
            }
        };
        let here = list(format!("{}; {}", t.session, t.trust)).await;
        assert_eq!(
            (here.as_array().unwrap().len(), here[0]["current"].clone()),
            (1, json!(true))
        );
        let elsewhere = list(t.session.clone()).await;
        assert_eq!(elsewhere[0]["current"], false);
        let id = here[0]["id"].as_str().unwrap();
        let uri = format!("/api/me/trusted-devices/{id}");
        make_user(&st, "e@x.io", PW, false).await;
        let ce = login(app(&st), "e@x.io", PW).await;
        let del = |c: String| {
            let (st, uri) = (st.clone(), uri.clone());
            async move { call(app(&st), Method::DELETE, &uri, Some(&c), None).await.0 }
        };
        assert_eq!(del(ce).await, StatusCode::NOT_FOUND);
        assert_eq!(del(t.session.clone()).await, StatusCode::OK);
        assert!(asks_for_code(&st, "a@x.io", &t.trust).await);
    }
}
