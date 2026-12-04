//! CoinCraft as an OIDC relying party. MCP's authorization server lives in oauth.rs.
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    error::{ApiJson, ApiQuery, AppError},
    routes::{OkOut, auth::verify_current, ok, totp::require_second_factor},
    session::{self, AuthUser, SessionUser},
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, TokenResponse,
    core::{CoreAuthPrompt, CoreAuthenticationFlow, CoreClient, CoreProviderMetadata},
};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use utoipa::ToSchema;
use uuid::Uuid;

const COOKIE: &str = "__Host-coincraft_oidc";
const SETTINGS: &str = "/settings?tab=security";
const STARTS_PER_MINUTE: i32 = 20;
type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

pub struct Config {
    pub(crate) issuer: IssuerUrl,
    client_id: String,
    secret: SecretString,
    callback: RedirectUrl,
    http: reqwest::Client,
    allow_provisioning: bool,
}

impl Config {
    pub(crate) fn from_env() -> Result<Option<Arc<Self>>, String> {
        if !env_switch("COINCRAFT_OIDC_ENABLED")? {
            return Ok(None);
        }
        let allow_provisioning = env_switch("COINCRAFT_OIDC_ALLOW_PROVISIONING")?;
        let required = |key: &str| {
            std::env::var(key)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| format!("{key} is required when OIDC is enabled"))
        };
        let issuer = issuer_url(required("COINCRAFT_OIDC_ISSUER")?)
            .ok_or("COINCRAFT_OIDC_ISSUER must be an HTTPS issuer URL")?;
        let base = required("COINCRAFT_OIDC_ORIGIN")?;
        let origin = reqwest::Url::parse(&base).map_err(|_| "Invalid COINCRAFT_OIDC_ORIGIN")?;
        if !https(&origin) || origin.path() != "/" || origin.query().is_some() {
            return Err("COINCRAFT_OIDC_ORIGIN must be the HTTPS CoinCraft origin".into());
        }
        let callback = RedirectUrl::from_url(
            origin
                .join("/api/auth/oidc/callback")
                .map_err(|_| "Invalid COINCRAFT_OIDC_ORIGIN")?,
        );
        let path = std::env::var("COINCRAFT_OIDC_SECRET_FILE")
            .unwrap_or_else(|_| "/run/secrets/coincraft_oidc_client_secret".into());
        let secret = std::fs::read_to_string(path).map_err(|_| "Cannot read OIDC client secret")?;
        if secret.trim().is_empty() {
            return Err("OIDC client secret is empty".into());
        }
        let mut http = crate::tls::http_client()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8));
        if let Ok(path) = std::env::var("COINCRAFT_OIDC_CA_FILE")
            && !path.is_empty()
        {
            let pem = std::fs::read(path).map_err(|_| "Cannot read OIDC CA file")?;
            let certificates = reqwest::Certificate::from_pem_bundle(&pem)
                .map_err(|_| "OIDC CA file must contain PEM certificates")?;
            if certificates.is_empty() {
                return Err("OIDC CA file must contain PEM certificates".into());
            }
            for certificate in certificates {
                http = http.add_root_certificate(certificate);
            }
        }
        Ok(Some(Arc::new(Self {
            issuer,
            client_id: required("COINCRAFT_OIDC_CLIENT_ID")?,
            secret: secret.trim().to_owned().into(),
            callback,
            http: http.build().map_err(|_| "Cannot build OIDC HTTP client")?,
            allow_provisioning,
        })))
    }

    async fn client(&self) -> Result<Client, AppError> {
        let metadata = CoreProviderMetadata::discover_async(self.issuer.clone(), &self.http)
            .await
            .map_err(|_| AppError::BadGateway("oidc_unavailable"))?;
        if !https(metadata.authorization_endpoint().url())
            || !metadata.token_endpoint().is_some_and(|u| https(u.url()))
        {
            return Err(AppError::BadGateway("oidc_unavailable"));
        }
        Ok(CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(self.client_id.clone()),
            Some(ClientSecret::new(self.secret.expose_secret().to_owned())),
        )
        .set_redirect_uri(self.callback.clone()))
    }
}

