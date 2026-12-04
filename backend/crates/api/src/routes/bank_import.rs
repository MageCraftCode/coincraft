//! Bank-mail import API: the Settings → Importación bancaria onboarding and status, the rules, and the Review
//! queues for mails that did not become an entry by themselves. Cookie sessions only. The mailbox password is
//! write-only: no response, error or log ever carries it. The handlers are thin; the ones that touch the mailbox
//! go through a `Fetch` so tests run without a network.
use super::{
    OkOut,
    entries::{check_description, parse_time},
    ok,
};
use crate::sharing;
use crate::{
    AppState,
    audit::{self, ClientIp, Event, Kind},
    bank_import::{
        self, Fetch, Imap, RunReport,
        link::{self, LinkCandidatesOut},
        normalise_merchant, store,
    },
    db::as_user,
    error::{ApiJson, ApiPath, ApiQuery, AppError},
    money, secrets,
    session::SessionUser,
    state::fmt_local,
};
use axum::{Json, extract::State, http::StatusCode};
use bank_mail::{MailError, parse::Hint, senders::BANK_NAMES};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use time::{Date, Duration, OffsetDateTime};
use utoipa::ToSchema;
use uuid::Uuid;
use zeroize::Zeroizing;

/// The dry run reads this far back.
const LOOKBACK_DAYS: i64 = 28;

fn label(bank: &str) -> String {
    if bank == "DAVIbank" {
        "DAVIbank/Scotiabank CR".into()
    } else {
        bank.into()
    }
}

// ---- source ---------------------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct PasswordOut {
    pub set: bool,
    /// `dd/MM/yy HH:mm` when it was saved; the value itself never leaves.
    pub updated_at: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CountsOut {
    /// Messages that became entries.
    pub imported: i64,
    /// Imported entries still `unreviewed` or `guessed`.
    pub pending: i64,
    pub ignored: i64,
    pub unparsed: i64,
    /// Waiting for an account (also a currency mismatch).
    pub unmapped: i64,
}

#[derive(Serialize, ToSchema)]
pub struct SourceOut {
    /// `none` | `setup` | `dry_run` | `active` | `paused` | `disconnected`.
    pub state: String,
    pub address: Option<String>,
    /// `dd/MM/yy`: the first day the job reads.
    pub since: Option<String>,
    /// `YYYY-MM-DD`: entries are booked only for mails of this local day or later. Set when the source is activated.
    pub book_from: Option<String>,
    /// `YYYY-MM-DD`: today in the user's timezone, the default for `book_from`.
    pub today: String,
    /// Where a paused source resumes: `dry_run` | `active`.
    pub paused_from: Option<String>,
    pub last_run_at: Option<String>,
    pub last_ok_at: Option<String>,
    /// A fixed code (`auth_failed`, `no_password`, `mail_fetch`), never server text.
    pub last_error: Option<String>,
    /// Never the value: whether one is stored and when it was saved.
    pub app_password: PasswordOut,
    pub counts: CountsOut,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SourceIn {
    pub address: String,
    /// Write-only. Whitespace is dropped (Gmail shows app passwords in groups of four). Omit to keep the stored one.
    pub password: Option<String>,
    /// `YYYY-MM-DD`. Omit to keep the current one.
    pub book_from: Option<String>,
}

fn check_address(a: &str) -> Result<String, AppError> {
    let a = a.trim();
    if !(3..=254).contains(&a.chars().count())
        || !a.contains('@')
        || a.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(AppError::Validation("invalid_address"));
    }
    Ok(a.to_owned())
}

fn clean_password(p: &str) -> Result<Zeroizing<String>, AppError> {
    let p: Zeroizing<String> = Zeroizing::new(p.split_whitespace().collect());
    if p.is_empty() || p.len() > 200 {
        return Err(AppError::Validation("invalid_password"));
    }
    Ok(p)
}

async fn load(st: &AppState, u: &crate::session::AuthUser) -> Result<SourceOut, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let src = sqlx::query!(
        "SELECT address, state, paused_from, since, book_from, last_run_at, last_ok_at, last_error
         FROM mail_source WHERE owner_id = pw_uid()"
    )
    .fetch_optional(&mut *tx)
    .await?;
    let c = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE booked_at IS NOT NULL AND entry_id IS NOT NULL) AS "imported!",
                  count(*) FILTER (WHERE outcome = 'ignored' AND booked_at IS NULL AND dismissed_at IS NULL) AS "ignored!",
                  count(*) FILTER (WHERE outcome IN ('unparsed','error') AND booked_at IS NULL AND dismissed_at IS NULL) AS "unparsed!",
                  count(*) FILTER (WHERE outcome = 'txn' AND booked_at IS NULL AND flag IS NULL AND dismissed_at IS NULL
                                     AND wait_reason IN ('unmapped','currency_mismatch')
                                     AND NOT COALESCE((occurred_at AT TIME ZONE $1)::date < $2::date, false)) AS "unmapped!"
           FROM inbound_message WHERE owner_id = pw_uid()"#,
        u.timezone,
        src.as_ref().and_then(|s| s.book_from)
    )
    .fetch_one(&mut *tx)
    .await?;
    let pending = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM entry e JOIN inbound_message m ON m.id = e.inbound_message_id
           WHERE e.review_state IN ('unreviewed','guessed')"#
    )
    .fetch_one(&mut *tx)
    .await?;
    drop(tx);
    let saved = sqlx::query_scalar!(
        "SELECT updated_at FROM secret WHERE owner_id = $1 AND kind = 'imap_password'",
        u.id
    )
    .fetch_optional(&st.pool)
    .await?;
    let fmt = |t| fmt_local(t, &u.timezone);
    Ok(SourceOut {
        state: src.as_ref().map_or("none".into(), |s| s.state.clone()),
        address: src.as_ref().map(|s| s.address.clone()),
        since: src.as_ref().map(|s| crate::dates::fmt_dmy(s.since)),
        book_from: src
            .as_ref()
            .and_then(|s| s.book_from)
            .map(|d| d.to_string()),
        today: crate::state::fmt_local_input(OffsetDateTime::now_utc(), &u.timezone)[..10]
            .to_owned(),
        paused_from: src.as_ref().and_then(|s| s.paused_from.clone()),
        last_run_at: src.as_ref().and_then(|s| s.last_run_at).map(fmt),
        last_ok_at: src.as_ref().and_then(|s| s.last_ok_at).map(fmt),
        last_error: src.and_then(|s| s.last_error),
        app_password: PasswordOut {
            set: saved.is_some(),
            updated_at: saved.map(fmt),
        },
        counts: CountsOut {
            imported: c.imported,
            pending,
            ignored: c.ignored,
            unparsed: c.unparsed,
            unmapped: c.unmapped,
        },
    })
}

pub(super) async fn my_source(tx: &mut PgConnection) -> Result<store::Source, AppError> {
    let id = sqlx::query_scalar!("SELECT id FROM mail_source WHERE owner_id = pw_uid()")
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::NotFound)?;
    store::source(tx, id).await
}

