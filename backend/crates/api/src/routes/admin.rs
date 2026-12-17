//! Invites (single-use, 7 days), password reset links (single-use, 24 h), user enable/disable and
//! the FX source/rates. Admin only, except accept-invite and reset-password.
use crate::routes::{OkOut, ok};
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    error::{ApiJson, ApiPath, AppError},
    session::{self, AdminUser},
    state::fmt_local,
    throttle, valid_email,
};
use axum::{
    Json,
    extract::{ConnectInfo, Extension, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

/// The token is shown once; only its hash is stored.
#[derive(Serialize, ToSchema)]
pub struct InviteOut {
    id: Uuid,
    token: String,
    expires: String,
}

#[utoipa::path(post, path = "/admin/invites", responses((status = 200, body = InviteOut)))]
pub async fn create_invite(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
) -> Result<Json<InviteOut>, AppError> {
    let (token, hash) = auth::new_token("inv_")?;
    let mut tx = st.pool.begin().await?;
    let r = sqlx::query!(
        "INSERT INTO invite (token_hash, created_by, expires_at) VALUES ($1, $2, now() + interval '7 days') RETURNING id, expires_at",
        hash,
        a.id
    )
    .fetch_one(&mut *tx)
    .await?;
    invite_event(&mut tx, Kind::AdminInviteCreated, a.id, r.id, ip).await?;
    tx.commit().await?;
    Ok(Json(InviteOut {
        id: r.id,
        token,
        expires: fmt_local(r.expires_at, &a.timezone),
    }))
}

/// The audit detail carries the invite id only: never the token or its hash.
async fn invite_event(
    tx: &mut sqlx::PgConnection,
    kind: Kind,
    actor: Uuid,
    invite: Uuid,
    ip: ClientIp,
) -> Result<(), AppError> {
    audit::record(
        tx,
        Event::new(kind)
            .actor(actor)
            .ip(ip)
            .detail(serde_json::json!({ "invite": invite })),
    )
    .await
}

/// No link here: the token is stored only as a hash, so a link can only be shown when created or renewed.
#[derive(Serialize, ToSchema)]
pub struct InviteRow {
    id: Uuid,
    created: String,
    expires: String,
    used: bool,
    /// Unused and past its expiry.
    expired: bool,
    /// Display name of the admin who created it; only set when the instance has more than one admin.
    created_by: Option<String>,
}

#[utoipa::path(get, path = "/admin/invites", responses((status = 200, body = Vec<InviteRow>)))]
pub async fn list_invites(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
) -> Result<Json<Vec<InviteRow>>, AppError> {
    let rows = sqlx::query!(
        r#"SELECT i.id, i.created_at, i.expires_at, i.used_at IS NOT NULL AS "used!",
                  i.used_at IS NULL AND i.expires_at <= now() AS "expired!",
                  CASE WHEN (SELECT count(*) FROM app_user WHERE is_admin AND NOT disabled) > 1 THEN NULLIF(u.display_name, '') END AS creator
           FROM invite i LEFT JOIN app_user u ON u.id = i.created_by
           ORDER BY i.created_at DESC"#
    )
    .fetch_all(&st.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| InviteRow {
                id: r.id,
                created: fmt_local(r.created_at, &a.timezone),
                expires: fmt_local(r.expires_at, &a.timezone),
                used: r.used,
                expired: r.expired,
                created_by: r.creator,
            })
            .collect(),
    ))
}

/// Revokes an unused invite. A used one stays as the record of who joined, so it is not found here.
#[utoipa::path(delete, path = "/admin/invites/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn delete_invite(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = st.pool.begin().await?;
    if sqlx::query!("DELETE FROM invite WHERE id = $1 AND used_at IS NULL", id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(AppError::NotFound);
    }
    invite_event(&mut tx, Kind::AdminInviteRevoked, a.id, id, ip).await?;
    tx.commit().await?;
    Ok(ok())
}

