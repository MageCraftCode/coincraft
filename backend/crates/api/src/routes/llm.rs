//! Asistente IA: the user's own provider + API key, the admin's OpenAI-compatible endpoint, and which of
//! them a call uses. Keys are write-only (sealed in `secret`, kind `llm_api_key`): no answer, error or log has one.
use super::{OkOut, ok};
use crate::{
    AppState,
    db::as_user,
    error::{ApiJson, AppError},
    llm::{self, Provider},
    secrets,
    session::{AdminUser, AuthUser, SessionUser},
    state::fmt_local,
};
use axum::{Json, extract::State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use zeroize::Zeroizing;

const KIND: &str = "llm_api_key";
const MAX_KEY: usize = 4096;

fn clean_key(k: &str) -> Result<Zeroizing<String>, AppError> {
    let k = Zeroizing::new(k.trim().to_owned());
    if k.is_empty() || k.len() > MAX_KEY || reqwest::header::HeaderValue::from_str(&k).is_err() {
        return Err(AppError::Validation("invalid_key"));
    }
    Ok(k)
}

fn text(k: Zeroizing<Vec<u8>>) -> Result<Zeroizing<String>, AppError> {
    Ok(Zeroizing::new(
        std::str::from_utf8(&k)
            .map_err(|_| AppError::Internal)?
            .to_owned(),
    ))
}

/// The admin endpoint as configured, with its optional key.
async fn endpoint(st: &AppState, user: Uuid) -> Result<Option<Provider>, AppError> {
    let row = sqlx::query!("SELECT base_url, model FROM llm_endpoint")
        .fetch_optional(&mut *as_user(&st.pool, user).await?)
        .await?;
    let Some(r) = row else { return Ok(None) };
    let key = match secrets::get(st, None, KIND).await? {
        Some(k) => Some(text(k)?),
        None => None,
    };
    Ok(Some(Provider::Compatible {
        base_url: r.base_url,
        model: r.model,
        key,
    }))
}

/// Own Anthropic/OpenAI key, else the admin endpoint, else `llm_not_configured`.
pub async fn resolve(st: &AppState, user: Uuid) -> Result<Provider, AppError> {
    let chosen = sqlx::query!("SELECT provider, model FROM llm_user")
        .fetch_optional(&mut *as_user(&st.pool, user).await?)
        .await?;
    if let Some(c) = chosen
        && matches!(c.provider.as_str(), "anthropic" | "openai")
        && let Some(k) = secrets::get(st, Some(user), KIND).await?
    {
        let key = text(k)?;
        let model = c.model;
        return Ok(if c.provider == "anthropic" {
            Provider::Anthropic { key, model }
        } else {
            Provider::OpenAi { key, model }
        });
    }
    endpoint(st, user)
        .await?
        .ok_or(AppError::Conflict("llm_not_configured"))
}

pub fn kind(p: &Provider) -> &'static str {
    match p {
        Provider::Anthropic { .. } => "anthropic",
        Provider::OpenAi { .. } => "openai",
        Provider::Compatible { .. } => "compatible",
    }
}

#[derive(Serialize, ToSchema)]
pub struct LlmOut {
    /// `anthropic` | `openai` | `compatible`; none until chosen.
    pub provider: Option<String>,
    /// The model of their own Anthropic/OpenAI key; none = the default.
    pub model: Option<String>,
    /// The user's own key is saved; its value never leaves.
    pub set: bool,
    /// `dd/MM/yy HH:mm`.
    pub updated_at: Option<String>,
    /// The administrator configured an endpoint everyone may use.
    pub endpoint_configured: bool,
    pub endpoint_model: Option<String>,
    /// What a flow would use now; none = `llm_not_configured`.
    pub active: Option<String>,
    /// How the holder's name appears in bank mails (comma-separated); always hidden from the assistant.
    pub holder_names: String,
}

async fn load(st: &AppState, u: &AuthUser) -> Result<LlmOut, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let own = sqlx::query!("SELECT provider, model FROM llm_user")
        .fetch_optional(&mut *tx)
        .await?;
    let (provider, own_model) = own.map_or((None, None), |r| (Some(r.provider), r.model));
    let model = sqlx::query_scalar!("SELECT model FROM llm_endpoint")
        .fetch_optional(&mut *tx)
        .await?;
    let holder_names = sqlx::query_scalar!("SELECT names FROM bank_holder_name")
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or_default();
    drop(tx);
    let updated = sqlx::query_scalar!(
        "SELECT updated_at FROM secret WHERE owner_id = $1 AND kind = $2",
        u.id,
        KIND
    )
    .fetch_optional(&st.pool)
    .await?;
    Ok(LlmOut {
        active: match resolve(st, u.id).await {
            Ok(p) => Some(kind(&p).into()),
            Err(AppError::Conflict(_)) => None,
            Err(e) => return Err(e),
        },
        provider,
        model: own_model,
        set: updated.is_some(),
        updated_at: updated.map(|t| fmt_local(t, &u.timezone)),
        endpoint_configured: model.is_some(),
        endpoint_model: model,
        holder_names,
    })
}

