use crate::routes::{OkOut, ok};
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    error::{ApiJson, ApiPath, AppError},
    normalize_email, secrets,
    session::{self, AuthUser, SessionUser},
    state::fmt_local,
    throttle,
};
use axum::{
    Extension, Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, header},
    response::{AppendHeaders, IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Deserialize, ToSchema)]
pub struct LoginReq {
    email: String,
    password: String,
    totp: Option<String>,
    /// "Stay signed in": the session lives 30 days idle / 90 absolute instead of 7 / 30.
    #[serde(default)]
    remember: bool,
    /// After a good two-factor code, skip it on this browser for 30 days.
    #[serde(default)]
    trust_device: bool,
}

/// Valid trust cookie of this user: bumps `last_used_at`. Runs after the password check, as the user (RLS).
async fn use_trusted_device(st: &AppState, user: Uuid, token: &str) -> Result<bool, AppError> {
    let mut tx = crate::db::as_user(&st.pool, user).await?;
    let n = sqlx::query!(
        "UPDATE trusted_device SET last_used_at = now()
         WHERE user_id = $1 AND token_hash = $2 AND expires_at > now()",
        user,
        auth::hash_token(token)
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(n == 1)
}

/// New trusted-device row (hash only) after dropping the user's expired ones; returns the Set-Cookie value.
async fn trust_device(st: &AppState, user: Uuid, ua: &str) -> Result<String, AppError> {
    let (token, hash) = auth::new_token("")?;
    let ua: String = ua.chars().take(200).collect();
    let mut tx = crate::db::as_user(&st.pool, user).await?;
    sqlx::query!(
        "DELETE FROM trusted_device WHERE user_id = $1 AND expires_at <= now()",
        user
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO trusted_device (user_id, token_hash, user_agent, expires_at)
         VALUES ($1, $2, $3, now() + make_interval(days => $4))",
        user,
        hash,
        ua,
        session::TRUST_DAYS as i32
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(session::trust_cookie(&token))
}

/// Sets the session cookie.
#[utoipa::path(post, path = "/auth/login", request_body = LoginReq, responses((status = 200, body = OkOut)))]
pub async fn login(
    State(st): State<AppState>,
    headers: HeaderMap,
    ci: Option<Extension<ConnectInfo<SocketAddr>>>,
    ApiJson(r): ApiJson<LoginReq>,
) -> Result<Response, AppError> {
    // Before any DB or Argon2 work: a huge password is never hashed.
    if r.password.len() > auth::MAX_BYTES {
        return Err(AppError::Validation("password_too_long"));
    }
    let email = normalize_email(&r.email);
    let cip = ClientIp::from_headers(&headers, ci.as_ref().map(|e| &e.0), &st);
    let ip = session::client_ip(&headers, ci.as_ref().map(|e| &e.0), &st.proxies);
    let (ekey, ikey) = (throttle::email_key(&st, &email), format!("ip:{ip}"));
    let failed = |reason: &'static str, who: Option<Uuid>| {
        let e = Event::new(Kind::SignInFailed)
            .ip(cip)
            .detail(serde_json::json!({ "reason": reason }));
        match who {
            Some(id) => e.subject(id),
            None => e.typed_email(&st, &email),
        }
    };
    throttle::check(&st.pool, &ekey).await?;
    throttle::check(&st.pool, &ikey).await?;
    let user = sqlx::query!(
        "SELECT id, password_hash, disabled FROM app_user WHERE email = $1",
        email
    )
    .fetch_optional(&st.pool)
    .await?;
    // Unknown email costs one dummy verify, so timing and response match a wrong password.
    // The attempt is counted as a failure before hashing (see `verify_pw`); only a correct
    // password takes it back, so a dropped request still counts.
    let keys = [
        (ekey.as_str(), throttle::EMAIL),
        (ikey.as_str(), throttle::IP),
    ];
    let (ok, recorded) = match user
        .as_ref()
        .and_then(|u| u.password_hash.as_deref().map(|hash| (u, hash)))
    {
        Some((u, hash)) => {
            let (ok, rec) = st.verify_pw(&r.password, hash, &keys).await?;
            (ok && !u.disabled, rec)
        }
        None => {
            st.verify_dummy(&r.password, &keys).await?;
            (false, vec![])
        }
    };
    if !ok {
        let (reason, who) = match &user {
            Some(u) if u.disabled => ("disabled", Some(u.id)),
            Some(u) => ("password", Some(u.id)),
            None => ("unknown_email", None),
        };
        audit::record_after(&st, failed(reason, who)).await;
        return Err(AppError::InvalidCredentials);
    }
    let Some(u) = user else {
        return Err(AppError::InvalidCredentials);
    };
    let (mut skipped_code, mut new_trust) = (false, false);
    if let Some(seed) = secrets::get(&st, Some(u.id), "totp_seed").await? {
        // Only a login without a code can lean on the cookie; a wrong code is never forgiven.
        if let (None, Some(t)) = (&r.totp, session::trust_token(&headers)) {
            skipped_code = use_trusted_device(&st, u.id, &t).await?;
        }
        if !skipped_code {
            let Some(code) = r.totp.as_deref() else {
                for rec in &recorded {
                    throttle::undo(&st.pool, rec).await?;
                }
                return Err(AppError::TotpRequired);
            };
            if !crate::routes::totp::consume_totp(&st.pool, u.id, &seed, &email, code).await? {
                if !crate::routes::totp::consume_recovery(&st.pool, u.id, code).await? {
                    audit::record_after(&st, failed("totp", Some(u.id))).await;
                    return Err(AppError::InvalidCredentials);
                }
                // A recovery code means the authenticator may be lost: no browser stays trusted.
                let mut tx = st.pool.begin().await?;
                session::forget_trusted(&mut tx, u.id).await?;
                tx.commit().await?;
            }
            new_trust = r.trust_device;
        }
    }
    for rec in recorded.iter().filter(|rec| rec.key != ekey) {
        throttle::undo(&st.pool, rec).await?;
    }
    throttle::clear(&st.pool, &ekey).await?;
    if let Some(hash) = &u.password_hash
        && st.hasher.needs_rehash(hash)
    {
        let h = st.hash_pw(&r.password).await?;
        sqlx::query!(
            "UPDATE app_user SET password_hash = $2 WHERE id = $1 AND password_hash = $3",
            u.id,
            h,
            hash
        )
        .execute(&st.pool)
        .await?;
    }
    let ua = session::user_agent(&headers);
    let mut cookies = vec![session::start(&st, u.id, ua, r.remember).await?];
    if new_trust {
        cookies.push(trust_device(&st, u.id, ua).await?);
        audit::record_after(&st, Event::new(Kind::TrustedDeviceAdded).by(u.id).ip(cip)).await;
    }
    sqlx::query!(
        "UPDATE app_user SET last_login_at = now() WHERE id = $1",
        u.id
    )
    .execute(&st.pool)
    .await?;
    audit::record_after(
        &st,
        Event::new(Kind::SignIn).by(u.id).ip(cip).detail(
            serde_json::json!({ "browser": audit::browser(ua), "trusted_device": skipped_code }),
        ),
    )
    .await;
    let cookies = AppendHeaders(cookies.into_iter().map(|c| (header::SET_COOKIE, c)));
    Ok((cookies, super::ok()).into_response())
}

#[utoipa::path(post, path = "/auth/logout", responses((status = 200, body = OkOut)))]
pub async fn logout(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
) -> Result<Response, AppError> {
    sqlx::query!("DELETE FROM session WHERE id = $1", u.session_id)
        .execute(&st.pool)
        .await?;
    audit::record_after(&st, Event::new(Kind::SignOut).by(u.id).ip(ip)).await;
    Ok(([(header::SET_COOKIE, session::clear_cookie())], ok()).into_response())
}

#[derive(Serialize, ToSchema)]
pub struct MeOut {
    id: Uuid,
    email: String,
    /// Shown to people you share accounts with; empty = the part of the email before `@`.
    display_name: String,
    is_admin: bool,
    language: String,
    theme: String,
    /// Side the + button sits on below the lg breakpoint: `left` or `right`.
    fab_side: String,
    timezone: String,
    main_currency: String,
    totp_enabled: bool,
    has_password: bool,
    oidc_linked: bool,
    oidc_available: bool,
    /// Unused recovery codes (0 without two-factor).
    recovery_codes_left: i64,
    /// The instance requires two-factor and this user has none: the app only offers the setup screen.
    two_factor_required: bool,
    monthly_report: bool,
    /// Tell me about every transaction in the accounts I can see.
    notify_entries: bool,
    /// Day (1..=28) the financial month starts on; 1 = calendar month.
    month_start_day: i16,
    /// Accounts switched off: left out of totals, graphs and planning unless a request passes `exclude`.
    hidden_accounts: Vec<Uuid>,
    /// Build commit (`git describe` at build time, or `dev`); signed-in users only.
    commit: &'static str,
}

#[utoipa::path(get, path = "/me", responses((status = 200, body = MeOut)))]
pub async fn me(State(st): State<AppState>, u: AuthUser) -> Result<Json<MeOut>, AppError> {
    let r = sqlx::query!(
        r#"SELECT display_name, language, theme, fab_side, timezone, main_currency, monthly_report, notify_entries, month_start_day, hidden_accounts, (password_hash IS NOT NULL) AS "has_password!", oidc_issuer FROM app_user WHERE id = $1"#,
        u.id
    )
    .fetch_one(&st.pool)
    .await?;
    let totp = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM secret WHERE owner_id = $1 AND kind = 'totp_seed') AS "e!""#,
        u.id
    )
    .fetch_one(&st.pool)
    .await?;
    let left = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM recovery_code WHERE user_id = $1 AND used_at IS NULL"#,
        u.id
    )
    .fetch_one(&st.pool)
    .await?;
    let required = !totp
        && sqlx::query_scalar!(r#"SELECT require_2fa AS "r!" FROM instance_setting"#)
            .fetch_optional(&st.pool)
            .await?
            .unwrap_or(false);
    Ok(Json(MeOut {
        id: u.id,
        email: u.email,
        display_name: r.display_name,
        is_admin: u.is_admin,
        language: r.language,
        theme: r.theme,
        fab_side: r.fab_side,
        timezone: r.timezone,
        main_currency: r.main_currency,
        totp_enabled: totp,
        has_password: r.has_password,
        oidc_linked: r.oidc_issuer.is_some(),
        oidc_available: st.oidc.as_ref().is_some_and(|c| {
            r.oidc_issuer
                .as_deref()
                .is_none_or(|issuer| issuer == c.issuer.as_str())
        }),
        recovery_codes_left: left,
        two_factor_required: required,
        monthly_report: r.monthly_report,
        notify_entries: r.notify_entries,
        month_start_day: r.month_start_day,
        hidden_accounts: r.hidden_accounts,
        commit: crate::COMMIT,
    }))
}