/// Rotates the token of an unused invite (open or expired) and gives it a fresh 7 days. The old link
/// stops working at once; the new one is shown once, like on create.
#[utoipa::path(post, path = "/admin/invites/{id}/renew", params(("id" = Uuid, Path)), responses((status = 200, body = InviteOut)))]
pub async fn renew_invite(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<InviteOut>, AppError> {
    let (token, hash) = auth::new_token("inv_")?;
    let mut tx = st.pool.begin().await?;
    let r = sqlx::query!(
        "UPDATE invite SET token_hash = $2, expires_at = now() + interval '7 days' WHERE id = $1 AND used_at IS NULL RETURNING expires_at",
        id,
        hash
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    invite_event(&mut tx, Kind::AdminInviteRenewed, a.id, id, ip).await?;
    tx.commit().await?;
    Ok(Json(InviteOut {
        id,
        token,
        expires: fmt_local(r.expires_at, &a.timezone),
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct AcceptReq {
    token: String,
    email: String,
    password: String,
    language: Option<String>,
}

/// Creates the account and signs it in (session cookie).
#[utoipa::path(post, path = "/auth/accept-invite", request_body = AcceptReq, responses((status = 200, body = OkOut)))]
pub async fn accept_invite(
    State(st): State<AppState>,
    headers: HeaderMap,
    ApiJson(r): ApiJson<AcceptReq>,
) -> Result<Response, AppError> {
    let email = valid_email(&r.email)?;
    auth::check_policy(&r.password, &[&email])?;
    let token_hash = auth::hash_token(&r.token);
    // Cheap pre-check so garbage tokens never cost an Argon2 run; the UPDATE below is the real guard.
    sqlx::query_scalar!(
        r#"SELECT 1 AS "one!" FROM invite WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now()"#,
        token_hash
    )
    .fetch_optional(&st.pool)
    .await?
    .ok_or(AppError::InvalidInvite)?;
    let hash = st.hash_pw(&r.password).await?;
    // The SPA sends the browser-detected UI language; anything unsupported falls back to English.
    let language = match r.language.as_deref() {
        Some("es") => "es",
        _ => "en",
    };
    let mut tx = st.pool.begin().await?;
    let invite = sqlx::query_scalar!(
        "UPDATE invite SET used_at = now() WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now() RETURNING id",
        token_hash
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::InvalidInvite)?;
    // Early returns drop `tx` ⇒ rollback, so a failed accept never burns the invite.
    let uid = sqlx::query_scalar!(
        "INSERT INTO app_user (email, password_hash, language) VALUES ($1, $2, $3) ON CONFLICT (email) DO NOTHING RETURNING id",
        email,
        hash,
        language
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Conflict("email_taken"))?;
    sqlx::query!("UPDATE invite SET used_by = $2 WHERE id = $1", invite, uid)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let cookie = session::start(&st, uid, session::user_agent(&headers), false).await?;
    Ok(([(header::SET_COOKIE, cookie)], ok()).into_response())
}

#[derive(Serialize, ToSchema)]
pub struct UserOut {
    id: Uuid,
    email: String,
    /// Display name, else the part of the email before `@`.
    name: String,
    is_admin: bool,
    disabled: bool,
    /// Two-factor is on.
    totp_enabled: bool,
    created: String,
    /// `dd/MM/yy HH:mm` of the last successful sign-in; none yet for people who never signed in since this was recorded.
    last_login: Option<String>,
}

#[utoipa::path(get, path = "/admin/users", responses((status = 200, body = Vec<UserOut>)))]
pub async fn list_users(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
) -> Result<Json<Vec<UserOut>>, AppError> {
    let rows = sqlx::query!(
        r#"SELECT u.id, u.email, COALESCE(NULLIF(u.display_name, ''), split_part(u.email, '@', 1)) AS "name!",
                  u.is_admin, u.disabled, u.created_at, u.last_login_at,
                  EXISTS (SELECT 1 FROM secret s WHERE s.owner_id = u.id AND s.kind = 'totp_seed') AS "totp!"
           FROM app_user u ORDER BY u.created_at"#
    )
    .fetch_all(&st.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| UserOut {
                id: r.id,
                email: r.email,
                name: r.name,
                is_admin: r.is_admin,
                disabled: r.disabled,
                totp_enabled: r.totp,
                created: fmt_local(r.created_at, &a.timezone),
                last_login: r.last_login_at.map(|d| fmt_local(d, &a.timezone)),
            })
            .collect(),
    ))
}

/// Also ends the user's sessions and API tokens.
#[utoipa::path(post, path = "/admin/users/{id}/disable", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn disable_user(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    if id == a.id {
        return Err(AppError::Validation("cannot_disable_self"));
    }
    let mut tx = st.pool.begin().await?;
    crate::routes::admin_users::lock_admins(&mut tx, a.id).await?;
    if sqlx::query!("UPDATE app_user SET disabled = true WHERE id = $1", id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(AppError::NotFound);
    }
    sqlx::query!("DELETE FROM session WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?;
    crate::session::forget_trusted(&mut tx, id).await?;
    sqlx::query!("DELETE FROM api_token WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::AdminUserDisabled)
            .actor(a.id)
            .subject(id)
            .ip(ip),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

#[utoipa::path(post, path = "/admin/users/{id}/enable", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn enable_user(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = st.pool.begin().await?;
    if sqlx::query!("UPDATE app_user SET disabled = false WHERE id = $1", id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 0
    {
        return Err(AppError::NotFound);
    }
    audit::record(
        &mut *tx,
        Event::new(Kind::AdminUserEnabled)
            .actor(a.id)
            .subject(id)
            .ip(ip),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// The token is shown once; only its hash is stored.
#[derive(Serialize, ToSchema)]
pub struct ResetLinkOut {
    token: String,
    expires: String,
}

/// Single-use link, valid 24 h, for the admin to hand to the user; replaces any open link of
/// that user. TOTP is not touched.
#[utoipa::path(post, path = "/admin/users/{id}/reset-link", params(("id" = Uuid, Path)), responses((status = 200, body = ResetLinkOut)))]
pub async fn create_reset_link(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<ResetLinkOut>, AppError> {
    // The admin changes their own password in Settings, with the current one.
    if id == a.id {
        return Err(AppError::Validation("cannot_reset_self"));
    }
    let (token, hash) = auth::new_token("rst_")?;
    let mut tx = st.pool.begin().await?;
    sqlx::query_scalar!("SELECT id FROM app_user WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    sqlx::query!(
        "DELETE FROM password_reset WHERE user_id = $1 AND used_at IS NULL",
        id
    )
    .execute(&mut *tx)
    .await?;
    let r = sqlx::query!(
        "INSERT INTO password_reset (user_id, token_hash, created_by, expires_at) VALUES ($1, $2, $3, now() + interval '24 hours') RETURNING expires_at",
        id,
        hash,
        a.id
    )
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::AdminResetLink)
            .actor(a.id)
            .subject(id)
            .ip(ip),
    )
    .await?;
    tx.commit().await?;
    tracing::info!(admin = %a.id, user = %id, "audit: password reset link created");
    Ok(Json(ResetLinkOut {
        token,
        expires: fmt_local(r.expires_at, &a.timezone),
    }))
}

/// Sets the password after the policy check and ends every session and API token of the user,
/// voids their open reset links, clears their login lockout and notifies them (no secrets in
/// the text). Shared by the reset link and `coincraft-cli reset-password`.
pub async fn replace_password(
    st: &AppState,
    id: Uuid,
    email: &str,
    password: &str,
) -> Result<(), AppError> {
    auth::check_policy(password, &[email])?;
    let h = st.hash_pw(password).await?;
    let mut tx = st.pool.begin().await?;
    sqlx::query!(
        "UPDATE app_user SET password_hash = $2, oidc_issuer = NULL, oidc_subject = NULL WHERE id = $1",
        id,
        h
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM session WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?;
    crate::session::forget_trusted(&mut tx, id).await?;
    sqlx::query!("DELETE FROM api_token WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "UPDATE password_reset SET used_at = now() WHERE user_id = $1 AND used_at IS NULL",
        id
    )
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::PasswordChanged)
            .subject(id)
            .detail(serde_json::json!({ "via": "reset" })),
    )
    .await?;
    tx.commit().await?;
    throttle::clear(&st.pool, &throttle::email_key(st, email)).await?;
    tracing::info!(user = %id, "audit: password reset");
    // The password is already changed: a notification failure must not turn that into an error.
    if let Err(e) = crate::notify::create_for(
        st,
        id,
        crate::notify::New {
            kind: crate::notify::Kind::PasswordReset,
            name: "",
            ref_kind: None,
            ref_id: None,
            dedup_key: format!("password_reset:{}", Uuid::new_v4()),
        },
        crate::notify::Fanout::All,
    )
    .await
    {
        tracing::warn!(error = ?e, user = %id, "password reset notification failed");
    }
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub struct ResetReq {
    token: String,
    password: String,
}

/// Public. One generic error for unknown, used and expired tokens; bad tokens count against the
/// caller's IP. The user is not signed in: they log in with the new password.
#[utoipa::path(post, path = "/auth/reset-password", request_body = ResetReq, responses((status = 200, body = OkOut)))]
pub async fn reset_password(
    State(st): State<AppState>,
    headers: HeaderMap,
    ci: Option<Extension<ConnectInfo<SocketAddr>>>,
    ApiJson(r): ApiJson<ResetReq>,
) -> Result<Json<OkOut>, AppError> {
    if r.password.len() > auth::MAX_BYTES {
        return Err(AppError::Validation("password_too_long"));
    }
    let ip = session::client_ip(&headers, ci.as_ref().map(|e| &e.0), &st.proxies);
    let key = format!("reset:{ip}");
    throttle::check(&st.pool, &key).await?;
    let token_hash = auth::hash_token(&r.token);
    // Cheap pre-check so a bad token never costs an Argon2 run; the UPDATE below is the real guard.
    let Some(user) = sqlx::query!(
        "SELECT u.id, u.email FROM password_reset p JOIN app_user u ON u.id = p.user_id
         WHERE p.token_hash = $1 AND p.used_at IS NULL AND p.expires_at > now()",
        token_hash
    )
    .fetch_optional(&st.pool)
    .await?
    else {
        throttle::fail(&st.pool, &key, throttle::IP).await?;
        return Err(AppError::Validation("invalid_reset"));
    };
    auth::check_policy(&r.password, &[&user.email])?;
    // Claim first: two racing requests cannot both win; a failure after this burns the link
    // (the admin issues another).
    sqlx::query_scalar!(
        "UPDATE password_reset SET used_at = now() WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now() RETURNING id",
        token_hash
    )
    .fetch_optional(&st.pool)
    .await?
    .ok_or(AppError::Validation("invalid_reset"))?;
    replace_password(&st, user.id, &user.email, &r.password).await?;
    Ok(ok())
}

/// Rates are quote (CRC) per 1 base (USD or EUR), as decimal strings.
#[derive(Serialize, ToSchema)]
pub struct FxRateOut {
    day: String,
    buy: String,
    sell: String,
    source: String,
}

/// Latest BCCR reference rate (CRC per unit) of a currency that is not an account currency.
#[derive(Serialize, ToSchema)]
pub struct FxReferenceOut {
    currency: String,
    day: String,
    buy: String,
    sell: String,
}

#[derive(Serialize, ToSchema)]
pub struct FxJob {
    last_run: Option<String>,
    last_ok: Option<String>,
    last_error: Option<String>,
    paused: bool,
}

#[derive(Serialize, ToSchema)]
pub struct FxStatus {
    source: crate::fx::FxSource,
    latest: Option<FxRateOut>,
    latest_eur: Option<FxRateOut>,
    reference: Vec<FxReferenceOut>,
    job: FxJob,
}

async fn fx_view(st: &AppState, tz: &str) -> Result<Json<FxStatus>, AppError> {
    let source = crate::fx::load_source(&st.pool).await?;
    let latest = |base: &'static str| async move {
        let r = sqlx::query!(
            "SELECT day, buy, sell, source FROM fx_rate WHERE base = $1 AND quote = 'CRC' ORDER BY day DESC LIMIT 1",
            base
        )
        .fetch_optional(&st.pool)
        .await?;
        Ok::<_, AppError>(r.map(|r| FxRateOut {
            day: r.day.to_string(),
            buy: r.buy.normalize().to_string(),
            sell: r.sell.normalize().to_string(),
            source: r.source,
        }))
    };
    let (latest_usd, latest_eur) = (latest("USD").await?, latest("EUR").await?);
    let codes: Vec<&str> = crate::fx::REFERENCE
        .iter()
        .map(|r| r.0)
        .filter(|c| *c != "EUR")
        .collect();
    let reference = sqlx::query!(
        "SELECT DISTINCT ON (base) base, day, buy, sell FROM fx_rate
         WHERE quote = 'CRC' AND base = ANY($1) ORDER BY base, day DESC",
        &codes as &[&str]
    )
    .fetch_all(&st.pool)
    .await?
    .into_iter()
    .map(|r| FxReferenceOut {
        currency: r.base,
        day: r.day.to_string(),
        buy: r.buy.normalize().to_string(),
        sell: r.sell.normalize().to_string(),
    })
    .collect();
    let job = sqlx::query!(
        "SELECT last_run_at, last_ok_at, last_error, paused FROM job WHERE kind = 'fx'"
    )
    .fetch_optional(&st.pool)
    .await?;
    let at = |t: Option<OffsetDateTime>| t.map(|t| fmt_local(t, tz));
    Ok(Json(FxStatus {
        source,
        latest: latest_usd,
        latest_eur,
        reference,
        job: match job {
            Some(j) => FxJob {
                last_run: at(j.last_run_at),
                last_ok: at(j.last_ok_at),
                last_error: j.last_error,
                paused: j.paused,
            },
            None => FxJob {
                last_run: None,
                last_ok: None,
                last_error: None,
                paused: false,
            },
        },
    }))
}

#[utoipa::path(get, path = "/admin/fx", responses((status = 200, body = FxStatus)))]
pub async fn fx_status(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
) -> Result<Json<FxStatus>, AppError> {
    fx_view(&st, &a.timezone).await
}

#[utoipa::path(put, path = "/admin/fx/source", request_body = crate::fx::FxSource, responses((status = 200, body = FxStatus)))]
pub async fn fx_put_source(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ApiJson(src): ApiJson<crate::fx::FxSource>,
) -> Result<Json<FxStatus>, AppError> {
    crate::fx::save_source(&st, &src).await?;
    fx_view(&st, &a.timezone).await
}

/// Decimal strings; no `sell` ⇒ same as `buy`.
#[derive(Deserialize, ToSchema)]
pub struct RateReq {
    /// USD (default) or EUR.
    currency: Option<String>,
    buy: String,
    sell: Option<String>,
}

/// Manual rate for a Costa Rica day; wins over any fetched rate and is never overwritten.
#[utoipa::path(put, path = "/admin/fx/rates/{day}", params(("day" = String, Path, description = "YYYY-MM-DD")), request_body = RateReq, responses((status = 200, body = FxRateOut)))]
pub async fn fx_put_rate(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
    ApiPath(day): ApiPath<String>,
    ApiJson(r): ApiJson<RateReq>,
) -> Result<Json<FxRateOut>, AppError> {
    let day =
        crate::dates::try_parse_iso(&day).map_err(|_| AppError::Validation("invalid_date"))?;
    let base = match r.currency.as_deref() {
        None | Some("USD") => "USD",
        Some("EUR") => "EUR",
        Some(_) => return Err(AppError::Validation("invalid_currency")),
    };
    let buy = crate::money::parse_rate(&r.buy)?;
    let sell = r
        .sell
        .as_deref()
        .map(crate::money::parse_rate)
        .transpose()?
        .unwrap_or(buy);
    sqlx::query!(
        "INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ($1, $4, 'CRC', $2, $3, 'manual')
         ON CONFLICT (day, base, quote) DO UPDATE
           SET buy = EXCLUDED.buy, sell = EXCLUDED.sell, source = 'manual', updated_at = now()",
        day,
        buy,
        sell,
        base
    )
    .execute(&st.pool)
    .await?;
    Ok(Json(FxRateOut {
        day: day.to_string(),
        buy: buy.normalize().to_string(),
        sell: sell.normalize().to_string(),
        source: "manual".into(),
    }))
}

#[derive(Serialize, ToSchema)]
pub struct Fetched {
    fetched: usize,
}

/// Fetches now from the configured source (same as the hourly job).
#[utoipa::path(post, path = "/admin/fx/fetch", responses((status = 200, body = Fetched)))]
pub async fn fx_fetch(
    State(st): State<AppState>,
    AdminUser(_admin): AdminUser,
) -> Result<Json<Fetched>, AppError> {
    let n = crate::fx::run_once(&st).await?;
    Ok(Json(Fetched { fetched: n }))
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use axum::http::{Method, StatusCode};
    use serde_json::json;
    use sqlx::PgPool;
    use time::OffsetDateTime;
    fn app(st: &crate::AppState) -> axum::Router {
        crate::app(st.clone(), "/nonexistent")
    }
    const NEW_PW: &str = "orange piano river ninety";

    async fn invite(st: &crate::AppState, admin_cookie: &str) -> String {
        let (s, _, b) = call(
            app(st),
            Method::POST,
            "/api/admin/invites",
            Some(admin_cookie),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        b["token"].as_str().unwrap().to_string()
    }

    async fn accept(
        st: &crate::AppState,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let (s, _, b) = call(
            app(st),
            Method::POST,
            "/api/auth/accept-invite",
            None,
            Some(body),
        )
        .await;
        (s, b)
    }

    async fn admin(st: &crate::AppState) -> String {
        make_user(st, "root@x.io", PW, true).await;
        login(app(st), "root@x.io", PW).await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_admin_creates_invites(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "u@x.io", PW, false).await;
        let c = login(app(&st), "u@x.io", PW).await;
        let id = uuid::Uuid::new_v4();
        for (m, uri) in [
            (Method::POST, "/api/admin/invites".to_string()),
            (Method::GET, "/api/admin/invites".to_string()),
            (Method::DELETE, format!("/api/admin/invites/{id}")),
            (Method::POST, format!("/api/admin/invites/{id}/renew")),
            (Method::GET, "/api/admin/users".to_string()),
            (Method::POST, format!("/api/admin/users/{id}/disable")),
            (Method::POST, format!("/api/admin/users/{id}/enable")),
            (Method::POST, format!("/api/admin/users/{id}/reset-link")),
        ] {
            assert_eq!(
                call(app(&st), m, &uri, Some(&c), None).await.0,
                StatusCode::FORBIDDEN,
                "{uri}"
            );
        }
        assert_eq!(
            call(app(&st), Method::POST, "/api/admin/invites", None, None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }

    async fn reset_link(st: &crate::AppState, admin_cookie: &str, user: uuid::Uuid) -> String {
        let (s, _, b) = call(
            app(st),
            Method::POST,
            &format!("/api/admin/users/{user}/reset-link"),
            Some(admin_cookie),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b["token"].as_str().unwrap().to_string()
    }

    async fn redeem(
        st: &crate::AppState,
        token: &str,
        password: &str,
    ) -> (StatusCode, serde_json::Value) {
        let (s, _, b) = call(
            app(st),
            Method::POST,
            "/api/auth/reset-password",
            None,
            Some(json!({"token": token, "password": password})),
        )
        .await;
        (s, b)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reset_link_is_hash_only_24h_single_use_and_revokes_everything(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let uid = make_user(&st, "u@x.io", PW, false).await;
        let old = login(app(&st), "u@x.io", PW).await;
        let (_, th) = auth::new_token("tok_").unwrap();
        sqlx::query!(
            "INSERT INTO api_token (user_id, name, token_hash, scopes, expires_at) VALUES ($1, 'n', $2, '{read}', now() + interval '1 day')",
            uid,
            th
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let t = reset_link(&st, &ac, uid).await;
        assert!(t.starts_with("rst_"));
        let r = sqlx::query!(
            r#"SELECT token_hash, EXTRACT(EPOCH FROM expires_at - created_at)::float8 / 3600 AS "h!" FROM password_reset"#
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(r.token_hash, auth::hash_token(&t));
        assert_eq!(r.h.round(), 24.0);
        // Policy still applies and a refused password does not burn the link.
        assert_eq!(
            redeem(&st, &t, "short").await.1["code"],
            "password_too_short"
        );
        assert_eq!(redeem(&st, &t, NEW_PW).await.0, StatusCode::OK);
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&old), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let left = sqlx::query_scalar!(r#"SELECT (SELECT count(*) FROM session WHERE user_id = $1) + (SELECT count(*) FROM api_token WHERE user_id = $1) AS "n!""#, uid)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
        assert_eq!(
            call(
                app(&st),
                Method::POST,
                "/api/auth/login",
                None,
                Some(json!({"email": "u@x.io", "password": PW}))
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );
        login(app(&st), "u@x.io", NEW_PW).await;
        // Single use.
        let (s, b) = redeem(&st, &t, "another tractor lagoon sixty").await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_reset"))
        );
        // The user is told, with no secrets in the text.
        let mut tx = crate::db::as_user(&st.pool, uid).await.unwrap();
        let n = sqlx::query!(
            "SELECT kind, name FROM notification WHERE owner_id = $1",
            uid
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!((n.kind.as_str(), n.name.as_str()), ("password_reset", ""));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn expired_wrong_and_cross_user_links_are_refused_alike(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let a = make_user(&st, "a@x.io", PW, false).await;
        make_user(&st, "b@x.io", PW, false).await;
        let t = reset_link(&st, &ac, a).await;
        sqlx::query!("UPDATE password_reset SET expires_at = now() - interval '1 second'")
            .execute(&st.pool)
            .await
            .unwrap();
        let expired = redeem(&st, &t, NEW_PW).await;
        let wrong = redeem(&st, "rst_nope", NEW_PW).await;
        assert_eq!(expired, wrong);
        assert_eq!(wrong.0, StatusCode::BAD_REQUEST);
        // A's link changes only A; B keeps the old password. A new link replaces the open one.
        let t1 = reset_link(&st, &ac, a).await;
        let t2 = reset_link(&st, &ac, a).await;
        assert_eq!(redeem(&st, &t1, NEW_PW).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(redeem(&st, &t2, NEW_PW).await.0, StatusCode::OK);
        login(app(&st), "b@x.io", PW).await;
        let (s, _, _) = call(
            app(&st),
            Method::POST,
            &format!("/api/admin/users/{}/reset-link", uuid::Uuid::new_v4()),
            Some(&ac),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_cannot_reset_own_password_by_link(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let me = sqlx::query_scalar!("SELECT id FROM app_user WHERE email = 'root@x.io'")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        let (s, _, b) = call(
            app(&st),
            Method::POST,
            &format!("/api/admin/users/{me}/reset-link"),
            Some(&ac),
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("cannot_reset_self"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bad_reset_tokens_are_rate_limited_per_ip(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let u = make_user(&st, "u@x.io", PW, false).await;
        let t = reset_link(&st, &ac, u).await;
        for _ in 0..crate::throttle::IP {
            assert_eq!(
                redeem(&st, "rst_nope", NEW_PW).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        // Locked now, even for the right token; logins from the same IP are unaffected.
        assert_eq!(
            redeem(&st, &t, NEW_PW).await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
        login(app(&st), "root@x.io", PW).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn invite_is_single_use_and_hash_only(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let t = invite(&st, &ac).await;
        let stored: Vec<u8> = sqlx::query_scalar!("SELECT token_hash FROM invite")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(stored, auth::hash_token(&t));
        let (s, h, _) = call(
            app(&st),
            Method::POST,
            "/api/auth/accept-invite",
            None,
            Some(json!({"token": t, "email": "New@X.io", "password": NEW_PW})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(h.get("set-cookie").is_some());
        let (s, b) = accept(
            &st,
            json!({"token": t, "email": "other@x.io", "password": NEW_PW}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_invite"))
        );
        login(app(&st), "new@x.io", NEW_PW).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn expired_invite_rejected_and_taken_email_keeps_invite(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let t = invite(&st, &ac).await;
        let (s, b) = accept(
            &st,
            json!({"token": t, "email": "root@x.io", "password": NEW_PW}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("email_taken"))
        );
        let used: Option<OffsetDateTime> = sqlx::query_scalar!("SELECT used_at FROM invite")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert!(used.is_none(), "failed accept must not burn the invite");
        sqlx::query!("UPDATE invite SET expires_at = now() - interval '1 second'")
            .execute(&st.pool)
            .await
            .unwrap();
        let (s, _) = accept(
            &st,
            json!({"token": t, "email": "n@x.io", "password": NEW_PW}),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, b) = accept(
            &st,
            json!({"token": "garbage", "email": "n@x.io", "password": "short"}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("password_too_short"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn accept_invite_rejects_bad_email_with_400(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let t = invite(&st, &ac).await;
        for bad in ["no-at-sign", "Ñandú@x.io", "a b@x.io", "@x.io"] {
            let (s, b) = accept(&st, json!({"token": t, "email": bad, "password": NEW_PW})).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_email")),
                "{bad}"
            );
        }
        let used: Option<OffsetDateTime> = sqlx::query_scalar!("SELECT used_at FROM invite")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert!(used.is_none());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn garbage_invite_token_is_refused_without_hashing(pool: PgPool) {
        let st = state(pool);
        // All Argon2 permits held: any hash would block until the timeout.
        let _all = st
            .pw_permits
            .clone()
            .acquire_many_owned(crate::state::PW_PERMITS as u32)
            .await
            .unwrap();
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            accept(
                &st,
                json!({"token": "garbage", "email": "n@x.io", "password": NEW_PW}),
            ),
        )
        .await
        .expect("garbage token must not wait for a hash");
        assert_eq!(
            (r.0, r.1["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_invite"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn accept_invite_stores_language(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        for (i, (lang, want)) in [(Some("es"), "es"), (Some("fr"), "en"), (None, "en")]
            .into_iter()
            .enumerate()
        {
            let t = invite(&st, &ac).await;
            let mut body = json!({"token": t, "email": format!("u{i}@x.io"), "password": NEW_PW});
            if let Some(l) = lang {
                body["language"] = json!(l);
            }
            let (s, h, _) = call(
                app(&st),
                Method::POST,
                "/api/auth/accept-invite",
                None,
                Some(body),
            )
            .await;
            assert_eq!(s, StatusCode::OK);
            let c = h
                .get("set-cookie")
                .unwrap()
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_string();
            let (_, _, me) = call(app(&st), Method::GET, "/api/me", Some(&c), None).await;
            assert_eq!(me["language"], want, "{lang:?}");
        }
    }

    async fn invite_call(
        st: &crate::AppState,
        cookie: Option<&str>,
        m: Method,
        id: uuid::Uuid,
        suffix: &str,
    ) -> (StatusCode, serde_json::Value) {
        let (s, _, b) = call(
            app(st),
            m,
            &format!("/api/admin/invites/{id}{suffix}"),
            cookie,
            None,
        )
        .await;
        (s, b)
    }

    async fn accept_status(st: &crate::AppState, token: &str, email: &str) -> StatusCode {
        accept(
            st,
            serde_json::json!({ "token": token, "email": email, "password": NEW_PW }),
        )
        .await
        .0
    }

    async fn create_invite_json(st: &crate::AppState, ac: &str) -> serde_json::Value {
        call(app(st), Method::POST, "/api/admin/invites", Some(ac), None)
            .await
            .2
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn renew_rotates_token_and_resets_expiry(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let b = create_invite_json(&st, &ac).await;
        let (id, old): (uuid::Uuid, String) = (
            b["id"].as_str().unwrap().parse().unwrap(),
            b["token"].as_str().unwrap().into(),
        );
        sqlx::query!("UPDATE invite SET expires_at = now() - interval '1 second'")
            .execute(&st.pool)
            .await
            .unwrap();
        // Expired and unused: renewing makes it usable again.
        let (s, b) = invite_call(&st, Some(&ac), Method::POST, id, "/renew").await;
        assert_eq!(s, StatusCode::OK);
        let new = b["token"].as_str().unwrap().to_string();
        assert_ne!(new, old);
        let days: f64 = sqlx::query_scalar!(
            r#"SELECT EXTRACT(EPOCH FROM expires_at - now())::float8 / 86400 AS "d!" FROM invite"#
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert!((6.9..=7.0).contains(&days), "{days}");
        assert_eq!(
            accept_status(&st, &old, "a@x.io").await,
            StatusCode::BAD_REQUEST
        );
        // Renewing again just rotates again; the previous renewal dies.
        let (_, b) = invite_call(&st, Some(&ac), Method::POST, id, "/renew").await;
        assert_eq!(
            accept_status(&st, &new, "a@x.io").await,
            StatusCode::BAD_REQUEST
        );
        let newest = b["token"].as_str().unwrap();
        assert_eq!(accept_status(&st, newest, "a@x.io").await, StatusCode::OK);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn renew_and_revoke_refuse_a_used_invite(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let b = create_invite_json(&st, &ac).await;
        let id: uuid::Uuid = b["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(
            accept_status(&st, b["token"].as_str().unwrap(), "a@x.io").await,
            StatusCode::OK
        );
        let before: Vec<u8> = sqlx::query_scalar!("SELECT token_hash FROM invite")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            invite_call(&st, Some(&ac), Method::POST, id, "/renew")
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            invite_call(&st, Some(&ac), Method::DELETE, id, "").await.0,
            StatusCode::NOT_FOUND
        );
        let after: Vec<u8> = sqlx::query_scalar!("SELECT token_hash FROM invite")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(before, after);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn revoke_kills_the_token_and_repeats_are_not_found(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        let b = create_invite_json(&st, &ac).await;
        let id: uuid::Uuid = b["id"].as_str().unwrap().parse().unwrap();
        assert_eq!(
            invite_call(&st, Some(&ac), Method::DELETE, id, "").await.0,
            StatusCode::OK
        );
        assert_eq!(
            accept_status(&st, b["token"].as_str().unwrap(), "a@x.io").await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            invite_call(&st, Some(&ac), Method::DELETE, id, "").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            invite_call(&st, Some(&ac), Method::POST, id, "/renew")
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn invite_list_has_status_but_no_token_and_names_creator_only_with_several_admins(
        pool: PgPool,
    ) {
        let st = state(pool);
        let ac = admin(&st).await;
        sqlx::query!("UPDATE app_user SET display_name = 'Ana'")
            .execute(&st.pool)
            .await
            .unwrap();
        let b = create_invite_json(&st, &ac).await;
        create_invite_json(&st, &ac).await;
        sqlx::query!(
            "UPDATE invite SET expires_at = now() - interval '1 second' WHERE id = $1",
            b["id"].as_str().unwrap().parse::<uuid::Uuid>().unwrap()
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let list = |st: crate::AppState, ac: String| async move {
            call(app(&st), Method::GET, "/api/admin/invites", Some(&ac), None)
                .await
                .2
        };
        let rows = list(st.clone(), ac.clone()).await;
        let text = rows.to_string();
        assert!(!text.contains("inv_") && !text.contains("token"), "{text}");
        let flags: Vec<_> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["used"].as_bool().unwrap(),
                    r["expired"].as_bool().unwrap(),
                    r["created_by"].is_null(),
                )
            })
            .collect();
        assert!(
            flags.contains(&(false, true, true)) && flags.contains(&(false, false, true)),
            "{flags:?}"
        );
        let second = make_user(&st, "second@x.io", PW, true).await;
        sqlx::query!("UPDATE app_user SET disabled = true WHERE id = $1", second)
            .execute(&st.pool)
            .await
            .unwrap();
        let rows = list(st.clone(), ac.clone()).await;
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .all(|r| r["created_by"].is_null()),
            "a disabled admin does not count: {rows}"
        );
        sqlx::query!("UPDATE app_user SET disabled = false WHERE id = $1", second)
            .execute(&st.pool)
            .await
            .unwrap();
        let rows = list(st.clone(), ac.clone()).await;
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .all(|r| r["created_by"] == "Ana"),
            "{rows}"
        );
        assert!(!rows.to_string().contains("root@x.io"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn invite_actions_are_audited_without_secrets(pool: PgPool) {
        let st = state(pool.clone());
        let ac = admin(&st).await;
        let b = create_invite_json(&st, &ac).await;
        let id: uuid::Uuid = b["id"].as_str().unwrap().parse().unwrap();
        invite_call(&st, Some(&ac), Method::POST, id, "/renew").await;
        invite_call(&st, Some(&ac), Method::DELETE, id, "").await;
        invite_call(&st, Some(&ac), Method::DELETE, id, "").await; // refused: no row
        let rows = sqlx::query!("SELECT kind, actor_user_id, detail::text AS \"detail!\" FROM audit_event WHERE kind LIKE 'admin_invite_%' ORDER BY id")
            // Owner pool: RLS hides audit rows from the app role.
            .fetch_all(&pool)
            .await
            .unwrap();
        let kinds: Vec<_> = rows.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "admin_invite_created",
                "admin_invite_renewed",
                "admin_invite_revoked"
            ]
        );
        for r in &rows {
            assert!(r.actor_user_id.is_some());
            assert_eq!(r.detail, format!("{{\"invite\": \"{id}\"}}"));
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn invite_lasts_seven_days(pool: PgPool) {
        let st = state(pool);
        let ac = admin(&st).await;
        invite(&st, &ac).await;
        let days: f64 = sqlx::query_scalar!(r#"SELECT EXTRACT(EPOCH FROM expires_at - created_at)::float8 / 86400 AS "d!" FROM invite"#).fetch_one(&st.pool).await.unwrap();
        assert!((days - 7.0).abs() < 0.001);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disable_revokes_sessions_and_admin_cannot_disable_self(pool: PgPool) {
        let st = state(pool);
        let root = make_user(&st, "root@x.io", PW, true).await;
        let u = make_user(&st, "u@x.io", PW, false).await;
        let ac = login(app(&st), "root@x.io", PW).await;
        let uc = login(app(&st), "u@x.io", PW).await;
        assert_eq!(
            call(
                app(&st),
                Method::POST,
                &format!("/api/admin/users/{u}/disable"),
                Some(&ac),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&uc), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let n: i64 = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM session WHERE user_id = $1"#,
            u
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(n, 0);
        let (s, _, b) = call(
            app(&st),
            Method::POST,
            &format!("/api/admin/users/{root}/disable"),
            Some(&ac),
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("cannot_disable_self"))
        );
        assert_eq!(
            call(
                app(&st),
                Method::POST,
                &format!("/api/admin/users/{u}/enable"),
                Some(&ac),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        login(app(&st), "u@x.io", PW).await;
    }
}
