//! Audit log: who did what, when, from where. One writer (`record`), one reader (the admin
//! endpoint in `routes/audit.rs`), rows older than 12 months pruned by the notification tick.
//! `detail` carries ids, names and counts only: never a password, code, token or amount.
use crate::{AppState, error::AppError};
use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::request::Parts,
};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    sync::atomic::Ordering,
};
use time::OffsetDateTime;
use uuid::Uuid;

macro_rules! kinds {
    ($($v:ident => $s:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Kind { $($v),* }
        impl Kind {
            pub const ALL: &[Kind] = &[$(Kind::$v),*];
            pub fn as_str(self) -> &'static str { match self { $(Kind::$v => $s),* } }
            pub fn parse(s: &str) -> Option<Kind> { match s { $($s => Some(Kind::$v),)* _ => None } }
        }
    };
}
kinds! {
    SignIn => "sign_in",
    SignInFailed => "sign_in_failed",
    SignOut => "sign_out",
    OidcAccountCreated => "oidc_account_created",
    OidcLinked => "oidc_linked",
    OidcUnlinked => "oidc_unlinked",
    OidcDeletedIdentityCleared => "oidc_deleted_identity_cleared",
    PasswordChanged => "password_changed",
    EmailChanged => "email_changed",
    TotpEnabled => "totp_enabled",
    TotpDisabled => "totp_disabled",
    TotpDisabledByOperator => "totp_disabled_by_operator",
    RecoveryRegenerated => "recovery_regenerated",
    TrustedDeviceAdded => "trusted_device_added",
    TrustedDeviceRemoved => "trusted_device_removed",
    TokenCreated => "token_created",
    TokenRevoked => "token_revoked",
    PurgeMovements => "purge_movements",
    PurgeAccount => "purge_account",
    PurgeUser => "purge_user",
    AdminUserDisabled => "admin_user_disabled",
    AdminUserEnabled => "admin_user_enabled",
    AdminResetLink => "admin_reset_link",
    AdminUserDeleted => "admin_user_deleted",
    AdminAccountsTransferred => "admin_accounts_transferred",
    AdminPolicyChanged => "admin_policy_changed",
    AdminInviteCreated => "admin_invite_created",
    AdminInviteRenewed => "admin_invite_renewed",
    AdminInviteRevoked => "admin_invite_revoked",
    BankImportConnected => "bank_import_connected",
    BankImportDisconnected => "bank_import_disconnected",
    McpWrite => "mcp_write",
    OauthGrantCreated => "oauth_grant_created",
    OauthGrantRevoked => "oauth_grant_revoked",
}

pub struct Event {
    kind: Kind,
    actor: Option<Uuid>,
    subject: Option<Uuid>,
    ip: Option<IpAddr>,
    detail: Value,
    email_hash: Option<Vec<u8>>,
}

impl Event {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            actor: None,
            subject: None,
            ip: None,
            detail: json!({}),
            email_hash: None,
        }
    }
    pub fn actor(mut self, id: Uuid) -> Self {
        self.actor = Some(id);
        self
    }
    pub fn subject(mut self, id: Uuid) -> Self {
        self.subject = Some(id);
        self
    }
    /// The user did it to themselves.
    pub fn by(self, id: Uuid) -> Self {
        self.actor(id).subject(id)
    }
    pub fn ip(mut self, ip: ClientIp) -> Self {
        self.ip = ip.0;
        self
    }
    pub fn detail(mut self, d: Value) -> Self {
        self.detail = d;
        self
    }
    /// A sign-in with an address nobody owns: only the peppered digest of it is kept.
    pub fn typed_email(mut self, st: &AppState, normalized: &str) -> Self {
        self.email_hash = Some(
            st.hasher
                .keyed_digest(&[b"audit-email|", normalized.as_bytes()].concat()),
        );
        self
    }
}

/// Appends one row on `db`, so an admin action's row commits or rolls back with the action.
pub async fn record(db: impl sqlx::PgExecutor<'_>, e: Event) -> Result<(), AppError> {
    sqlx::query!(
        "INSERT INTO audit_event (actor_user_id, subject_user_id, kind, ip, detail, email_hash)
         VALUES ($1, $2, $3, $4::text::inet, $5, $6)",
        e.actor,
        e.subject,
        e.kind.as_str(),
        e.ip.map(|i| i.to_string()),
        e.detail,
        e.email_hash
    )
    .execute(db)
    .await?;
    Ok(())
}

/// For writes after the action already committed: a log failure must not undo or hide it.
pub async fn record_after(st: &AppState, e: Event) {
    let kind = e.kind.as_str();
    if let Err(err) = record(&st.pool, e).await {
        tracing::warn!(error = ?err, kind, "audit event not recorded");
    }
}

/// Short browser name for the sign-in row; the full user agent is not kept.
pub fn browser(ua: &str) -> &'static str {
    [
        ("Edg/", "Edge"),
        ("OPR/", "Opera"),
        ("Firefox/", "Firefox"),
        ("Chrome/", "Chrome"),
        ("Safari/", "Safari"),
    ]
    .iter()
    .find(|(m, _)| ua.contains(m))
    .map_or("other", |(_, n)| n)
}

/// The visitor's address as the app derives it (trusted proxies only); None without a peer
/// (tests, the CLI).
#[derive(Clone, Copy, Default)]
pub struct ClientIp(pub Option<IpAddr>);

impl ClientIp {
    pub fn of(parts: &Parts, st: &AppState) -> Self {
        Self::from_headers(
            &parts.headers,
            parts.extensions.get::<ConnectInfo<SocketAddr>>(),
            st,
        )
    }
    pub fn from_headers(
        h: &axum::http::HeaderMap,
        ci: Option<&ConnectInfo<SocketAddr>>,
        st: &AppState,
    ) -> Self {
        Self(crate::session::client_ip(h, ci, &st.proxies).parse().ok())
    }
}

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        Ok(Self::of(parts, st))
    }
}

/// The notification tick runs every minute; the prune runs once a day (`st.audit_pruned` holds the day).
pub async fn prune_if_due(st: &AppState) {
    let day = OffsetDateTime::now_utc().unix_timestamp() / 86_400;
    if st.audit_pruned.swap(day, Ordering::Relaxed) == day {
        return;
    }
    if let Err(e) = prune(st).await {
        tracing::warn!(error = ?e, "audit prune failed");
        st.audit_pruned.store(0, Ordering::Relaxed);
    }
}

pub async fn prune(st: &AppState) -> Result<i64, AppError> {
    let n = sqlx::query_scalar!(r#"SELECT pw_audit_prune() AS "n!""#)
        .fetch_one(&st.pool)
        .await?;
    if n > 0 {
        tracing::info!(removed = n, "audit prune");
    }
    Ok(n)
}