/// Control and invisible formatting characters (zero-width, bidi overrides/isolates) that could
/// make a name look like another to the people it is shown to.
fn is_unsafe_name_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{AD}' | '\u{61C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MePatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    display_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    main_currency: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    language: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    theme: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    fab_side: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    timezone: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    monthly_report: Option<Option<bool>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    notify_entries: Option<Option<bool>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    month_start_day: Option<Option<i16>>,
    /// Replaces the whole set.
    hidden_accounts: Option<Vec<Uuid>>,
}

/// `PATCH /api/me`: the caller's own settings (currency, language, theme, timezone); answers like `GET`.
#[utoipa::path(patch, path = "/me", request_body = MePatch, responses((status = 200, body = MeOut)))]
pub async fn update_me(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(r): ApiJson<MePatch>,
) -> Result<Json<MeOut>, AppError> {
    let currency = crate::util::present(r.main_currency)?;
    if currency
        .as_deref()
        .is_some_and(|c| !crate::money::MAIN_CURRENCIES.contains(&c))
    {
        return Err(AppError::Validation("invalid_currency"));
    }
    let language = crate::util::present(r.language)?;
    if language
        .as_deref()
        .is_some_and(|l| !matches!(l, "en" | "es"))
    {
        return Err(AppError::Validation("invalid_language"));
    }
    let theme = crate::util::present(r.theme)?;
    if theme
        .as_deref()
        .is_some_and(|t| !matches!(t, "dark" | "light"))
    {
        return Err(AppError::Validation("invalid_theme"));
    }
    let fab_side = crate::util::present(r.fab_side)?;
    if fab_side
        .as_deref()
        .is_some_and(|s| !matches!(s, "left" | "right"))
    {
        return Err(AppError::Validation("invalid_fab_side"));
    }
    let timezone = crate::util::present(r.timezone)?;
    if timezone
        .as_deref()
        .is_some_and(|t| crate::tz::Tz::try_parse(t).is_none())
    {
        return Err(AppError::Validation("invalid_timezone"));
    }
    let month_start_day = crate::util::present(r.month_start_day)?;
    if month_start_day.is_some_and(|d| !(1..=28).contains(&d)) {
        return Err(AppError::Validation("invalid_month_start_day"));
    }
    if r.hidden_accounts.as_ref().is_some_and(|h| h.len() > 500) {
        return Err(AppError::Validation("invalid_hidden_accounts"));
    }
    let display_name = match crate::util::present(r.display_name)? {
        Some(n) => {
            let n = n.trim().to_owned();
            if n.chars().count() > 60 || n.chars().any(is_unsafe_name_char) {
                return Err(AppError::Validation("invalid_display_name"));
            }
            Some(n)
        }
        None => None,
    };
    sqlx::query!(
        "UPDATE app_user SET main_currency = COALESCE($2, main_currency),
                display_name = COALESCE($7, display_name),
                language = COALESCE($3, language), theme = COALESCE($4, theme),
                timezone = COALESCE($5, timezone),
                monthly_report = COALESCE($6, monthly_report),
                notify_entries = COALESCE($8, notify_entries),
                month_start_day = COALESCE($9, month_start_day),
                hidden_accounts = COALESCE($10, hidden_accounts),
                fab_side = COALESCE($11, fab_side)
         WHERE id = $1",
        u.id,
        currency,
        language,
        theme,
        timezone,
        crate::util::present(r.monthly_report)?,
        display_name,
        crate::util::present(r.notify_entries)?,
        month_start_day,
        r.hidden_accounts.as_deref(),
        fab_side
    )
    .execute(&st.pool)
    .await?;
    me(State(st), u).await
}

