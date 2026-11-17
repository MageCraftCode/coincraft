pub mod deliver;
pub mod email;
pub mod entry;
pub mod message;
pub mod push;
pub mod telegram;
mod templates;
pub mod triggers;

use crate::{AppState, db::as_user, error::AppError};
pub use message::{Kind, Outgoing};
use time::OffsetDateTime;
use uuid::Uuid;

pub struct New<'a> {
    pub kind: Kind,
    pub name: &'a str,
    pub ref_kind: Option<&'static str>,
    pub ref_id: Option<Uuid>,
    pub dedup_key: String,
}

/// Which external channels get a delivery row; the in-app row is always created.
pub enum Fanout {
    All,
    EmailOnly,
    None,
}

/// Inside an `as_user(owner)` transaction; owner = pw_uid(). Some(id) when new.
pub async fn create(
    tx: &mut sqlx::PgConnection,
    n: New<'_>,
    fanout: Fanout,
) -> Result<Option<Uuid>, AppError> {
    let id = sqlx::query_scalar!(
        "INSERT INTO notification (owner_id, kind, name, ref_kind, ref_id, dedup_key)
         VALUES (pw_uid(), $1, $2, $3, $4, $5)
         ON CONFLICT (owner_id, dedup_key) DO NOTHING RETURNING id",
        n.kind.as_str(),
        n.name,
        n.ref_kind,
        n.ref_id,
        n.dedup_key
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(id) = id else { return Ok(None) };
    let (skip, only) = match fanout {
        Fanout::All => (false, None),
        Fanout::EmailOnly => (false, Some("email")),
        Fanout::None => (true, None),
    };
    if !skip {
        sqlx::query!(
            "INSERT INTO delivery (owner_id, notification_id, channel)
             SELECT pw_uid(), $1, kind FROM notification_channel
             WHERE enabled AND status = 'ok' AND ($2::text IS NULL OR kind = $2)",
            id,
            only
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(Some(id))
}

/// Opens `as_user(owner)`, calls `create`, commits.
pub async fn create_for(
    st: &AppState,
    owner: Uuid,
    n: New<'_>,
    fanout: Fanout,
) -> Result<Option<Uuid>, AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    let id = create(&mut tx, n, fanout).await?;
    tx.commit().await?;
    Ok(id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Push,
    Email,
    Telegram,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Push => "push",
            Channel::Email => "email",
            Channel::Telegram => "telegram",
        }
    }

    pub fn parse(s: &str) -> Option<Channel> {
        Some(match s {
            "push" => Channel::Push,
            "email" => Channel::Email,
            "telegram" => Channel::Telegram,
            _ => return None,
        })
    }
}

/// Why a send failed. Codes are fixed strings: safe to store, log and show.
#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    /// The credential was refused: fail the channel at once, no retry.
    Rejected(&'static str),
    /// Worth retrying.
    Transient(&'static str),
    /// Retrying cannot help.
    Permanent(&'static str),
}

impl SendError {
    pub fn code(&self) -> &'static str {
        match self {
            SendError::Rejected(c) | SendError::Transient(c) | SendError::Permanent(c) => c,
        }
    }
}

fn db<E>(_: E) -> SendError {
    SendError::Transient("internal_error")
}

/// Loads config + secret for (owner, channel) and sends; missing pieces => `config_incomplete`.
pub async fn send(
    st: &AppState,
    owner: Uuid,
    channel: Channel,
    out: &Outgoing,
) -> Result<(), SendError> {
    const INCOMPLETE: SendError = SendError::Permanent("config_incomplete");
    // Load first (one short transaction, dropped here), network I/O after: a slow transport
    // must not hold database connections.
    match channel {
        Channel::Push => push::send_all(st, owner, out).await,
        Channel::Email => {
            let cfg = {
                let mut tx = as_user(&st.pool, owner).await.map_err(db)?;
                sqlx::query_scalar!("SELECT config FROM notification_channel WHERE kind = 'email'")
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?
                    .and_then(|c| serde_json::from_value::<email::SmtpConfig>(c).ok())
            };
            let pass = crate::secrets::get(st, Some(owner), "smtp_password")
                .await
                .map_err(db)?;
            let (Some(cfg), Some(pass)) = (cfg, pass) else {
                return Err(INCOMPLETE);
            };
            email::send(st, &cfg, &pass, out).await
        }
        Channel::Telegram => {
            let chat = {
                let mut tx = as_user(&st.pool, owner).await.map_err(db)?;
                sqlx::query_scalar!(
                    "SELECT config FROM notification_channel WHERE kind = 'telegram'"
                )
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?
                .and_then(|c| c["chat_id"].as_str().map(str::to_owned))
            };
            let token = crate::secrets::get(st, Some(owner), "telegram_bot_token")
                .await
                .map_err(db)?;
            let (Some(chat), Some(token)) = (chat, token) else {
                return Err(INCOMPLETE);
            };
            telegram::send(st, &token, &chat, out).await
        }
    }
}

/// `COINCRAFT_NOTIFY_TICK_SECS` in 1..=3600, else 60.
pub fn tick_secs() -> u64 {
    std::env::var("COINCRAFT_NOTIFY_TICK_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|n| (1..=3600).contains(n))
        .unwrap_or(60)
}

/// One worker pass over every active user. Logs ids and codes only.
pub async fn tick(st: &AppState) {
    crate::audit::prune_if_due(st).await;
    // app_user has no RLS and coincraft_app may read it, same as the admin listing.
    let users = match sqlx::query_as!(
        triggers::TickUser,
        "SELECT id, timezone, language, monthly_report, month_start_day FROM app_user WHERE NOT disabled"
    )
    .fetch_all(&st.pool)
    .await
    {
        Ok(u) => u,
        // The conversion logs the SQLSTATE.
        Err(e) => return drop(AppError::from(e)),
    };
    tracing::debug!(users = users.len(), "notify tick");
    // shortcut: one as_user tx per active user per tick; fine for a family instance, move to a due-owner queue if users grow to hundreds.
    let now = OffsetDateTime::now_utc();
    for u in users {
        if let Err(e) = triggers::run(st, &u, now).await {
            tracing::warn!(user = %u.id, error = ?e, "notify triggers failed");
        }
        if let Err(e) = deliver::deliver_due(st, u.id).await {
            tracing::warn!(user = %u.id, error = ?e, "notify delivery failed");
        }
    }
}