fn env_switch(key: &str) -> Result<bool, String> {
    match std::env::var(key).as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("" | "0") => Ok(false),
        Ok("1") => Ok(true),
        _ => Err(format!("{key} must be 0 or 1")),
    }
}

fn https(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

pub(crate) fn issuer_url(value: String) -> Option<IssuerUrl> {
    IssuerUrl::new(value)
        .ok()
        .filter(|issuer| https(issuer.url()) && issuer.url().query().is_none())
}

pub(crate) fn valid_subject(subject: &str) -> bool {
    !subject.is_empty() && subject.len() <= 255 && subject.is_ascii() && !subject.contains('\0')
}

fn config(st: &AppState) -> Result<&Config, AppError> {
    st.oidc.as_deref().ok_or(AppError::NotFound)
}

#[derive(Serialize, Deserialize)]
enum Intent {
    Login { remember: bool, next: String },
    Link { sid: Uuid, user: Uuid },
    Reauth { sid: Uuid, user: Uuid, next: String },
}

#[derive(Serialize, Deserialize)]
struct Challenge {
    intent: Intent,
    state_hash: Vec<u8>,
    nonce: String,
    verifier: String,
    started: i64,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    intent: Intent,
    issuer: String,
    client_id: String,
    subject: String,
    verified_email: Option<String>,
}

impl Pending {
    fn verified_email(&self) -> Result<&str, AppError> {
        self.verified_email
            .as_deref()
            .ok_or(AppError::Validation("oidc_email_required"))
    }
}

#[derive(Serialize, Deserialize)]
enum Flow {
    Challenge(Challenge),
    Pending(Pending),
}

fn pack(flow: Flow) -> Result<String, AppError> {
    serde_json::to_string(&flow).map_err(|_| AppError::Internal)
}

fn unpack(payload: &str) -> Result<Flow, AppError> {
    serde_json::from_str(payload).map_err(|_| AppError::Internal)
}

fn no_cache(response: impl IntoResponse) -> Response {
    let mut response = response.into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    response
}

#[derive(Serialize, ToSchema)]
pub struct OidcStatus {
    enabled: bool,
}

#[utoipa::path(get, path = "/auth/oidc", responses((status = 200, body = OidcStatus)))]
pub async fn status(State(st): State<AppState>) -> Json<OidcStatus> {
    Json(OidcStatus {
        enabled: st.oidc.is_some(),
    })
}

#[derive(Deserialize, ToSchema)]
pub struct OidcStart {
    remember: bool,
    next: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct OidcNavigation {
    url: String,
}

fn local_path(path: Option<&str>, fallback: &str) -> String {
    path.filter(|p| {
        p.starts_with('/')
            && !p.starts_with("//")
            && !p.contains('\\')
            && !p.chars().any(char::is_control)
            && p.len() <= 2048
    })
    .unwrap_or(fallback)
    .to_owned()
}

#[utoipa::path(post, path = "/auth/oidc/start", request_body = OidcStart, responses((status = 200, body = OidcNavigation), (status = 429, description = "Too many OIDC sign-in starts", body = crate::error::ErrorBody)))]
pub async fn start(
    State(st): State<AppState>,
    ip: ClientIp,
    headers: HeaderMap,
    ApiJson(req): ApiJson<OidcStart>,
) -> Result<Response, AppError> {
    begin(
        &st,
        ip,
        &headers,
        Intent::Login {
            remember: req.remember,
            next: local_path(req.next.as_deref(), "/"),
        },
    )
    .await
}

#[derive(Deserialize, ToSchema)]
pub struct OidcLink {
    password: String,
    totp_code: Option<String>,
}

fn sid(u: &AuthUser) -> Result<Uuid, AppError> {
    u.session_id.ok_or(AppError::Forbidden)
}

#[utoipa::path(post, path = "/me/oidc", request_body = OidcLink, responses((status = 200, body = OidcNavigation)))]
pub async fn link(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    headers: HeaderMap,
    ApiJson(req): ApiJson<OidcLink>,
) -> Result<Response, AppError> {
    config(&st)?;
    let available = sqlx::query_scalar!(r#"SELECT (password_hash IS NOT NULL AND oidc_issuer IS NULL) AS "available!" FROM app_user WHERE id = $1"#, u.id)
        .fetch_one(&st.pool).await?;
    if !available {
        return Err(AppError::Conflict("oidc_conflict"));
    }
    verify_link_factor(&st, &u, &req).await?;
    begin(
        &st,
        ip,
        &headers,
        Intent::Link {
            sid: sid(&u)?,
            user: u.id,
        },
    )
    .await
}

#[utoipa::path(delete, path = "/me/oidc", request_body = OidcLink, responses((status = 200, body = OkOut)))]
pub async fn unlink(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(req): ApiJson<OidcLink>,
) -> Result<Json<OkOut>, AppError> {
    verify_link_factor(&st, &u, &req).await?;
    let mut tx = st.pool.begin().await?;
    let changed = sqlx::query!("UPDATE app_user SET oidc_issuer = NULL, oidc_subject = NULL WHERE id = $1 AND NOT disabled AND password_hash IS NOT NULL AND oidc_issuer IS NOT NULL", u.id)
        .execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(AppError::Conflict("oidc_conflict"));
    }
    sqlx::query!(
        "DELETE FROM session WHERE user_id = $1 AND id <> $2",
        u.id,
        sid(&u)?
    )
    .execute(&mut *tx)
    .await?;
    audit::record(&mut *tx, Event::new(Kind::OidcUnlinked).by(u.id).ip(ip)).await?;
    tx.commit().await?;
    Ok(ok())
}

async fn verify_link_factor(st: &AppState, u: &AuthUser, req: &OidcLink) -> Result<(), AppError> {
    if req.password.is_empty() {
        return Err(AppError::InvalidCredentials);
    }
    verify_current(st, u, &req.password).await?;
    let mut tx = st.pool.begin().await?;
    require_second_factor(st, &mut tx, u, req.totp_code.as_deref()).await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Deserialize, ToSchema)]
pub struct OidcReauth {
    next: Option<String>,
}

#[utoipa::path(post, path = "/auth/oidc/reauth", request_body = OidcReauth, responses((status = 200, body = OidcNavigation)))]
pub async fn reauth(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    headers: HeaderMap,
    ApiJson(req): ApiJson<OidcReauth>,
) -> Result<Response, AppError> {
    let c = config(&st)?;
    let linked = sqlx::query_scalar!(r#"SELECT EXISTS(SELECT 1 FROM app_user WHERE id = $1 AND oidc_issuer = $2 AND password_hash IS NULL) AS "linked!""#, u.id, c.issuer.as_str())
        .fetch_one(&st.pool).await?;
    if !linked {
        return Err(AppError::Forbidden);
    }
    begin(
        &st,
        ip,
        &headers,
        Intent::Reauth {
            sid: sid(&u)?,
            user: u.id,
            next: local_path(req.next.as_deref(), SETTINGS),
        },
    )
    .await
}

async fn begin(
    st: &AppState,
    ip: ClientIp,
    headers: &HeaderMap,
    intent: Intent,
) -> Result<Response, AppError> {
    if session::bearer(headers).is_some() {
        return Err(AppError::Forbidden);
    }
    let cfg = config(st)?;
    if matches!(&intent, Intent::Login { .. }) {
        let client = ip.0.map_or_else(|| "unknown".into(), |ip| ip.to_string());
        crate::throttle::count_per_minute(
            &st.pool,
            &format!("oidc-start:{client}"),
            STARTS_PER_MINUTE,
        )
        .await?;
    }
    if let Some(ip) = ip.0 {
        crate::throttle::check(&st.pool, &format!("oidc:{ip}")).await?;
    }
    let client = cfg.client().await?;
    let (pkce, verifier) = PkceCodeChallenge::new_random_sha256();
    let mut request = client
        .authorize_url(
            CoreAuthenticationFlow::AuthorizationCode,
            CsrfToken::new_random,
            Nonce::new_random,
        )
        .add_scope(Scope::new("email".into()))
        .set_pkce_challenge(pkce);
    if matches!(intent, Intent::Link { .. } | Intent::Reauth { .. }) {
        request = request
            .set_max_age(Duration::ZERO)
            .add_prompt(CoreAuthPrompt::Login);
    }
    let (url, state, nonce) = request.url();
    let (browser, hash) = auth::new_token("").map_err(|_| AppError::Internal)?;
    let payload = pack(Flow::Challenge(Challenge {
        intent,
        state_hash: auth::hash_token(state.secret()),
        nonce: nonce.secret().to_owned(),
        verifier: verifier.secret().to_owned(),
        started: time::OffsetDateTime::now_utc().unix_timestamp(),
    }))?;
    if let Ok(previous) = browser_hash(headers) {
        sqlx::query!("DELETE FROM oidc_flow WHERE browser_hash = $1", previous)
            .execute(&st.pool)
            .await?;
    }
    sqlx::query!("DELETE FROM oidc_flow WHERE expires_at <= now()")
        .execute(&st.pool)
        .await?;
    sqlx::query!(
        "INSERT INTO oidc_flow (browser_hash, payload) VALUES ($1, $2)",
        hash,
        payload
    )
    .execute(&st.pool)
    .await?;
    Ok(no_cache((
        [(header::SET_COOKIE, flow_cookie(&browser, 600))],
        Json(OidcNavigation { url: url.into() }),
    )))
}

fn flow_cookie(browser: &str, age: u16) -> String {
    format!("{COOKIE}={browser}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={age}")
}

fn browser_hash(headers: &HeaderMap) -> Result<Vec<u8>, AppError> {
    session::cookie_value(headers, COOKIE)
        .filter(|value| !value.is_empty())
        .map(|value| auth::hash_token(&value))
        .ok_or(AppError::InvalidCredentials)
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct OidcCallback {
    code: Option<String>,
    state: String,
}

#[utoipa::path(get, path = "/auth/oidc/callback", params(OidcCallback), responses((status = 303)))]
pub async fn callback(
    State(st): State<AppState>,
    headers: HeaderMap,
    ip: ClientIp,
    ApiQuery(req): ApiQuery<OidcCallback>,
) -> Response {
    if st.oidc.is_none() {
        return AppError::NotFound.into_response();
    }
    let target = match receive(&st, &headers, ip, req).await {
        Ok(()) => "/login?oidc=finish",
        Err(_) => "/login?oidc=failed",
    };
    no_cache(Redirect::to(target))
}

async fn receive(
    st: &AppState,
    headers: &HeaderMap,
    ip: ClientIp,
    req: OidcCallback,
) -> Result<(), AppError> {
    let cfg = config(st)?;
    let hash = browser_hash(headers)?;
    let mut tx = st.pool.begin().await?;
    let payload = sqlx::query_scalar!(
        "SELECT payload FROM oidc_flow WHERE browser_hash = $1 AND expires_at > now() FOR UPDATE",
        hash
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::InvalidCredentials)?;
    let Flow::Challenge(flow) = unpack(&payload)? else {
        return Err(AppError::InvalidCredentials);
    };
    if flow.state_hash != auth::hash_token(&req.state) {
        return Err(AppError::InvalidCredentials);
    }
    sqlx::query!("DELETE FROM oidc_flow WHERE browser_hash = $1", hash)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let code = req.code.ok_or(AppError::InvalidCredentials)?;
    let pending = match exchange(cfg, flow, code).await {
        Err(AppError::InvalidCredentials) => {
            if let Some(ip) = ip.0 {
                crate::throttle::fail(&st.pool, &format!("oidc:{ip}"), crate::throttle::IP).await?;
            }
            return Err(AppError::InvalidCredentials);
        }
        result => result?,
    };
    let payload = pack(Flow::Pending(pending))?;
    sqlx::query!("INSERT INTO oidc_flow (browser_hash, payload, expires_at) VALUES ($1, $2, now() + interval '5 minutes')", hash, payload)
        .execute(&st.pool).await?;
    Ok(())
}

async fn exchange(cfg: &Config, flow: Challenge, code: String) -> Result<Pending, AppError> {
    let client = cfg.client().await?;
    let tokens = client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|_| AppError::BadGateway("oidc_unavailable"))?
        .set_pkce_verifier(PkceCodeVerifier::new(flow.verifier))
        .request_async(&cfg.http)
        .await
        .map_err(|error| match error {
            openidconnect::RequestTokenError::ServerResponse(response)
                if *response.error()
                    == openidconnect::core::CoreErrorResponseType::InvalidGrant =>
            {
                AppError::InvalidCredentials
            }
            _ => AppError::BadGateway("oidc_unavailable"),
        })?;
    let mut verifier = client.id_token_verifier();
    if matches!(flow.intent, Intent::Link { .. } | Intent::Reauth { .. }) {
        verifier = verifier.set_auth_time_verifier_fn(move |at| match at {
            Some(at)
                if at.timestamp() >= flow.started - 30
                    && at.timestamp() <= time::OffsetDateTime::now_utc().unix_timestamp() + 30 =>
            {
                Ok(())
            }
            _ => Err("Fresh authentication is required".into()),
        });
    }
    let claims = tokens
        .id_token()
        .ok_or(AppError::InvalidCredentials)?
        .claims(&verifier, &Nonce::new(flow.nonce))
        .map_err(|_| AppError::InvalidCredentials)?;
    if claims
        .authorized_party()
        .is_some_and(|client| client.as_str() != cfg.client_id)
    {
        return Err(AppError::InvalidCredentials);
    }
    if let Some(expected) = claims.access_token_hash() {
        let token = tokens.id_token().ok_or(AppError::InvalidCredentials)?;
        let actual = openidconnect::AccessTokenHash::from_token(
            tokens.access_token(),
            token
                .signing_alg()
                .map_err(|_| AppError::InvalidCredentials)?,
            token
                .signing_key(&verifier)
                .map_err(|_| AppError::InvalidCredentials)?,
        )
        .map_err(|_| AppError::InvalidCredentials)?;
        if *expected != actual {
            return Err(AppError::InvalidCredentials);
        }
    }
    let subject = claims.subject().as_str();
    if !valid_subject(subject) {
        return Err(AppError::InvalidCredentials);
    }
    Ok(Pending {
        intent: flow.intent,
        issuer: cfg.issuer.as_str().to_owned(),
        client_id: cfg.client_id.clone(),
        subject: subject.into(),
        verified_email: claims
            .email()
            .filter(|_| claims.email_verified() == Some(true))
            .and_then(|email| crate::valid_email(email.as_str()).ok()),
    })
}

#[derive(Deserialize, ToSchema)]
pub struct OidcFinish {
    totp_code: Option<String>,
}

#[utoipa::path(post, path = "/auth/oidc/finish", request_body = OidcFinish, responses((status = 200, body = OidcNavigation)))]
pub async fn finish(
    State(st): State<AppState>,
    ip: ClientIp,
    headers: HeaderMap,
    ApiJson(req): ApiJson<OidcFinish>,
) -> Result<Response, AppError> {
    let cfg = config(&st)?;
    if session::bearer(&headers).is_some() {
        return Err(AppError::Forbidden);
    }
    let hash = browser_hash(&headers)?;
    let mut tx = st.pool.begin().await?;
    let payload = sqlx::query_scalar!(
        "SELECT payload FROM oidc_flow WHERE browser_hash = $1 AND expires_at > now() FOR UPDATE",
        hash
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::InvalidCredentials)?;
    let Flow::Pending(flow) = unpack(&payload)? else {
        return Err(AppError::InvalidCredentials);
    };
    if flow.issuer != *cfg.issuer || flow.client_id != cfg.client_id {
        return Err(AppError::InvalidCredentials);
    }

    let mut cookies = vec![flow_cookie("", 0)];
    let next = match &flow.intent {
        Intent::Login { remember, next } => {
            let (user, email) = login_user(&mut tx, &flow, cfg.allow_provisioning, ip).await?;
            crate::routes::totp::require_login_factor(
                &st,
                &mut tx,
                user,
                &email,
                req.totp_code.as_deref(),
            )
            .await?;
            let ua = session::user_agent(&headers);
            cookies.push(session::start_in(&mut tx, user, ua, *remember).await?);
            sqlx::query!(
                "UPDATE app_user SET last_login_at = now() WHERE id = $1",
                user
            )
            .execute(&mut *tx)
            .await?;
            audit::record(
                &mut *tx,
                Event::new(Kind::SignIn)
                    .by(user)
                    .ip(ip)
                    .detail(serde_json::json!({ "method": "oidc", "browser": audit::browser(ua) })),
            )
            .await?;
            next
        }
        Intent::Link { sid, user } => {
            check_session(&mut tx, &headers, *sid, *user).await?;
            flow.verified_email()?;
            let changed = sqlx::query!(
                "UPDATE app_user SET oidc_issuer = $2, oidc_subject = $3
                 WHERE id = $1 AND oidc_issuer IS NULL AND password_hash IS NOT NULL",
                user,
                flow.issuer,
                flow.subject
            )
            .execute(&mut *tx)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(db) if db.is_unique_violation() => {
                    AppError::Conflict("oidc_conflict")
                }
                _ => e.into(),
            })?
            .rows_affected();
            if changed != 1 {
                return Err(AppError::Conflict("oidc_conflict"));
            }
            // The link write can wait on a concurrent deletion of the previous account.
            check_not_deleted(&mut tx, &flow).await?;
            audit::record(&mut *tx, Event::new(Kind::OidcLinked).by(*user).ip(ip)).await?;
            SETTINGS
        }
        Intent::Reauth { sid, user, next } => {
            check_session(&mut tx, &headers, *sid, *user).await?;
            let linked = sqlx::query_scalar!(r#"SELECT EXISTS (SELECT 1 FROM app_user
                WHERE id = $1 AND oidc_issuer = $2 AND oidc_subject = $3 AND password_hash IS NULL) AS "linked!""#,
                user, flow.issuer, flow.subject).fetch_one(&mut *tx).await?;
            if !linked {
                return Err(AppError::InvalidCredentials);
            }
            sqlx::query!(
                "UPDATE session SET oidc_verified_at = now() WHERE id = $1",
                sid
            )
            .execute(&mut *tx)
            .await?;
            next
        }
    };
    sqlx::query!("DELETE FROM oidc_flow WHERE browser_hash = $1", hash)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(no_cache((
        axum::response::AppendHeaders(
            cookies
                .into_iter()
                .map(|cookie| (header::SET_COOKIE, cookie)),
        ),
        Json(OidcNavigation {
            url: next.to_owned(),
        }),
    )))
}