#[derive(Serialize, ToSchema)]
pub struct SessionOut {
    id: Uuid,
    user_agent: String,
    created: String,
    last_seen: String,
    current: bool,
}

#[utoipa::path(get, path = "/me/sessions", responses((status = 200, body = Vec<SessionOut>)))]
pub async fn sessions(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<SessionOut>>, AppError> {
    let rows = sqlx::query!(
        "SELECT id, user_agent, created_at, last_seen_at FROM session WHERE user_id = $1
           AND last_seen_at > now() - CASE WHEN remember THEN interval '30 days' ELSE interval '7 days' END
           AND created_at > now() - CASE WHEN remember THEN interval '90 days' ELSE interval '30 days' END
         ORDER BY last_seen_at DESC",
        u.id
    )
    .fetch_all(&st.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| SessionOut {
                id: r.id,
                user_agent: r.user_agent,
                created: fmt_local(r.created_at, &u.timezone),
                last_seen: fmt_local(r.last_seen_at, &u.timezone),
                current: Some(r.id) == u.session_id,
            })
            .collect(),
    ))
}

#[utoipa::path(delete, path = "/me/sessions/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn revoke_session(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let n = sqlx::query!(
        "DELETE FROM session WHERE id = $1 AND user_id = $2",
        id,
        u.id
    )
    .execute(&st.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    Ok(ok())
}

#[derive(Serialize, ToSchema)]
pub struct TrustedDeviceOut {
    id: Uuid,
    user_agent: String,
    created: String,
    last_used: Option<String>,
    expires: String,
    current: bool,
}

#[utoipa::path(get, path = "/me/trusted-devices", responses((status = 200, body = Vec<TrustedDeviceOut>)))]
pub async fn trusted_devices(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    headers: HeaderMap,
) -> Result<Json<Vec<TrustedDeviceOut>>, AppError> {
    let mine = session::trust_token(&headers).map(|t| auth::hash_token(&t));
    let mut tx = crate::db::as_user(&st.pool, u.id).await?;
    let rows = sqlx::query!(
        "SELECT id, token_hash, user_agent, created_at, last_used_at, expires_at FROM trusted_device
         WHERE user_id = $1 AND expires_at > now() ORDER BY created_at DESC",
        u.id
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| TrustedDeviceOut {
                id: r.id,
                user_agent: r.user_agent,
                created: fmt_local(r.created_at, &u.timezone),
                last_used: r.last_used_at.map(|t| fmt_local(t, &u.timezone)),
                expires: fmt_local(r.expires_at, &u.timezone),
                current: mine.as_deref() == Some(r.token_hash.as_slice()),
            })
            .collect(),
    ))
}

