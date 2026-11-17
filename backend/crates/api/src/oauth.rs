//! OAuth 2.1 for `/mcp` (the Claude app's custom connector): protected-resource and authorization-server
//! metadata, dynamic client registration (public clients, PKCE S256 only), the consent API behind the SPA
//! page `/oauth/authorize`, and the token endpoint. Access tokens are ordinary `api_token` rows (1 h, tied
//! to a grant), so `/mcp` has one auth path. Everything is off (404) unless `PUBLIC_URL` is set.
//!
//! Codes and refresh tokens are `<user id>.<256-bit random>`: only the SHA-256 of the whole string is stored,
//! and the id prefix lets the unauthenticated token endpoint point the RLS transaction at the right user.
use crate::routes::{OkOut, ok};
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    db,
    error::{ApiJson, ApiPath, ApiQuery, AppError},
    session::SessionUser,
    state::fmt_local,
    throttle,
    tokens::SCOPES,
};
use axum::{
    Json, Router,
    extract::{Form, State, rejection::FormRejection, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

const ACCESS_SECS: i64 = 3600;
/// Only Anthropic's callbacks, besides loopback redirects (native clients).
const REDIRECTS: [&str; 2] = [
    "https://claude.ai/api/mcp/auth_callback",
    "https://claude.com/api/mcp/auth_callback",
];
/// Registrations per hour per IP before the login-throttle lock kicks in.
const REGISTER_PER_IP: i32 = 20;

fn base(st: &AppState) -> Result<&str, AppError> {
    st.public_url.as_deref().ok_or(AppError::NotFound)
}

#[allow(clippy::disallowed_methods)] // RFC-defined paths outside /api, so outside the OpenAPI spec on purpose
pub fn router(st: AppState) -> Router {
    Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(resource_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(server_metadata),
        )
        .route("/oauth/register", post(register))
        .route("/oauth/token", post(token_endpoint))
        .with_state(st)
}

/// RFC 6749 error body.
struct OErr(StatusCode, &'static str);
const INVALID_GRANT: OErr = OErr(StatusCode::BAD_REQUEST, "invalid_grant");
const INVALID_REQUEST: OErr = OErr(StatusCode::BAD_REQUEST, "invalid_request");
impl IntoResponse for OErr {
    fn into_response(self) -> Response {
        no_store((self.0, Json(json!({ "error": self.1 }))).into_response())
    }
}
impl From<AppError> for OErr {
    fn from(e: AppError) -> Self {
        match e {
            AppError::NotFound => OErr(StatusCode::NOT_FOUND, "not_found"),
            AppError::TooManyAttempts => OErr(StatusCode::TOO_MANY_REQUESTS, "slow_down"),
            _ => OErr(StatusCode::INTERNAL_SERVER_ERROR, "server_error"),
        }
    }
}
impl From<sqlx::Error> for OErr {
    fn from(e: sqlx::Error) -> Self {
        AppError::from(e).into()
    }
}
fn no_store(mut r: Response) -> Response {
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    r
}

async fn resource_metadata(State(st): State<AppState>) -> Result<Json<Value>, AppError> {
    let b = base(&st)?;
    Ok(Json(json!({
        "resource": format!("{b}/mcp"),
        "authorization_servers": [b],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
    })))
}

async fn server_metadata(State(st): State<AppState>) -> Result<Json<Value>, AppError> {
    let b = base(&st)?;
    Ok(Json(json!({
        "issuer": b,
        "authorization_endpoint": format!("{b}/oauth/authorize"),
        "token_endpoint": format!("{b}/oauth/token"),
        "registration_endpoint": format!("{b}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": SCOPES,
        "authorization_response_iss_parameter_supported": true,
    })))
}

fn loopback(u: &Url) -> bool {
    u.scheme() == "http"
        && matches!(u.host_str(), Some("127.0.0.1" | "localhost"))
        && u.port().is_some()
        && u.username().is_empty()
        && u.fragment().is_none()
}

#[derive(Deserialize)]
struct RegisterReq {
    client_name: Option<String>,
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
}

async fn register(
    State(st): State<AppState>,
    ip: ClientIp,
    body: Result<Json<RegisterReq>, JsonRejection>,
) -> Result<Response, OErr> {
    base(&st)?;
    let key = format!(
        "oauth-register:{}",
        ip.0.map_or("unknown".into(), |i| i.to_string())
    );
    throttle::check(&st.pool, &key).await?;
    throttle::fail(&st.pool, &key, REGISTER_PER_IP).await?;
    let Json(r) = body.map_err(|_| OErr(StatusCode::BAD_REQUEST, "invalid_client_metadata"))?;
    if r.token_endpoint_auth_method.is_some_and(|m| m != "none") {
        return Err(OErr(StatusCode::BAD_REQUEST, "invalid_client_metadata"));
    }
    let ok_uri =
        |s: &String| REDIRECTS.contains(&s.as_str()) || Url::parse(s).is_ok_and(|u| loopback(&u));
    if !(1..=5).contains(&r.redirect_uris.len()) || !r.redirect_uris.iter().all(ok_uri) {
        return Err(OErr(StatusCode::BAD_REQUEST, "invalid_redirect_uri"));
    }
    let name: String = r
        .client_name
        .as_deref()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(100)
        .collect();
    let name = name.trim();
    let name = if name.is_empty() { "MCP client" } else { name };
    // Clients nobody ever finished a login for. A used client keeps `last_used_at`, so its grants are safe.
    sqlx::query!(
        "DELETE FROM oauth_client WHERE last_used_at IS NULL AND created_at < now() - interval '1 day'"
    )
    .execute(&st.pool)
    .await?;
    let id = Uuid::new_v4().to_string();
    sqlx::query!(
        "INSERT INTO oauth_client (id, name, redirect_uris) VALUES ($1, $2, $3)",
        id,
        name,
        &r.redirect_uris
    )
    .execute(&st.pool)
    .await?;
    Ok(no_store(
        (
            StatusCode::CREATED,
            Json(json!({
                "client_id": id,
                "client_id_issued_at": OffsetDateTime::now_utc().unix_timestamp(),
                "client_name": name,
                "redirect_uris": r.redirect_uris,
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            })),
        )
            .into_response(),
    ))
}

// --- consent API (session required; the SPA page is /oauth/authorize) ---

/// What the client's authorization request carried.
#[derive(Deserialize, Serialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuthorizeParams {
    response_type: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    code_challenge: Option<String>,
    code_challenge_method: Option<String>,
    state: Option<String>,
    resource: Option<String>,
}

struct Checked {
    client_id: String,
    client_name: String,
    redirect: Url,
    /// As registered, byte for byte: the token request must repeat it exactly.
    redirect_uri: String,
    challenge: String,
    state: Option<String>,
    resource: Option<String>,
}

/// Validates before anything is shown or redirected to: an invalid request never reaches its `redirect_uri`.
async fn check(st: &AppState, p: AuthorizeParams) -> Result<Checked, AppError> {
    let bad = AppError::Validation("oauth_invalid_request");
    let b = base(st)?;
    let (Some(client_id), Some(redirect_uri), Some(challenge)) =
        (p.client_id, p.redirect_uri, p.code_challenge)
    else {
        return Err(bad);
    };
    let challenge_ok = challenge.len() == 43
        && challenge
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
    if p.response_type.as_deref() != Some("code")
        || p.code_challenge_method.as_deref() != Some("S256")
        || !challenge_ok
        || p.state.as_ref().is_some_and(|s| s.len() > 512)
        || p.resource
            .as_ref()
            .is_some_and(|r| *r != format!("{b}/mcp"))
    {
        return Err(bad);
    }
    let c = sqlx::query!(
        "SELECT name, redirect_uris FROM oauth_client WHERE id = $1",
        client_id
    )
    .fetch_optional(&st.pool)
    .await?
    .ok_or(AppError::Validation("oauth_invalid_request"))?;
    let redirect =
        Url::parse(&redirect_uri).map_err(|_| AppError::Validation("oauth_invalid_request"))?;
    if !c.redirect_uris.contains(&redirect_uri) {
        return Err(AppError::Validation("oauth_invalid_request"));
    }
    Ok(Checked {
        client_id,
        client_name: c.name,
        redirect,
        redirect_uri,
        challenge,
        state: p.state,
        resource: p.resource,
    })
}

#[derive(Serialize, ToSchema)]
pub struct AuthorizeInfo {
    client_name: String,
    /// Where the answer goes, shown so the user can tell who is asking.
    redirect_host: String,
    email: String,
}

#[utoipa::path(get, path = "/oauth/authorize", params(AuthorizeParams), responses((status = 200, body = AuthorizeInfo)))]
pub async fn authorize_info(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiQuery(p): ApiQuery<AuthorizeParams>,
) -> Result<Json<AuthorizeInfo>, AppError> {
    let c = check(&st, p).await?;
    Ok(Json(AuthorizeInfo {
        client_name: c.client_name,
        redirect_host: c.redirect.host_str().unwrap_or_default().to_owned(),
        email: u.email,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct Decision {
    request: AuthorizeParams,
    /// Chosen permissions; `read` is always added.
    scopes: Vec<String>,
    allow: bool,
}

#[derive(Serialize, ToSchema)]
pub struct RedirectOut {
    redirect: String,
}

#[utoipa::path(post, path = "/oauth/authorize", request_body = Decision, responses((status = 200, body = RedirectOut)))]
pub async fn authorize(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(d): ApiJson<Decision>,
) -> Result<Json<RedirectOut>, AppError> {
    if d.scopes.iter().any(|s| !SCOPES.contains(&s.as_str())) {
        return Err(AppError::Validation("invalid_scopes"));
    }
    let c = check(&st, d.request).await?;
    let mut back = c.redirect.clone();
    let b = base(&st)?;
    if d.allow {
        let scopes: Vec<&str> = SCOPES
            .into_iter()
            .filter(|s| *s == "read" || d.scopes.iter().any(|x| x == s))
            .collect();
        let (code, hash) = auth::new_token(&format!("{}.", u.id))?;
        let mut tx = db::as_user(&st.pool, u.id).await?;
        sqlx::query!(
            "DELETE FROM oauth_code WHERE user_id = $1 AND expires_at < now()",
            u.id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO oauth_code (code_hash, user_id, client_id, redirect_uri, code_challenge, scopes, resource, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, now() + interval '5 minutes')",
            hash,
            u.id,
            c.client_id,
            c.redirect_uri,
            c.challenge,
            &scopes as &[&str],
            c.resource
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        back.query_pairs_mut().append_pair("code", &code);
    } else {
        back.query_pairs_mut().append_pair("error", "access_denied");
    }
    if let Some(s) = &c.state {
        back.query_pairs_mut().append_pair("state", s);
    }
    back.query_pairs_mut().append_pair("iss", b);
    Ok(Json(RedirectOut {
        redirect: back.into(),
    }))
}

// --- token endpoint ---

#[derive(Deserialize)]
struct TokenReq {
    grant_type: String,
    client_id: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    resource: Option<String>,
}

#[derive(Serialize)]
struct TokenOut {
    access_token: String,
    token_type: &'static str,
    expires_in: i64,
    refresh_token: String,
    scope: String,
}

/// The user a code or refresh token was issued to, read off its prefix; the hash still has to match.
fn user_of(t: &str) -> Option<Uuid> {
    if t.len() > 100 {
        return None;
    }
    Uuid::parse_str(t.split_once('.')?.0).ok()
}

async fn token_endpoint(
    State(st): State<AppState>,
    ip: ClientIp,
    form: Result<Form<TokenReq>, FormRejection>,
) -> Result<Response, OErr> {
    let b = base(&st)?.to_owned();
    let Form(r) = form.map_err(|_| INVALID_REQUEST)?;
    let out = match r.grant_type.as_str() {
        "authorization_code" => exchange_code(&st, ip, &b, r).await?,
        "refresh_token" => refresh(&st, ip, r).await?,
        _ => return Err(OErr(StatusCode::BAD_REQUEST, "unsupported_grant_type")),
    };
    Ok(no_store(Json(out).into_response()))
}

fn s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// A new access token for the grant, named after the client.
async fn issue(
    tx: &mut sqlx::PgConnection,
    user: Uuid,
    grant: Uuid,
    client_id: &str,
    scopes: &[String],
) -> Result<String, OErr> {
    let (access, hash) = auth::new_token("cc_").map_err(|_| AppError::Internal)?;
    sqlx::query!(
        "INSERT INTO api_token (user_id, name, token_hash, scopes, expires_at, grant_id)
         SELECT $1, name, $2, $3, now() + make_interval(secs => $5), $4 FROM oauth_client WHERE id = $6",
        user,
        hash,
        scopes,
        grant,
        ACCESS_SECS as f64,
        client_id
    )
    .execute(tx)
    .await?;
    Ok(access)
}

async fn exchange_code(
    st: &AppState,
    ip: ClientIp,
    iss: &str,
    r: TokenReq,
) -> Result<TokenOut, OErr> {
    let (Some(client_id), Some(code), Some(redirect_uri), Some(verifier)) =
        (r.client_id, r.code, r.redirect_uri, r.code_verifier)
    else {
        return Err(INVALID_REQUEST);
    };
    let uid = user_of(&code).ok_or(INVALID_GRANT)?;
    let mut tx = db::as_user(&st.pool, uid).await?;
    // Consumed by the delete, so a code that fails any check below is spent too.
    let row = sqlx::query!(
        r#"DELETE FROM oauth_code WHERE code_hash = $1 AND user_id = $2
           RETURNING client_id, redirect_uri, code_challenge, scopes, resource, expires_at > now() AS "live!""#,
        auth::hash_token(&code),
        uid
    )
    .fetch_optional(&mut *tx)
    .await?;
    let verdict = match row {
        None => Err(INVALID_GRANT),
        Some(c) if !c.live || c.client_id != client_id || c.redirect_uri != redirect_uri => {
            Err(INVALID_GRANT)
        }
        Some(c)
            if !(43..=128).contains(&verifier.len())
                || !verifier
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c))
                || s256(&verifier) != c.code_challenge =>
        {
            Err(INVALID_GRANT)
        }
        Some(c)
            if r.resource
                .as_ref()
                .is_some_and(|x| c.resource.as_ref() != Some(x)) =>
        {
            Err(OErr(StatusCode::BAD_REQUEST, "invalid_target"))
        }
        Some(c) => Ok(c),
    };
    let c = match verdict {
        Ok(c) => c,
        Err(e) => {
            tx.commit().await?;
            return Err(e);
        }
    };
    let (refresh, rhash) = auth::new_token(&format!("{uid}.")).map_err(|_| AppError::Internal)?;
    let grant = sqlx::query_scalar!(
        "INSERT INTO oauth_grant (user_id, client_id, scopes, refresh_hash, expires_at)
         VALUES ($1, $2, $3, $4, now() + interval '30 days') RETURNING id",
        uid,
        client_id,
        &c.scopes,
        rhash
    )
    .fetch_one(&mut *tx)
    .await?;
    let access = issue(&mut tx, uid, grant, &client_id, &c.scopes).await?;
    sqlx::query!(
        "UPDATE oauth_client SET last_used_at = now() WHERE id = $1",
        client_id
    )
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut *tx,
        Event::new(Kind::OauthGrantCreated)
            .by(uid)
            .ip(ip)
            .detail(json!({ "client": client_id, "scopes": c.scopes, "iss": iss })),
    )
    .await?;
    tx.commit().await?;
    Ok(TokenOut {
        access_token: access,
        token_type: "Bearer",
        expires_in: ACCESS_SECS,
        refresh_token: refresh,
        scope: c.scopes.join(" "),
    })
}

async fn refresh(st: &AppState, ip: ClientIp, r: TokenReq) -> Result<TokenOut, OErr> {
    let (Some(client_id), Some(old)) = (r.client_id, r.refresh_token) else {
        return Err(INVALID_REQUEST);
    };
    let uid = user_of(&old).ok_or(INVALID_GRANT)?;
    let old_hash = auth::hash_token(&old);
    let mut tx = db::as_user(&st.pool, uid).await?;
    // FOR UPDATE: two requests with one refresh token queue up, so the second sees it already rotated (a replay).
    let g = sqlx::query!(
        r#"SELECT id, client_id, scopes, refresh_hash = $2 AS "current!", expires_at > now() AS "live!"
           FROM oauth_grant WHERE user_id = $1 AND (refresh_hash = $2 OR prev_refresh_hash = $2)
           FOR UPDATE"#,
        uid,
        old_hash
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(INVALID_GRANT)?;
    // An already-rotated token coming back means a copy leaked: the whole grant dies (cascade kills its access tokens).
    if !g.current || !g.live || g.client_id != client_id {
        if !g.current || !g.live {
            sqlx::query!("DELETE FROM oauth_grant WHERE id = $1", g.id)
                .execute(&mut *tx)
                .await?;
            audit::record(
                &mut *tx,
                Event::new(Kind::OauthGrantRevoked).by(uid).ip(ip).detail(
                    json!({ "client": g.client_id, "reason": if g.live { "replay" } else { "expired" } }),
                ),
            )
            .await?;
        }
        tx.commit().await?;
        return Err(INVALID_GRANT);
    }
    let (refresh, new_hash) =
        auth::new_token(&format!("{uid}.")).map_err(|_| AppError::Internal)?;
    sqlx::query!(
        "UPDATE oauth_grant SET prev_refresh_hash = refresh_hash, refresh_hash = $2,
           expires_at = now() + interval '30 days', last_used_at = now() WHERE id = $1",
        g.id,
        new_hash
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM api_token WHERE grant_id = $1 AND expires_at <= now()",
        g.id
    )
    .execute(&mut *tx)
    .await?;
    let access = issue(&mut tx, uid, g.id, &client_id, &g.scopes).await?;
    tx.commit().await?;
    Ok(TokenOut {
        access_token: access,
        token_type: "Bearer",
        expires_in: ACCESS_SECS,
        refresh_token: refresh,
        scope: g.scopes.join(" "),
    })
}

// --- Settings: connected apps ---

#[derive(Serialize, ToSchema)]
pub struct GrantOut {
    id: Uuid,
    client_name: String,
    scopes: Vec<String>,
    created: String,
    last_used: Option<String>,
}

#[utoipa::path(get, path = "/me/oauth-grants", responses((status = 200, body = Vec<GrantOut>)))]
pub async fn grants(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<GrantOut>>, AppError> {
    let mut tx = db::as_user(&st.pool, u.id).await?;
    let rows = sqlx::query!(
        "SELECT g.id, c.name, g.scopes, g.created_at,
                GREATEST(g.last_used_at, (SELECT max(t.last_used_at) FROM api_token t WHERE t.grant_id = g.id)) AS last_used_at
         FROM oauth_grant g JOIN oauth_client c ON c.id = g.client_id
         WHERE g.user_id = $1 ORDER BY g.created_at DESC",
        u.id
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| GrantOut {
                id: r.id,
                client_name: r.name,
                scopes: r.scopes,
                created: fmt_local(r.created_at, &u.timezone),
                last_used: r.last_used_at.map(|d| fmt_local(d, &u.timezone)),
            })
            .collect(),
    ))
}

#[utoipa::path(delete, path = "/me/oauth-grants/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn revoke_grant(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = db::as_user(&st.pool, u.id).await?;
    let name = sqlx::query_scalar!(
        "DELETE FROM oauth_grant g USING oauth_client c
         WHERE g.id = $1 AND g.user_id = $2 AND c.id = g.client_id RETURNING c.name",
        id,
        u.id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    audit::record(
        &mut *tx,
        Event::new(Kind::OauthGrantRevoked)
            .by(u.id)
            .ip(ip)
            .detail(json!({ "name": name })),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

#[cfg(test)]
mod tests;