async fn check_session(
    tx: &mut sqlx::PgConnection,
    headers: &HeaderMap,
    sid: Uuid,
    user: Uuid,
) -> Result<(), AppError> {
    let token = session::cookie_token(headers).ok_or(AppError::InvalidCredentials)?;
    // Take the user lock first, in the same order as password changes and unlink.
    sqlx::query_scalar!(
        "SELECT id FROM app_user WHERE id = $1 AND NOT disabled FOR UPDATE",
        user
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::InvalidCredentials)?;
    sqlx::query_scalar!("SELECT id FROM session WHERE id = $1 AND user_id = $2 AND token_hash = $3
        AND last_seen_at > now() - CASE WHEN remember THEN interval '30 days' ELSE interval '7 days' END
        AND created_at > now() - CASE WHEN remember THEN interval '90 days' ELSE interval '30 days' END
        FOR UPDATE", sid, user, auth::hash_token(&token))
        .fetch_optional(tx).await?.ok_or(AppError::InvalidCredentials)?;
    Ok(())
}

async fn login_user(
    tx: &mut sqlx::PgConnection,
    flow: &Pending,
    allow_provisioning: bool,
    ip: ClientIp,
) -> Result<(Uuid, String), AppError> {
    let email = flow.verified_email()?;
    // Serialize provisioning by identity so concurrent first sign-ins converge on the same user.
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))",
        flow.issuer,
        flow.subject
    )
    .execute(&mut *tx)
    .await?;
    if let Some(user) = sqlx::query!(
        "SELECT id, email, disabled FROM app_user
        WHERE oidc_issuer = $1 AND oidc_subject = $2 FOR UPDATE",
        flow.issuer,
        flow.subject
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return if user.disabled {
            Err(AppError::InvalidCredentials)
        } else {
            Ok((user.id, user.email))
        };
    }
    if !allow_provisioning {
        return Err(AppError::ForbiddenCode("oidc_provisioning_disabled"));
    }
    let id = sqlx::query_scalar!(
        "INSERT INTO app_user (email, oidc_issuer, oidc_subject)
        VALUES ($1, $2, $3) ON CONFLICT DO NOTHING RETURNING id",
        email,
        flow.issuer,
        flow.subject
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Conflict("oidc_email_in_use"))?;
    check_not_deleted(tx, flow).await?;
    audit::record(tx, Event::new(Kind::OidcAccountCreated).by(id).ip(ip)).await?;
    Ok((id, email.to_owned()))
}