#[utoipa::path(get, path = "/me/llm", responses((status = 200, body = LlmOut)))]
pub async fn get_llm(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<LlmOut>, AppError> {
    Ok(Json(load(&st, &u).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LlmIn {
    /// `anthropic` | `openai` (need `key`, unless that provider's key is already saved) | `compatible` (the admin's endpoint, no key).
    pub provider: String,
    pub key: Option<String>,
    /// Anthropic/OpenAI only: the model to use; empty or omitted = the default.
    pub model: Option<String>,
}

#[utoipa::path(put, path = "/me/llm", request_body = LlmIn, responses((status = 200, body = LlmOut)))]
pub async fn put_llm(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<LlmIn>,
) -> Result<Json<LlmOut>, AppError> {
    let provider = match b.provider.as_str() {
        "anthropic" => "anthropic",
        "openai" => "openai",
        "compatible" => "compatible",
        _ => return Err(AppError::Validation("invalid_provider")),
    };
    let key = match (provider, &b.key) {
        ("compatible", None) => None,
        ("compatible", Some(_)) => return Err(AppError::Validation("invalid_key")),
        (_, Some(k)) => Some(clean_key(k)?),
        // Only the model changes: the saved key of the same provider stays.
        (_, None) if keeps_key(&st, u.id, provider).await? => None,
        (_, None) => return Err(AppError::Validation("invalid_key")),
    };
    let model = b.model.as_deref().map(str::trim).filter(|m| !m.is_empty());
    if let Some(m) = model
        && (provider == "compatible" || m.len() > 100 || m.chars().any(char::is_control))
    {
        return Err(AppError::Validation("invalid_model"));
    }
    if provider == "compatible" && endpoint(&st, u.id).await?.is_none() {
        return Err(AppError::Conflict("llm_not_configured"));
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query!(
        "INSERT INTO llm_user (owner_id, provider, model) VALUES (pw_uid(), $1, $2)
         ON CONFLICT (owner_id) DO UPDATE SET provider = $1, model = $2",
        provider,
        model
    )
    .execute(&mut *tx)
    .await?;
    match key {
        Some(k) => secrets::put_in(&mut tx, &st.keys, Some(u.id), KIND, k.as_bytes()).await?,
        None if provider == "compatible" => {
            sqlx::query!(
                "DELETE FROM secret WHERE owner_id = pw_uid() AND kind = $1",
                KIND
            )
            .execute(&mut *tx)
            .await?;
        }
        None => {}
    }
    tx.commit().await?;
    Ok(Json(load(&st, &u).await?))
}

/// The user already saved a key for this same provider.
async fn keeps_key(st: &AppState, user: Uuid, provider: &str) -> Result<bool, AppError> {
    let saved = sqlx::query_scalar!("SELECT provider FROM llm_user")
        .fetch_optional(&mut *as_user(&st.pool, user).await?)
        .await?;
    Ok(saved.as_deref() == Some(provider) && secrets::get(st, Some(user), KIND).await?.is_some())
}

#[utoipa::path(delete, path = "/me/llm", responses((status = 200, body = LlmOut)))]
pub async fn delete_llm(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<LlmOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query!("DELETE FROM llm_user WHERE owner_id = pw_uid()")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "DELETE FROM secret WHERE owner_id = pw_uid() AND kind = $1",
        KIND
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(load(&st, &u).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NamesIn {
    /// Comma-separated variants, at most 300 characters; empty clears it.
    pub names: String,
}

#[utoipa::path(put, path = "/me/llm/names", request_body = NamesIn, responses((status = 200, body = LlmOut)))]
pub async fn put_names(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<NamesIn>,
) -> Result<Json<LlmOut>, AppError> {
    let names = b.names.trim();
    if names.chars().count() > 300 || names.chars().any(char::is_control) {
        return Err(AppError::Validation("invalid_words"));
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query!(
        "INSERT INTO bank_holder_name (owner_id, names) VALUES (pw_uid(), $1)
         ON CONFLICT (owner_id) DO UPDATE SET names = $1",
        names
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(load(&st, &u).await?))
}

#[derive(Serialize, ToSchema)]
pub struct LlmTestOut {
    pub ok: bool,
    /// `llm_auth` | `llm_timeout` | `llm_bad_output` | `llm_unavailable`.
    pub code: Option<String>,
}

async fn probe(p: &Provider) -> LlmTestOut {
    match llm::ping(p).await {
        Ok(()) => LlmTestOut {
            ok: true,
            code: None,
        },
        Err(e) => LlmTestOut {
            ok: false,
            code: Some(e.code().into()),
        },
    }
}

/// "Probar": one tiny prompt with no mail, to the provider the user's flow would use.
#[utoipa::path(post, path = "/me/llm/test", responses((status = 200, body = LlmTestOut)))]
pub async fn test_llm(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<LlmTestOut>, AppError> {
    if !st.probe_allowed(u.id, "llm_test") {
        return Err(AppError::TooManyAttempts);
    }
    Ok(Json(probe(&resolve(&st, u.id).await?).await))
}

// ---- the admin's endpoint ------------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct EndpointOut {
    pub configured: bool,
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub key_set: bool,
    pub key_updated_at: Option<String>,
}

async fn load_endpoint(st: &AppState, a: &AuthUser) -> Result<EndpointOut, AppError> {
    let row = sqlx::query!("SELECT base_url, model FROM llm_endpoint")
        .fetch_optional(&mut *as_user(&st.pool, a.id).await?)
        .await?;
    let key = sqlx::query_scalar!(
        "SELECT updated_at FROM secret WHERE owner_id IS NULL AND kind = $1",
        KIND
    )
    .fetch_optional(&st.pool)
    .await?;
    Ok(EndpointOut {
        configured: row.is_some(),
        base_url: row.as_ref().map(|r| r.base_url.clone()),
        model: row.map(|r| r.model),
        key_set: key.is_some(),
        key_updated_at: key.map(|t| fmt_local(t, &a.timezone)),
    })
}

#[utoipa::path(get, path = "/admin/llm-endpoint", responses((status = 200, body = EndpointOut)))]
pub async fn get_endpoint(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
) -> Result<Json<EndpointOut>, AppError> {
    Ok(Json(load_endpoint(&st, &a).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EndpointIn {
    /// `http(s)://host[:port]/v1`; no credentials, query or fragment in it.
    pub base_url: String,
    pub model: String,
    /// Omitted keeps the saved key.
    pub key: Option<String>,
    #[serde(default)]
    pub clear_key: bool,
}

#[utoipa::path(put, path = "/admin/llm-endpoint", request_body = EndpointIn, responses((status = 200, body = EndpointOut)))]
pub async fn put_endpoint(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
    ApiJson(b): ApiJson<EndpointIn>,
) -> Result<Json<EndpointOut>, AppError> {
    let base_url = b.base_url.trim();
    let model = b.model.trim();
    if base_url.len() > 500
        || !llm::check_base_url(base_url)
        || !llm::resolves_clean(base_url).await
    {
        return Err(AppError::Validation("invalid_base_url"));
    }
    if model.is_empty() || model.len() > 100 || model.chars().any(char::is_control) {
        return Err(AppError::Validation("invalid_model"));
    }
    let key = b.key.as_deref().map(clean_key).transpose()?;
    let mut tx = as_user(&st.pool, a.id).await?;
    sqlx::query!(
        "INSERT INTO llm_endpoint (base_url, model) VALUES ($1, $2)
         ON CONFLICT (singleton) DO UPDATE SET base_url = $1, model = $2, updated_at = now()",
        base_url,
        model
    )
    .execute(&mut *tx)
    .await?;
    if let Some(k) = key {
        secrets::put_in(&mut tx, &st.keys, None, KIND, k.as_bytes()).await?;
    } else if b.clear_key {
        sqlx::query!(
            "DELETE FROM secret WHERE owner_id IS NULL AND kind = $1",
            KIND
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(load_endpoint(&st, &a).await?))
}

#[utoipa::path(delete, path = "/admin/llm-endpoint", responses((status = 200, body = OkOut)))]
pub async fn delete_endpoint(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, a.id).await?;
    sqlx::query!("DELETE FROM llm_endpoint")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "DELETE FROM secret WHERE owner_id IS NULL AND kind = $1",
        KIND
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ok())
}

#[utoipa::path(post, path = "/admin/llm-endpoint/test", responses((status = 200, body = LlmTestOut)))]
pub async fn test_endpoint(
    State(st): State<AppState>,
    AdminUser(a): AdminUser,
) -> Result<Json<LlmTestOut>, AppError> {
    if !st.probe_allowed(a.id, "llm_test") {
        return Err(AppError::TooManyAttempts);
    }
    let p = endpoint(&st, a.id)
        .await?
        .ok_or(AppError::Conflict("llm_not_configured"))?;
    Ok(Json(probe(&p).await))
}