#[utoipa::path(get, path = "/bank-import/source", responses((status = 200, body = SourceOut)))]
pub async fn get_source(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<SourceOut>, AppError> {
    Ok(Json(load(&st, &u).await?))
}

/// Creates the source (or changes its address and password). A disconnected source starts over at `setup`.
#[utoipa::path(put, path = "/bank-import/source", request_body = SourceIn, responses((status = 200, body = SourceOut)))]
pub async fn put_source(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
    ApiJson(b): ApiJson<SourceIn>,
) -> Result<Json<SourceOut>, AppError> {
    let address = check_address(&b.address)?;
    let password = b.password.as_deref().map(clean_password).transpose()?;
    let book_from = b
        .book_from
        .as_deref()
        .map(|d| crate::dates::try_parse_iso(d).map_err(|_| AppError::Validation("invalid_date")))
        .transpose()?;
    let since = OffsetDateTime::now_utc().date() - Duration::days(LOOKBACK_DAYS);
    let mut tx = as_user(&st.pool, u.id).await?;
    // Once reading was active, moving the cutoff back would book mails the ledger may already cover.
    if let Some(new) = book_from {
        let cur = sqlx::query!(
            "SELECT state, paused_from, book_from FROM mail_source WHERE owner_id = pw_uid()"
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(c) = cur.filter(|c| {
            c.state == "active"
                || (c.state == "paused" && c.paused_from.as_deref() == Some("active"))
        }) && c.book_from.is_some_and(|old| new < old)
        {
            return Err(AppError::Validation("book_from_earlier"));
        }
    }
    sqlx::query!(
        "INSERT INTO mail_source (owner_id, address, since, book_from) VALUES (pw_uid(), $1, $2, $3)
         ON CONFLICT (owner_id) DO UPDATE SET address = $1,
             since = CASE WHEN mail_source.state = 'disconnected' THEN $2 ELSE mail_source.since END,
             book_from = CASE WHEN mail_source.state = 'disconnected' THEN $3
                              ELSE COALESCE($3, mail_source.book_from) END,
             state = CASE WHEN mail_source.state = 'disconnected' THEN 'setup' ELSE mail_source.state END",
        address,
        since,
        book_from
    )
    .execute(&mut *tx)
    .await?;
    if let Some(p) = password {
        secrets::put_in(&mut tx, &st.keys, Some(u.id), "imap_password", p.as_bytes()).await?;
    }
    audit::record(
        &mut *tx,
        Event::new(Kind::BankImportConnected)
            .by(u.id)
            .ip(ip)
            .detail(serde_json::json!({ "address": address })),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(load(&st, &u).await?))
}

/// Deletes the stored password and stops the reads. Messages and entries stay.
#[utoipa::path(delete, path = "/bank-import/source", responses((status = 200, body = SourceOut)))]
pub async fn disconnect(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ip: ClientIp,
) -> Result<Json<SourceOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    // State first: a run that starts between the two steps finds nothing to do instead of pausing for a missing password.
    let n = sqlx::query!(
        "UPDATE mail_source SET state = 'disconnected', paused_from = NULL, paused_secret_id = NULL, last_error = NULL
         WHERE owner_id = pw_uid()"
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(AppError::NotFound);
    }
    audit::record(
        &mut *tx,
        Event::new(Kind::BankImportDisconnected).by(u.id).ip(ip),
    )
    .await?;
    tx.commit().await?;
    secrets::delete(&st, Some(u.id), "imap_password").await?;
    Ok(Json(load(&st, &u).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TestIn {
    /// Defaults to the saved address.
    pub address: Option<String>,
    /// Defaults to the saved password.
    pub password: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BankTestOut {
    pub ok: bool,
    /// Bank mails found since the source's first day.
    pub found: Option<usize>,
    /// `auth_failed` | `connect_failed`.
    pub code: Option<String>,
}

pub async fn probe<F: Fetch>(
    st: &AppState,
    u: &crate::session::AuthUser,
    b: TestIn,
    fetch: &F,
) -> Result<BankTestOut, AppError> {
    if !st.probe_allowed(u.id, "bank_import_test") {
        return Err(AppError::TooManyAttempts);
    }
    let src = match my_source(&mut *as_user(&st.pool, u.id).await?).await {
        Ok(s) => Some(s),
        Err(AppError::NotFound) => None,
        Err(e) => return Err(e),
    };
    let address = match (&b.address, &src) {
        (Some(a), _) => check_address(a)?,
        (None, Some(s)) => s.address.clone(),
        _ => return Err(AppError::Validation("address_missing")),
    };
    let password = match b.password.as_deref() {
        Some(p) => clean_password(p)?,
        None => {
            let raw = secrets::get(st, Some(u.id), "imap_password")
                .await?
                .ok_or(AppError::Validation("password_missing"))?;
            Zeroizing::new(
                std::str::from_utf8(&raw)
                    .map_err(|_| AppError::Internal)?
                    .to_owned(),
            )
        }
    };
    let since = src
        .map(|s| s.since)
        .unwrap_or_else(|| OffsetDateTime::now_utc().date() - Duration::days(LOOKBACK_DAYS));
    let secret = secrecy::SecretString::from(password.as_str());
    drop(password);
    Ok(match fetch.count(&address, &secret, since).await {
        Ok(found) => BankTestOut {
            ok: true,
            found: Some(found),
            code: None,
        },
        Err(e) => BankTestOut {
            ok: false,
            found: None,
            code: Some(
                match e {
                    MailError::Auth => "auth_failed",
                    _ => "connect_failed",
                }
                .into(),
            ),
        },
    })
}

#[utoipa::path(post, path = "/bank-import/source/test", request_body = TestIn, responses((status = 200, body = BankTestOut)))]
pub async fn test(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<TestIn>,
) -> Result<Json<BankTestOut>, AppError> {
    Ok(Json(probe(&st, &u, b, &Imap).await?))
}

// ---- state changes and runs --------------------------------------------------------------------

async fn need_password(st: &AppState, owner: Uuid) -> Result<(), AppError> {
    store::secret_id(&st.pool, owner)
        .await?
        .map(|_| ())
        .ok_or(AppError::Conflict("no_password"))
}

/// Dry run: reads the mailbox and stores the messages, writes no entries. Also the way to refresh the preview.
pub async fn dry_run_with<F: Fetch>(
    st: &AppState,
    owner: Uuid,
    fetch: &F,
) -> Result<RunReport, AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    let src = my_source(&mut tx).await?;
    if !matches!(src.state.as_str(), "setup" | "dry_run") {
        return Err(AppError::Conflict("bad_state"));
    }
    need_password(st, owner).await?;
    sqlx::query!(
        "UPDATE mail_source SET state = 'dry_run' WHERE id = $1 AND owner_id = pw_uid()",
        src.id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    bank_import::run_with(st, owner, src.id, OffsetDateTime::now_utc(), fetch).await
}

/// "Leer ahora": one run of an active or dry-run source.
pub async fn run_now_with<F: Fetch>(
    st: &AppState,
    owner: Uuid,
    fetch: &F,
) -> Result<RunReport, AppError> {
    let src = my_source(&mut *as_user(&st.pool, owner).await?).await?;
    if !matches!(src.state.as_str(), "dry_run" | "active") {
        return Err(AppError::Conflict("not_running"));
    }
    bank_import::run_with(st, owner, src.id, OffsetDateTime::now_utc(), fetch).await
}

#[derive(Serialize, ToSchema)]
pub struct BankPreviewOut {
    /// `expense` | `income` | `transfer`.
    pub kind: String,
    pub account_id: Option<Uuid>,
    pub to_account_id: Option<Uuid>,
    pub bank: Option<String>,
    /// `card` | `account`, with the last digits.
    pub hint: Option<String>,
    pub digits: Option<String>,
    pub merchant: String,
    /// Positive, as in the mail.
    pub amount: String,
    pub currency: String,
    pub occurred: String,
    /// `would_create`, or why it waits (`unmapped`, `currency_mismatch`, `ambiguous_accounts`, `ambiguous_mirror`,
    /// `unpaired_transfer`).
    pub status: String,
    /// The category a rule would give it.
    pub category_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct DryRunOut {
    pub report: RunReport,
    pub would_create: usize,
    pub items: Vec<BankPreviewOut>,
    /// Stored mails by queue, as in the status view.
    pub counts: CountsOut,
}

/// Counts the mails of the other banks (header-only) and keeps them for `GET /bank-import/banks`.
async fn save_others<F: Fetch>(st: &AppState, owner: Uuid, fetch: &F) -> Result<(), AppError> {
    let src = my_source(&mut *as_user(&st.pool, owner).await?).await?;
    let Some(raw) = secrets::get(st, Some(owner), "imap_password").await? else {
        return Ok(());
    };
    let password = secrecy::SecretString::from(
        std::str::from_utf8(&raw)
            .map_err(|_| AppError::Internal)?
            .to_owned(),
    );
    drop(raw);
    // Best effort: a failure here must not spoil the preview.
    let found = match fetch.others(&src.address, &password, src.since).await {
        Ok(f) => f,
        Err(e) => {
            tracing::warn!(error = %e, "other-bank count failed");
            return Ok(());
        }
    };
    let map: serde_json::Map<String, Value> = found
        .into_iter()
        .map(|(d, n)| (d.to_owned(), n.into()))
        .collect();
    let mut tx = as_user(&st.pool, owner).await?;
    sqlx::query!(
        "UPDATE mail_source SET other_senders = $2 WHERE id = $1 AND owner_id = pw_uid()",
        src.id,
        Value::Object(map)
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn dry_run_out<F: Fetch>(
    st: &AppState,
    u: &crate::session::AuthUser,
    fetch: &F,
) -> Result<DryRunOut, AppError> {
    let mut report = dry_run_with(st, u.id, fetch).await?;
    // an auth failure paused the source during the run: a second login with the same password only burns budget
    let still_dry = my_source(&mut *as_user(&st.pool, u.id).await?).await?.state == "dry_run";
    if !report.skipped && still_dry {
        save_others(st, u.id, fetch).await?;
    }
    let fmt = |t| fmt_local(t, &u.timezone);
    let items: Vec<BankPreviewOut> = std::mem::take(&mut report.preview)
        .into_iter()
        .map(|p| BankPreviewOut {
            kind: p.kind.into(),
            account_id: p.account,
            to_account_id: p.to_account,
            bank: p.bank.as_deref().map(label),
            hint: p.hint.as_ref().map(|h| h.0.into()),
            digits: p.hint.map(|h| h.1),
            merchant: p.merchant,
            amount: money::fmt(p.amount),
            currency: p.currency,
            occurred: fmt(p.occurred_at),
            status: p.status,
            category_id: p.category,
        })
        .collect();
    Ok(DryRunOut {
        would_create: items.iter().filter(|i| i.status == "would_create").count(),
        items,
        counts: load(st, u).await?.counts,
        report,
    })
}

/// Reads the mailbox and answers what a real run would do; writes messages, never entries.
#[utoipa::path(post, path = "/bank-import/dry-run", responses((status = 200, body = DryRunOut)))]
pub async fn dry_run(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<DryRunOut>, AppError> {
    Ok(Json(dry_run_out(&st, &u, &Imap).await?))
}

#[utoipa::path(post, path = "/bank-import/run", responses((status = 200, body = RunReport)))]
pub async fn run_now(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<RunReport>, AppError> {
    Ok(Json(run_now_with(&st, u.id, &Imap).await?))
}

/// The job starts reading for real; the messages of the dry run become entries on its first pass.
#[utoipa::path(post, path = "/bank-import/activate", responses((status = 200, body = SourceOut)))]
pub async fn activate(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<SourceOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let src = my_source(&mut tx).await?;
    match src.state.as_str() {
        "active" => {}
        "dry_run" => {
            need_password(&st, u.id).await?;
            sqlx::query!(
                "UPDATE mail_source SET state = 'active',
                     book_from = COALESCE(book_from, (now() AT TIME ZONE $2)::date)
                 WHERE id = $1 AND owner_id = pw_uid()",
                src.id,
                u.timezone
            )
            .execute(&mut *tx)
            .await?;
        }
        _ => return Err(AppError::Conflict("dry_run_first")),
    }
    tx.commit().await?;
    Ok(Json(load(&st, &u).await?))
}

/// A manual pause stays until the user resumes it, even after a new password.
#[utoipa::path(post, path = "/bank-import/pause", responses((status = 200, body = SourceOut)))]
pub async fn pause(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<SourceOut>, AppError> {
    let secret = store::secret_id(&st.pool, u.id).await?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let src = my_source(&mut tx).await?;
    match src.state.as_str() {
        "paused" => {}
        "active" | "dry_run" => store::pause(&mut tx, src.id, &src.state, secret).await?,
        _ => return Err(AppError::Conflict("bad_state")),
    }
    tx.commit().await?;
    Ok(Json(load(&st, &u).await?))
}

#[utoipa::path(post, path = "/bank-import/resume", responses((status = 200, body = SourceOut)))]
pub async fn resume(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<SourceOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let src = my_source(&mut tx).await?;
    match (src.state.as_str(), src.paused_from) {
        ("paused", Some(to)) => store::resume(&mut tx, src.id, &to).await?,
        ("active" | "dry_run", _) => {}
        _ => return Err(AppError::Conflict("bad_state")),
    }
    tx.commit().await?;
    Ok(Json(load(&st, &u).await?))
}

// ---- banks, hints, account map ---------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct BankOut {
    /// A supported bank name or the sender domain of a pattern bank.
    pub bank: String,
    pub label: String,
    pub count: i64,
}

#[derive(Serialize, ToSchema)]
pub struct UnsupportedOut {
    pub domain: String,
    pub label: String,
    pub count: i64,
}

#[derive(Serialize, ToSchema)]
pub struct BankChoice {
    pub bank: String,
    pub label: String,
}

#[derive(Serialize, ToSchema)]
pub struct BanksOut {
    pub banks: Vec<BankOut>,
    /// Every built-in bank, with or without mail, for the account page's bank selector.
    pub available: Vec<BankChoice>,
    pub unsupported: Vec<UnsupportedOut>,
}

/// Mails stored so far per bank (`bank_of` of the sender) and the other banks' senders counted by the last dry run.
#[utoipa::path(get, path = "/bank-import/banks", responses((status = 200, body = BanksOut)))]
pub async fn banks(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<BanksOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query!(
        r#"SELECT bank AS "bank!", count(*) AS "n!" FROM inbound_message
           WHERE owner_id = pw_uid() AND bank IS NOT NULL GROUP BY bank"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let others =
        sqlx::query_scalar!("SELECT other_senders FROM mail_source WHERE owner_id = pw_uid()")
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or_default();
    let patterns = sqlx::query_scalar!(
        "SELECT DISTINCT domain FROM bank_pattern WHERE NOT disabled AND (shared OR created_by = pw_uid())"
    )
    .fetch_all(&mut *tx)
    .await?;
    let banks = BANK_NAMES
        .iter()
        .filter_map(|b| {
            let r = rows.iter().find(|r| r.bank == *b)?;
            Some(BankOut {
                bank: (*b).into(),
                label: label(b),
                count: r.n,
            })
        })
        // a pattern bank is named by its sender domain
        .chain(
            rows.iter()
                .filter(|r| patterns.contains(&r.bank))
                .map(|r| BankOut {
                    bank: r.bank.clone(),
                    label: r.bank.clone(),
                    count: r.n,
                }),
        )
        .collect();
    // from the last dry run; a domain that is no longer in the list is dropped
    let unsupported = bank_mail::senders::OTHER_BANKS
        .iter()
        .filter_map(|(d, l)| {
            let count = others.get(*d)?.as_i64().filter(|n| *n > 0)?;
            Some(UnsupportedOut {
                domain: (*d).into(),
                label: (*l).into(),
                count,
            })
        })
        .collect();
    let available = BANK_NAMES
        .iter()
        .map(|b| BankChoice {
            bank: (*b).into(),
            label: label(b),
        })
        .collect();
    Ok(Json(BanksOut {
        banks,
        available,
        unsupported,
    }))
}

#[derive(Serialize, ToSchema)]
pub struct BankHintOut {
    pub bank: String,
    pub label: String,
    /// `card` | `account`.
    pub hint: String,
    /// Last digits only.
    pub digits: String,
    pub currency: String,
    pub count: i64,
    /// The account this hint already maps to.
    pub account_id: Option<Uuid>,
    /// Unmapped hint in a currency the user has no account in (GBP...): the account the same bank and digits map to in
    /// USD (the card's home account), if any.
    pub suggested_account_id: Option<Uuid>,
}

/// Every (bank, hint, digits, currency) found in the stored mails, with the account it maps to if any.
#[utoipa::path(get, path = "/bank-import/hints", responses((status = 200, body = Vec<BankHintOut>)))]
pub async fn hints(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<BankHintOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query!(
        r#"SELECT parsed->>'bank' AS "bank!", parsed->>'hint' AS "hint!", parsed->>'digits' AS "digits!",
                  parsed->>'currency' AS "currency!", count(*) AS "n!"
           FROM inbound_message
           WHERE owner_id = pw_uid() AND outcome = 'txn' AND parsed->>'hint' IN ('card','account')
             AND parsed->>'digits' IS NOT NULL
           GROUP BY 1, 2, 3, 4 ORDER BY 1, 2, 3, 4"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let map = store::account_map(&mut tx).await?;
    // a CRC/USD/EUR hint keeps its same-currency behaviour while the user has an account in that currency
    let own = sqlx::query_scalar!(
        r#"SELECT DISTINCT currency AS "c!" FROM account WHERE owner_id = pw_uid() AND NOT archived"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let find = |bank: &str, hint: &str, digits: &str, currency: &str| {
        map.get(&(bank.into(), hint.into(), digits.into(), currency.into()))
            .map(|(id, _)| *id)
    };
    Ok(Json(
        rows.into_iter()
            .map(|r| {
                let account_id = find(&r.bank, &r.hint, &r.digits, &r.currency);
                BankHintOut {
                    account_id,
                    suggested_account_id: (account_id.is_none() && !own.contains(&r.currency))
                        .then(|| find(&r.bank, &r.hint, &r.digits, "USD"))
                        .flatten(),
                    label: label(&r.bank),
                    bank: r.bank,
                    hint: r.hint,
                    digits: r.digits,
                    currency: r.currency,
                    count: r.n,
                }
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MapIn {
    pub bank: String,
    /// `card` | `account`.
    pub hint: String,
    pub digits: String,
    pub currency: String,
    /// `null` removes the mapping.
    pub account_id: Option<Uuid>,
}

#[derive(PartialEq)]
pub(crate) struct HintKey {
    pub(crate) bank: String,
    pub(crate) hint: String,
    pub(crate) digits: String,
    pub(crate) currency: String,
}

/// A built-in bank, or the domain of a pattern the caller can use (own or shared, not disabled).
pub(crate) async fn known_bank(tx: &mut PgConnection, bank: &str) -> Result<bool, AppError> {
    if BANK_NAMES.contains(&bank) {
        return Ok(true);
    }
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM bank_pattern WHERE domain = $1 AND NOT disabled
                          AND (shared OR created_by = pw_uid())) AS "x!""#,
        bank
    )
    .fetch_one(tx)
    .await?)
}

async fn check_key(tx: &mut PgConnection, k: &MapIn) -> Result<HintKey, AppError> {
    let bad = || AppError::Validation("invalid_hint");
    if !known_bank(tx, &k.bank).await?
        || !matches!(k.hint.as_str(), "card" | "account")
        || !(1..=12).contains(&k.digits.len())
        || !k.digits.bytes().all(|b| b.is_ascii_digit())
        || !(k.currency.len() == 3 && k.currency.bytes().all(|b| b.is_ascii_uppercase()))
    {
        return Err(bad());
    }
    Ok(HintKey {
        bank: k.bank.clone(),
        hint: k.hint.clone(),
        digits: k.digits.clone(),
        currency: k.currency.clone(),
    })
}

/// The account must be the caller's own (a stranger's id is NotFound); it may be in another currency than the hint's
/// (a GBP card on a USD account): such movements wait in Review for the user to confirm the amount.
/// Mapping the key to an account is refused (`last4_in_use`) while ANOTHER account holds it by `last4` + `bank`.
pub(crate) async fn set_map(
    tx: &mut PgConnection,
    k: &HintKey,
    account: Option<Uuid>,
) -> Result<(), AppError> {
    lock_maps(tx).await?;
    let Some(account) = account else {
        sqlx::query!(
            "DELETE FROM account_map WHERE owner_id = pw_uid() AND bank = $1 AND hint_kind = $2 AND digits = $3 AND currency = $4",
            k.bank, k.hint, k.digits, k.currency
        )
        .execute(tx)
        .await?;
        return Ok(());
    };
    sqlx::query_scalar!(
        "SELECT id FROM account WHERE id = $1 AND owner_id = pw_uid() AND NOT archived",
        account
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let held = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM account WHERE owner_id = pw_uid() AND id <> $1 AND NOT archived
                            AND bank = $2 AND last4 = $4 AND currency = $5
                            AND (type = 'card') = ($3 = 'card') AND type IN ('card', 'bank', 'savings')) AS "held!""#,
        account,
        k.bank,
        k.hint,
        k.digits,
        k.currency
    )
    .fetch_one(&mut *tx)
    .await?;
    if held {
        return Err(AppError::Validation("last4_in_use"));
    }
    sqlx::query!(
        "INSERT INTO account_map (owner_id, bank, hint_kind, digits, currency, account_id)
         VALUES (pw_uid(), $1, $2, $3, $4, $5)
         ON CONFLICT (owner_id, bank, hint_kind, digits, currency) DO UPDATE SET account_id = $5",
        k.bank,
        k.hint,
        k.digits,
        k.currency,
        account
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Serializes the owner's writers of `account_map` and of an account's `last4`/`bank` (until the transaction ends), so
/// the "key already in use" check and the write that follows it cannot interleave with another one.
pub(crate) async fn lock_maps(tx: &mut PgConnection) -> Result<(), AppError> {
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended(pw_uid()::text, 1))")
        .fetch_one(tx)
        .await?;
    Ok(())
}

/// Messages that waited for this account become entries now, once (the next tick would have done it too).
pub(crate) async fn release(st: &AppState, owner: Uuid) -> Result<RunReport, AppError> {
    let src = sqlx::query_scalar!("SELECT id FROM mail_source WHERE owner_id = pw_uid()")
        .fetch_optional(&mut *as_user(&st.pool, owner).await?)
        .await?;
    match src {
        Some(id) => bank_import::release(st, owner, id, OffsetDateTime::now_utc()).await,
        None => Ok(RunReport::default()),
    }
}

/// Sets or clears one mapping; answers what the release booked. Clearing leaves `account.last4`/`bank` as they are:
/// the account keeps its digits and the row stays gone until those columns change again.
#[utoipa::path(put, path = "/bank-import/account-map", request_body = MapIn, responses((status = 200, body = RunReport)))]
pub async fn put_map(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<MapIn>,
) -> Result<Json<RunReport>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let key = check_key(&mut tx, &b).await?;
    set_map(&mut tx, &key, b.account_id).await?;
    tx.commit().await?;
    Ok(Json(release(&st, u.id).await?))
}

// ---- rules -----------------------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct BankRuleOut {
    pub id: Uuid,
    /// Normalised (lower case, single spaces), or the pattern text when `pattern`.
    pub merchant: String,
    /// `merchant` is a regex matched against the whole normalised merchant, not an exact merchant.
    pub pattern: bool,
    pub category_id: Option<Uuid>,
    pub tag_ids: Vec<Uuid>,
    /// `learned` | `manual`.
    pub origin: String,
    pub hits: i32,
    /// The recurring rules linked to it (`PATCH /rules/{id}` with `bank_merchant`) that the caller can see.
    pub charges: Vec<LinkedChargeOut>,
}

/// A recurring rule as the merchant rule's "Cobros planificados" shows it.
#[derive(Serialize, ToSchema)]
pub struct LinkedChargeOut {
    pub id: Uuid,
    pub kind: String,
    pub description: String,
    pub amount: String,
    pub currency: String,
    pub variable: bool,
    pub freq: crate::recurrence::Freq,
    pub interval: i32,
    /// `YYYY-MM-DD`: the first occurrence (gives the day of the month / week / year).
    pub anchor: String,
    pub account_name: String,
    pub category_id: Option<Uuid>,
    pub category_name: Option<String>,
    pub category_icon: Option<String>,
    pub category_color: Option<String>,
    pub amount_tolerance: Option<String>,
    pub match_days: i16,
}

/// The linked charges of these merchant rules, by merchant rule.
async fn charges(
    tx: &mut PgConnection,
    rules: &[Uuid],
) -> Result<std::collections::HashMap<Uuid, Vec<LinkedChargeOut>>, AppError> {
    let rows = sqlx::query!(
        r#"SELECT r.bank_rule_id AS "bank_rule_id!", r.id, r.kind, r.description, r.amount, r.currency, r.variable,
                  r.freq, r.interval, r.anchor, a.name AS account_name, r.category_id, c.name AS "category_name?",
                  c.icon AS "category_icon?", c.color AS "category_color?", r.amount_tolerance, r.match_days
           FROM recurrence_rule r JOIN account a ON a.id = r.account_id
           LEFT JOIN category c ON c.id = r.category_id
           WHERE r.bank_rule_id = ANY($1) ORDER BY r.kind, r.description, r.id"#,
        rules
    )
    .fetch_all(tx)
    .await?;
    let mut out: std::collections::HashMap<Uuid, Vec<LinkedChargeOut>> = Default::default();
    for r in rows {
        out.entry(r.bank_rule_id)
            .or_default()
            .push(LinkedChargeOut {
                id: r.id,
                kind: r.kind,
                description: r.description,
                amount: money::fmt2(r.amount),
                currency: r.currency,
                variable: r.variable,
                freq: crate::recurrence::Freq::parse(&r.freq).ok_or(AppError::Internal)?,
                interval: r.interval,
                anchor: r.anchor.to_string(),
                account_name: r.account_name,
                category_id: r.category_id,
                category_name: r.category_name,
                category_icon: r.category_icon,
                category_color: r.category_color,
                amount_tolerance: r.amount_tolerance.map(money::fmt2),
                match_days: r.match_days,
            });
    }
    Ok(out)
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct BankRuleIn {
    pub merchant: String,
    /// `merchant` is a regex (whole normalised merchant, case-insensitive, at most 200 characters, never matching
    /// the empty text; at most 100 per user) instead of an exact merchant.
    #[serde(default)]
    pub pattern: bool,
    pub category_id: Option<Uuid>,
    #[serde(default)]
    pub tag_ids: Vec<Uuid>,
    /// Absent = links unchanged. Present = every planned charge this merchant rule pays: the ones left out are
    /// unlinked. Only charges on accounts the caller owns (403 another owner's, 404 not visible); all or nothing.
    pub links: Option<Vec<LinkIn>>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkIn {
    pub rule_id: Uuid,
    /// Most a movement's amount may differ (`>= 0`); absent = no limit.
    pub amount_tolerance: Option<String>,
    /// 0-15.
    pub match_days: i16,
}

#[utoipa::path(get, path = "/bank-import/rules", responses((status = 200, body = Vec<BankRuleOut>)))]
pub async fn list_rules(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<BankRuleOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query!(
        r#"SELECT id, coalesce(merchant_norm, merchant_pattern) AS "merchant!", merchant_pattern IS NOT NULL AS "pattern!", category_id, tag_ids, origin, hits
           FROM bank_rule WHERE owner_id = pw_uid() ORDER BY 2"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let mut linked = charges(&mut tx, &ids).await?;
    tx.commit().await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| BankRuleOut {
                charges: linked.remove(&r.id).unwrap_or_default(),
                id: r.id,
                merchant: r.merchant,
                pattern: r.pattern,
                category_id: r.category_id,
                tag_ids: r.tag_ids,
                origin: r.origin,
                hits: r.hits,
            })
            .collect(),
    ))
}

/// Creates or replaces the rule of this merchant (exact match after normalising).
#[utoipa::path(put, path = "/bank-import/rules", request_body = BankRuleIn, responses((status = 200, body = BankRuleOut)))]
pub async fn put_rule(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<BankRuleIn>,
) -> Result<Json<BankRuleOut>, AppError> {
    let merchant = if b.pattern {
        store::compile_pattern(&b.merchant)?.0
    } else {
        let m = normalise_merchant(&b.merchant);
        if m.is_empty() || m.chars().count() > 200 || m.contains('\0') {
            return Err(AppError::Validation("invalid_merchant"));
        }
        m
    };
    if b.category_id.is_none() && b.tag_ids.is_empty() {
        return Err(AppError::Validation("rule_empty"));
    }
    let links = b
        .links
        .iter()
        .flatten()
        .map(|l| {
            super::rules::check_match_days(Some(l.match_days))?;
            let tolerance = l
                .amount_tolerance
                .as_deref()
                .map(super::rules::parse_tolerance)
                .transpose()?;
            Ok((l.rule_id, tolerance, l.match_days))
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    let mut tx = as_user(&st.pool, u.id).await?;
    if let Some(c) = b.category_id {
        sqlx::query_scalar!(
            "SELECT id FROM category WHERE id = $1 AND owner_id = pw_uid() AND NOT archived",
            c
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Validation("invalid_category"))?;
    }
    let mut tags = b.tag_ids.clone();
    tags.sort();
    tags.dedup();
    let own = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM tag WHERE owner_id = pw_uid() AND id = ANY($1)"#,
        &tags
    )
    .fetch_one(&mut *tx)
    .await?;
    if own != tags.len() as i64 {
        return Err(AppError::Validation("invalid_tag"));
    }
    let (id, hits) = if b.pattern {
        store::check_pattern_cap(&mut tx, &merchant).await?;
        let r = sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_pattern, category_id, tag_ids, origin)
             VALUES (pw_uid(), $1, $2, $3, 'manual')
             ON CONFLICT (owner_id, merchant_pattern) DO UPDATE SET category_id = $2, tag_ids = $3
             RETURNING id, hits",
            merchant,
            b.category_id,
            &tags
        )
        .fetch_one(&mut *tx)
        .await?;
        (r.id, r.hits)
    } else {
        let r = sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, category_id, tag_ids, origin)
             VALUES (pw_uid(), $1, $2, $3, 'manual')
             ON CONFLICT (owner_id, merchant_norm) DO UPDATE SET category_id = $2, tag_ids = $3, origin = 'manual'
             RETURNING id, hits",
            merchant,
            b.category_id,
            &tags
        )
        .fetch_one(&mut *tx)
        .await?;
        (r.id, r.hits)
    };
    if b.links.is_some() {
        let ids: Vec<Uuid> = links.iter().map(|l| l.0).collect();
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = NULL WHERE bank_rule_id = $1 AND NOT (id = ANY($2))",
            id,
            &ids
        )
        .execute(&mut *tx)
        .await?;
        for (rule, tolerance, days) in links {
            store::own_rule(&mut tx, rule).await?;
            sqlx::query!(
                "UPDATE recurrence_rule SET bank_rule_id = $2, amount_tolerance = $3, match_days = $4 WHERE id = $1",
                rule,
                id,
                tolerance,
                days
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    let linked = charges(&mut tx, &[id]).await?.remove(&id);
    tx.commit().await?;
    Ok(Json(BankRuleOut {
        charges: linked.unwrap_or_default(),
        id,
        merchant,
        pattern: b.pattern,
        category_id: b.category_id,
        tag_ids: tags,
        origin: "manual".into(),
        hits,
    }))
}

// ---- pattern preview ---------------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct PatternMatchOut {
    /// Normalised merchant as the parsed mails carry it.
    pub merchant: String,
    /// Parsed mails of this merchant.
    pub mails: i64,
    /// `dd/MM/yy HH:mm` in the user's timezone: the newest of them.
    pub last_at: String,
    /// An exact rule for this merchant exists and wins over any pattern.
    pub exact_wins: bool,
    /// Another stored pattern rule matches this merchant too (two patterns on one merchant are ambiguous).
    pub overlaps: bool,
}

#[derive(Serialize, ToSchema)]
pub struct PatternPreviewOut {
    /// The newest 100 matching merchants by last mail.
    pub matches: Vec<PatternMatchOut>,
    /// More than 100 merchants match.
    pub more: bool,
}

const PREVIEW_MAX: usize = 100;

/// The caller's parsed-mail merchants a pattern would match, matched in Rust. Shared by the route and the MCP tool.
pub async fn preview_pattern(
    st: &AppState,
    user: Uuid,
    timezone: &str,
    pattern: &str,
) -> Result<PatternPreviewOut, AppError> {
    let (text, re) = store::compile_pattern(pattern)?;
    let mut tx = as_user(&st.pool, user).await?;
    let mails = sqlx::query!(
        r#"SELECT parsed->>'merchant' AS "merchant!", occurred_at AS "at!" FROM inbound_message
           WHERE owner_id = pw_uid() AND outcome = 'txn' AND occurred_at IS NOT NULL AND parsed ? 'merchant'"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let exact: std::collections::HashSet<String> = sqlx::query_scalar!(
        r#"SELECT merchant_norm AS "m!" FROM bank_rule WHERE owner_id = pw_uid() AND merchant_norm IS NOT NULL"#
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let others = store::merchant_patterns(&mut tx).await?;
    // a stored copy of this very pattern is not an overlap with itself
    let own = sqlx::query_scalar!(
        "SELECT id FROM bank_rule WHERE owner_id = pw_uid() AND merchant_pattern = $1",
        text
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut groups: std::collections::HashMap<String, (i64, OffsetDateTime)> = Default::default();
    for m in mails {
        let norm = normalise_merchant(&m.merchant);
        if !re.is_match(&norm) {
            continue;
        }
        let g = groups.entry(norm).or_insert((0, m.at));
        g.0 += 1;
        g.1 = g.1.max(m.at);
    }
    let mut found: Vec<_> = groups.into_iter().collect();
    found.sort_by(|a, b| b.1.1.cmp(&a.1.1).then_with(|| a.0.cmp(&b.0)));
    let more = found.len() > PREVIEW_MAX;
    found.truncate(PREVIEW_MAX);
    Ok(PatternPreviewOut {
        more,
        matches: found
            .into_iter()
            .map(|(merchant, (mails, last))| PatternMatchOut {
                exact_wins: exact.contains(&merchant),
                overlaps: others
                    .iter()
                    .any(|p| Some(p.id) != own && p.re.is_match(&merchant)),
                last_at: fmt_local(last, timezone),
                merchant,
                mails,
            })
            .collect(),
    })
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PreviewQuery {
    pattern: String,
}

/// The parsed-mail merchants a pattern would match, before saving it.
#[utoipa::path(get, path = "/bank-import/rules/preview", params(PreviewQuery), responses((status = 200, body = PatternPreviewOut)))]
pub async fn preview_rule(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiQuery(q): ApiQuery<PreviewQuery>,
) -> Result<Json<PatternPreviewOut>, AppError> {
    Ok(Json(
        preview_pattern(&st, u.id, &u.timezone, &q.pattern).await?,
    ))
}

#[utoipa::path(delete, path = "/bank-import/rules/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn delete_rule(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!(
        "DELETE FROM bank_rule WHERE id = $1 AND owner_id = pw_uid()",
        id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    Ok(ok())
}

// ---- built-in rules ----------------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct TemplateRuleOut {
    /// Stable catalogue id (`bac.purchase`).
    pub id: String,
    pub bank: String,
    /// `expense` | `income` | `refund` | `transfer` | `ignore`.
    pub outcomes: Vec<String>,
    /// What the user may change: `category` | `review` | `fixed`.
    pub control: String,
    pub default_category_id: Option<Uuid>,
    /// An ignore rule whose mails go to Review ("Sin entender") instead of Ignorados.
    pub ignore_to_review: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TemplateRuleIn {
    pub default_category_id: Option<Uuid>,
    #[serde(default)]
    pub ignore_to_review: bool,
}

fn rule_out(r: &bank_mail::rules::Rule, over: Option<(Option<Uuid>, bool)>) -> TemplateRuleOut {
    use bank_mail::rules::Control;
    let (default_category_id, ignore_to_review) = over.unwrap_or_default();
    TemplateRuleOut {
        id: r.id.into(),
        bank: r.bank.into(),
        outcomes: r.outcomes.iter().map(|o| (*o).into()).collect(),
        control: match r.control {
            Control::Category => "category",
            Control::Review => "review",
            Control::Fixed => "fixed",
        }
        .into(),
        default_category_id,
        ignore_to_review,
    }
}

/// Every built-in rule with the caller's override (if any).
#[utoipa::path(get, path = "/bank-import/template-rules", responses((status = 200, body = Vec<TemplateRuleOut>)))]
pub async fn list_template_rules(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<TemplateRuleOut>>, AppError> {
    let rows = sqlx::query!(
        "SELECT template_id, default_category_id, ignore_to_review FROM bank_template_override
         WHERE owner_id = pw_uid()"
    )
    .fetch_all(&mut *as_user(&st.pool, u.id).await?)
    .await?;
    let over: std::collections::HashMap<_, _> = rows
        .into_iter()
        .map(|r| (r.template_id, (r.default_category_id, r.ignore_to_review)))
        .collect();
    Ok(Json(
        bank_mail::rules::CATALOGUE
            .iter()
            .map(|r| rule_out(r, over.get(r.id).copied()))
            .collect(),
    ))
}

/// Replaces the caller's override of one rule; no category and no review = the built-in behaviour (row removed).
#[utoipa::path(put, path = "/bank-import/template-rules/{id}", params(("id" = String, Path)), request_body = TemplateRuleIn, responses((status = 200, body = TemplateRuleOut)))]
pub async fn put_template_rule(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<String>,
    ApiJson(b): ApiJson<TemplateRuleIn>,
) -> Result<Json<TemplateRuleOut>, AppError> {
    use bank_mail::rules::Control;
    let r = bank_mail::rules::rule(&id).ok_or(AppError::NotFound)?;
    let allowed = match r.control {
        Control::Fixed => return Err(AppError::ForbiddenCode("rule_fixed")),
        Control::Category => !b.ignore_to_review,
        Control::Review => b.default_category_id.is_none(),
    };
    if !allowed {
        return Err(AppError::Validation("not_overridable"));
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    if let Some(c) = b.default_category_id {
        let kind = sqlx::query_scalar!(
            "SELECT kind FROM category WHERE id = $1 AND owner_id = pw_uid() AND NOT archived",
            c
        )
        .fetch_optional(&mut *tx)
        .await?;
        if !kind.is_some_and(|k| r.entry_kinds().any(|e| e == k)) {
            return Err(AppError::Validation("invalid_category"));
        }
    }
    if b.default_category_id.is_none() && !b.ignore_to_review {
        sqlx::query!(
            "DELETE FROM bank_template_override WHERE owner_id = pw_uid() AND template_id = $1",
            r.id
        )
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query!(
            "INSERT INTO bank_template_override (owner_id, template_id, default_category_id, ignore_to_review)
             VALUES (pw_uid(), $1, $2, $3)
             ON CONFLICT (owner_id, template_id) DO UPDATE
             SET default_category_id = $2, ignore_to_review = $3",
            r.id,
            b.default_category_id,
            b.ignore_to_review
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(rule_out(
        r,
        Some((b.default_category_id, b.ignore_to_review)),
    )))
}

/// Restores the built-in behaviour of one rule (idempotent).
#[utoipa::path(delete, path = "/bank-import/template-rules/{id}", params(("id" = String, Path)), responses((status = 200, body = OkOut)))]
pub async fn delete_template_rule(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<String>,
) -> Result<Json<OkOut>, AppError> {
    let r = bank_mail::rules::rule(&id).ok_or(AppError::NotFound)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query!(
        "DELETE FROM bank_template_override WHERE owner_id = pw_uid() AND template_id = $1",
        r.id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ok())
}

// ---- review queues ---------------------------------------------------------------------------

#[derive(Deserialize, ToSchema, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Tab {
    Pending,
    Unparsed,
    Unmapped,
    Ambiguous,
    Ignored,
    /// Waiting for an account or a decision, but dated before the source's `book_from`: shown for reference only.
    Before,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TabQuery {
    tab: Tab,
}

#[derive(Serialize, ToSchema)]
pub struct ReviewRelated {
    pub id: Uuid,
    pub received: String,
    pub merchant: Option<String>,
    pub amount: Option<String>,
    pub currency: Option<String>,
    pub excerpt: String,
}

#[derive(Serialize, ToSchema)]
pub struct ReviewEntry {
    pub id: Uuid,
    pub account_id: Uuid,
    pub category_id: Option<Uuid>,
    /// `unreviewed` | `guessed` | `none`.
    pub review_state: String,
}

/// The account a `currency_mismatch` movement is mapped to (in a currency other than the mail's).
#[derive(Serialize, ToSchema)]
pub struct ReviewTarget {
    pub id: Uuid,
    pub name: String,
    pub currency: String,
}

#[derive(Serialize, ToSchema)]
pub struct ReviewItem {
    /// The message: what the actions below take.
    pub id: Uuid,
    pub received: String,
    pub bank: Option<String>,
    pub template: Option<String>,
    /// `txn` | `ignored` | `unparsed` | `error`.
    pub outcome: String,
    /// Why it was ignored or not understood.
    pub reason: Option<String>,
    /// First ~300 characters of the text.
    pub excerpt: String,
    /// `unmapped` | `currency_mismatch` | `ambiguous_accounts` | `ambiguous_mirror` | `unpaired_transfer`.
    pub wait_reason: Option<String>,
    /// `posible_duplicado` | `alerta_ambigua_tardia` | `pago_tarjeta_doble`.
    pub flag: Option<String>,
    pub merchant: Option<String>,
    /// `expense` | `income` (what a manual entry of this mail should start as).
    pub kind: Option<String>,
    /// What the parsed mail did with money: `expense` | `income` | `transfer` | `none` (ignored: no movement).
    /// Absent when the mail was not understood.
    pub direction: Option<String>,
    /// The product as the mail words it (`AMEX`, `crédito VISA`). Mails can mislabel the network.
    pub instrument: Option<String>,
    /// Positive, as in the mail.
    pub amount: Option<String>,
    pub currency: Option<String>,
    /// `card` | `account`.
    pub hint: Option<String>,
    pub digits: Option<String>,
    pub occurred: Option<String>,
    /// Other mails of the same cluster (ambiguous ones).
    pub related: Vec<ReviewRelated>,
    /// The entry the mail became, in the `pending` tab.
    pub entry: Option<ReviewEntry>,
    /// Only for `currency_mismatch`: the mapped account the amount is confirmed in.
    pub target: Option<ReviewTarget>,
    /// Foreign-currency mails of the `unmapped` tab: the amount in each account currency at the
    /// reference rate of the purchase day, to prefill the amount the user confirms. Empty without a rate.
    pub suggestions: Vec<ReviewSuggestion>,
}

#[derive(Serialize, ToSchema)]
pub struct ReviewSuggestion {
    pub currency: String,
    /// Two decimals.
    pub amount: String,
    /// The day of the rate used, `dd/MM/yy`.
    pub day: String,
}

/// `amount` of `cur` in CRC/USD/EUR through CRC with the rates of Costa Rica day `d` (higher of buy/sell).
fn suggest(
    rates: &sharing::Rates,
    cur: &str,
    amount: rust_decimal::Decimal,
    d: Date,
) -> Vec<ReviewSuggestion> {
    let leg = |c: &str| match c {
        "CRC" => Some((None, rust_decimal::Decimal::ONE)),
        _ => sharing::rate_at(rates, c, d).map(|r| (Some(r.0), r.1)),
    };
    let Some((d0, from)) = leg(cur) else {
        return Vec::new();
    };
    ["CRC", "USD", "EUR"]
        .into_iter()
        .filter(|t| *t != cur)
        .filter_map(|t| {
            let (d1, to) = leg(t)?;
            Some(ReviewSuggestion {
                currency: t.to_owned(),
                amount: money::fmt2((amount * from / to).round_dp(2)),
                day: d0.into_iter().chain(d1).min().map(crate::dates::fmt_dmy)?,
            })
        })
        .collect()
}

fn direction(outcome: &str, t: Option<&bank_mail::parse::ParsedTxn>) -> Option<String> {
    use bank_mail::parse::Kind;
    match (outcome, t.map(|t| t.kind)) {
        ("ignored", _) => Some("none"),
        (_, Some(Kind::Expense)) => Some("expense"),
        (_, Some(Kind::Income | Kind::Refund)) => Some("income"),
        (_, Some(Kind::CardPayment | Kind::InternalTransfer)) => Some("transfer"),
        _ => None,
    }
    .map(str::to_owned)
}

struct Row {
    id: Uuid,
    internal_date: OffsetDateTime,
    bank: Option<String>,
    template: Option<String>,
    outcome: String,
    reason: Option<String>,
    excerpt: String,
    parsed: Option<Value>,
    wait_reason: Option<String>,
    related: Vec<i64>,
    flag: Option<String>,
    entry_id: Option<Uuid>,
    e_account: Option<Uuid>,
    e_category: Option<Uuid>,
    e_state: Option<String>,
}

#[utoipa::path(get, path = "/review/bank", params(TabQuery), responses((status = 200, body = Vec<ReviewItem>)))]
pub async fn review(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiQuery(q): ApiQuery<TabQuery>,
) -> Result<Json<Vec<ReviewItem>>, AppError> {
    Ok(Json(review_items(&st, &u, q.tab).await?))
}

/// The queue behind `review`, also read by the MCP tool (which drops the raw excerpts).
pub(crate) async fn review_items(
    st: &AppState,
    u: &crate::session::AuthUser,
    tab_q: Tab,
) -> Result<Vec<ReviewItem>, AppError> {
    let tab = match tab_q {
        Tab::Pending => "pending",
        Tab::Unparsed => "unparsed",
        Tab::Unmapped => "unmapped",
        Tab::Ambiguous => "ambiguous",
        Tab::Ignored => "ignored",
        Tab::Before => "before",
    };
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query_as!(
        Row,
        r#"SELECT m.id, m.internal_date, m.bank, m.template, m.outcome, m.reason, m.excerpt, m.parsed,
                  m.wait_reason, m.related, m.flag, m.entry_id,
                  e.account_id AS "e_account?", e.category_id AS "e_category?", e.review_state AS "e_state?"
           FROM inbound_message m LEFT JOIN entry e ON e.id = m.entry_id
           LEFT JOIN LATERAL (SELECT book_from AS d FROM mail_source WHERE owner_id = pw_uid()) bf ON true
           WHERE m.owner_id = pw_uid() AND m.dismissed_at IS NULL AND CASE $1::text
               WHEN 'pending' THEN e.review_state IN ('unreviewed', 'guessed')
               WHEN 'unparsed' THEN m.outcome IN ('unparsed', 'error') AND m.booked_at IS NULL
               WHEN 'unmapped' THEN m.outcome = 'txn' AND m.booked_at IS NULL AND m.flag IS NULL
                                    AND m.wait_reason IN ('unmapped', 'currency_mismatch')
                                    AND NOT COALESCE((m.occurred_at AT TIME ZONE $2)::date < bf.d, false)
               WHEN 'ambiguous' THEN m.outcome = 'txn' AND ((m.booked_at IS NULL AND m.wait_reason IN
                                    ('ambiguous_accounts', 'ambiguous_mirror', 'unpaired_transfer')
                                    AND NOT COALESCE((m.occurred_at AT TIME ZONE $2)::date < bf.d, false)) OR m.flag IS NOT NULL)
               WHEN 'before' THEN m.outcome = 'txn' AND m.booked_at IS NULL AND m.flag IS NULL AND m.wait_reason IS NOT NULL
                                    AND COALESCE((m.occurred_at AT TIME ZONE $2)::date < bf.d, false)
               WHEN 'ignored' THEN m.outcome = 'ignored' AND m.booked_at IS NULL
               ELSE false END
           ORDER BY m.internal_date DESC, m.id LIMIT 200"#,
        tab,
        u.timezone
    )
    .fetch_all(&mut *tx)
    .await?;
    let ids: Vec<i64> = rows
        .iter()
        .flat_map(|r| r.related.iter().copied())
        .collect();
    let rel = sqlx::query!(
        "SELECT id, x_gm_msgid, internal_date, excerpt, parsed FROM inbound_message
         WHERE owner_id = pw_uid() AND x_gm_msgid = ANY($1)",
        &ids
    )
    .fetch_all(&mut *tx)
    .await?;
    let (map, names) = if matches!(tab_q, Tab::Before)
        || rows
            .iter()
            .any(|r| r.wait_reason.as_deref() == Some("currency_mismatch"))
    {
        let map = store::account_map(&mut tx).await?;
        let ids: Vec<Uuid> = map.values().map(|(id, _)| *id).collect();
        let names = sqlx::query!(
            "SELECT id, name FROM account WHERE owner_id = pw_uid() AND id = ANY($1)",
            &ids
        )
        .fetch_all(&mut *tx)
        .await?;
        (map, names)
    } else {
        Default::default()
    };
    let wants_rate = |r: &Row| {
        matches!(tab_q, Tab::Unmapped)
            && r.parsed
                .as_ref()
                .and_then(store::txn_from_json)
                .is_some_and(|t| {
                    r.wait_reason.as_deref() == Some("currency_mismatch")
                        || !money::CURRENCIES.contains(&t.currency)
                })
    };
    let rates = {
        let mut bases = vec!["USD", "EUR"];
        let mut days = Vec::new();
        for r in rows.iter().filter(|r| wants_rate(r)) {
            if let Some(t) = r.parsed.as_ref().and_then(store::txn_from_json) {
                bases.push(t.currency);
                days.push(sharing::cr_date(t.occurred_at));
            }
        }
        match (days.iter().min(), days.iter().max()) {
            (Some(a), Some(b)) => sharing::load_rates_for(&mut tx, *a, *b, &bases).await?,
            _ => Default::default(),
        }
    };
    let fmt = |t| fmt_local(t, &u.timezone);
    let mut seen = std::collections::HashSet::new();
    let items = rows
        .into_iter()
        // a movement of several mails is one entry: show it once
        .filter(|r| r.entry_id.is_none_or(|e| seen.insert(e)) || !matches!(tab_q, Tab::Pending))
        // a card assigned since leaves the reference list: its older mails are never imported anyway
        .filter(|r| {
            !(matches!(tab_q, Tab::Before)
                && r.wait_reason.as_deref() == Some("unmapped")
                && r.parsed
                    .as_ref()
                    .and_then(store::txn_from_json)
                    .is_some_and(|t| {
                        let (kind, d) = match &t.hint {
                            Hint::Card(d) => ("card", d),
                            Hint::Account(d) => ("account", d),
                            Hint::None => return false,
                        };
                        map.contains_key(&(
                            t.bank.to_string(),
                            kind.to_owned(),
                            d.clone(),
                            t.currency.to_owned(),
                        ))
                    }))
        })
        .map(|r| {
            let wants = wants_rate(&r);
            let t = r.parsed.as_ref().and_then(store::txn_from_json);
            let (hint, digits) = match t.as_ref().map(|t| &t.hint) {
                Some(Hint::Card(d)) => (Some("card".to_owned()), Some(d.clone())),
                Some(Hint::Account(d)) => (Some("account".to_owned()), Some(d.clone())),
                _ => (None, None),
            };
            let related = rel
                .iter()
                .filter(|x| r.related.contains(&x.x_gm_msgid) && x.id != r.id)
                .map(|x| {
                    let p = x.parsed.as_ref().and_then(store::txn_from_json);
                    ReviewRelated {
                        id: x.id,
                        received: fmt(x.internal_date),
                        merchant: p.as_ref().map(|p| p.merchant.clone()),
                        amount: p.as_ref().map(|p| money::fmt(p.amount)),
                        currency: p.as_ref().map(|p| p.currency.to_owned()),
                        excerpt: x.excerpt.clone(),
                    }
                })
                .collect();
            let target = (r.wait_reason.as_deref() == Some("currency_mismatch"))
                .then(|| {
                    let t = t.as_ref()?;
                    let (kind, d) = match &t.hint {
                        Hint::Card(d) => ("card", d),
                        Hint::Account(d) => ("account", d),
                        Hint::None => return None,
                    };
                    let key = (
                        t.bank.to_string(),
                        kind.to_owned(),
                        d.clone(),
                        t.currency.to_owned(),
                    );
                    let (id, currency) = map.get(&key)?;
                    let name = names.iter().find(|n| n.id == *id)?.name.clone();
                    Some(ReviewTarget {
                        id: *id,
                        name,
                        currency: currency.clone(),
                    })
                })
                .flatten();
            ReviewItem {
                direction: direction(&r.outcome, t.as_ref()),
                instrument: t.as_ref().and_then(|t| t.instrument.clone()),
                id: r.id,
                received: fmt(r.internal_date),
                bank: r.bank.as_deref().map(label),
                template: r.template,
                outcome: r.outcome,
                reason: r.reason,
                excerpt: r.excerpt,
                wait_reason: r.wait_reason,
                flag: r.flag,
                merchant: t.as_ref().map(|t| t.merchant.clone()),
                kind: t.as_ref().map(|t| {
                    match t.kind {
                        bank_mail::parse::Kind::Income | bank_mail::parse::Kind::Refund => "income",
                        _ => "expense",
                    }
                    .to_owned()
                }),
                amount: t.as_ref().map(|t| money::fmt(t.amount)),
                currency: t.as_ref().map(|t| t.currency.to_owned()),
                hint,
                digits,
                occurred: t.as_ref().map(|t| fmt(t.occurred_at)),
                related,
                entry: match (r.entry_id, r.e_account, r.e_state) {
                    (Some(id), Some(account_id), Some(review_state)) => Some(ReviewEntry {
                        id,
                        account_id,
                        category_id: r.e_category,
                        review_state,
                    }),
                    _ => None,
                },
                target,
                suggestions: match t.as_ref() {
                    Some(t) if wants => suggest(
                        &rates,
                        t.currency,
                        t.amount,
                        sharing::cr_date(t.occurred_at),
                    ),
                    _ => Vec::new(),
                },
            }
        })
        .collect();
    Ok(items)
}

/// The message's parsed movement, for the owner only.
async fn message(
    tx: &mut PgConnection,
    id: Uuid,
) -> Result<
    (
        i64,
        OffsetDateTime,
        String,
        Option<bank_mail::parse::ParsedTxn>,
    ),
    AppError,
> {
    let r = sqlx::query!(
        "SELECT x_gm_msgid, internal_date, excerpt, parsed FROM inbound_message WHERE id = $1 AND owner_id = pw_uid()",
        id
    )
    .fetch_optional(tx)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok((
        r.x_gm_msgid,
        r.internal_date,
        r.excerpt,
        r.parsed.as_ref().and_then(store::txn_from_json),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AssignIn {
    pub account_id: Uuid,
}

/// Maps the message's card/account to `account_id` and books what waited for it.
#[utoipa::path(post, path = "/review/bank/{id}/assign-account", params(("id" = Uuid, Path)), request_body = AssignIn, responses((status = 200, body = RunReport)))]
pub async fn assign_account(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(b): ApiJson<AssignIn>,
) -> Result<Json<RunReport>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let (_, _, _, txn) = message(&mut tx, id).await?;
    let t = txn.ok_or(AppError::Validation("not_a_movement"))?;
    let (hint, digits) = match t.hint {
        Hint::Card(d) => ("card", d),
        Hint::Account(d) => ("account", d),
        Hint::None => return Err(AppError::Validation("no_hint")),
    };
    let key = HintKey {
        bank: t.bank.into(),
        hint: hint.into(),
        digits,
        currency: t.currency.into(),
    };
    set_map(&mut tx, &key, Some(b.account_id)).await?;
    tx.commit().await?;
    Ok(Json(release(&st, u.id).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateIn {
    pub account_id: Uuid,
    /// `expense` | `income`.
    pub kind: String,
    /// Positive, in the ACCOUNT's currency. Required when the mail is in another currency (`currency_mismatch`):
    /// what the bank finally charged, which the user confirms; the mail's own amount is kept as the original.
    pub amount: String,
    /// Local `YYYY-MM-DDTHH:MM` or RFC 3339; defaults to the mail's own time.
    pub occurred_at: Option<String>,
    /// Defaults to the mail's merchant.
    pub description: Option<String>,
    pub category_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct CreatedOut {
    pub id: Uuid,
}

/// "Crear movimiento": the user's own entry for a mail that did not become one. The mail is booked into it, so it
/// leaves the queues and a rerun cannot book it again.
#[utoipa::path(post, path = "/review/bank/{id}/create-entry", params(("id" = Uuid, Path)), request_body = CreateIn, responses((status = 201, body = CreatedOut)))]
pub async fn create_entry(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(raw): ApiJson<serde_json::Value>,
) -> Result<(StatusCode, Json<CreatedOut>), AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    // ownership first: a message that is not the caller's is a 404 whatever the body says
    let (msgid, received, _, txn) = message(&mut tx, id).await?;
    let b: CreateIn =
        serde_json::from_value(raw).map_err(|_| AppError::Validation("bad_request"))?;
    let kind = super::entries::entry_kind(&b.kind).ok_or(AppError::Validation("invalid_kind"))?;
    let amount = money::parse_amount(&b.amount)?;
    let description = b
        .description
        .or_else(|| txn.as_ref().map(|t| t.merchant.clone()))
        .unwrap_or_default();
    check_description(&description)?;
    let at = match (&b.occurred_at, &txn) {
        (Some(s), _) => parse_time(s, &u.timezone)?,
        (None, Some(t)) => t.occurred_at,
        (None, None) => received,
    };
    let currency = sqlx::query_scalar!(
        "SELECT currency FROM account WHERE id = $1 AND owner_id = pw_uid() AND NOT archived",
        b.account_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    // a mail in another currency than the account's keeps its own amount as the original of what the user typed
    let original = txn
        .as_ref()
        .filter(|t| t.currency != currency && t.amount > rust_decimal::Decimal::ZERO)
        .map(|t| (t.amount, t.currency));
    if let Some(c) = b.category_id {
        sqlx::query_scalar!(
            "SELECT id FROM category WHERE id = $1 AND owner_id = pw_uid() AND kind = $2 AND NOT archived",
            c,
            kind.as_str()
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Validation("invalid_category"))?;
    }
    let now = OffsetDateTime::now_utc();
    if !store::claim(&mut tx, &[id], now).await? {
        return Err(AppError::Conflict("already_booked"));
    }
    let entry = store::insert_entry(
        &mut tx,
        u.id,
        &store::NewEntry {
            account: b.account_id,
            kind: kind.as_str(),
            amount: money::signed(kind, amount),
            currency: &currency,
            occurred_at: at,
            description: &description,
            key: Some(format!("mail:{}", store::msg_id(msgid))),
            message: Some(id),
            category: b.category_id,
            review_state: "none",
            original,
        },
    )
    .await?;
    store::mark_booked(&mut tx, &[id], Some(entry), now).await?;
    tx.commit().await?;
    crate::notify::entry::announce(&st, u.id, entry, None).await;
    Ok((StatusCode::CREATED, Json(CreatedOut { id: entry })))
}

/// "Descartar": the mail leaves every queue and the pairing pool. Nothing is deleted.
#[utoipa::path(post, path = "/review/bank/{id}/dismiss", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn dismiss(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!(
        "UPDATE inbound_message SET dismissed_at = COALESCE(dismissed_at, now()),
             flag = CASE WHEN booked_at IS NOT NULL THEN NULL ELSE flag END
         WHERE id = $1 AND owner_id = pw_uid() AND (booked_at IS NULL OR flag IS NOT NULL)",
        id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    // a booked mail has its entry in the pending tab: that entry is what the user reviews, not the mail
    let exists = n > 0 || message(&mut tx, id).await.is_ok();
    tx.commit().await?;
    match (n, exists) {
        (0, true) => Err(AppError::Conflict("already_booked")),
        (0, false) => Err(AppError::NotFound),
        _ => Ok(ok()),
    }
}

/// "Ligar a cobro planificado": the planned charges a waiting movement may fulfil, and why the import did not pick one.
#[utoipa::path(get, path = "/review/bank/{id}/link-candidates", params(("id" = Uuid, Path)), responses((status = 200, body = LinkCandidatesOut)))]
pub async fn link_candidates(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<LinkCandidatesOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let out = link::candidates(&mut tx, &u.timezone, id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewLinkIn {
    pub rule_id: Uuid,
    /// `YYYY-MM-DD`, as the candidate lists it.
    pub occurrence_date: String,
    /// Also link the charge to this merchant's rule (made if missing); 409 `linked_elsewhere` when it is another's.
    pub remember: bool,
}

/// Books a `posible_duplicado` mail into the chosen occurrence (409 `already_booked` when it is booked already).
#[utoipa::path(post, path = "/review/bank/{id}/link", params(("id" = Uuid, Path)), request_body = ReviewLinkIn, responses((status = 200, body = OkOut)))]
pub async fn link_occurrence(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(b): ApiJson<ReviewLinkIn>,
) -> Result<Json<OkOut>, AppError> {
    let day = crate::dates::try_parse_iso(&b.occurrence_date)
        .map_err(|_| AppError::Validation("invalid_date"))?;
    let mut tx = as_user(&st.pool, u.id).await?;
    link::link(
        &mut tx,
        &u.timezone,
        id,
        b.rule_id,
        day,
        b.remember,
        OffsetDateTime::now_utc(),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// "Deshacer" of a link: the occurrence, the mail and the merchant link go back to how they were.
#[utoipa::path(post, path = "/review/bank/{id}/unlink", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn unlink_occurrence(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    link::unlink(&mut tx, id).await?;
    tx.commit().await?;
    Ok(ok())
}

/// "Descartar todos" of the Ignorados tab: every ignored mail that is not booked leaves the queue. Nothing is deleted,
/// so the import job still knows the message and never stores or books it again.
#[utoipa::path(post, path = "/review/bank/dismiss-ignored", responses((status = 200, body = OkOut)))]
pub async fn dismiss_ignored(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query!(
        "UPDATE inbound_message SET dismissed_at = now()
         WHERE owner_id = pw_uid() AND outcome = 'ignored' AND booked_at IS NULL AND dismissed_at IS NULL"
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Largest text `full_text` returns.
const FULL_TEXT_MAX: usize = 20 * 1024;

#[derive(Serialize, ToSchema)]
pub struct FullTextOut {
    /// The decoded mail as plain text; never stored or cached, fetched from the mailbox for this request only.
    pub text: Option<String>,
    /// The text was cut at 20 KB.
    pub truncated: bool,
    /// `mail_unavailable` (gone from the mailbox) | `auth_failed` | `source_paused` | `connect_failed`.
    pub code: Option<String>,
}

fn failed(code: &str) -> FullTextOut {
    FullTextOut {
        text: None,
        truncated: false,
        code: Some(code.into()),
    }
}

/// `text` cut to at most `max` bytes on a character boundary.
fn cap(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let end = (0..=max)
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    (text[..end].to_owned(), true)
}

pub async fn full_text_with<F: Fetch>(
    st: &AppState,
    owner: Uuid,
    id: Uuid,
    fetch: &F,
) -> Result<FullTextOut, AppError> {
    if !st.rate_allowed(owner, "bank_full_text", 20) {
        return Err(AppError::TooManyAttempts);
    }
    let mut tx = as_user(&st.pool, owner).await?;
    let (msgid, ..) = message(&mut tx, id).await?;
    let src = my_source(&mut tx).await?;
    drop(tx);
    if src.state == "paused" {
        return Ok(failed("source_paused"));
    }
    let raw = secrets::get(st, Some(owner), "imap_password")
        .await?
        .ok_or(AppError::Conflict("no_password"))?;
    let password = secrecy::SecretString::from(
        std::str::from_utf8(&raw)
            .map_err(|_| AppError::Internal)?
            .to_owned(),
    );
    drop(raw);
    let raw = match fetch
        .one(&src.address, &password, store::msg_id(msgid))
        .await
    {
        Ok(Some(raw)) => raw,
        Ok(None) => return Ok(failed("mail_unavailable")),
        Err(MailError::Auth) => {
            bank_import::pause_rejected(st, owner, &src).await?;
            return Ok(failed("auth_failed"));
        }
        Err(_) => return Ok(failed("connect_failed")),
    };
    let mail = bank_mail::parse::decode(&raw).map_err(|_| AppError::Internal)?;
    let text = if mail.text.trim().is_empty() {
        &mail.subject
    } else {
        &mail.text
    };
    let (text, truncated) = cap(text.trim(), FULL_TEXT_MAX);
    Ok(FullTextOut {
        text: Some(text),
        truncated,
        code: None,
    })
}

/// "Ver correo completo": the one message read from the mailbox now, read-only. Nothing about it is kept.
#[utoipa::path(get, path = "/review/bank/{id}/full-text", params(("id" = Uuid, Path)), responses((status = 200, body = FullTextOut)))]
pub async fn full_text(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let out = full_text_with(&st, u.id, id, &Imap).await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, no-store")],
        Json(out),
    ))
}

/// "Aplicar siempre": the rule a Review accept/change of an imported entry teaches (called by `PATCH /entries/{id}`).
pub(crate) async fn learn_rule(tx: &mut PgConnection, entry: Uuid) -> Result<(), AppError> {
    // The rule key is the merchant of the mail, the one the importer matches, not the description the user may
    // have renamed. The message join runs under RLS: only an entry of the caller's own import qualifies.
    let e = sqlx::query!(
        r#"SELECT m.parsed->>'merchant' AS merchant, e.category_id,
                  COALESCE((SELECT array_agg(t.tag_id) FROM entry_tag t WHERE t.entry_id = e.id), '{}') AS "tags!: Vec<Uuid>"
           FROM entry e JOIN inbound_message m ON m.id = e.inbound_message_id WHERE e.id = $1"#,
        entry
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Validation("not_bank_entry"))?;
    let merchant = normalise_merchant(e.merchant.as_deref().unwrap_or_default());
    if merchant.is_empty() || (e.category_id.is_none() && e.tags.is_empty()) {
        return Err(AppError::Validation("rule_empty"));
    }
    sqlx::query!(
        "INSERT INTO bank_rule (owner_id, merchant_norm, category_id, tag_ids, origin)
         VALUES (pw_uid(), $1, $2, $3, 'learned')
         ON CONFLICT (owner_id, merchant_norm) DO UPDATE SET category_id = $2, tag_ids = $3, origin = 'learned'",
        merchant,
        e.category_id,
        &e.tags
    )
    .execute(tx)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bank_import::ONE_AT_A_TIME,
        testutil::{self, call, make_user},
    };
    use axum::http::Method;
    use serde_json::json;
    use sqlx::PgPool;
    use std::{
        collections::HashSet,
        sync::atomic::{AtomicUsize, Ordering},
    };

    const PASSWORD: &str = "abcd efgh ijkl mnop";

    struct Fake {
        mails: Vec<(u64, Vec<u8>)>,
        /// `auth` | `io`: every call fails that way.
        fail: Option<&'static str>,
        fetches: AtomicUsize,
        /// What the other-bank searches find.
        others: Vec<(&'static str, usize)>,
    }

    impl Fake {
        fn new(mails: Vec<(u64, Vec<u8>)>) -> Self {
            Fake {
                mails,
                fail: None,
                fetches: AtomicUsize::new(0),
                others: Vec::new(),
            }
        }

        fn error(&self) -> Option<MailError> {
            self.fail.map(|f| {
                if f == "auth" {
                    MailError::Auth
                } else {
                    MailError::Io
                }
            })
        }
    }

    impl Fetch for Fake {
        async fn fetch(
            &self,
            _: &str,
            _: &secrecy::SecretString,
            _: Date,
            _: &HashSet<u64>,
            _: &[String],
        ) -> Result<Vec<bank_import::RawMail>, MailError> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            if let Some(e) = self.error() {
                return Err(e);
            }
            Ok(self
                .mails
                .iter()
                .map(|(msgid, raw)| bank_import::RawMail {
                    msgid: *msgid,
                    internal_date: OffsetDateTime::now_utc(),
                    raw: raw.clone(),
                })
                .collect())
        }

        async fn sender_list(
            &self,
            _: &str,
            _: &secrecy::SecretString,
            _: &str,
            _: Date,
        ) -> Result<Vec<bank_import::SenderMail>, MailError> {
            Ok(vec![])
        }

        async fn sender_mails(
            &self,
            _: &str,
            _: &secrecy::SecretString,
            _: &str,
            _: Date,
            _: Option<&[u64]>,
        ) -> Result<Vec<bank_import::RawMail>, MailError> {
            Ok(vec![])
        }

        async fn one(
            &self,
            _: &str,
            _: &secrecy::SecretString,
            msgid: u64,
        ) -> Result<Option<Vec<u8>>, MailError> {
            if let Some(e) = self.error() {
                return Err(e);
            }
            Ok(self
                .mails
                .iter()
                .find(|(id, _)| *id == msgid)
                .map(|(_, raw)| raw.clone()))
        }

        async fn others(
            &self,
            _: &str,
            _: &secrecy::SecretString,
            _: Date,
        ) -> Result<Vec<(&'static str, usize)>, MailError> {
            self.error().map_or(Ok(self.others.clone()), Err)
        }

        async fn count(
            &self,
            _: &str,
            _: &secrecy::SecretString,
            _: Date,
        ) -> Result<usize, MailError> {
            self.error().map_or(Ok(self.mails.len()), Err)
        }
    }

    fn fixture(bank: &str, name: &str) -> Vec<u8> {
        std::fs::read(format!(
            "{}/../bank_mail/tests/fixtures/{bank}/{name}.fixture.txt",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    /// From a listed bank domain, but no template knows it: stored as unparsed.
    fn strange() -> Vec<u8> {
        // the sender is built at run time so no bank address sits in the source
        format!("From: avisos{}baccredomatic.com\r\nSubject: Algo nunca visto\r\nDate: Mon, 10 Nov 2025 00:29:00 +0000\r\nContent-Type: text/plain\r\n\r\nTexto raro sin formato conocido\r\n", '@').into_bytes()
    }

    struct Env {
        _turn: tokio::sync::MutexGuard<'static, ()>,
        st: AppState,
        app: axum::Router,
        a: Uuid,
        b: Uuid,
        ca: String,
        cb: String,
    }

    async fn setup(pool: PgPool) -> Env {
        let turn = ONE_AT_A_TIME.lock().await;
        let st = testutil::state(pool);
        let a = make_user(&st, "a@x.io", testutil::PW, false).await;
        let b = make_user(&st, "b@x.io", testutil::PW, false).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let ca = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let cb = testutil::login(app.clone(), "b@x.io", testutil::PW).await;
        Env {
            _turn: turn,
            st,
            app,
            a,
            b,
            ca,
            cb,
        }
    }

    impl Env {
        async fn req(
            &self,
            c: &str,
            m: Method,
            uri: &str,
            b: Option<Value>,
        ) -> (StatusCode, Value) {
            let (s, _, v) = call(self.app.clone(), m, uri, Some(c), b).await;
            (s, v)
        }

        async fn put_map(&self, c: &str, b: Value) -> (StatusCode, Value) {
            self.req(c, Method::PUT, "/api/bank-import/account-map", Some(b))
                .await
        }

        async fn put_rule(&self, c: &str, b: Value) -> (StatusCode, Value) {
            self.req(c, Method::PUT, "/api/bank-import/rules", Some(b))
                .await
        }

        async fn patch(&self, id: &str, b: Value) -> (StatusCode, Value) {
            self.req(
                &self.ca,
                Method::PATCH,
                &format!("/api/entries/{id}"),
                Some(b),
            )
            .await
        }

        async fn get(&self, uri: &str) -> Value {
            let (s, v) = self.req(&self.ca, Method::GET, uri, None).await;
            assert_eq!(s, StatusCode::OK, "{uri}");
            v
        }

        async fn post(&self, uri: &str, b: Option<Value>) -> (StatusCode, Value) {
            self.req(&self.ca, Method::POST, uri, b).await
        }

        async fn connect(&self) {
            let (s, _) = self
                .req(
                    &self.ca,
                    Method::PUT,
                    "/api/bank-import/source",
                    Some(json!({"address": "m@x.io", "password": PASSWORD})),
                )
                .await;
            assert_eq!(s, StatusCode::OK);
        }

        /// Source with a password, past its dry run, and active.
        async fn active(&self, fake: &Fake) {
            self.connect().await;
            // the fixture mails are old: book everything unless a test says otherwise
            self.req(
                &self.ca,
                Method::PUT,
                "/api/bank-import/source",
                Some(json!({"address": "m@x.io", "book_from": "2000-01-01"})),
            )
            .await;
            dry_run_with(&self.st, self.a, fake).await.unwrap();
            assert_eq!(
                self.post("/api/bank-import/activate", None).await.0,
                StatusCode::OK
            );
        }

        async fn account(&self, name: &str, currency: &str) -> Uuid {
            let mut tx = as_user(&self.st.pool, self.a).await.unwrap();
            let id = sqlx::query_scalar!(
                "INSERT INTO account (owner_id, name, currency) VALUES ($1, $2, $3) RETURNING id",
                self.a,
                name,
                currency
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            id
        }

        async fn entries(&self) -> Vec<(Uuid, String)> {
            let mut tx = as_user(&self.st.pool, self.a).await.unwrap();
            sqlx::query!("SELECT account_id, review_state FROM entry ORDER BY created_at")
                .fetch_all(&mut *tx)
                .await
                .unwrap()
                .into_iter()
                .map(|r| (r.account_id, r.review_state))
                .collect()
        }

        async fn tab(&self, tab: &str) -> Vec<Value> {
            self.get(&format!("/api/review/bank?tab={tab}"))
                .await
                .as_array()
                .unwrap()
                .clone()
        }
    }

    const MAP_BAC_CARD: fn(Option<Uuid>) -> Value = |a| json!({"bank": "BAC", "hint": "card", "digits": "1111", "currency": "CRC", "account_id": a});

    #[sqlx::test(migrations = "../../migrations")]
    async fn every_route_needs_a_cookie_session(pool: PgPool) {
        let e = setup(pool).await;
        let token = testutil::token(e.app.clone(), &e.ca, &["read", "entries:write"]).await;
        let id = Uuid::new_v4();
        let routes = [
            (Method::GET, "/api/bank-import/source".to_string()),
            (Method::PUT, "/api/bank-import/source".into()),
            (Method::DELETE, "/api/bank-import/source".into()),
            (Method::POST, "/api/bank-import/source/test".into()),
            (Method::GET, "/api/bank-import/banks".into()),
            (Method::GET, "/api/bank-import/hints".into()),
            (Method::PUT, "/api/bank-import/account-map".into()),
            (Method::POST, "/api/bank-import/dry-run".into()),
            (Method::POST, "/api/bank-import/run".into()),
            (Method::POST, "/api/bank-import/activate".into()),
            (Method::POST, "/api/bank-import/pause".into()),
            (Method::POST, "/api/bank-import/resume".into()),
            (Method::GET, "/api/bank-import/rules".into()),
            (Method::PUT, "/api/bank-import/rules".into()),
            (
                Method::GET,
                "/api/bank-import/rules/preview?pattern=x".into(),
            ),
            (Method::DELETE, format!("/api/bank-import/rules/{id}")),
            (Method::GET, "/api/bank-import/template-rules".into()),
            (
                Method::PUT,
                "/api/bank-import/template-rules/bac.otp".into(),
            ),
            (
                Method::DELETE,
                "/api/bank-import/template-rules/bac.otp".into(),
            ),
            (Method::PUT, format!("/api/bank-import/patterns/{id}/mute")),
            (Method::GET, "/api/review/bank?tab=pending".into()),
            (
                Method::POST,
                format!("/api/review/bank/{id}/assign-account"),
            ),
            (Method::POST, format!("/api/review/bank/{id}/create-entry")),
            (Method::POST, format!("/api/review/bank/{id}/dismiss")),
            (
                Method::GET,
                format!("/api/review/bank/{id}/link-candidates"),
            ),
            (Method::POST, format!("/api/review/bank/{id}/link")),
            (Method::POST, format!("/api/review/bank/{id}/unlink")),
            (Method::POST, "/api/review/bank/dismiss-ignored".into()),
            (Method::GET, format!("/api/review/bank/{id}/full-text")),
            (
                Method::GET,
                "/api/bank-import/senders/banco-ejemplo.test/mails".into(),
            ),
            (Method::POST, "/api/bank-import/patterns/anonymize".into()),
            (Method::POST, "/api/bank-import/patterns/generate".into()),
            (Method::POST, "/api/bank-import/patterns/validate".into()),
            (Method::GET, "/api/bank-import/patterns".into()),
            (Method::POST, "/api/bank-import/patterns".into()),
            (Method::PATCH, format!("/api/bank-import/patterns/{id}")),
            (Method::DELETE, format!("/api/bank-import/patterns/{id}")),
            (Method::GET, "/api/me/llm".into()),
            (Method::PUT, "/api/me/llm".into()),
            (Method::DELETE, "/api/me/llm".into()),
            (Method::POST, "/api/me/llm/test".into()),
        ];
        for (m, uri) in routes {
            let (s, _) = testutil::call_as(
                e.app.clone(),
                m.clone(),
                &uri,
                &testutil::Auth::Anon,
                Some(json!({})),
            )
            .await;
            assert_eq!(s, StatusCode::UNAUTHORIZED, "{m} {uri}");
            let (s, _) = testutil::call_as(
                e.app.clone(),
                m.clone(),
                &uri,
                &testutil::Auth::Bearer(token.clone()),
                Some(json!({})),
            )
            .await;
            assert!(
                matches!(s, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED),
                "{m} {uri} {s}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_password_is_write_only(pool: PgPool) {
        let e = setup(pool).await;
        assert_eq!(e.get("/api/bank-import/source").await["state"], "none");
        let (s, put) = e
            .req(
                &e.ca,
                Method::PUT,
                "/api/bank-import/source",
                Some(json!({"address": " m@x.io ", "password": PASSWORD})),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        let got = e.get("/api/bank-import/source").await;
        for body in [&put, &got] {
            assert_eq!(body["address"], "m@x.io");
            assert_eq!(body["state"], "setup");
            assert_eq!(body["app_password"]["set"], true);
            assert!(body["app_password"]["updated_at"].is_string());
            let text = body.to_string();
            assert!(!text.contains("abcd") && !text.contains("mnop"), "{text}");
        }
        // stored without the spaces, and only sealed
        let stored = secrets::get(&e.st, Some(e.a), "imap_password")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&stored[..], b"abcdefghijklmnop");
        // no password in the body keeps the stored one; bad input is refused with a code, never echoed
        let (s, _) = e
            .req(
                &e.ca,
                Method::PUT,
                "/api/bank-import/source",
                Some(json!({"address": "other@x.io"})),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            secrets::get(&e.st, Some(e.a), "imap_password")
                .await
                .unwrap()
                .is_some()
        );
        for bad in [
            json!({"address": "nope"}),
            json!({"address": "m@x.io", "password": "   "}),
            json!({"address": "m@x.io", "password": "x".repeat(300)}),
            json!({"address": "m@x.io", "extra": 1}),
        ] {
            let (s, b) = e
                .req(&e.ca, Method::PUT, "/api/bank-import/source", Some(bad))
                .await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
            assert!(!b.to_string().contains("xxxx"));
        }
        // another user sees nothing of it
        let other = e
            .req(&e.cb, Method::GET, "/api/bank-import/source", None)
            .await
            .1;
        assert_eq!(
            (
                other["state"].as_str(),
                other["app_password"]["set"].as_bool()
            ),
            (Some("none"), Some(false))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn test_connection_counts_or_gives_a_translated_code(pool: PgPool) {
        let e = setup(pool).await;
        let a = e.st.clone();
        let user = crate::session::AuthUser {
            id: e.a,
            email: "a@x.io".into(),
            is_admin: false,
            timezone: "America/Costa_Rica".into(),
            month_start_day: 1,
            session_id: None,
            scopes: vec![],
        };
        let ok = Fake::new(vec![(1, strange()), (2, strange())]);
        let body = |p: Option<&str>| TestIn {
            address: Some("m@x.io".into()),
            password: p.map(Into::into),
        };
        let r = probe(&a, &user, body(Some(PASSWORD)), &ok).await.unwrap();
        assert_eq!((r.ok, r.found, r.code), (true, Some(2), None));
        // nothing given and nothing stored
        assert_eq!(
            probe(
                &a,
                &user,
                TestIn {
                    address: None,
                    password: None
                },
                &ok
            )
            .await
            .unwrap_err(),
            AppError::Validation("address_missing")
        );
        assert_eq!(
            probe(&a, &user, body(None), &ok).await.unwrap_err(),
            AppError::Validation("password_missing")
        );
        // the stored password is used when none is given
        e.connect().await;
        let r = probe(
            &a,
            &user,
            TestIn {
                address: None,
                password: None,
            },
            &ok,
        )
        .await
        .unwrap();
        assert_eq!((r.ok, r.found), (true, Some(2)));
        let mut bad = Fake::new(vec![]);
        bad.fail = Some("auth");
        let r = probe(&a, &user, body(None), &bad).await.unwrap();
        assert_eq!(
            (r.ok, r.found, r.code.as_deref()),
            (false, None, Some("auth_failed"))
        );
        e.st.probes.lock().unwrap().clear();
        bad.fail = Some("io");
        let r = probe(&a, &user, body(None), &bad).await.unwrap();
        assert_eq!(r.code.as_deref(), Some("connect_failed"));
        // the route is throttled like the other probes (5 a minute); the 6th call here is refused
        e.st.probes.lock().unwrap().clear();
        let mut last = StatusCode::OK;
        for _ in 0..6 {
            last = e
                .post(
                    "/api/bank-import/source/test",
                    Some(json!({"address": "m@x.io", "password": "pw"})),
                )
                .await
                .0;
        }
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_source_goes_through_its_states(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        // nothing yet
        for uri in [
            "/api/bank-import/activate",
            "/api/bank-import/pause",
            "/api/bank-import/resume",
        ] {
            assert_eq!(e.post(uri, None).await.0, StatusCode::NOT_FOUND, "{uri}");
        }
        assert_eq!(
            dry_run_with(&e.st, e.a, &fake).await.unwrap_err(),
            AppError::NotFound
        );
        // a source without a password cannot be read
        e.req(
            &e.ca,
            Method::PUT,
            "/api/bank-import/source",
            Some(json!({"address": "m@x.io"})),
        )
        .await;
        assert_eq!(
            dry_run_with(&e.st, e.a, &fake).await.unwrap_err(),
            AppError::Conflict("no_password")
        );
        assert_eq!(
            e.post("/api/bank-import/activate", None).await.1["code"],
            "dry_run_first"
        );
        e.connect().await;
        // dry run: messages stored, no entries
        let report = dry_run_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!(
            (report.fetched, report.txn, report.entries_created),
            (1, 1, 0)
        );
        assert_eq!(e.get("/api/bank-import/source").await["state"], "dry_run");
        assert!(e.entries().await.is_empty());
        assert_eq!(
            e.get("/api/bank-import/source").await["counts"]["unmapped"],
            1
        );
        // run now works in a dry run too, and a second dry run refreshes
        assert_eq!(run_now_with(&e.st, e.a, &fake).await.unwrap().fetched, 0);
        // activate, then pause/resume
        let s = e.post("/api/bank-import/activate", None).await.1;
        assert_eq!(s["state"], "active");
        assert_eq!(
            dry_run_with(&e.st, e.a, &fake).await.unwrap_err(),
            AppError::Conflict("bad_state")
        );
        let s = e.post("/api/bank-import/pause", None).await.1;
        assert_eq!(
            (s["state"].as_str(), s["paused_from"].as_str()),
            (Some("paused"), Some("active"))
        );
        assert_eq!(
            run_now_with(&e.st, e.a, &fake).await.unwrap_err(),
            AppError::Conflict("not_running")
        );
        let before = fake.fetches.load(Ordering::SeqCst);
        // a manual pause stays paused, even through a new password and a job pass
        e.connect().await;
        let r = bank_import::run_with(
            &e.st,
            e.a,
            store_source(&e).await,
            OffsetDateTime::now_utc(),
            &fake,
        )
        .await
        .unwrap();
        assert_eq!(r, RunReport::default());
        assert_eq!(fake.fetches.load(Ordering::SeqCst), before);
        assert_eq!(
            e.post("/api/bank-import/resume", None).await.1["state"],
            "active"
        );
        assert_eq!(
            e.post("/api/bank-import/resume", None).await.1["state"],
            "active"
        );
        assert!(!run_now_with(&e.st, e.a, &fake).await.unwrap().skipped);
        // another user has no source to touch
        for uri in [
            "/api/bank-import/activate",
            "/api/bank-import/pause",
            "/api/bank-import/dry-run",
            "/api/bank-import/run",
        ] {
            assert_eq!(
                e.req(&e.cb, Method::POST, uri, None).await.0,
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
        assert_eq!(
            e.req(&e.cb, Method::DELETE, "/api/bank-import/source", None)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
    }

    async fn store_source(e: &Env) -> Uuid {
        sqlx::query_scalar!("SELECT id FROM mail_source WHERE owner_id = pw_uid()")
            .fetch_one(&mut *as_user(&e.st.pool, e.a).await.unwrap())
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn banks_and_hints_come_from_the_dry_run(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![
            (1, fixture("bac", "purchase-1")),
            (2, fixture("davibank", "purchase-1")),
            (3, strange()),
        ]);
        e.connect().await;
        assert_eq!(e.get("/api/bank-import/banks").await["banks"], json!([]));
        dry_run_with(&e.st, e.a, &fake).await.unwrap();
        let banks = e.get("/api/bank-import/banks").await;
        let names: Vec<_> = banks["banks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                (
                    b["bank"].as_str().unwrap(),
                    b["label"].as_str().unwrap(),
                    b["count"].as_i64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [("BAC", "BAC", 2), ("DAVIbank", "DAVIbank/Scotiabank CR", 1)]
        );
        assert_eq!(banks["unsupported"], json!([]));
        let hints = e.get("/api/bank-import/hints").await;
        let hints = hints.as_array().unwrap();
        assert!(
            hints.iter().any(|h| h["bank"] == "BAC"
                && h["hint"] == "card"
                && h["digits"] == "1111"
                && h["currency"] == "CRC"
                && h["account_id"].is_null()),
            "{hints:?}"
        );
        assert!(
            hints
                .iter()
                .all(|h| h["digits"].as_str().unwrap().len() <= 12)
        );
        // a mapped hint comes back with its account
        let acct = e.account("Tarjeta", "CRC").await;
        assert_eq!(
            e.req(
                &e.ca,
                Method::PUT,
                "/api/bank-import/account-map",
                Some(MAP_BAC_CARD(Some(acct)))
            )
            .await
            .0,
            StatusCode::OK
        );
        let hints = e.get("/api/bank-import/hints").await;
        let h = hints
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["digits"] == "1111")
            .unwrap()
            .clone();
        assert_eq!(h["account_id"], json!(acct));
        // another user has none of it
        assert_eq!(
            e.req(&e.cb, Method::GET, "/api/bank-import/hints", None)
                .await
                .1,
            json!([])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn new_card_banks_preview_map_review_and_import_once(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![
            (1, fixture("bncr", "purchase-crc")),
            (2, fixture("davivienda", "purchase-crc")),
            (3, fixture("davivienda", "purchase-usd")),
        ]);
        e.connect().await;
        assert_eq!(
            e.req(
                &e.ca,
                Method::PUT,
                "/api/bank-import/source",
                Some(json!({"address": "m@x.io", "book_from": "2000-01-01"})),
            )
            .await
            .0,
            StatusCode::OK
        );
        dry_run_with(&e.st, e.a, &fake).await.unwrap();
        let banks = e.get("/api/bank-import/banks").await;
        assert_eq!(
            banks["banks"],
            json!([
                {"bank": "Banco Nacional", "label": "Banco Nacional", "count": 1},
                {"bank": "Davivienda", "label": "Davivienda", "count": 2},
            ])
        );
        assert_eq!(banks["unsupported"], json!([]));

        let mut mapped = Vec::new();
        for (bank, digits) in [("Banco Nacional", "6024"), ("Davivienda", "7053")] {
            let account = e.account(bank, "CRC").await;
            let (status, body) = e.put_map(&e.ca, json!({
                "bank": bank, "hint": "card", "digits": digits, "currency": "CRC", "account_id": account
            })).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            mapped.push(account);
        }
        let preview = dry_run_out(&e.st, &user_a(&e), &fake).await.unwrap();
        assert_eq!(preview.would_create, 2);
        assert!(e.entries().await.is_empty());
        assert_eq!(
            e.post("/api/bank-import/activate", None).await.0,
            StatusCode::OK
        );
        let first = run_now_with(&e.st, e.a, &fake).await.unwrap();
        let second = run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!((first.entries_created, second.entries_created), (2, 0));
        let entries = e.entries().await;
        assert_eq!(entries.len(), 2);
        assert!(
            mapped
                .iter()
                .all(|id| entries.iter().any(|entry| entry.0 == *id))
        );
        let unmapped = e.tab("unmapped").await;
        assert_eq!(unmapped.len(), 1);
        assert_eq!(unmapped[0]["bank"], "Davivienda");
        assert_eq!(unmapped[0]["currency"], "USD");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_account_map_validates_and_is_owner_only(pool: PgPool) {
        let e = setup(pool).await;
        let crc = e.account("CRC", "CRC").await;
        let usd = e.account("USD", "USD").await;
        assert_eq!(
            e.put_map(&e.ca, MAP_BAC_CARD(Some(crc))).await.0,
            StatusCode::OK
        );
        // another currency than the hint's is allowed now: the movement waits for the user's amount
        assert_eq!(
            e.put_map(&e.ca, MAP_BAC_CARD(Some(usd))).await.0,
            StatusCode::OK
        );
        let eur = e.account("EUR", "EUR").await;
        let eur_map = |a: Option<Uuid>| {
            let mut m = MAP_BAC_CARD(a);
            m["currency"] = json!("EUR");
            m
        };
        assert_eq!(e.put_map(&e.ca, eur_map(Some(eur))).await.0, StatusCode::OK);
        // a stranger's account is not found
        assert_eq!(
            e.put_map(&e.cb, MAP_BAC_CARD(Some(crc))).await.0,
            StatusCode::NOT_FOUND
        );
        for bad in [
            json!({"bank": "Nope", "hint": "card", "digits": "1", "currency": "CRC", "account_id": null}),
            json!({"bank": "BAC", "hint": "pan", "digits": "1", "currency": "CRC", "account_id": null}),
            json!({"bank": "BAC", "hint": "card", "digits": "12ab", "currency": "CRC", "account_id": null}),
            json!({"bank": "BAC", "hint": "card", "digits": "1", "currency": "gbp", "account_id": null}),
            json!({"bank": "BAC", "hint": "card", "digits": "1", "currency": "POUND", "account_id": null}),
        ] {
            assert_eq!(e.put_map(&e.ca, bad).await.1["code"], "invalid_hint");
        }
        assert_eq!(e.put_map(&e.ca, MAP_BAC_CARD(None)).await.0, StatusCode::OK);
        assert_eq!(e.put_map(&e.ca, eur_map(None)).await.0, StatusCode::OK);
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM account_map"#)
            .fetch_one(&mut *as_user(&e.st.pool, e.a).await.unwrap())
            .await
            .unwrap();
        assert_eq!(n, 0);
    }

    fn gbp_map(a: Option<Uuid>) -> Value {
        json!({"bank": "Promerica", "hint": "card", "digits": "2222", "currency": "GBP", "account_id": a})
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_gbp_card_on_a_usd_account_waits_until_the_user_confirms_the_amount(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![
            (1, fixture("promerica", "purchase-5")),
            (2, fixture("promerica", "purchase-1")),
        ]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        // no USD twin yet: no suggestion
        let hints = e.get("/api/bank-import/hints").await;
        let hint = hints
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["currency"] == "GBP")
            .unwrap()
            .clone();
        assert_eq!(
            (
                hint["currency"].as_str(),
                hint["suggested_account_id"].is_null()
            ),
            (Some("GBP"), true)
        );
        let usd = e.account("Promerica 2222 USD", "USD").await;
        e.account("Colones", "CRC").await;
        let usd_map = json!({"bank": "Promerica", "hint": "card", "digits": "2222", "currency": "USD", "account_id": usd});
        assert_eq!(e.put_map(&e.ca, usd_map).await.0, StatusCode::OK);
        let hint = e.get("/api/bank-import/hints").await;
        let gbp = hint
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["currency"] == "GBP")
            .unwrap();
        assert_eq!(
            (
                gbp["suggested_account_id"].clone(),
                gbp["account_id"].is_null()
            ),
            (json!(usd), true)
        );
        // a CRC hint of the same card keeps its same-currency behaviour: no cross-currency suggestion
        let crc = hint
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["currency"] == "CRC")
            .unwrap();
        assert!(crc["suggested_account_id"].is_null());
        // GBP hint -> USD account is accepted; the movement does not book by itself
        assert_eq!(e.put_map(&e.ca, gbp_map(Some(usd))).await.0, StatusCode::OK);
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert!(e.entries().await.is_empty());
        let item = e
            .tab("unmapped")
            .await
            .into_iter()
            .find(|i| i["currency"] == "GBP")
            .unwrap();
        assert_eq!(item["wait_reason"], "currency_mismatch");
        assert_eq!(
            (item["currency"].as_str(), item["amount"].as_str()),
            (Some("GBP"), Some("76.4700"))
        );
        assert_eq!(
            item["target"],
            json!({"id": usd, "name": "Promerica 2222 USD", "currency": "USD"})
        );
        // the user types what the bank charged, in USD
        let id = item["id"].as_str().unwrap();
        let uri = format!("/api/review/bank/{id}/create-entry");
        let body = json!({"account_id": usd, "kind": "expense", "amount": "97.30"});
        assert_eq!(
            e.req(&e.cb, Method::POST, &uri, Some(body.clone())).await.0,
            StatusCode::NOT_FOUND
        );
        let (s, r) = e.post(&uri, Some(body.clone())).await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let entry = e
            .get(&format!("/api/entries?month=2024-05&account={usd}"))
            .await;
        let entry = &entry.as_array().unwrap()[0];
        assert_eq!(
            (
                entry["amount"].as_str(),
                entry["currency"].as_str(),
                entry["original_amount"].as_str(),
                entry["original_currency"].as_str()
            ),
            (Some("-97.3000"), Some("USD"), Some("76.4700"), Some("GBP"))
        );
        // a retry books nothing more, and the rerun does not rebook the mail either
        assert_eq!(e.post(&uri, Some(body)).await.1["code"], "already_booked");
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!(e.entries().await.len(), 1);
        assert!(
            e.tab("unmapped")
                .await
                .iter()
                .all(|i| i["currency"] != "GBP")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_unmapped_gbp_mail_is_assigned_from_review_then_confirmed(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("promerica", "purchase-5"))]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let item = e.tab("unmapped").await[0].clone();
        assert_eq!(
            (item["wait_reason"].as_str(), item["target"].is_null()),
            (Some("unmapped"), true)
        );
        // no rate yet: nothing to suggest
        assert_eq!(item["suggestions"], json!([]));
        // rates of the purchase day win over older and later ones (GBP and USD per CRC)
        let day = {
            let s = item["occurred"].as_str().unwrap();
            let n = |r: std::ops::Range<usize>| s[r].parse::<i32>().unwrap();
            crate::dates::ymd(2000 + n(6..8), n(3..5) as u32, n(0..2) as u32).unwrap()
        };
        for (d, base, rate) in [
            (day, "GBP", 660),
            (day, "USD", 510),
            (day - Duration::days(5), "GBP", 1000),
            (day + Duration::days(1), "GBP", 1),
        ] {
            sqlx::query("INSERT INTO fx_rate (day, base, quote, buy, sell, source) VALUES ($1, $2, 'CRC', $3, $3, 'bccr')")
                .bind(d)
                .bind(base)
                .bind(rate)
                .execute(&e.st.pool)
                .await
                .unwrap();
        }
        let item = e.tab("unmapped").await[0].clone();
        assert_eq!(
            item["suggestions"],
            json!([
                {"currency": "CRC", "amount": "50470.20", "day": crate::dates::fmt_dmy(day)},
                {"currency": "USD", "amount": "98.96", "day": crate::dates::fmt_dmy(day)}
            ])
        );
        let id = item["id"].as_str().unwrap();
        let usd = e.account("Promerica 2222 USD", "USD").await;
        let (s, r) = e
            .post(
                &format!("/api/review/bank/{id}/assign-account"),
                Some(json!({"account_id": usd})),
            )
            .await;
        assert_eq!(
            (s, r["entries_created"].as_i64()),
            (StatusCode::OK, Some(0))
        );
        let item = e.tab("unmapped").await[0].clone();
        assert_eq!(item["wait_reason"], "currency_mismatch");
        assert_eq!(item["target"]["id"], json!(usd));
        let (s, r) = e
            .post(
                &format!("/api/review/bank/{id}/create-entry"),
                Some(json!({"account_id": usd, "kind": "expense", "amount": "97.30"})),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        assert!(e.tab("unmapped").await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manual_mapping_is_refused_while_another_account_holds_the_key(pool: PgPool) {
        let e = setup(pool.clone()).await;
        let fake = Fake::new(vec![(7, fixture("bac", "purchase-1"))]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let id = e.tab("unmapped").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let holder = e.account("Holder", "CRC").await;
        let other = e.account("Other", "CRC").await;
        // the holder carries the key by last4 + bank (set directly: saving it through the API would book the mail)
        sqlx::query("UPDATE account SET type = 'card', last4 = '1111', bank = 'BAC' WHERE id = $1")
            .bind(holder)
            .execute(&pool)
            .await
            .unwrap();
        let refused = |r: (StatusCode, Value)| (r.0, r.1["code"].as_str().map(String::from));
        let want = (StatusCode::BAD_REQUEST, Some("last4_in_use".to_owned()));
        assert_eq!(
            refused(e.put_map(&e.ca, MAP_BAC_CARD(Some(other))).await),
            want
        );
        let uri = format!("/api/review/bank/{id}/assign-account");
        assert_eq!(
            refused(e.post(&uri, Some(json!({"account_id": other}))).await),
            want
        );
        // clearing stays allowed, and mapping to the holder itself too
        assert_eq!(e.put_map(&e.ca, MAP_BAC_CARD(None)).await.0, StatusCode::OK);
        assert_eq!(
            e.put_map(&e.ca, MAP_BAC_CARD(Some(holder))).await.0,
            StatusCode::OK
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_holder_check_follows_kind_archive_and_currency(pool: PgPool) {
        let e = setup(pool.clone()).await;
        let holder = e.account("Holder", "CRC").await;
        let other = e.account("Other", "CRC").await;
        let map = |hint: &str, currency: &str| json!({"bank": "BAC", "hint": hint, "digits": "2222", "currency": currency, "account_id": other});
        let hold = |kind: &'static str, archived: bool| {
            let pool = pool.clone();
            async move {
                sqlx::query("UPDATE account SET type = $2, last4 = '2222', bank = 'BAC', archived = $3 WHERE id = $1")
                    .bind(holder)
                    .bind(kind)
                    .bind(archived)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        // (a) a bank-type holder blocks the `account` hint, not the `card` one
        hold("bank", false).await;
        let (s, v) = e.put_map(&e.ca, map("account", "CRC")).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("last4_in_use"))
        );
        assert_eq!(e.put_map(&e.ca, map("card", "CRC")).await.0, StatusCode::OK);
        // (c) another currency is another key
        assert_eq!(
            e.put_map(&e.ca, map("account", "USD")).await.0,
            StatusCode::OK
        );
        // (b) an archived holder blocks nothing
        hold("bank", true).await;
        assert_eq!(
            e.put_map(&e.ca, map("account", "CRC")).await.0,
            StatusCode::OK
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn patch_and_manual_map_never_both_win_the_same_key(pool: PgPool) {
        let e = setup(pool.clone()).await;
        for i in 0..20 {
            let (a, c) = (
                e.account(&format!("A{i}"), "CRC").await,
                e.account(&format!("C{i}"), "CRC").await,
            );
            let d = format!("{:04}", 6000 + i);
            let map = json!({"bank": "BAC", "hint": "card", "digits": d, "currency": "CRC", "account_id": c});
            let uri = format!("/api/accounts/{a}");
            let patch = e.req(
                &e.ca,
                Method::PATCH,
                &uri,
                Some(json!({"type": "card", "last4": d, "bank": "BAC"})),
            );
            let (p, m) = tokio::join!(patch, e.put_map(&e.ca, map));
            assert!(
                (p.0 == StatusCode::OK) != (m.0 == StatusCode::OK),
                "round {i}: {p:?} {m:?}"
            );
            let holds: i64 = sqlx::query_scalar("SELECT count(*) FROM account WHERE last4 = $1")
                .bind(&d)
                .fetch_one(&pool)
                .await
                .unwrap();
            let target: Option<Uuid> =
                sqlx::query_scalar("SELECT account_id FROM account_map WHERE digits = $1")
                    .bind(&d)
                    .fetch_optional(&pool)
                    .await
                    .unwrap();
            assert_eq!(
                (holds, target),
                if p.0 == StatusCode::OK {
                    (1, Some(a))
                } else {
                    (0, Some(c))
                },
                "round {i}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn assign_account_releases_waiting(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(7, fixture("bac", "purchase-1"))]);
        e.active(&fake).await;
        let report = run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!((report.entries_created, report.waiting), (0, 1));
        assert!(e.entries().await.is_empty());
        let waiting = e.tab("unmapped").await;
        assert_eq!(waiting.len(), 1);
        assert_eq!(
            (
                waiting[0]["wait_reason"].as_str(),
                waiting[0]["digits"].as_str()
            ),
            (Some("unmapped"), Some("1111"))
        );
        let id = waiting[0]["id"].as_str().unwrap().to_owned();
        let acct = e.account("Tarjeta BAC", "CRC").await;
        let other = e.account("Otra", "CRC").await;
        // another user cannot assign it, and an account in another currency leaves it waiting for the amount
        let uri = format!("/api/review/bank/{id}/assign-account");
        assert_eq!(
            e.req(&e.cb, Method::POST, &uri, Some(json!({"account_id": acct})))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let usd = e.account("USD", "USD").await;
        let (s, r) = e.post(&uri, Some(json!({"account_id": usd}))).await;
        assert_eq!(
            (s, r["entries_created"].as_i64()),
            (StatusCode::OK, Some(0))
        );
        assert_eq!(
            e.tab("unmapped").await[0]["wait_reason"],
            "currency_mismatch"
        );
        // assigning books it, in that account, once
        let (s, r) = e.post(&uri, Some(json!({"account_id": acct}))).await;
        assert_eq!(
            (s, r["entries_created"].as_i64()),
            (StatusCode::OK, Some(1))
        );
        assert_eq!(e.entries().await, [(acct, "unreviewed".to_string())]);
        assert!(e.tab("unmapped").await.is_empty());
        // again, and a different account, and a run: still the one entry
        e.post(&uri, Some(json!({"account_id": acct}))).await;
        e.post(&uri, Some(json!({"account_id": other}))).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!(e.entries().await, [(acct, "unreviewed".to_string())]);
        let pending = e.tab("pending").await;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0]["entry"]["account_id"], json!(acct));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disconnect_deletes_the_secret_and_keeps_the_data(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![
            (1, fixture("bac", "purchase-1")),
            (2, fixture("bac", "otp-1")),
        ]);
        let acct = e.account("Tarjeta", "CRC").await;
        e.req(
            &e.ca,
            Method::PUT,
            "/api/bank-import/account-map",
            Some(MAP_BAC_CARD(Some(acct))),
        )
        .await;
        e.active(&fake).await;
        assert_eq!(
            run_now_with(&e.st, e.a, &fake)
                .await
                .unwrap()
                .entries_created,
            1
        );
        let (s, out) = e
            .req(&e.ca, Method::DELETE, "/api/bank-import/source", None)
            .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            (out["state"].as_str(), out["app_password"]["set"].as_bool()),
            (Some("disconnected"), Some(false))
        );
        assert!(
            secrets::get(&e.st, Some(e.a), "imap_password")
                .await
                .unwrap()
                .is_none()
        );
        // entries, messages and the map stay
        assert_eq!(e.entries().await.len(), 1);
        let kept = sqlx::query!(r#"SELECT (SELECT count(*) FROM inbound_message) AS "m!", (SELECT count(*) FROM account_map) AS "a!""#)
            .fetch_one(&mut *as_user(&e.st.pool, e.a).await.unwrap())
            .await
            .unwrap();
        assert_eq!((kept.m, kept.a), (2, 1));
        assert_eq!(out["counts"]["imported"], 1);
        // nothing reads the mailbox any more, and a source cannot be run or activated
        let before = fake.fetches.load(Ordering::SeqCst);
        let r = bank_import::run_with(
            &e.st,
            e.a,
            store_source(&e).await,
            OffsetDateTime::now_utc(),
            &fake,
        )
        .await
        .unwrap();
        assert_eq!(r, RunReport::default());
        assert_eq!(fake.fetches.load(Ordering::SeqCst), before);
        assert_eq!(
            run_now_with(&e.st, e.a, &fake).await.unwrap_err(),
            AppError::Conflict("not_running")
        );
        assert_eq!(
            e.post("/api/bank-import/activate", None).await.1["code"],
            "dry_run_first"
        );
        // connecting again starts over at setup
        e.connect().await;
        assert_eq!(e.get("/api/bank-import/source").await["state"], "setup");
    }

    /// A merchant rule of `user` (as SQL, the way an old link could exist) linked to `rule`.
    async fn foreign_link(st: &AppState, user: Uuid, rule: &str) {
        let mut tx = as_user(&st.pool, user).await.unwrap();
        let b = sqlx::query_scalar!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, origin) VALUES (pw_uid(), 'fibranet', 'manual') RETURNING id"
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = $2 WHERE id = $1",
            rule.parse::<Uuid>().unwrap(),
            b
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_merchant_rule_saves_its_links_all_or_nothing(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let req = |c: String, m: Method, uri: &'static str, b: Option<Value>| {
            let app = app.clone();
            async move {
                let (s, _, v) = call(app, m, uri, Some(&c), b).await;
                (s, v)
            }
        };
        let o = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let ed = testutil::login(app.clone(), "editor@x.io", testutil::PW).await;
        let sx = testutil::login(app.clone(), "stranger@x.io", testutil::PW).await;
        let mut ids = vec![];
        for (d, amount) in [("Internet", "27415"), ("Celular", "12084.29")] {
            let (s, r) = req(
                o.clone(),
                Method::POST,
                "/api/rules",
                Some(json!({
                    "account_id": fx.acc, "kind": "expense", "amount": amount, "description": d,
                    "freq": "monthly", "anchor": "2026-11-01"
                })),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{r}");
            ids.push(r["id"].as_str().unwrap().to_owned());
        }
        let (internet, celular) = (ids[0].clone(), ids[1].clone());
        let save = |c: String, links: Value| {
            req(
                c,
                Method::PUT,
                "/api/bank-import/rules",
                Some(json!({
                    "merchant": "FIBRANET  Telecom", "category_id": fx.own_cat, "links": links
                })),
            )
        };
        let charges = |c: String| async {
            let (_, v) = req(c, Method::GET, "/api/bank-import/rules", None).await;
            v[0]["charges"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| {
                    (
                        c["description"].as_str().unwrap().to_owned(),
                        c["amount_tolerance"].clone(),
                        c["match_days"].clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let (s, r) = save(
            o.clone(),
            json!([
                {"rule_id": internet, "amount_tolerance": "2000", "match_days": 7},
                {"rule_id": celular, "match_days": 3}
            ]),
        )
        .await;
        assert_eq!(
            (s, r["charges"].as_array().map(Vec::len)),
            (StatusCode::OK, Some(2)),
            "{r}"
        );
        let both = vec![
            ("Celular".to_owned(), Value::Null, json!(3)),
            ("Internet".to_owned(), json!("2000.00"), json!(7)),
        ];
        assert_eq!(charges(o.clone()).await, both);

        // one bad item (an unknown rule, days out of range) changes nothing, not even the category
        for (bad, code) in [
            (
                json!({"rule_id": Uuid::new_v4(), "match_days": 3}),
                StatusCode::NOT_FOUND,
            ),
            (
                json!({"rule_id": celular, "match_days": 20}),
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let (s, _) = req(
                o.clone(),
                Method::PUT,
                "/api/bank-import/rules",
                Some(json!({
                    "merchant": "fibranet telecom", "tag_ids": [fx.tag],
                    "links": [{"rule_id": internet, "amount_tolerance": "1", "match_days": 0}, bad]
                })),
            )
            .await;
            assert_eq!(s, code);
            assert_eq!(charges(o.clone()).await, both);
        }
        // without `links` the links stay; with a shorter list the others are unlinked
        let (s, _) = req(
            o.clone(),
            Method::PUT,
            "/api/bank-import/rules",
            Some(json!({"merchant": "fibranet telecom", "category_id": fx.own_cat})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(charges(o.clone()).await, both);
        assert_eq!(
            save(o.clone(), json!([{"rule_id": internet, "match_days": 5}]))
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            charges(o.clone()).await,
            [("Internet".to_owned(), Value::Null, json!(5))]
        );

        // only the account owner links: an editor 403, a stranger 404 (and neither gets a merchant rule)
        let own_cat = |user: Uuid| {
            let st = st.clone();
            async move {
                let mut tx = as_user(&st.pool, user).await.unwrap();
                let c = sqlx::query_scalar!("INSERT INTO category (owner_id, name, kind) VALUES (pw_uid(), 'x', 'expense') RETURNING id")
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                c
            }
        };
        for (c, user, code) in [
            (ed.clone(), fx.editor, StatusCode::FORBIDDEN),
            (sx.clone(), fx.stranger, StatusCode::NOT_FOUND),
        ] {
            let cat = own_cat(user).await;
            let (s, _) = req(c.clone(), Method::PUT, "/api/bank-import/rules", Some(json!({
                "merchant": "fibranet", "category_id": cat, "links": [{"rule_id": celular, "match_days": 3}]
            })))
            .await;
            assert_eq!(s, code);
            assert_eq!(
                req(c, Method::GET, "/api/bank-import/rules", None).await.1,
                json!([])
            );
        }
        // a link someone else left on the owner's charge does not lock the owner out
        foreign_link(&st, fx.editor, &celular).await;
        let (s, r) = save(
            o.clone(),
            json!([{"rule_id": internet, "match_days": 5}, {"rule_id": celular, "match_days": 3}]),
        )
        .await;
        assert_eq!(
            (s, r["charges"].as_array().map(Vec::len)),
            (StatusCode::OK, Some(2)),
            "{r}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn patching_bank_merchant_links_a_recurring_rule(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let req = |c: &String, m: Method, uri: String, b: Option<Value>| {
            let (app, c) = (app.clone(), c.clone());
            async move {
                let (s, _, v) = call(app, m, &uri, Some(&c), b).await;
                (s, v)
            }
        };
        let o = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let ed = testutil::login(app.clone(), "editor@x.io", testutil::PW).await;
        let vw = testutil::login(app.clone(), "viewer@x.io", testutil::PW).await;
        let sx = testutil::login(app.clone(), "stranger@x.io", testutil::PW).await;
        let mk = |body: Value| {
            let o = o.clone();
            let req = &req;
            async move {
                let (s, r) = req(&o, Method::POST, "/api/rules".into(), Some(body)).await;
                assert_eq!(s, StatusCode::CREATED, "{r}");
                r["id"].as_str().unwrap().to_owned()
            }
        };
        let rule = mk(json!({
            "account_id": fx.acc, "kind": "expense", "amount": "27415", "description": "Internet",
            "category_id": fx.own_cat, "freq": "monthly", "anchor": "2026-11-01"
        }))
        .await;
        let other = mk(json!({
            "account_id": fx.acc, "kind": "expense", "amount": "5000", "description": "Celular",
            "freq": "monthly", "anchor": "2026-11-01"
        }))
        .await;
        let patch = |c: &String, id: &str, b: Value| {
            req(c, Method::PATCH, format!("/api/rules/{id}"), Some(b))
        };
        let state = |id: &str| {
            let st = st.clone();
            let id: Uuid = id.parse().unwrap();
            async move {
                let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
                sqlx::query!(
                    r#"SELECT r.done_through, b.merchant_norm AS "m?", b.origin AS "origin?", b.category_id AS "cat?", b.hits AS "hits?"
                       FROM recurrence_rule r LEFT JOIN bank_rule b ON b.id = r.bank_rule_id WHERE r.id = $1"#,
                    id
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap()
            }
        };
        let before = state(&rule).await.done_through;

        // links, creating the merchant rule with the recurring rule's category; the importer's lookup finds it
        let (s, r) = patch(&o, &rule, json!({"bank_merchant": "  FIBRANET   Telecom "})).await;
        assert_eq!(
            (s, r["bank_merchant"].as_str()),
            (StatusCode::OK, Some("fibranet telecom")),
            "{r}"
        );
        let a = state(&rule).await;
        assert_eq!(
            (a.m.as_deref(), a.origin.as_deref(), a.cat, a.done_through),
            (
                Some("fibranet telecom"),
                Some("manual"),
                Some(fx.own_cat),
                before
            )
        );
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let crate::bank_import::store::Linked::Rules(found) =
            crate::bank_import::store::recurring_rules(
                &mut tx,
                &[],
                fx.acc,
                "expense",
                "Fibranet  telecom",
            )
            .await
            .unwrap()
        else {
            panic!("ambiguous")
        };
        assert_eq!(
            found.iter().map(|r| r.id.to_string()).collect::<Vec<_>>(),
            std::slice::from_ref(&rule)
        );
        drop(tx);

        // idempotent; a second rule on the same merchant reuses the merchant rule untouched (no category taken)
        assert_eq!(
            patch(&o, &rule, json!({"bank_merchant": "fibranet telecom"}))
                .await
                .0,
            StatusCode::OK
        );
        let (s, r2) = patch(&o, &other, json!({"bank_merchant": "fibranet telecom"})).await;
        assert_eq!(
            (s, &r2["bank_rule_id"]),
            (StatusCode::OK, &r["bank_rule_id"])
        );
        assert_eq!(state(&other).await.cat, Some(fx.own_cat));
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM bank_rule"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, 1);
        drop(tx);

        // an existing merchant rule with its own category, tags and hits is reused exactly as it is
        let cat2 = {
            let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
            let c = sqlx::query_scalar!("INSERT INTO category (owner_id, name, kind) VALUES (pw_uid(), 'Otra', 'expense') RETURNING id")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            sqlx::query!(
                "INSERT INTO bank_rule (owner_id, merchant_norm, origin, category_id, tag_ids, hits)
                 VALUES (pw_uid(), 'mercado ejemplo', 'learned', $1, $2, 3)",
                c,
                &[fx.tag]
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            c
        };
        let (s, _) = patch(&o, &other, json!({"bank_merchant": "Mercado  Ejemplo"})).await;
        assert_eq!(s, StatusCode::OK);
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let b = sqlx::query!("SELECT category_id, tag_ids, origin, hits FROM bank_rule WHERE merchant_norm = 'mercado ejemplo'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        drop(tx);
        assert_eq!(
            (b.category_id, b.tag_ids, b.origin.as_str(), b.hits),
            (Some(cat2), vec![fx.tag], "learned", 3)
        );
        assert_eq!(state(&other).await.m.as_deref(), Some("mercado ejemplo"));
        patch(&o, &other, json!({"bank_merchant": "fibranet telecom"})).await;

        // re-link to another merchant overwrites; the old merchant rule stays
        let (s, r3) = patch(&o, &rule, json!({"bank_merchant": "mercado ejemplo norte"})).await;
        assert_eq!(
            (s, r3["bank_merchant"].as_str()),
            (StatusCode::OK, Some("mercado ejemplo norte"))
        );
        // null unlinks and keeps the merchant rule; absent changes nothing
        let (s, r4) = patch(&o, &rule, json!({"bank_merchant": null})).await;
        assert_eq!(
            (s, &r4["bank_rule_id"], &r4["bank_merchant"]),
            (StatusCode::OK, &Value::Null, &Value::Null)
        );
        patch(&o, &other, json!({"description": "Movil"})).await;
        assert_eq!(state(&other).await.m.as_deref(), Some("fibranet telecom"));
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let n = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM bank_rule"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(n, 3);
        drop(tx);

        // owner only: editor 403, viewer 403, stranger 404; nothing changes
        for (c, code) in [
            (&ed, StatusCode::FORBIDDEN),
            (&vw, StatusCode::FORBIDDEN),
            (&sx, StatusCode::NOT_FOUND),
        ] {
            let (s, _) = patch(c, &other, json!({"bank_merchant": "hacked"})).await;
            assert_eq!(s, code);
        }
        assert_eq!(state(&other).await.m.as_deref(), Some("fibranet telecom"));

        // invalid merchants and a transfer refuse the whole patch
        for bad in ["   ", "a\u{0}b", &"x".repeat(201)] {
            let (s, v) = patch(
                &o,
                &other,
                json!({"description": "changed", "bank_merchant": bad}),
            )
            .await;
            assert_eq!(
                (s, v["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_merchant"))
            );
        }
        let acc2 = {
            let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
            let id = sqlx::query_scalar!("INSERT INTO account (owner_id, name, currency) VALUES (pw_uid(), 'Ahorro', 'CRC') RETURNING id")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            id
        };
        let transfer = mk(json!({
            "account_id": fx.acc, "to_account_id": acc2, "kind": "transfer", "amount": "100",
            "freq": "monthly", "anchor": "2026-11-01"
        }))
        .await;
        let (s, v) = patch(
            &o,
            &transfer,
            json!({"description": "changed", "bank_merchant": "x"}),
        )
        .await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_transfer_rule"))
        );
        let (_, l) = req(&o, Method::GET, "/api/rules".into(), None).await;
        assert!(
            l.as_array()
                .unwrap()
                .iter()
                .all(|r| r["description"] != "changed"),
            "{l}"
        );

        // an archived category is not copied (a rule on an owned account never has a foreign one: categories are mapped to the owner's) onto a new merchant rule
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "UPDATE category SET archived = true WHERE id = $1",
            fx.own_cat
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        patch(&o, &rule, json!({"bank_merchant": "almacen ejemplo"})).await;
        assert_eq!(state(&rule).await.cat, None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rules_are_listed_replaced_and_owner_only(pool: PgPool) {
        let e = setup(pool).await;
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        let cat2 = sqlx::query_scalar!("INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Super2', 'expense') RETURNING id", e.a)
            .fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let (s, r) = e
            .put_rule(
                &e.ca,
                json!({"merchant": "  SUPER   Ejemplo ", "category_id": cat2}),
            )
            .await;
        assert_eq!(
            (s, r["merchant"].as_str(), r["origin"].as_str()),
            (StatusCode::OK, Some("super ejemplo"), Some("manual"))
        );
        // same merchant again replaces, not duplicates
        let (_, r2) = e
            .put_rule(
                &e.ca,
                json!({"merchant": "super ejemplo", "category_id": cat2}),
            )
            .await;
        assert_eq!(r["id"], r2["id"]);
        assert_eq!(
            e.get("/api/bank-import/rules")
                .await
                .as_array()
                .unwrap()
                .len(),
            1
        );
        for bad in [
            json!({"merchant": "  ", "category_id": cat2}),
            json!({"merchant": "x"}),
            json!({"merchant": "x", "category_id": Uuid::new_v4()}),
            json!({"merchant": "x", "tag_ids": [Uuid::new_v4()]}),
        ] {
            assert_eq!(e.put_rule(&e.ca, bad).await.0, StatusCode::BAD_REQUEST);
        }
        // another user: cannot use my category, sees no rules, cannot delete mine
        assert_eq!(
            e.put_rule(&e.cb, json!({"merchant": "x", "category_id": cat2}))
                .await
                .1["code"],
            "invalid_category"
        );
        assert_eq!(
            e.req(&e.cb, Method::GET, "/api/bank-import/rules", None)
                .await
                .1,
            json!([])
        );
        let uri = format!("/api/bank-import/rules/{}", r["id"].as_str().unwrap());
        assert_eq!(
            e.req(&e.cb, Method::DELETE, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            e.req(&e.ca, Method::DELETE, &uri, None).await.0,
            StatusCode::OK
        );
        assert_eq!(
            e.req(&e.ca, Method::DELETE, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
    }

    async fn category(e: &Env, user: Uuid, name: &str, kind: &str) -> Uuid {
        let mut tx = as_user(&e.st.pool, user).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, $2, $3) RETURNING id",
            user,
            name,
            kind
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn put_template(e: &Env, c: &str, id: &str, b: Value) -> (StatusCode, Value) {
        e.req(
            c,
            Method::PUT,
            &format!("/api/bank-import/template-rules/{id}"),
            Some(b),
        )
        .await
    }

    async fn entry_categories(e: &Env) -> Vec<(Option<Uuid>, String)> {
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        sqlx::query!("SELECT category_id, review_state FROM entry ORDER BY created_at")
            .fetch_all(&mut *tx)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.category_id, r.review_state))
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn builtin_rules_list_validate_refuse_fixed_and_stay_per_user(pool: PgPool) {
        let e = setup(pool).await;
        let list = e.get("/api/bank-import/template-rules").await;
        assert_eq!(
            list.as_array().unwrap().len(),
            bank_mail::rules::CATALOGUE.len()
        );
        let exp = category(&e, e.a, "Super", "expense").await;
        let inc = category(&e, e.a, "Sueldo", "income").await;
        // a removed template id is unknown, not fixed
        let (s, _) = put_template(
            &e,
            &e.ca,
            "bac.sinpe.in",
            json!({"default_category_id": exp}),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        // a refund books as income, so an [expense, refund] rule takes either kind
        let (s, _) = put_template(
            &e,
            &e.ca,
            "bac.purchase",
            json!({"default_category_id": inc}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        // category rule: set, read back, wrong-kind category refused, review toggle refused
        let (s, v) = put_template(
            &e,
            &e.ca,
            "bac.purchase",
            json!({"default_category_id": exp}),
        )
        .await;
        assert_eq!(
            (s, v["default_category_id"].clone()),
            (StatusCode::OK, json!(exp))
        );
        for (id, body, code) in [
            (
                "bac.purchase",
                json!({"default_category_id": Uuid::new_v4()}),
                "invalid_category",
            ),
            (
                "bac.purchase",
                json!({"ignore_to_review": true}),
                "not_overridable",
            ),
            (
                "bac.otp",
                json!({"default_category_id": exp}),
                "not_overridable",
            ),
            // Fija: the server refuses whatever the body says
            (
                "bac.sinpe.rejected",
                json!({"ignore_to_review": true}),
                "rule_fixed",
            ),
            ("davibank.mirror", json!({}), "rule_fixed"),
        ] {
            let (s, v) = put_template(&e, &e.ca, id, body).await;
            assert!(
                s == StatusCode::BAD_REQUEST || s == StatusCode::FORBIDDEN,
                "{id} {s} {v}"
            );
            assert_eq!(v["code"], code, "{id}");
        }
        assert_eq!(
            put_template(&e, &e.ca, "nope.x", json!({})).await.0,
            StatusCode::NOT_FOUND
        );
        // b: sees plain defaults, cannot use a's category, and a's override does not leak
        let (s, v) = put_template(
            &e,
            &e.cb,
            "bac.purchase",
            json!({"default_category_id": exp}),
        )
        .await;
        assert_eq!(
            (s, v["code"].clone()),
            (StatusCode::BAD_REQUEST, json!("invalid_category"))
        );
        let lb = e
            .req(&e.cb, Method::GET, "/api/bank-import/template-rules", None)
            .await
            .1;
        assert!(
            lb.as_array()
                .unwrap()
                .iter()
                .all(|r| r["default_category_id"].is_null() && r["ignore_to_review"] == false)
        );
        // an empty body restores, as does DELETE (idempotent)
        let (_, v) = put_template(&e, &e.ca, "bac.purchase", json!({})).await;
        assert!(v["default_category_id"].is_null());
        put_template(
            &e,
            &e.ca,
            "bac.purchase",
            json!({"default_category_id": exp}),
        )
        .await;
        let uri = "/api/bank-import/template-rules/bac.purchase";
        for _ in 0..2 {
            assert_eq!(
                e.req(&e.ca, Method::DELETE, uri, None).await.0,
                StatusCode::OK
            );
        }
        assert!(e.get("/api/bank-import/template-rules").await[0]["default_category_id"].is_null());
        assert_eq!(
            e.req(
                &e.ca,
                Method::DELETE,
                "/api/bank-import/template-rules/nope",
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn default_category_applies_after_a_learned_rule_and_is_per_user(pool: PgPool) {
        let e = setup(pool).await;
        let acct = e.account("Tarjeta", "CRC").await;
        e.put_map(&e.ca, MAP_BAC_CARD(Some(acct))).await;
        e.put_map(
            &e.ca,
            json!({"bank": "BAC", "hint": "card", "digits": "6666", "currency": "CRC", "account_id": acct}),
        )
        .await;
        let default = category(&e, e.a, "Default", "expense").await;
        let learned = category(&e, e.a, "Learned", "expense").await;
        put_template(
            &e,
            &e.ca,
            "bac.purchase",
            json!({"default_category_id": default}),
        )
        .await;
        // b has its own, which must not touch a's mails
        let bcat = category(&e, e.b, "B", "expense").await;
        put_template(
            &e,
            &e.cb,
            "bac.purchase",
            json!({"default_category_id": bcat}),
        )
        .await;
        // a learned rule for one merchant beats the default; the other merchant gets the default
        e.put_rule(
            &e.ca,
            json!({"merchant": "comercio prueba 1", "category_id": learned}),
        )
        .await;
        let fake = Fake::new(vec![
            (1, fixture("bac", "purchase-1")),
            (3, fixture("bac", "purchase-3")),
        ]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let mut got: Vec<_> = entry_categories(&e)
            .await
            .into_iter()
            .map(|c| c.0)
            .collect();
        got.sort();
        let mut want = vec![Some(learned), Some(default)];
        want.sort();
        assert_eq!(got, want, "two entries, rerun adds none");
        // dropping the learned rule falls back to the default
        let rules = e.get("/api/bank-import/rules").await;
        let uri = format!(
            "/api/bank-import/rules/{}",
            rules[0]["id"].as_str().unwrap()
        );
        e.req(&e.ca, Method::DELETE, &uri, None).await;
        assert_eq!(
            store::template_category(
                &mut as_user(&e.st.pool, e.a).await.unwrap(),
                "bac.purchase",
                "expense"
            )
            .await
            .unwrap(),
            Some(default)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn ignore_to_review_lands_in_sin_entender_and_never_books(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "otp-1"))]);
        e.active(&fake).await;
        // default: Ignorados
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!(
            (e.tab("ignored").await.len(), e.tab("unparsed").await.len()),
            (1, 0)
        );
        let (s, v) = put_template(&e, &e.ca, "bac.otp", json!({"ignore_to_review": true})).await;
        assert_eq!(
            (s, v["ignore_to_review"].clone()),
            (StatusCode::OK, json!(true))
        );
        let fake2 = Fake::new(vec![
            (1, fixture("bac", "otp-1")),
            (2, fixture("bac", "otp-2")),
        ]);
        run_now_with(&e.st, e.a, &fake2).await.unwrap();
        // the new mail goes to Review; the stored one is not rewritten; nothing is created; a rerun adds nothing
        run_now_with(&e.st, e.a, &fake2).await.unwrap();
        assert_eq!(
            (e.tab("ignored").await.len(), e.tab("unparsed").await.len()),
            (1, 1)
        );
        assert_eq!(e.tab("unparsed").await[0]["outcome"], "unparsed");
        assert!(e.entries().await.is_empty());
        // another user's mails are unaffected by a's setting
        assert_eq!(
            e.req(&e.cb, Method::GET, "/api/bank-import/template-rules", None)
                .await
                .1[7]["ignore_to_review"],
            false
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stale_override_row_ignored(pool: PgPool) {
        let e = setup(pool).await;
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        sqlx::query!("INSERT INTO bank_template_override (owner_id, template_id, ignore_to_review) VALUES (pw_uid(), 'bac.sinpe.out', true)")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let list = e.get("/api/bank-import/template-rules").await;
        assert!(
            list.as_array()
                .unwrap()
                .iter()
                .all(|r| r["id"] != "bac.sinpe.out")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn removed_template_inbound_row_lists(pool: PgPool) {
        let e = setup(pool).await;
        e.active(&Fake::new(vec![])).await;
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        sqlx::query!("INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, bank, template, outcome, excerpt)
                     SELECT pw_uid(), id, 1, now(), 'BAC', 'bac.sinpe.out', 'unparsed', 'x' FROM mail_source WHERE owner_id = pw_uid()")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let un = e.tab("unparsed").await;
        assert_eq!(un.len(), 1);
        assert_eq!(un[0]["template"], "bac.sinpe.out");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_tabs_show_each_kind_and_reject_unknown_ones(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![
            (1, fixture("bac", "purchase-1")),
            (2, fixture("bac", "otp-1")),
            (3, strange()),
        ]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let ignored = e.tab("ignored").await;
        assert_eq!(ignored.len(), 1);
        assert!(ignored[0]["reason"].is_string() && ignored[0]["excerpt"].is_string());
        let unparsed = e.tab("unparsed").await;
        assert_eq!(unparsed.len(), 1);
        assert_eq!(unparsed[0]["outcome"], "unparsed");
        assert_eq!(e.tab("unmapped").await.len(), 1);
        assert!(e.tab("pending").await.is_empty());
        // a flagged movement shows under "ambiguous" with the mails it belongs to
        let msgs: Vec<(Uuid, i64)> =
            sqlx::query!("SELECT id, x_gm_msgid FROM inbound_message WHERE outcome = 'txn'")
                .fetch_all(&mut *as_user(&e.st.pool, e.a).await.unwrap())
                .await
                .unwrap()
                .into_iter()
                .map(|r| (r.id, r.x_gm_msgid))
                .collect();
        let ignored_msgid =
            sqlx::query_scalar!("SELECT x_gm_msgid FROM inbound_message WHERE outcome = 'ignored'")
                .fetch_one(&mut *as_user(&e.st.pool, e.a).await.unwrap())
                .await
                .unwrap();
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        sqlx::query!("UPDATE inbound_message SET flag = 'posible_duplicado', related = ARRAY[$2::bigint] WHERE id = $1", msgs[0].0, ignored_msgid)
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let amb = e.tab("ambiguous").await;
        assert_eq!(
            (
                amb.len(),
                amb[0]["flag"].as_str(),
                amb[0]["related"].as_array().map(Vec::len)
            ),
            (1, Some("posible_duplicado"), Some(1))
        );
        assert!(
            e.tab("unmapped").await.is_empty(),
            "a flagged mail moves to ambiguous"
        );
        for bad in ["", "?tab=nope", "?tab=PENDING"] {
            assert_eq!(
                e.req(&e.ca, Method::GET, &format!("/api/review/bank{bad}"), None)
                    .await
                    .0,
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }
        // another user sees none of it
        let (s, v) = e
            .req(&e.cb, Method::GET, "/api/review/bank?tab=ignored", None)
            .await;
        assert_eq!((s, v), (StatusCode::OK, json!([])));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_manual_entry_books_the_mail_once(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, strange()), (2, fixture("bac", "otp-1"))]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let id = e.tab("unparsed").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let ignored = e.tab("ignored").await[0]["id"].as_str().unwrap().to_owned();
        let acct = e.account("Efectivo", "CRC").await;
        let uri = format!("/api/review/bank/{id}/create-entry");
        let body = json!({"account_id": acct, "kind": "expense", "amount": "1500.50", "description": "Pulpería"});
        // not mine -> 404, whatever the body (even one that does not parse)
        assert_eq!(
            e.req(&e.cb, Method::POST, &uri, Some(body.clone())).await.0,
            StatusCode::NOT_FOUND
        );
        for junk in [json!({}), json!({"kind": 7}), json!([])] {
            assert_eq!(
                e.req(&e.cb, Method::POST, &uri, Some(junk)).await.0,
                StatusCode::NOT_FOUND
            );
        }
        for (bad, code) in [
            (
                json!({"account_id": acct, "kind": "transfer", "amount": "1"}),
                "invalid_kind",
            ),
            (
                json!({"account_id": acct, "kind": "expense", "amount": "-1"}),
                "invalid_amount",
            ),
            (
                json!({"account_id": acct, "kind": "expense", "amount": "1", "category_id": Uuid::new_v4()}),
                "invalid_category",
            ),
        ] {
            assert_eq!(e.post(&uri, Some(bad)).await.1["code"], code);
        }
        assert_eq!(
            e.post(
                &uri,
                Some(json!({"account_id": Uuid::new_v4(), "kind": "expense", "amount": "1"}))
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        let (s, r) = e.post(&uri, Some(body.clone())).await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let entries =
            sqlx::query!("SELECT amount, description, review_state, inbound_message_id FROM entry")
                .fetch_all(&mut *as_user(&e.st.pool, e.a).await.unwrap())
                .await
                .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (
                entries[0].amount.to_string().as_str(),
                entries[0].description.as_str(),
                entries[0].review_state.as_str()
            ),
            ("-1500.5000", "Pulpería", "none")
        );
        assert!(entries[0].inbound_message_id.is_some());
        assert!(e.tab("unparsed").await.is_empty());
        assert_eq!(e.post(&uri, Some(body)).await.1["code"], "already_booked");
        assert_eq!(e.entries().await.len(), 1);
        // an ignored mail can be turned into an income the same way (the escape hatch)
        let (s, _) = e
            .post(
                &format!("/api/review/bank/{ignored}/create-entry"),
                Some(json!({"account_id": acct, "kind": "income", "amount": "10"})),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED);
        assert!(e.tab("ignored").await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn activate_defaults_book_from_and_put_overrides_it(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        let put =
            |d: &str| Some(json!({"address": "m@x.io", "password": PASSWORD, "book_from": d}));
        e.connect().await;
        dry_run_with(&e.st, e.a, &fake).await.unwrap();
        let src = e.get("/api/bank-import/source").await;
        assert!(src["book_from"].is_null());
        assert_eq!(src["today"].as_str().map(str::len), Some(10));
        let bad = e
            .req(
                &e.ca,
                Method::PUT,
                "/api/bank-import/source",
                put("11/11/26"),
            )
            .await;
        assert_eq!(bad.0, StatusCode::BAD_REQUEST);
        let s = e.post("/api/bank-import/activate", None).await.1;
        assert_eq!(
            s["book_from"].as_str().map(str::len),
            Some(10),
            "default: the activation day"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn book_from_cannot_move_back_once_active(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        let put =
            |d: &str| Some(json!({"address": "m@x.io", "password": PASSWORD, "book_from": d}));
        let url = "/api/bank-import/source";
        e.req(&e.ca, Method::PUT, url, put("2026-10-01")).await;
        dry_run_with(&e.st, e.a, &fake).await.unwrap();
        // dry run: still editable, both ways
        assert_eq!(
            e.req(&e.ca, Method::PUT, url, put("2026-09-01")).await.1["book_from"],
            "2026-09-01"
        );
        e.post("/api/bank-import/activate", None).await;
        let back = e.req(&e.ca, Method::PUT, url, put("2026-08-01")).await;
        assert_eq!(
            (back.0, back.1["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("book_from_earlier"))
        );
        assert_eq!(
            e.req(&e.ca, Method::PUT, url, put("2026-10-05")).await.1["book_from"],
            "2026-10-05"
        );
        e.post("/api/bank-import/pause", None).await;
        let back = e.req(&e.ca, Method::PUT, url, put("2026-10-01")).await;
        assert_eq!(back.1["code"], "book_from_earlier");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_explicit_book_from_survives_activation(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        let put =
            Some(json!({"address": "m@x.io", "password": PASSWORD, "book_from": "2026-10-01"}));
        assert_eq!(
            e.req(&e.ca, Method::PUT, "/api/bank-import/source", put)
                .await
                .1["book_from"],
            "2026-10-01"
        );
        dry_run_with(&e.st, e.a, &fake).await.unwrap();
        let s = e.post("/api/bank-import/activate", None).await.1;
        assert_eq!(s["book_from"], "2026-10-01");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_booked_flagged_mail_can_be_dismissed_and_keeps_its_entry(pool: PgPool) {
        let e = setup(pool).await;
        let acct = e.account("Tarjeta", "CRC").await;
        e.req(
            &e.ca,
            Method::PUT,
            "/api/bank-import/account-map",
            Some(MAP_BAC_CARD(Some(acct))),
        )
        .await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!(e.entries().await.len(), 1);
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        sqlx::query!("UPDATE inbound_message SET flag = 'posible_duplicado' WHERE outcome = 'txn'")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let amb = e.tab("ambiguous").await;
        assert_eq!(amb.len(), 1);
        let uri = format!(
            "/api/review/bank/{}/dismiss",
            amb[0]["id"].as_str().unwrap()
        );
        assert_eq!(e.post(&uri, None).await.0, StatusCode::OK);
        assert!(e.tab("ambiguous").await.is_empty());
        assert_eq!(e.entries().await.len(), 1);
        let left = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM inbound_message WHERE flag IS NOT NULL"#
        )
        .fetch_one(&mut *as_user(&e.st.pool, e.a).await.unwrap())
        .await
        .unwrap();
        assert_eq!(left, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn dismiss_removes_the_mail_from_the_queues(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1")), (2, strange())]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let un = e.tab("unmapped").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let bad = e.tab("unparsed").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            e.req(
                &e.cb,
                Method::POST,
                &format!("/api/review/bank/{un}/dismiss"),
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            e.post(&format!("/api/review/bank/{un}/dismiss"), None)
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            e.post(&format!("/api/review/bank/{bad}/dismiss"), None)
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            e.post(
                &format!("/api/review/bank/{}/dismiss", Uuid::new_v4()),
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        assert!(e.tab("unmapped").await.is_empty() && e.tab("unparsed").await.is_empty());
        // a dismissed mail is not booked later when its card gets mapped
        let acct = e.account("Tarjeta", "CRC").await;
        e.req(
            &e.ca,
            Method::PUT,
            "/api/bank-import/account-map",
            Some(MAP_BAC_CARD(Some(acct))),
        )
        .await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert!(e.entries().await.is_empty());
        let s = e.get("/api/bank-import/source").await;
        assert_eq!(
            (
                s["counts"]["unmapped"].as_i64(),
                s["counts"]["unparsed"].as_i64()
            ),
            (Some(0), Some(0))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn apply_always_learns_a_rule_from_an_imported_entry(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        let acct = e.account("Tarjeta", "CRC").await;
        e.req(
            &e.ca,
            Method::PUT,
            "/api/bank-import/account-map",
            Some(MAP_BAC_CARD(Some(acct))),
        )
        .await;
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let entry = e.tab("pending").await[0]["entry"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        let cat = sqlx::query_scalar!("INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Super', 'expense') RETURNING id", e.a)
            .fetch_one(&mut *tx).await.unwrap();
        // an entry that did not come from the import
        let manual = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, description, category_id)
             VALUES ($1, 'expense', -5, 'CRC', now(), $2, 'Cafe', $3) RETURNING id", acct, e.a, cat
        ).fetch_one(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        // "change" without apply_always teaches nothing
        assert_eq!(
            e.patch(&entry, json!({"category_id": cat, "review_state": "none"}))
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(e.get("/api/bank-import/rules").await, json!([]));
        // the manual entry is refused and nothing of the patch is applied
        let (s, b) = e
            .patch(
                &manual.to_string(),
                json!({"description": "Otro", "apply_always": true}),
            )
            .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("not_bank_entry"))
        );
        // another user cannot teach from my entry
        assert_eq!(
            e.req(
                &e.cb,
                Method::PATCH,
                &format!("/api/entries/{entry}"),
                Some(json!({"apply_always": true}))
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        let (s, b) = e
            .patch(
                &entry,
                json!({"review_state": "none", "apply_always": true, "description": "Mi super"}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let rules = e.get("/api/bank-import/rules").await;
        assert_eq!(
            (
                rules[0]["merchant"].as_str(),
                rules[0]["origin"].as_str(),
                rules[0]["category_id"].clone()
            ),
            (Some("comercio prueba 1"), Some("learned"), json!(cat))
        );
        // the entry was renamed, yet the next mail of that merchant is categorised and guessed
        let again = String::from_utf8(fixture("bac", "purchase-1"))
            .unwrap()
            .replace("476527", "999999")
            .into_bytes();
        let next = Fake::new(vec![(1, fixture("bac", "purchase-1")), (2, again)]);
        assert_eq!(
            run_now_with(&e.st, e.a, &next)
                .await
                .unwrap()
                .entries_created,
            1
        );
        let guessed = sqlx::query!(
            "SELECT category_id, review_state FROM entry WHERE review_state = 'guessed'"
        )
        .fetch_all(&mut *as_user(&e.st.pool, e.a).await.unwrap())
        .await
        .unwrap();
        assert_eq!(guessed.len(), 1);
        assert_eq!(guessed[0].category_id, Some(cat));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_dry_run_answers_what_a_real_run_would_do(pool: PgPool) {
        let e = setup(pool).await;
        let mut fake = Fake::new(vec![
            (1, fixture("bac", "purchase-1")),
            (2, fixture("bac", "otp-1")),
            (3, strange()),
        ]);
        fake.others = vec![("bancobcr.com", 3), ("lafise.com", 1)];
        e.connect().await;
        let user = user_a(&e);
        // unmapped: it waits, and nothing is written
        let out = dry_run_out(&e.st, &user, &fake).await.unwrap();
        assert_eq!(out.would_create, 0);
        assert_eq!(out.items.len(), 1);
        assert_eq!(
            (
                out.items[0].status.as_str(),
                out.items[0].digits.as_deref(),
                out.items[0].bank.as_deref()
            ),
            ("unmapped", Some("1111"), Some("BAC"))
        );
        assert_eq!(
            (out.counts.unmapped, out.counts.ignored, out.counts.unparsed),
            (1, 1, 1)
        );
        // mapped, and a rule for the merchant: it would be created, in that account, with the rule's category
        let acct = e.account("Tarjeta", "CRC").await;
        e.put_map(&e.ca, MAP_BAC_CARD(Some(acct))).await;
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        let cat = sqlx::query_scalar!("INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Super2', 'expense') RETURNING id", e.a)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        e.put_rule(
            &e.ca,
            json!({"merchant": "comercio prueba 1", "category_id": cat}),
        )
        .await;
        let out = dry_run_out(&e.st, &user, &fake).await.unwrap();
        assert_eq!(out.would_create, 1);
        let item = &out.items[0];
        assert_eq!(
            (
                item.kind.as_str(),
                item.status.as_str(),
                item.account_id,
                item.category_id,
                item.merchant.as_str(),
                item.currency.as_str()
            ),
            (
                "expense",
                "would_create",
                Some(acct),
                Some(cat),
                "COMERCIO PRUEBA 1",
                "CRC"
            )
        );
        assert!(
            item.amount.contains("32") && item.occurred.contains('/'),
            "{}",
            item.occurred
        );
        assert!(e.entries().await.is_empty(), "a dry run writes no entries");
        // the rule was only read
        assert_eq!(e.get("/api/bank-import/rules").await[0]["hits"], 0);
        // the other banks seen in the mailbox, with their labels
        let banks = e.get("/api/bank-import/banks").await;
        assert_eq!(
            banks["unsupported"],
            json!([
                {"domain": "bancobcr.com", "label": "Banco de Costa Rica", "count": 3},
                {"domain": "lafise.com", "label": "Lafise", "count": 1}
            ])
        );
        // a failing other-bank count does not spoil the preview
        let mut broken = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        broken.fail = None;
        assert!(dry_run_out(&e.st, &user, &broken).await.is_ok());
    }

    fn user_a(e: &Env) -> crate::session::AuthUser {
        crate::session::AuthUser {
            id: e.a,
            email: "a@x.io".into(),
            is_admin: false,
            timezone: "America/Costa_Rica".into(),
            month_start_day: 1,
            session_id: None,
            scopes: vec![],
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn simultaneous_assign_and_create_book_once(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1")), (2, strange())]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let acct = e.account("Tarjeta", "CRC").await;
        let id = e.tab("unmapped").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let uri = format!("/api/review/bank/{id}/assign-account");
        let body = json!({"account_id": acct});
        let (a, b) = tokio::join!(e.post(&uri, Some(body.clone())), e.post(&uri, Some(body)));
        assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK));
        assert_eq!(e.entries().await.len(), 1);
        let bad = e.tab("unparsed").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let uri = format!("/api/review/bank/{bad}/create-entry");
        let body = json!({"account_id": acct, "kind": "expense", "amount": "5"});
        let (a, b) = tokio::join!(e.post(&uri, Some(body.clone())), e.post(&uri, Some(body)));
        let mut codes = [a.0.as_u16(), b.0.as_u16()];
        codes.sort();
        assert_eq!(codes, [201, 409]);
        assert_eq!(e.entries().await.len(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_account_shared_with_me_is_not_mine_to_map_or_book_into(pool: PgPool) {
        let e = setup(pool).await;
        let b = sqlx::query_scalar!("SELECT id FROM app_user WHERE email = 'b@x.io'")
            .fetch_one(&e.st.pool)
            .await
            .unwrap();
        let mut tx = as_user(&e.st.pool, b).await.unwrap();
        let theirs = sqlx::query_scalar!("INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Casa', 'CRC') RETURNING id", b)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        sqlx::query!(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'view')",
            theirs,
            e.a
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1")), (2, strange())]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let un = e.tab("unmapped").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let bad = e.tab("unparsed").await[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        for permission in ["view", "edit"] {
            let mut tx = as_user(&e.st.pool, b).await.unwrap();
            sqlx::query!(
                "UPDATE account_share SET permission = $2 WHERE account_id = $1",
                theirs,
                permission
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(
                e.put_map(&e.ca, MAP_BAC_CARD(Some(theirs))).await.0,
                StatusCode::NOT_FOUND,
                "{permission}"
            );
            let (s, _) = e
                .post(
                    &format!("/api/review/bank/{un}/assign-account"),
                    Some(json!({"account_id": theirs})),
                )
                .await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{permission}");
            let (s, _) = e
                .post(
                    &format!("/api/review/bank/{bad}/create-entry"),
                    Some(json!({"account_id": theirs, "kind": "expense", "amount": "1"})),
                )
                .await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{permission}");
        }
        assert!(e.entries().await.is_empty());
        // an archived own account is refused too
        let mine = e.account("Vieja", "CRC").await;
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        sqlx::query!("UPDATE account SET archived = true WHERE id = $1", mine)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            e.put_map(&e.ca, MAP_BAC_CARD(Some(mine))).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_booked_mail_cannot_be_dismissed_and_a_disconnect_wins_over_a_late_pause(
        pool: PgPool,
    ) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(1, fixture("bac", "purchase-1"))]);
        let acct = e.account("Tarjeta", "CRC").await;
        e.put_map(&e.ca, MAP_BAC_CARD(Some(acct))).await;
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let id = sqlx::query_scalar!("SELECT id FROM inbound_message")
            .fetch_one(&mut *as_user(&e.st.pool, e.a).await.unwrap())
            .await
            .unwrap();
        let (s, b) = e
            .post(&format!("/api/review/bank/{id}/dismiss"), None)
            .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::CONFLICT, Some("already_booked"))
        );
        assert_eq!(e.tab("pending").await.len(), 1);
        // a run that read "active" before the disconnect must not turn "disconnected" into "paused"
        e.req(&e.ca, Method::DELETE, "/api/bank-import/source", None)
            .await;
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        store::pause(&mut tx, store_source(&e).await, "active", None)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            e.get("/api/bank-import/source").await["state"],
            "disconnected"
        );
    }

    async fn set_cutoff(e: &Env, day: &str) {
        let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
        sqlx::query("UPDATE mail_source SET book_from = $1::date")
            .bind(day)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn waiting_mails_before_the_cutoff_are_reference_only(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(7, fixture("bac", "purchase-1"))]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!(e.tab("unmapped").await.len(), 1);
        assert_eq!(
            e.get("/api/bank-import/source").await["counts"]["unmapped"],
            1
        );
        // the mail is of 2023-11-09: a later start date makes it reference only
        set_cutoff(&e, "2026-01-01").await;
        assert!(e.tab("unmapped").await.is_empty());
        assert_eq!(
            e.get("/api/bank-import/source").await["counts"]["unmapped"],
            0
        );
        let before = e.tab("before").await;
        assert_eq!(before.len(), 1);
        // assigning its card creates nothing
        let acct = e.account("Tarjeta BAC", "CRC").await;
        let id = before[0]["id"].as_str().unwrap();
        let (s, r) = e
            .post(
                &format!("/api/review/bank/{id}/assign-account"),
                Some(json!({"account_id": acct})),
            )
            .await;
        assert_eq!(
            (s, r["entries_created"].as_i64()),
            (StatusCode::OK, Some(0))
        );
        assert!(e.entries().await.is_empty());
        // and the mapped card's old mails leave the reference list
        assert!(e.tab("before").await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_items_say_what_the_mail_did(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![
            (1, fixture("bac", "purchase-1")),
            (2, fixture("bac", "sinpe_in-1")),
            (3, fixture("bac", "otp-1")),
        ]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let un = e.tab("unmapped").await;
        let pick = |d: &str| un.iter().find(|i| i["digits"] == d).unwrap().clone();
        let p = pick("1111");
        assert_eq!(
            (p["direction"].as_str(), p["instrument"].as_str()),
            (Some("expense"), Some("AMEX"))
        );
        // a SINPE mail no built-in template reads any more waits in Unparsed, with no direction
        let u = e.tab("unparsed").await;
        assert_eq!((u.len(), u[0]["direction"].is_null()), (1, true));
        assert_eq!(e.tab("ignored").await[0]["direction"], "none");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn dismiss_all_ignored_hides_them_and_a_rerun_keeps_them_hidden(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![
            (1, fixture("bac", "otp-1")),
            (2, fixture("bac", "otp-2")),
        ]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert_eq!(e.tab("ignored").await.len(), 2);
        // another user's call touches nothing of A's
        assert_eq!(
            e.req(
                &e.cb,
                Method::POST,
                "/api/review/bank/dismiss-ignored",
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(e.tab("ignored").await.len(), 2);
        assert_eq!(
            e.post("/api/review/bank/dismiss-ignored", None).await.0,
            StatusCode::OK
        );
        assert!(e.tab("ignored").await.is_empty());
        assert_eq!(
            e.get("/api/bank-import/source").await["counts"]["ignored"],
            0
        );
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        assert!(e.tab("ignored").await.is_empty());
        assert!(e.entries().await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn full_text_is_owner_only_capped_and_maps_errors(pool: PgPool) {
        let e = setup(pool).await;
        let fake = Fake::new(vec![(7, fixture("bac", "purchase-1"))]);
        e.active(&fake).await;
        run_now_with(&e.st, e.a, &fake).await.unwrap();
        let id: Uuid = e.tab("unmapped").await[0]["id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let out = full_text_with(&e.st, e.a, id, &fake).await.unwrap();
        assert!(out.text.unwrap().contains("COMERCIO PRUEBA 1"));
        assert!(!out.truncated);
        // another user: not found, without ever reaching the mailbox
        let uri = format!("/api/review/bank/{id}/full-text");
        assert_eq!(
            e.req(&e.cb, Method::GET, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
        // gone from the mailbox, wrong password, no connection
        let code = |o: FullTextOut| o.code.unwrap();
        let gone = Fake::new(vec![]);
        assert_eq!(
            code(full_text_with(&e.st, e.a, id, &gone).await.unwrap()),
            "mail_unavailable"
        );
        let mut bad = Fake::new(vec![]);
        bad.fail = Some("io");
        assert_eq!(
            code(full_text_with(&e.st, e.a, id, &bad).await.unwrap()),
            "connect_failed"
        );
        let snapshot = || async {
            let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
            sqlx::query_scalar::<_, String>(
                "SELECT md5(string_agg(m::text, '|' ORDER BY id)) FROM inbound_message m",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap()
        };
        let notices = || async {
            let mut tx = as_user(&e.st.pool, e.a).await.unwrap();
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM notification")
                .fetch_one(&mut *tx)
                .await
                .unwrap()
        };
        let (before, noticed) = (snapshot().await, notices().await);
        // a rejected password pauses the source like a run does, with one notice; clicking again never reaches the mailbox
        bad.fail = Some("auth");
        assert_eq!(
            code(full_text_with(&e.st, e.a, id, &bad).await.unwrap()),
            "auth_failed"
        );
        assert_eq!(
            code(full_text_with(&e.st, e.a, id, &bad).await.unwrap()),
            "source_paused"
        );
        assert_eq!(
            code(full_text_with(&e.st, e.a, id, &fake).await.unwrap()),
            "source_paused"
        );
        assert_eq!(notices().await, noticed + 1);
        let src = e.get("/api/bank-import/source").await;
        assert_eq!(
            (src["state"].as_str(), src["last_error"].as_str()),
            (Some("paused"), Some("auth_failed"))
        );
        // reading mail stores nothing: every stored message is exactly as it was
        assert_eq!(snapshot().await, before);
    }

    #[test]
    fn full_text_cap_cuts_on_a_character_boundary() {
        assert_eq!(cap("abc", 5), ("abc".into(), false));
        // 'é' is two bytes: a cut at 3 must not split the second one
        assert_eq!(cap("ééé", 3), ("é".into(), true));
    }

    // ---- regex merchant rules ---------------------------------------------------------------

    #[sqlx::test(migrations = "../../migrations")]
    async fn pattern_rules_are_validated_idempotent_and_capped(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let sx = testutil::login(app.clone(), "stranger@x.io", testutil::PW).await;
        let req = |c: &String, m: Method, uri: &str, b: Option<Value>| {
            let (app, c, uri) = (app.clone(), c.clone(), uri.to_owned());
            async move {
                let (s, _, v) = call(app, m, &uri, Some(&c), b).await;
                (s, v)
            }
        };
        let put = |merchant: String, pattern: bool| {
            req(
                &o,
                Method::PUT,
                "/api/bank-import/rules",
                Some(json!({"merchant": merchant, "pattern": pattern, "category_id": fx.own_cat})),
            )
        };
        let code = |r: (StatusCode, Value)| (r.0, r.1["code"].as_str().map(str::to_owned));
        for (bad, want) in [
            ("a)|(b".to_owned(), "invalid_pattern"),
            ("   ".into(), "invalid_pattern"),
            (".*".into(), "pattern_too_broad"),
            (r"(\w{50}){50}".into(), "pattern_too_complex"),
            ("a".repeat(201), "pattern_too_long"),
        ] {
            assert_eq!(
                code(put(bad.clone(), true).await),
                (StatusCode::BAD_REQUEST, Some(want.into())),
                "{bad}"
            );
        }
        // saving twice is one rule; an exact rule with the same text is another
        let (s, first) = put("  Seguro .* plan a ".into(), true).await;
        assert_eq!(
            (s, first["pattern"].as_bool(), first["merchant"].as_str()),
            (StatusCode::OK, Some(true), Some("Seguro .* plan a")),
            "{first}"
        );
        let (_, again) = put("Seguro .* plan a".into(), true).await;
        assert_eq!(first["id"], again["id"]);
        assert_eq!(
            put("Seguro .* plan a".into(), false).await.0,
            StatusCode::OK
        );
        let (_, list) = req(&o, Method::GET, "/api/bank-import/rules", None).await;
        let mut flags: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["pattern"].as_bool().unwrap())
            .collect();
        flags.sort();
        assert_eq!(flags, [false, true], "{list}");
        // the cap: 100 patterns; the 101st is refused, a re-save of an existing one still passes
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_pattern, origin)
             SELECT pw_uid(), 'lote ' || n, 'manual' FROM generate_series(1, 99) n"
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            code(put("uno mas".into(), true).await),
            (StatusCode::BAD_REQUEST, Some("too_many_patterns".into()))
        );
        assert_eq!(put("lote 7".into(), true).await.0, StatusCode::OK);
        // another user's rules neither count nor show
        assert_eq!(
            req(&sx, Method::GET, "/api/bank-import/rules", None)
                .await
                .1,
            json!([])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn patching_a_pattern_links_a_recurring_rule_for_the_owner_only(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let req = |c: &String, m: Method, uri: String, b: Option<Value>| {
            let (app, c) = (app.clone(), c.clone());
            async move {
                let (s, _, v) = call(app, m, &uri, Some(&c), b).await;
                (s, v)
            }
        };
        let o = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let ed = testutil::login(app.clone(), "editor@x.io", testutil::PW).await;
        let vw = testutil::login(app.clone(), "viewer@x.io", testutil::PW).await;
        let sx = testutil::login(app.clone(), "stranger@x.io", testutil::PW).await;
        let mk = |body: Value| {
            let (o, req) = (o.clone(), &req);
            async move {
                let (s, r) = req(&o, Method::POST, "/api/rules".into(), Some(body)).await;
                assert_eq!(s, StatusCode::CREATED, "{r}");
                r["id"].as_str().unwrap().to_owned()
            }
        };
        let rule = mk(json!({
            "account_id": fx.acc, "kind": "expense", "amount": "27415", "description": "Seguro",
            "freq": "monthly", "anchor": "2026-11-01"
        }))
        .await;
        let patch =
            |c: &String, b: Value| req(c, Method::PATCH, format!("/api/rules/{rule}"), Some(b));
        let (s, r) = patch(
            &o,
            json!({"bank_merchant": "  Seguro .* PLAN a ", "bank_merchant_pattern": true}),
        )
        .await;
        assert_eq!(
            (
                s,
                r["bank_merchant"].as_str(),
                r["bank_merchant_pattern"].as_bool()
            ),
            (StatusCode::OK, Some("Seguro .* PLAN a"), Some(true)),
            "{r}"
        );
        // the same pattern again reuses the rule; the listing shows the flag
        let (_, r2) = patch(
            &o,
            json!({"bank_merchant": "Seguro .* PLAN a", "bank_merchant_pattern": true}),
        )
        .await;
        assert_eq!(r["bank_rule_id"], r2["bank_rule_id"]);
        let (_, l) = req(&o, Method::GET, "/api/rules".into(), None).await;
        assert_eq!(l[0]["bank_merchant_pattern"], true);
        // exact again: another merchant rule, flag off
        let (_, r3) = patch(&o, json!({"bank_merchant": "seguro vida"})).await;
        assert_eq!(
            (
                r3["bank_merchant_pattern"].as_bool(),
                r3["bank_merchant"].as_str()
            ),
            (Some(false), Some("seguro vida"))
        );
        // invalid patterns refuse the patch; the flag needs a text
        for (b, want) in [
            (
                json!({"bank_merchant": "a)|(b", "bank_merchant_pattern": true}),
                "invalid_pattern",
            ),
            (
                json!({"bank_merchant": ".*", "bank_merchant_pattern": true}),
                "pattern_too_broad",
            ),
            (
                json!({"bank_merchant": null, "bank_merchant_pattern": true}),
                "invalid_merchant",
            ),
            (json!({"bank_merchant_pattern": true}), "invalid_merchant"),
        ] {
            let (s, v) = patch(&o, b.clone()).await;
            assert_eq!(
                (s, v["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(want)),
                "{b}"
            );
        }
        // owner only: editor 403, viewer 403, stranger 404
        for (c, want) in [
            (&ed, StatusCode::FORBIDDEN),
            (&vw, StatusCode::FORBIDDEN),
            (&sx, StatusCode::NOT_FOUND),
        ] {
            let (s, _) = patch(
                c,
                json!({"bank_merchant": "x .*", "bank_merchant_pattern": true}),
            )
            .await;
            assert_eq!(s, want);
        }
        // a transfer rule cannot be linked
        let acc2 = {
            let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
            let id = sqlx::query_scalar!("INSERT INTO account (owner_id, name, currency) VALUES (pw_uid(), 'Ahorro', 'CRC') RETURNING id")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            id
        };
        let transfer = mk(json!({
            "account_id": fx.acc, "to_account_id": acc2, "kind": "transfer", "amount": "100",
            "freq": "monthly", "anchor": "2026-11-01"
        }))
        .await;
        let (s, v) = req(
            &o,
            Method::PATCH,
            format!("/api/rules/{transfer}"),
            Some(json!({"bank_merchant": "x .*", "bank_merchant_pattern": true})),
        )
        .await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_transfer_rule"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_pattern_preview_groups_the_owners_mails_and_flags_exact_and_overlaps(
        pool: PgPool,
    ) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = testutil::login(app.clone(), "owner@x.io", testutil::PW).await;
        let sx = testutil::login(app.clone(), "stranger@x.io", testutil::PW).await;
        for (id, m, when) in [
            (1, "SEGURO  VIDA PLAN A", "2026-10-01T15:00:00Z"),
            (2, "Seguro Vida Plan A", "2026-11-01T15:00:00Z"),
            (
                3,
                "VIDA DEBITO EJEMPLO /2026-10-01 (REF 13268141)",
                "2026-10-15T15:00:00Z",
            ),
            (4, "COMERCIO PRUEBA 1", "2026-10-20T15:00:00Z"),
        ] {
            testutil::parsed_mail(&pool, fx.owner, id, m, when).await;
        }
        // the stranger's mail is invisible to the owner, and the owner's to the stranger
        testutil::parsed_mail(
            &pool,
            fx.stranger,
            1,
            "SEGURO VIDA PLAN B",
            "2026-11-02T15:00:00Z",
        )
        .await;
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, origin) VALUES (pw_uid(), 'seguro vida plan a', 'manual')"
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_pattern, origin) VALUES (pw_uid(), 'vida .*', 'manual')"
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let preview = |c: &String, p: &str| {
            let (app, c) = (app.clone(), c.clone());
            let uri = format!(
                "/api/bank-import/rules/preview?pattern={}",
                p.replace(' ', "%20").replace('*', "%2A")
            );
            async move {
                let (s, _, v) = call(app, Method::GET, &uri, Some(&c), None).await;
                (s, v)
            }
        };
        let (s, v) = preview(&o, "seguro .*").await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(
            v,
            json!({"more": false, "matches": [{
                "merchant": "seguro vida plan a", "mails": 2, "last_at": "01/11/26 09:00",
                "exact_wins": true, "overlaps": false
            }]})
        );
        // `vida .*` is stored: previewing it again is not an overlap with itself
        let (_, v) = preview(&o, "vida .*").await;
        let rows: Vec<_> = v["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["merchant"].as_str().unwrap(),
                    m["exact_wins"].as_bool().unwrap(),
                    m["overlaps"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [(
                "vida debito ejemplo /2026-10-01 (ref 13268141)",
                false,
                false
            )]
        );
        // a different pattern over the same merchant overlaps it
        let (_, v) = preview(&o, "vida debito .*").await;
        assert_eq!(v["matches"][0]["overlaps"], true);
        // no match, bad patterns, and isolation
        assert_eq!(preview(&o, "nada").await.1["matches"], json!([]));
        let (s, v) = preview(&o, ".*").await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("pattern_too_broad"))
        );
        let (_, v) = preview(&sx, "seguro .*").await;
        assert_eq!(v["matches"].as_array().unwrap().len(), 1);
        assert_eq!(v["matches"][0]["merchant"], "seguro vida plan b");
        // the cap: 101 distinct merchants, 100 shown, more
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let source = sqlx::query_scalar!("SELECT id FROM mail_source")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, parsed, occurred_at)
             SELECT pw_uid(), $1, 100 + n, now(), 'txn', jsonb_build_object('merchant', 'lote ' || n), now() FROM generate_series(1, 101) n",
            source
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (_, v) = preview(&o, "lote .*").await;
        assert_eq!(
            (v["matches"].as_array().unwrap().len(), &v["more"]),
            (100, &json!(true))
        );
    }
}