#[utoipa::path(delete, path = "/me/trusted-devices/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn revoke_trusted_device(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = crate::db::as_user(&st.pool, u.id).await?;
    let n = sqlx::query!(
        "DELETE FROM trusted_device WHERE id = $1 AND user_id = $2",
        id,
        u.id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    audit::record(
        &mut *tx,
        Event::new(Kind::TrustedDeviceRemoved).by(u.id).ip(ip),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Re-checks the signed-in user's password; failures count toward the email lockout,
/// so a stolen session cannot be used to brute-force the password.
pub async fn verify_current(st: &AppState, u: &AuthUser, password: &str) -> Result<(), AppError> {
    if password.len() > auth::MAX_BYTES {
        return Err(AppError::Validation("password_too_long"));
    }
    let ekey = throttle::email_key(st, &u.email);
    throttle::check(&st.pool, &ekey).await?;
    let phc = sqlx::query_scalar!("SELECT password_hash FROM app_user WHERE id = $1", u.id)
        .fetch_one(&st.pool)
        .await?;
    let Some(phc) = phc else {
        return crate::oidc::verify_recent(st, u, password).await;
    };
    if !st
        .verify_pw(password, &phc, &[(&ekey, throttle::EMAIL)])
        .await?
        .0
    {
        return Err(AppError::InvalidCredentials);
    }
    throttle::clear(&st.pool, &ekey).await
}

#[derive(Deserialize, ToSchema)]
pub struct PasswordReq {
    current: String,
    new: String,
    /// Required for an OIDC-only user with local two-factor enabled.
    totp_code: Option<String>,
}

/// New password ⇒ every session (this one too) and API token is revoked; a fresh cookie is returned.
#[utoipa::path(put, path = "/me/password", request_body = PasswordReq, responses((status = 200, body = OkOut)))]
pub async fn change_password(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    headers: HeaderMap,
    ApiJson(r): ApiJson<PasswordReq>,
) -> Result<Response, AppError> {
    verify_current(&st, &u, &r.current).await?;
    auth::check_policy(&r.new, &[&u.email])?;
    let h = st.hash_pw(&r.new).await?;
    let mut tx = st.pool.begin().await?;
    let adding_password = r.current.is_empty();
    if adding_password {
        crate::routes::totp::require_second_factor(&st, &mut tx, &u, r.totp_code.as_deref())
            .await?;
    }
    let changed = sqlx::query!(
        "UPDATE app_user SET password_hash = $2,
         oidc_issuer = CASE WHEN $3 THEN oidc_issuer ELSE NULL END,
         oidc_subject = CASE WHEN $3 THEN oidc_subject ELSE NULL END
         WHERE id = $1 AND NOT disabled AND (password_hash IS NULL) = $3",
        u.id,
        h,
        adding_password,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(AppError::InvalidCredentials);
    }
    sqlx::query!("DELETE FROM session WHERE user_id = $1", u.id)
        .execute(&mut *tx)
        .await?;
    session::forget_trusted(&mut tx, u.id).await?;
    sqlx::query!("DELETE FROM api_token WHERE user_id = $1", u.id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::PasswordChanged)
            .by(u.id)
            .ip(ip)
            .detail(serde_json::json!({ "via": "settings" })),
    )
    .await?;
    tx.commit().await?;
    let cookie = session::start(&st, u.id, session::user_agent(&headers), false).await?;
    Ok(([(header::SET_COOKIE, cookie)], ok()).into_response())
}

#[derive(Deserialize, ToSchema)]
pub struct EmailReq {
    current_password: String,
    /// Required when two-factor is on; a recovery code works too.
    totp_code: Option<String>,
    new_email: String,
}

/// Changes the login email. Every other session and every API token is revoked; this session stays.
#[utoipa::path(put, path = "/me/email", request_body = EmailReq, responses((status = 200, body = MeOut)))]
pub async fn change_email(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(r): ApiJson<EmailReq>,
) -> Result<Json<MeOut>, AppError> {
    let new = crate::valid_email(&r.new_email)?;
    if new == u.email {
        return Err(AppError::Validation("email_unchanged"));
    }
    // Per user, so a stolen session cannot probe which addresses are registered.
    let probe = format!("email-change:{}", u.id);
    throttle::check(&st.pool, &probe).await?;
    verify_current(&st, &u, &r.current_password).await?;
    // Password, then 2FA, then the write, in one transaction: a taken address (unique violation)
    // rolls the spent code back, and 409 is only ever answered after full re-authentication.
    let mut tx = st.pool.begin().await?;
    crate::routes::totp::require_second_factor(&st, &mut tx, &u, r.totp_code.as_deref()).await?;
    // The old address joins `former_emails` (newest 5 kept, never the current one).
    match sqlx::query!(
        "UPDATE app_user SET email = $2,
                former_emails = COALESCE((SELECT array_agg(e ORDER BY n) FROM (
                    SELECT e, n FROM unnest(array_remove(array_append(array_remove(former_emails, $3), $3), $2))
                        WITH ORDINALITY AS t(e, n) ORDER BY n DESC LIMIT 5) last5), '{}')
         WHERE id = $1",
        u.id,
        new,
        u.email
    )
        .execute(&mut *tx)
        .await
    {
        Ok(_) => {}
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("23505") => {
            drop(tx);
            throttle::fail(&st.pool, &probe, throttle::EMAIL).await?;
            return Err(AppError::Conflict("email_unavailable"));
        }
        Err(e) => return Err(e.into()),
    }
    sqlx::query!(
        "DELETE FROM session WHERE user_id = $1 AND id IS DISTINCT FROM $2",
        u.id,
        u.session_id
    )
    .execute(&mut *tx)
    .await?;
    session::forget_trusted(&mut tx, u.id).await?;
    sqlx::query!("DELETE FROM api_token WHERE user_id = $1", u.id)
        .execute(&mut *tx)
        .await?;
    // Lock state of the old address must not follow the account or linger on a reusable address.
    sqlx::query!(
        "DELETE FROM login_throttle WHERE key = $1",
        throttle::email_key(&st, &u.email)
    )
    .execute(&mut *tx)
    .await?;
    audit::record(&mut *tx, Event::new(Kind::EmailChanged).by(u.id).ip(ip)).await?;
    tx.commit().await?;
    tracing::info!(user = %u.id, "audit: email changed");
    // The email is already changed: a notification failure must not turn that into an error.
    if let Err(e) = crate::notify::create_for(
        &st,
        u.id,
        crate::notify::New {
            kind: crate::notify::Kind::EmailChanged,
            name: "",
            ref_kind: None,
            ref_id: None,
            dedup_key: format!("email_changed:{}", Uuid::new_v4()),
        },
        crate::notify::Fanout::All,
    )
    .await
    {
        tracing::warn!(error = ?e, user = %u.id, "email change notification failed");
    }
    me(State(st), AuthUser { email: new, ..u }).await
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
    async fn try_login(
        st: &crate::AppState,
        email: &str,
        pw: &str,
    ) -> (StatusCode, serde_json::Value) {
        let (s, _, b) = call(
            app(st),
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({"email": email, "password": pw})),
        )
        .await;
        (s, b)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn wrong_password_and_unknown_email_look_identical(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let wrong = try_login(&st, "a@x.io", "nope nope nope").await;
        let unknown = try_login(&st, "zz@x.io", "nope nope nope").await;
        assert_eq!(wrong, unknown);
        assert_eq!(wrong.0, StatusCode::UNAUTHORIZED);
        assert_eq!(wrong.1["code"], "invalid_credentials");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn login_email_is_trimmed_and_case_insensitive(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "ana@example.com", PW, false).await;
        assert_eq!(
            try_login(&st, " Ana@Example.com ", PW).await.0,
            StatusCode::OK
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn login_rejects_huge_password_fast(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let t = std::time::Instant::now();
        let (s, b) = try_login(&st, "a@x.io", &"x".repeat(1_000_000)).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("password_too_long"))
        );
        assert!(t.elapsed() < std::time::Duration::from_millis(500));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn old_pw_session_cookie_is_unauthenticated_not_500(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let old = c.replace("__Host-cc_session=", "__Host-pw_session=");
        let (s, _, _) = call(app(&st), Method::GET, "/api/me", Some(&old), None).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn cookie_flags_and_hash_only_storage(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let (s, h, _) = call(
            app(&st),
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({"email":"a@x.io","password":PW})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let c = h.get("set-cookie").unwrap().to_str().unwrap();
        for flag in [
            "__Host-cc_session=",
            "Path=/",
            "Secure",
            "HttpOnly",
            "SameSite=Strict",
        ] {
            assert!(c.contains(flag), "{c}");
        }
        let token = c
            .split(';')
            .next()
            .unwrap()
            .trim_start_matches("__Host-cc_session=");
        let stored: Vec<u8> = sqlx::query_scalar!("SELECT token_hash FROM session")
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(stored, auth::hash_token(token));
        assert!(!stored.windows(token.len()).any(|w| w == token.as_bytes()));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn me_logout_and_each_login_is_a_new_session(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c1 = login(app(&st), "a@x.io", PW).await;
        let c2 = login(app(&st), "a@x.io", PW).await;
        assert_ne!(c1, c2);
        let (s, _, me) = call(app(&st), Method::GET, "/api/me", Some(&c1), None).await;
        assert_eq!((s, me["email"].as_str()), (StatusCode::OK, Some("a@x.io")));
        assert_eq!(
            call(app(&st), Method::POST, "/api/auth/logout", Some(&c1), None)
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c1), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c2), None)
                .await
                .0,
            StatusCode::OK
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn idle_session_expires(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        sqlx::query!("UPDATE session SET last_seen_at = now() - interval '7 days 1 minute'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let c = login(app(&st), "a@x.io", PW).await;
        sqlx::query!("UPDATE session SET created_at = now() - interval '30 days 1 minute'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn lockout_with_backoff(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        for _ in 0..5 {
            assert_eq!(
                try_login(&st, "a@x.io", "nope nope nope").await.0,
                StatusCode::UNAUTHORIZED
            );
        }
        let (s, b) = try_login(&st, "a@x.io", PW).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, Some("too_many_attempts"))
        );
        let lock: f64 = sqlx::query_scalar!(r#"SELECT EXTRACT(EPOCH FROM locked_until - now())::float8 AS "s!" FROM login_throttle WHERE key = $1"#, crate::throttle::email_key(&st, "a@x.io")).fetch_one(&st.pool).await.unwrap();
        assert!(lock > 20.0 && lock <= 30.0, "first lock ~30 s, got {lock}");
        sqlx::query!("UPDATE login_throttle SET locked_until = now() - interval '1 second'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            try_login(&st, "a@x.io", "nope nope nope").await.0,
            StatusCode::UNAUTHORIZED
        );
        let lock2: f64 = sqlx::query_scalar!(r#"SELECT EXTRACT(EPOCH FROM locked_until - now())::float8 AS "s!" FROM login_throttle WHERE key = $1"#, crate::throttle::email_key(&st, "a@x.io")).fetch_one(&st.pool).await.unwrap();
        assert!(lock2 > 50.0, "second lock doubles, got {lock2}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disabled_user_cannot_log_in_or_use_session(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        sqlx::query!("UPDATE app_user SET disabled = true WHERE id = $1", u)
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            try_login(&st, "a@x.io", PW).await.1["code"],
            "invalid_credentials"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn cross_origin_post_refused(pool: PgPool) {
        let st = state(pool);
        for origin in [Some("https://evil.example"), None] {
            let mut req = axum::http::Request::post("/api/auth/login").header("host", "localhost");
            if let Some(o) = origin {
                req = req.header("origin", o);
            }
            let req = req
                .header("content-type", "application/json")
                .body(axum::body::Body::from(r#"{"email":"a","password":"b"}"#))
                .unwrap();
            let res = tower::ServiceExt::oneshot(app(&st), req).await.unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{origin:?}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn old_params_are_rehashed_on_login(pool: PgPool) {
        let st = state(pool);
        let weak = auth::PasswordHasher::with_params(vec![9; 32], 512, 1, 1).unwrap();
        let h = weak.hash(PW).unwrap();
        sqlx::query!(
            "INSERT INTO app_user (email, password_hash) VALUES ('a@x.io', $1)",
            h
        )
        .execute(&st.pool)
        .await
        .unwrap();
        login(app(&st), "a@x.io", PW).await;
        let now = sqlx::query_scalar!("SELECT password_hash FROM app_user")
            .fetch_one(&st.pool)
            .await
            .unwrap()
            .unwrap();
        assert!(now.contains("m=1024,t=1,p=1"), "{now}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sessions_list_and_revoke_other(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c1 = login(app(&st), "a@x.io", PW).await;
        let c2 = login(app(&st), "a@x.io", PW).await;
        let (_, _, list) = call(app(&st), Method::GET, "/api/me/sessions", Some(&c1), None).await;
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 2);
        let other = list.iter().find(|s| s["current"] == false).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            list[0]["last_seen"].as_str().unwrap().contains('/'),
            "formatted dd/MM/yy HH:mm"
        );
        assert_eq!(
            call(
                app(&st),
                Method::DELETE,
                &format!("/api/me/sessions/{other}"),
                Some(&c1),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c2), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn password_change_revokes_everything_else(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        let c1 = login(app(&st), "a@x.io", PW).await;
        let c2 = login(app(&st), "a@x.io", PW).await;
        sqlx::query!("INSERT INTO api_token (user_id, name, token_hash, scopes, expires_at) VALUES ($1, 't', '\\x00', '{read}', now() + interval '1 day')", u).execute(&st.pool).await.unwrap();
        let new = "orange piano river ninety";
        let (s, _, b) = call(
            app(&st),
            Method::PUT,
            "/api/me/password",
            Some(&c1),
            Some(json!({"current": "wrong wrong wrong", "new": new})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("invalid_credentials"))
        );
        let (s, _, b) = call(
            app(&st),
            Method::PUT,
            "/api/me/password",
            Some(&c1),
            Some(json!({"current": PW, "new": "short"})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("password_too_short"))
        );
        let (s, h, _) = call(
            app(&st),
            Method::PUT,
            "/api/me/password",
            Some(&c1),
            Some(json!({"current": PW, "new": new})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let c3 = h
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c1), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c2), None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(app(&st), Method::GET, "/api/me", Some(&c3), None)
                .await
                .0,
            StatusCode::OK
        );
        let n: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM api_token"#)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(n, 0);
        login(app(&st), "a@x.io", new).await;
    }

    async fn raw(
        st: &crate::AppState,
        method: Method,
        uri: &str,
        cookie: Option<&str>,
        body: String,
    ) -> (StatusCode, serde_json::Value) {
        let mut req = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("content-type", "application/json");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let res =
            tower::ServiceExt::oneshot(app(st), req.body(axum::body::Body::from(body)).unwrap())
                .await
                .unwrap();
        let status = res.status();
        let bytes = http_body_util::BodyExt::collect(res.into_body())
            .await
            .unwrap()
            .to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bad_requests_get_code_and_message_without_echo(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let canary = "leak-canary";
        let cases = [
            (
                Method::POST,
                "/api/auth/login".to_string(),
                format!(r#"{{"email": "{canary}@x.io", "password": "#),
                StatusCode::BAD_REQUEST,
                "bad_request",
            ),
            (
                Method::POST,
                "/api/auth/login".to_string(),
                format!(r#"{{"email": "{canary}@x.io"}}"#),
                StatusCode::BAD_REQUEST,
                "bad_request",
            ),
            (
                Method::DELETE,
                format!("/api/me/sessions/{canary}"),
                String::new(),
                StatusCode::BAD_REQUEST,
                "bad_request",
            ),
            (
                Method::POST,
                "/api/auth/login".to_string(),
                format!(
                    r#"{{"email": "{canary}@x.io", "password": "{}"}}"#,
                    "x".repeat(3_000_000)
                ),
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
            ),
        ];
        for (m, uri, body, status, code) in cases {
            let (s, b) = raw(&st, m, &uri, Some(&c), body).await;
            assert_eq!((s, b["code"].as_str()), (status, Some(code)), "{uri}");
            let keys: Vec<&String> = b.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["code", "message"]);
            assert!(!b.to_string().contains(canary), "{b}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn throttle_keys_never_hold_the_email(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        try_login(&st, " A@x.io", "nope nope nope").await;
        let keys: Vec<String> = sqlx::query_scalar!("SELECT key FROM login_throttle")
            .fetch_all(&st.pool)
            .await
            .unwrap();
        assert!(
            keys.contains(&crate::throttle::email_key(&st, "a@x.io")),
            "{keys:?}"
        );
        assert!(
            keys.iter().all(|k| !k.to_lowercase().contains("a@x.io")),
            "{keys:?}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn origin_falls_back_to_uri_authority_without_host(pool: PgPool) {
        let st = state(pool);
        let req = axum::http::Request::post("http://localhost/api/auth/login")
            .header("origin", "https://localhost")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                r#"{"email":"a@x.io","password":"nope nope nope"}"#,
            ))
            .unwrap();
        let res = tower::ServiceExt::oneshot(app(&st), req).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bearer_skips_origin_guard_then_needs_valid_token(pool: PgPool) {
        let st = state(pool);
        for (m, uri) in [
            (Method::POST, "/api/auth/logout"),
            (Method::POST, "/api/me/totp/setup"),
            (
                Method::DELETE,
                "/api/me/sessions/00000000-0000-0000-0000-000000000000",
            ),
        ] {
            let req = axum::http::Request::builder()
                .method(m)
                .uri(uri)
                .header("host", "localhost")
                .header("authorization", "Bearer cc_bogus")
                .body(axum::body::Body::empty())
                .unwrap();
            let res = tower::ServiceExt::oneshot(app(&st), req).await.unwrap();
            assert_eq!(
                res.status(),
                StatusCode::UNAUTHORIZED,
                "{uri}: past the origin guard, token refused"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn expired_sessions_hidden_and_purged_on_login(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        let old = login(app(&st), "a@x.io", PW).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let old_hash = auth::hash_token(old.trim_start_matches("__Host-cc_session="));
        sqlx::query!(
            "UPDATE session SET last_seen_at = now() - interval '8 days' WHERE token_hash = $1",
            old_hash
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let (_, _, list) = call(app(&st), Method::GET, "/api/me/sessions", Some(&c), None).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
        login(app(&st), "a@x.io", PW).await;
        let n: i64 = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM session WHERE user_id = $1"#,
            u
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(n, 2, "expired row deleted on login");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn throttle_rechecked_after_permit_wait(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let all = st
            .pw_permits
            .clone()
            .acquire_many_owned(crate::state::PW_PERMITS as u32)
            .await
            .unwrap();
        let pending = tokio::spawn({
            let st = st.clone();
            async move { try_login(&st, "a@x.io", PW).await }
        });
        while st.pw_inflight.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // Lock lands while the login waits for a permit (other attempts failed meanwhile).
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures, locked_until) VALUES ($1, 5, now() + interval '30 seconds')",
            crate::throttle::email_key(&st, "a@x.io")
        )
        .execute(&st.pool)
        .await
        .unwrap();
        drop(all);
        let (s, b) = pending.await.unwrap();
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::TOO_MANY_REQUESTS, Some("too_many_attempts")),
            "a correct password would have given 200 had the hash run"
        );
    }

    async fn failures(st: &crate::AppState, key: &str) -> Option<i32> {
        sqlx::query_scalar!("SELECT failures FROM login_throttle WHERE key = $1", key)
            .fetch_optional(&st.pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn dropped_login_still_counts_as_a_failure(pool: PgPool) {
        let mut st = state(pool);
        // Real Argon2 params, so the hash outlives the dropped request.
        st.hasher = std::sync::Arc::new(
            auth::PasswordHasher::with_params(vec![9; 32], 65536, 3, 1).unwrap(),
        );
        make_user(&st, "a@x.io", PW, false).await;
        let key = crate::throttle::email_key(&st, "a@x.io");
        let pending = tokio::spawn({
            let st = st.clone();
            async move { try_login(&st, "a@x.io", PW).await }
        });
        // Correct password: before the fix nothing was ever recorded for it.
        let t = std::time::Instant::now();
        while failures(&st, &key).await.unwrap_or(0) < 1 {
            assert!(t.elapsed().as_secs() < 30, "attempt never recorded");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        pending.abort(); // client hangs up mid-hash
        assert!(pending.await.unwrap_err().is_cancelled());
        while st.pw_permits.available_permits() < crate::state::PW_PERMITS {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(failures(&st, &key).await.unwrap_or(0) >= 1);
        // The write runs in its own task, so it lands even though the request was dropped.
        while failures(&st, "ip:unknown").await.unwrap_or(0) < 1 {
            assert!(
                t.elapsed().as_secs() < 30,
                "ip attempt lost with the request"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn successful_logins_and_totp_prompts_do_not_count(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        for _ in 0..crate::throttle::IP + 1 {
            login(app(&st), "a@x.io", PW).await;
        }
        assert_eq!(failures(&st, "ip:unknown").await.unwrap_or(0), 0);
        crate::secrets::put(&st, Some(u), "totp_seed", &[7; 20])
            .await
            .unwrap();
        for _ in 0..crate::throttle::EMAIL + 1 {
            assert_eq!(
                try_login(&st, "a@x.io", PW).await.1["code"],
                "totp_required"
            );
        }
        let key = crate::throttle::email_key(&st, "a@x.io");
        assert_eq!(failures(&st, &key).await.unwrap_or(0), 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn expired_ip_lock_does_not_relock_on_correct_login(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures, locked_until) VALUES ('ip:unknown', 25, now() - interval '1 second')"
        )
        .execute(&st.pool)
        .await
        .unwrap();
        assert_eq!(try_login(&st, "a@x.io", PW).await.0, StatusCode::OK);
        let locked: bool = sqlx::query_scalar!(
            r#"SELECT COALESCE(locked_until > now(), false) AS "l!" FROM login_throttle WHERE key = 'ip:unknown'"#
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert!(!locked, "a correct login re-locked the IP");
        assert_eq!(
            try_login(&st, "b@x.io", "nope nope nope").await.0,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn wrong_method_is_json_405(pool: PgPool) {
        let st = state(pool);
        let (s, h, b) = call(app(&st), Method::GET, "/api/auth/login", None, None).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::METHOD_NOT_ALLOWED, Some("method_not_allowed"))
        );
        assert!(b["message"].is_string());
        assert_eq!(h.get("allow").unwrap(), "POST");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn patch_me_settings(pool: PgPool) {
        let st = state(pool);
        let fx = shared_fixture(&st).await;
        let a = app(&st);
        let c = login(a.clone(), "owner@x.io", PW).await;
        let patch =
            |b: serde_json::Value| call(a.clone(), Method::PATCH, "/api/me", Some(&c), Some(b));
        let (s, _, b) = patch(json!({"theme": "light"})).await;
        assert_eq!((s, b["theme"].as_str()), (StatusCode::OK, Some("light")));
        let (_, _, b) = call(a.clone(), Method::GET, "/api/me", Some(&c), None).await;
        assert_eq!(
            (b["theme"].as_str(), b["language"].as_str()),
            (Some("light"), Some("en"))
        );
        let (_, _, b) = call(a.clone(), Method::GET, "/api/me", Some(&c), None).await;
        assert_eq!(b["fab_side"].as_str(), Some("right"));
        let (s, _, b) = patch(json!({"fab_side": "left"})).await;
        assert_eq!((s, b["fab_side"].as_str()), (StatusCode::OK, Some("left")));
        for (body, code) in [
            (
                json!({"hidden_accounts": vec![uuid::Uuid::nil(); 501]}),
                "invalid_hidden_accounts",
            ),
            (json!({"language": "pt"}), "invalid_language"),
            (json!({"theme": "blue"}), "invalid_theme"),
            (json!({"fab_side": "top"}), "invalid_fab_side"),
            (json!({"timezone": "Mars/Base"}), "invalid_timezone"),
            (json!({"timezone": "america/new_york"}), "invalid_timezone"),
            (json!({"month_start_day": 0}), "invalid_month_start_day"),
            (json!({"month_start_day": 29}), "invalid_month_start_day"),
        ] {
            let (s, _, b) = patch(body).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code))
            );
        }
        let (s, _, b) = patch(json!({"month_start_day": 15})).await;
        assert_eq!(
            (s, b["month_start_day"].as_i64()),
            (StatusCode::OK, Some(15))
        );
        let (s, _, b) = patch(json!({"month_start_day": 1})).await;
        assert_eq!(
            (s, b["month_start_day"].as_i64()),
            (StatusCode::OK, Some(1))
        );
        let (s, _, b) = patch(json!({"language": "es", "timezone": "America/New_York"})).await;
        assert_eq!((s, b["language"].as_str()), (StatusCode::OK, Some("es")));
        // 2026-10-15T18:00Z is 14:00 in New York (EDT), 12:00 in Costa Rica.
        let (_, _, b) = call(a, Method::GET, "/api/entries?month=2026-10", Some(&c), None).await;
        assert_eq!(
            b[0]["when"].as_str(),
            Some("15/10/26 14:00"),
            "{}",
            fx.entry
        );
    }

    const NEW: &str = "new@x.io";
    fn put_email(
        st: &crate::AppState,
        c: &str,
        body: serde_json::Value,
    ) -> impl std::future::Future<Output = (StatusCode, serde_json::Value)> {
        let a = app(st);
        let c = c.to_owned();
        async move {
            let (s, _, b) = call(a, Method::PUT, "/api/me/email", Some(&c), Some(body)).await;
            (s, b)
        }
    }
    /// Code for the window `offset` seconds from now (30 = the next one, inside the allowed skew).
    fn totp_code(seed: &[u8], offset: u64) -> String {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + offset;
        totp_rs::TOTP::new(
            totp_rs::Algorithm::SHA1,
            6,
            1,
            30,
            seed.to_vec(),
            Some("CoinCraft".into()),
            "a@x.io".into(),
        )
        .unwrap()
        .generate(now)
    }

    async fn login_totp(st: &crate::AppState, email: &str, seed: &[u8]) -> String {
        let (s, h, _) = call(
            app(st),
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({"email": email, "password": PW, "totp": totp_code(seed, 0)})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        h["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn display_name_is_trimmed_validated_and_returned(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let patch = |n: &str| {
            call(
                app(&st),
                Method::PATCH,
                "/api/me",
                Some(&c),
                Some(json!({"display_name": n})),
            )
        };
        let (s, _, b) = patch("  Ana Mora ").await;
        assert_eq!(
            (s, b["display_name"].as_str()),
            (StatusCode::OK, Some("Ana Mora"))
        );
        for bad in [
            "x".repeat(61),
            "a\u{0}b".into(),
            "tab\there".into(),
            "line\nbreak".into(),
            "a\u{202E}b".into(),
            "a\u{2067}b".into(),
            "a\u{200B}b".into(),
            "a\u{FEFF}b".into(),
            "a\u{2060}b".into(),
        ] {
            let (s, _, b) = patch(&bad).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_display_name"))
            );
        }
        let (s, _, b) = patch(&"é".repeat(60)).await;
        assert_eq!(s, StatusCode::OK, "60 characters, not bytes: {b}");
        let (_, _, b) = patch("   ").await;
        assert_eq!(
            b["display_name"].as_str(),
            Some(""),
            "empty falls back to the email name"
        );
        let (_, _, b) = call(app(&st), Method::GET, "/api/me", Some(&c), None).await;
        assert_eq!(b["display_name"].as_str(), Some(""));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn email_change_moves_login_and_revokes_others(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        let other = make_user(&st, "b@x.io", PW, false).await;
        let cur = login(app(&st), "a@x.io", PW).await;
        let elsewhere = login(app(&st), "a@x.io", PW).await;
        let bob = login(app(&st), "b@x.io", PW).await;
        sqlx::query!(
            "INSERT INTO api_token (user_id, name, token_hash, scopes, expires_at)
             VALUES ($1, 't', '\\x01', ARRAY['entries:read'], now() + interval '1 day')",
            u
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let old_key = crate::throttle::email_key(&st, "a@x.io");
        sqlx::query!(
            "INSERT INTO login_throttle (key, failures) VALUES ($1, 2)",
            old_key
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let (s, b) = put_email(
            &st,
            &cur,
            json!({"current_password": PW, "new_email": " New@X.io "}),
        )
        .await;
        assert_eq!((s, b["email"].as_str()), (StatusCode::OK, Some(NEW)));
        assert_eq!(
            failures(&st, &old_key).await.unwrap_or(0),
            0,
            "old throttle key cleared"
        );
        assert_eq!(
            try_login(&st, "a@x.io", PW).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(try_login(&st, NEW, PW).await.0, StatusCode::OK);
        let me_of = |c: String| {
            let a = app(&st);
            async move { call(a, Method::GET, "/api/me", Some(&c), None).await.0 }
        };
        assert_eq!(me_of(cur).await, StatusCode::OK, "current session kept");
        assert_eq!(me_of(elsewhere).await, StatusCode::UNAUTHORIZED);
        assert_eq!(me_of(bob).await, StatusCode::OK, "other users untouched");
        let tokens = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM api_token WHERE user_id = $1"#,
            u
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(tokens, 0);
        let mut tx = crate::db::as_user(&st.pool, u).await.unwrap();
        let n = sqlx::query!("SELECT kind, name FROM notification WHERE owner_id = $1", u)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!((n.kind.as_str(), n.name.as_str()), ("email_changed", ""));
        let _ = other;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn email_change_refusals(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        make_user(&st, "taken@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        let (s, b) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "new_email": "taken@x.io"}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("email_unavailable"))
        );
        for (new, code) in [("A@x.io ", "email_unchanged"), ("nope", "invalid_email")] {
            let (s, b) =
                put_email(&st, &c, json!({"current_password": PW, "new_email": new})).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code))
            );
        }
        // Wrong password is refused and counts toward the lockout.
        for _ in 0..crate::throttle::EMAIL {
            let (s, _) = put_email(
                &st,
                &c,
                json!({"current_password": "wrong wrong wrong", "new_email": NEW}),
            )
            .await;
            assert_eq!(s, StatusCode::UNAUTHORIZED);
        }
        let (s, _) = put_email(&st, &c, json!({"current_password": PW, "new_email": NEW})).await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            try_login(&st, "a@x.io", PW).await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn email_change_probing_taken_addresses_is_throttled(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        make_user(&st, "taken@x.io", PW, false).await;
        let c = login(app(&st), "a@x.io", PW).await;
        for _ in 0..crate::throttle::EMAIL {
            let (s, _) = put_email(
                &st,
                &c,
                json!({"current_password": PW, "new_email": "taken@x.io"}),
            )
            .await;
            assert_eq!(s, StatusCode::CONFLICT);
        }
        let (s, _) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "new_email": "taken@x.io"}),
        )
        .await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn email_change_needs_the_second_factor(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        let seed = [7u8; 20];
        crate::secrets::put(&st, Some(u), "totp_seed", &seed)
            .await
            .unwrap();
        let c = login_totp(&st, "a@x.io", &seed).await;
        let (s, b) = put_email(&st, &c, json!({"current_password": PW, "new_email": NEW})).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        let (s, b) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "totp_code": "000000", "new_email": NEW}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("totp_invalid"))
        );
        assert_eq!(
            try_login(&st, NEW, PW).await.0,
            StatusCode::UNAUTHORIZED,
            "nothing changed"
        );
        // The login consumed this time step; the next window is within the allowed skew.
        let code = totp_code(&seed, 30);
        let (s, b) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "totp_code": code, "new_email": NEW}),
        )
        .await;
        assert_eq!((s, b["email"].as_str()), (StatusCode::OK, Some(NEW)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn email_change_accepts_a_recovery_code_once(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        crate::secrets::put(&st, Some(u), "totp_seed", &[7; 20])
            .await
            .unwrap();
        let h = auth::hash_token(&auth::normalize_recovery("abcd-efgh"));
        sqlx::query!(
            "INSERT INTO recovery_code (user_id, code_hash) VALUES ($1, $2)",
            u,
            h
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let c = login_totp(&st, "a@x.io", &[7; 20]).await;
        let body = json!({"current_password": PW, "totp_code": "abcd-efgh", "new_email": NEW});
        assert_eq!(put_email(&st, &c, body.clone()).await.0, StatusCode::OK);
        let body = json!({"current_password": PW, "totp_code": "abcd-efgh", "new_email": "c@x.io"});
        assert_eq!(
            put_email(&st, &c, body).await.0,
            StatusCode::BAD_REQUEST,
            "used code"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn email_change_needs_a_session(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let (s, _, _) = call(
            app(&st),
            Method::PUT,
            "/api/me/email",
            None,
            Some(json!({"current_password": PW, "new_email": NEW})),
        )
        .await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn wrong_second_factor_codes_lock_email_change_even_with_the_right_password(
        pool: PgPool,
    ) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        let seed = [7u8; 20];
        crate::secrets::put(&st, Some(u), "totp_seed", &seed)
            .await
            .unwrap();
        let c = login_totp(&st, "a@x.io", &seed).await;
        for _ in 0..crate::throttle::EMAIL {
            let (s, _) = put_email(
                &st,
                &c,
                json!({"current_password": PW, "totp_code": "000000", "new_email": NEW}),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
        }
        let (s, _) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "totp_code": totp_code(&seed, 30), "new_email": NEW}),
        )
        .await;
        assert_eq!(
            s,
            StatusCode::TOO_MANY_REQUESTS,
            "a right code is refused while locked"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn taken_email_does_not_burn_a_recovery_code(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        make_user(&st, "taken@x.io", PW, false).await;
        crate::secrets::put(&st, Some(u), "totp_seed", &[7; 20])
            .await
            .unwrap();
        let h = auth::hash_token(&auth::normalize_recovery("abcd-efgh"));
        sqlx::query!(
            "INSERT INTO recovery_code (user_id, code_hash) VALUES ($1, $2)",
            u,
            h
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let c = login_totp(&st, "a@x.io", &[7; 20]).await;
        let (s, _) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "totp_code": "abcd-efgh", "new_email": "taken@x.io"}),
        )
        .await;
        assert_eq!(s, StatusCode::CONFLICT);
        let unused = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM recovery_code WHERE user_id = $1 AND used_at IS NULL"#,
            u
        )
        .fetch_one(&st.pool)
        .await
        .unwrap();
        assert_eq!(unused, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn former_emails_stay_in_the_anonymizer_map_newest_five(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "e0@x.io", PW, false).await;
        let c = login(app(&st), "e0@x.io", PW).await;
        for i in 1..=7 {
            let (s, _) = put_email(
                &st,
                &c,
                json!({"current_password": PW, "new_email": format!("e{i}@x.io")}),
            )
            .await;
            assert_eq!(s, StatusCode::OK);
        }
        // Back to an old address: it is current again, not "former".
        let (s, _) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "new_email": "e5@x.io"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let mut tx = crate::db::as_user(&st.pool, u).await.unwrap();
        let mut emails = crate::bank_import::store::user_map(&mut tx)
            .await
            .unwrap()
            .emails;
        emails.sort();
        assert_eq!(
            emails,
            [
                "e2@x.io", "e3@x.io", "e4@x.io", "e5@x.io", "e6@x.io", "e7@x.io"
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn taken_email_is_not_revealed_before_the_second_factor(pool: PgPool) {
        let st = state(pool);
        let u = make_user(&st, "a@x.io", PW, false).await;
        make_user(&st, "taken@x.io", PW, false).await;
        crate::secrets::put(&st, Some(u), "totp_seed", &[7; 20])
            .await
            .unwrap();
        let c = login_totp(&st, "a@x.io", &[7; 20]).await;
        let (s, b) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "new_email": "taken@x.io"}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("totp_required"))
        );
        let (s, b) = put_email(
            &st,
            &c,
            json!({"current_password": PW, "totp_code": "000000", "new_email": "taken@x.io"}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("totp_invalid"))
        );
    }

    async fn login_remember(st: &crate::AppState, remember: bool) -> (String, String) {
        let (s, h, _) = call(
            app(st),
            Method::POST,
            "/api/auth/login",
            None,
            Some(json!({"email": "a@x.io", "password": PW, "remember": remember})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let c = h.get("set-cookie").unwrap().to_str().unwrap().to_string();
        (c.split(';').next().unwrap().to_string(), c)
    }
    async fn me_status(st: &crate::AppState, c: &str) -> StatusCode {
        call(app(st), Method::GET, "/api/me", Some(c), None).await.0
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn remembered_session_lives_30_idle_and_90_total(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let (c, header) = login_remember(&st, true).await;
        assert!(header.contains("Max-Age=7776000"), "{header}");
        sqlx::query!("UPDATE session SET last_seen_at = now() - interval '8 days'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(me_status(&st, &c).await, StatusCode::OK);
        sqlx::query!("UPDATE session SET last_seen_at = now() - interval '31 days'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(me_status(&st, &c).await, StatusCode::UNAUTHORIZED);
        let (c, _) = login_remember(&st, true).await;
        sqlx::query!("UPDATE session SET created_at = now() - interval '89 days'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(me_status(&st, &c).await, StatusCode::OK);
        sqlx::query!("UPDATE session SET created_at = now() - interval '91 days'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(me_status(&st, &c).await, StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn plain_session_keeps_7_idle_and_30_total(pool: PgPool) {
        let st = state(pool);
        make_user(&st, "a@x.io", PW, false).await;
        let (c, header) = login_remember(&st, false).await;
        assert!(header.contains("Max-Age=2592000"), "{header}");
        sqlx::query!("UPDATE session SET last_seen_at = now() - interval '8 days'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(me_status(&st, &c).await, StatusCode::UNAUTHORIZED);
        let (c, _) = login_remember(&st, false).await;
        sqlx::query!("UPDATE session SET created_at = now() - interval '31 days'")
            .execute(&st.pool)
            .await
            .unwrap();
        assert_eq!(me_status(&st, &c).await, StatusCode::UNAUTHORIZED);
        // The purge at the next login drops a remembered session only by its own limits.
        let (_, _) = login_remember(&st, true).await;
        let (_, _) = login_remember(&st, false).await;
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM session"#)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(n, 2);
    }
}