async fn check_not_deleted(tx: &mut sqlx::PgConnection, flow: &Pending) -> Result<(), AppError> {
    let blocked = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM oidc_deleted_identity
            WHERE identity_hash = oidc_identity_hash($1, $2)) AS "blocked!""#,
        flow.issuer,
        flow.subject,
    )
    .fetch_one(tx)
    .await?;
    if blocked {
        Err(AppError::Forbidden)
    } else {
        Ok(())
    }
}

#[utoipa::path(post, path = "/auth/oidc/cancel", responses((status = 200, body = OkOut)))]
pub async fn cancel(State(st): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    if session::bearer(&headers).is_some() {
        return Err(AppError::Forbidden);
    }
    if let Ok(hash) = browser_hash(&headers) {
        sqlx::query!("DELETE FROM oidc_flow WHERE browser_hash = $1", hash)
            .execute(&st.pool)
            .await?;
    }
    Ok(no_cache(([(header::SET_COOKIE, flow_cookie("", 0))], ok())))
}

pub(crate) async fn verify_recent(
    st: &AppState,
    u: &AuthUser,
    password: &str,
) -> Result<(), AppError> {
    let cfg = config(st).map_err(|_| AppError::ForbiddenCode("oidc_reauth_required"))?;
    if !password.is_empty() {
        return Err(AppError::InvalidCredentials);
    }
    let fresh = sqlx::query_scalar!(
        r#"SELECT EXISTS (
        SELECT 1 FROM session s JOIN app_user u ON u.id = s.user_id
        WHERE s.id = $1 AND u.id = $2 AND NOT u.disabled AND u.oidc_issuer = $3
            AND u.password_hash IS NULL AND s.oidc_verified_at > now() - interval '5 minutes'
    ) AS "fresh!""#,
        sid(u)?,
        u.id,
        cfg.issuer.as_str()
    )
    .fetch_one(&st.pool)
    .await?;
    if fresh {
        Ok(())
    } else {
        Err(AppError::ForbiddenCode("oidc_reauth_required"))
    }
}

#[cfg(test)]
mod tests;
