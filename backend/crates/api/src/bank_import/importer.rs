//! One run over a user's mailbox: fetch the new bank mails, store them, pair them into movements and book the
//! movements as entries. Mail comes through the `Fetch` seam, so tests never touch the network.
use super::store::{self, Applied, Inbound, Linked, NewEntry, PatternRule};
use crate::{AppState, db::as_user, error::AppError, money, notify, secrets};
use bank_mail::{
    MailError,
    pair::{self, AccountRef, Movement, Msg},
    parse::{self, Hint, Kind, Outcome},
    pattern::classify_layers,
    senders,
};
use secrecy::SecretString;
use sqlx::PgConnection;
use std::collections::{HashMap, HashSet};
use time::{Date, Duration, OffsetDateTime, UtcOffset, macros::format_description};
use uuid::Uuid;

fn trunc_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

const HOST: &str = "imap.gmail.com";
const FOLDER: &str = "[Gmail]/All Mail";
/// Bodies fetched per run; the rest arrive on the next ones (known msgids are skipped).
const MAX_PER_RUN: usize = 500;

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct RunReport {
    pub fetched: usize,
    pub txn: usize,
    pub ignored: usize,
    pub unparsed: usize,
    pub errors: usize,
    pub entries_created: usize,
    pub waiting: usize,
    /// Another run of the same source was in progress; nothing was done.
    pub skipped: bool,
    /// Dry run only: what a real run would do with every mail not yet booked. Not part of the JSON; the route
    /// formats it for the user.
    #[serde(skip)]
    #[schema(ignore)]
    pub preview: Vec<Preview>,
}

/// One would-be movement of a dry run.
#[derive(Debug, PartialEq, Eq)]
pub struct Preview {
    /// `expense` | `income` | `transfer`.
    pub kind: &'static str,
    pub account: Option<Uuid>,
    /// The receiving account of a transfer.
    pub to_account: Option<Uuid>,
    pub bank: Option<String>,
    pub hint: Option<(&'static str, String)>,
    pub merchant: String,
    pub amount: rust_decimal::Decimal,
    pub currency: String,
    pub occurred_at: OffsetDateTime,
    /// `would_create`, or the waiting code (`unmapped`, `currency_mismatch`, `ambiguous_*`, `unpaired_transfer`).
    pub status: String,
    /// The category a rule would give it.
    pub category: Option<Uuid>,
}

pub struct RawMail {
    pub msgid: u64,
    pub internal_date: OffsetDateTime,
    pub raw: Vec<u8>,
}

/// One line of a sender's mail list: no body is downloaded for it.
pub struct SenderMail {
    pub msgid: u64,
    pub internal_date: OffsetDateTime,
    pub subject: String,
}

/// Newest mails of one sender a list or a validation reads.
pub const MAX_SENDER_MAILS: usize = 200;

/// Where the mail comes from. Production reads Gmail read-only; tests return canned messages.
#[allow(async_fn_in_trait)]
pub trait Fetch {
    /// Mails since `since` whose msgid is not in `known`; `extra` = sender domains of saved patterns, read as well.
    async fn fetch(
        &self,
        address: &str,
        password: &SecretString,
        since: Date,
        known: &HashSet<u64>,
        extra: &[String],
    ) -> Result<Vec<RawMail>, MailError>;

    /// Subject and date of the newest mails (at most `MAX_SENDER_MAILS`) from one sender domain, header only.
    async fn sender_list(
        &self,
        address: &str,
        password: &SecretString,
        domain: &str,
        since: Date,
    ) -> Result<Vec<SenderMail>, MailError>;

    /// Bodies of the newest mails (at most `MAX_SENDER_MAILS`) from one sender domain, or only those in `only`.
    async fn sender_mails(
        &self,
        address: &str,
        password: &SecretString,
        domain: &str,
        since: Date,
        only: Option<&[u64]>,
    ) -> Result<Vec<RawMail>, MailError>;

    /// How many bank mails are in the mailbox since `since` (login + EXAMINE + search; no bodies).
    async fn count(
        &self,
        address: &str,
        password: &SecretString,
        since: Date,
    ) -> Result<usize, MailError>;

    /// Mails per other-bank domain (`senders::OTHER_BANKS`) since `since`, header-only searches, domains with none
    /// left out.
    async fn others(
        &self,
        address: &str,
        password: &SecretString,
        since: Date,
    ) -> Result<Vec<(&'static str, usize)>, MailError>;

    /// The raw message with Gmail id `msgid` (read-only, `BODY.PEEK`), or None when it is no longer in the mailbox.
    async fn one(
        &self,
        address: &str,
        password: &SecretString,
        msgid: u64,
    ) -> Result<Option<Vec<u8>>, MailError>;

    /// Headers or complete messages by Gmail ID. Canned mailboxes can return their in-memory messages either way.
    async fn review_mails(
        &self,
        address: &str,
        password: &SecretString,
        msgids: &[u64],
        _with_body: bool,
    ) -> Result<HashMap<u64, Vec<u8>>, MailError> {
        let mut headers = HashMap::new();
        for &id in msgids {
            if let Some(raw) = self.one(address, password, id).await? {
                headers.insert(id, raw);
            }
        }
        Ok(headers)
    }
}

pub struct Imap;

/// e2e seam: a fixed mailbox built from committed anonymised fixtures. Exists only with the `e2e-fake-mail`
/// feature, and only answers when COINCRAFT_FAKE_MAIL_DIR points at `bank_mail/tests/fixtures`.
#[cfg(feature = "e2e-fake-mail")]
mod fake {
    use super::*;
    use std::sync::OnceLock;

    /// The only app password the fake mailbox accepts; anything else is `AUTHENTICATIONFAILED`.
    pub const PASSWORD: &str = "e2efakeapppassword";
    const FILES: [&str; 4] = [
        "bac/purchase-1",
        "bac/purchase-2",
        "promerica/purchase-1",
        "davibank/purchase-1",
    ];

    type Mails = Vec<(u64, Vec<u8>)>;

    pub fn mails() -> Option<&'static Mails> {
        static M: OnceLock<Option<Mails>> = OnceLock::new();
        M.get_or_init(|| {
            let dir = std::env::var("COINCRAFT_FAKE_MAIL_DIR").ok()?;
            Some(
                FILES
                    .iter()
                    .zip(1u64..)
                    .map(|(f, i)| {
                        (
                            i,
                            std::fs::read(format!("{dir}/{f}.fixture.txt"))
                                .expect("fake mailbox fixture"),
                        )
                    })
                    .collect(),
            )
        })
        .as_ref()
    }

    /// Extra mails, by a tag in the address, for the Review e2e. `+next`: a later mail of the first fixture's
    /// merchant (new authorisation code, amount and time, so neither a duplicate nor a mirror), to show that the
    /// next import uses a learned rule. `+extra`: an ignored one-time-code mail and a mail no template knows. `+gbp`: a card purchase in GBP.
    pub fn extra(address: &str) -> Vec<(u64, Vec<u8>)> {
        let Some(dir) = std::env::var("COINCRAFT_FAKE_MAIL_DIR").ok() else {
            return vec![];
        };
        let mut out = vec![];
        if address.contains("+next") {
            let first = std::fs::read(format!("{dir}/bac/purchase-1.fixture.txt"))
                .expect("fake mailbox fixture");
            let raw = String::from_utf8_lossy(&first)
                .replace("476527", "476528")
                .replace("CRC 32,339.51", "CRC 4,120.00")
                .replace("Nov 9, 2023, 18:29", "Nov 10, 2023, 09:15");
            out.push((5, raw.into_bytes()));
        }
        // `+today`: the first fixture's merchant charging ₡20 000 a minute ago (Costa Rica time), so charges planned
        // for today are near it (the Review link e2e).
        if address.contains("+today") {
            let first = std::fs::read(format!("{dir}/bac/purchase-1.fixture.txt"))
                .expect("fake mailbox fixture");
            let now = mail_time(OffsetDateTime::now_utc() - Duration::minutes(1));
            let raw = String::from_utf8_lossy(&first)
                .replace("476527", "476529")
                .replace("CRC 32,339.51", "CRC 20,000.00")
                .replace("Nov 9, 2023, 18:29", &now);
            out.push((9, raw.into_bytes()));
        }
        // `+gbp`: a Promerica card purchase in pounds (card 2222), for the foreign-currency card e2e.
        if address.contains("+gbp") {
            out.push((
                8,
                std::fs::read(format!("{dir}/promerica/purchase-5.fixture.txt"))
                    .expect("fake mailbox fixture"),
            ));
        }
        if address.contains("+extra") {
            out.push((
                6,
                std::fs::read(format!("{dir}/bac/otp-1.fixture.txt"))
                    .expect("fake mailbox fixture"),
            ));
            out.push((7, format!("From: Banco <notificacion{}notificacionesbaccr.com>\r\nSubject: Aviso raro 123456\r\nContent-Type: text/plain\r\n\r\nEstimado cliente, se realizo una operacion. Consulte el detalle en su banca en linea.\r\n", '@').into_bytes()));
        }
        if address.contains("+ignore") {
            let notice = format!(
                "From: Banco <avisos{}bncr.fi.cr>\r\nSubject: Aviso [Canales] + mantenimiento\r\nContent-Type: text/plain\r\n\r\nConsulte el horario de mantenimiento en su banca en linea.\r\n",
                '@'
            );
            out.extend([
                (10, notice.clone().into_bytes()),
                (11, notice.clone().into_bytes()),
            ]);
            if address.contains("+ignore-more") {
                out.push((12, notice.into_bytes()));
            }
        }
        out
    }

    /// Unsupported banks of the add-a-bank e2e (the first is the one the bank list shows; the other two let the
    /// mobile and desktop projects share a pattern without touching each other's). Each has six purchase mails,
    /// a code mail and a statement no pattern should claim. A `+changed` address gets the bank's new layout
    /// instead (the old pattern's label is gone), for the "format changed" e2e. All text is invented.
    pub const UNKNOWN: &str = "lafise.com";
    pub const DOMAINS: [&str; 3] = [UNKNOWN, "bancobcr.com", "bancopopular.fi.cr"];

    pub fn unknown(domain: &str, address: &str) -> Vec<(u64, Vec<u8>)> {
        if !DOMAINS.contains(&domain) {
            return vec![];
        }
        let changed = address.contains("+changed");
        // invented personal data the anonymizer must remove (the e2e asserts none reaches the fake LLM)
        let (card, iban) = (
            format!("{} 1111 1111 1111", "4111"),
            format!("CR{}{}", "0501520200", "1026284066"),
        );
        let email = format!("juan.mora{}correo-ejemplo.test", '@');
        let mail = |id: u64, subject: &str, body: String| {
            let raw = format!(
                "From: Banco <avisos{}{domain}>\r\nSubject: {subject}\r\nDate: Mon, 10 Nov 2025 12:00:00 +0000\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n",
                '@'
            );
            (id, raw.into_bytes())
        };
        let mut out: Vec<_> = (0..6u64)
            .map(|n| {
                let (id, label, shop) = if changed {
                    (201 + n, "Total", "Establecimiento")
                } else {
                    (101 + n, "Monto", "Comercio")
                };
                mail(
                    id,
                    "Compra aprobada",
                    format!("Estimado John Doe Smith\r\nTarjeta: {card}\r\nCuenta: {iban}\r\nContacto: {email}\r\n{label}: CRC {},{}00.50\r\nFecha: {}/11/2025\r\n{shop}: Tienda Ejemplo Uno\r\n", 12 + n, 3 + n, 10 + n),
                )
            })
            .collect();
        out.push(mail(
            150,
            "Codigo de verificacion",
            "Su codigo es 123456, no lo comparta con nadie.".into(),
        ));
        out.push(mail(151, "Resumen de movimientos", "Adjuntamos su estado de cuenta mensual. Para ver el detalle ingrese a su banca en linea.".into()));
        out
    }

    pub fn login(p: &SecretString) -> Result<(), MailError> {
        use secrecy::ExposeSecret;
        if p.expose_secret() == PASSWORD {
            Ok(())
        } else {
            Err(MailError::Auth)
        }
    }
}

/// A BAC mail's local time ("Nov 9, 2023, 18:29"), for the fake mailbox.
#[cfg(any(test, feature = "e2e-fake-mail"))]
fn mail_time(now: OffsetDateTime) -> String {
    use time::Month::*;
    let l = crate::tz::local_datetime(now, &crate::tz::Tz::parse(crate::tz::DEFAULT_TZ));
    // BAC writes Spanish abbreviations; `[month repr:short]` is English ("Dec").
    let month = match l.month() {
        January => "Ene",
        February => "Feb",
        March => "Mar",
        April => "Abr",
        May => "May",
        June => "Jun",
        July => "Jul",
        August => "Ago",
        September => "Sep",
        October => "Oct",
        November => "Nov",
        December => "Dic",
    };
    format!(
        "{month} {}, {}, {:02}:{:02}",
        l.day(),
        l.year(),
        l.hour(),
        l.minute()
    )
}

fn imap_date(s: &str) -> OffsetDateTime {
    OffsetDateTime::parse(
        s.trim(),
        format_description!(
            "[day padding:none]-[month repr:short case_sensitive:false]-[year] [hour]:[minute]:[second] [offset_hour sign:mandatory][offset_minute]"
        ),
    )
    .map_or_else(|_| OffsetDateTime::now_utc(), |d| d.to_offset(UtcOffset::UTC))
}

/// UIDs grow with arrival: the last ones are the newest.
fn newest(mut uids: Vec<u32>) -> Vec<u32> {
    uids.sort_unstable();
    uids.split_off(uids.len().saturating_sub(MAX_SENDER_MAILS))
}

impl Fetch for Imap {
    // shortcut: every run lists all uids since `since` and fetches their metadata; narrow the search to the last
    // successful run once mailboxes get big enough for that to matter.
    async fn fetch(
        &self,
        address: &str,
        password: &SecretString,
        since: Date,
        known: &HashSet<u64>,
        extra: &[String],
    ) -> Result<Vec<RawMail>, MailError> {
        #[cfg(feature = "e2e-fake-mail")]
        if let Some(m) = fake::mails() {
            fake::login(password)?;
            return Ok(m
                .iter()
                .cloned()
                .chain(fake::extra(address))
                // only the flow's bank: a pattern another test shares for the other fake banks must not add mail here
                .chain(
                    extra
                        .iter()
                        .filter(|d| *d == fake::UNKNOWN)
                        .flat_map(|d| fake::unknown(d, address)),
                )
                .filter(|(id, _)| !known.contains(id))
                .map(|(id, raw)| RawMail {
                    msgid: id,
                    internal_date: OffsetDateTime::now_utc(),
                    raw,
                })
                .collect());
        }
        let mut s = bank_mail::connect_tls(HOST).await?;
        s.login(address, password).await?;
        s.examine(FOLDER).await?;
        let uids = s
            .search_raw(&senders::search_query_with(extra, since, None))
            .await?;
        let mut out = Vec::new();
        'all: for chunk in uids.chunks(200) {
            for meta in s.fetch_meta(chunk).await? {
                if known.contains(&meta.msgid) {
                    continue;
                }
                if out.len() >= MAX_PER_RUN {
                    break 'all;
                }
                let (m, raw) = s.fetch_body(meta.uid).await?;
                out.push(RawMail {
                    msgid: m.msgid,
                    internal_date: imap_date(&m.internal_date),
                    raw,
                });
            }
        }
        let _ = s.logout().await;
        Ok(out)
    }

    async fn sender_list(
        &self,
        address: &str,
        password: &SecretString,
        domain: &str,
        since: Date,
    ) -> Result<Vec<SenderMail>, MailError> {
        #[cfg(feature = "e2e-fake-mail")]
        if fake::mails().is_some() {
            fake::login(password)?;
            let base = OffsetDateTime::now_utc() - Duration::days(1);
            return Ok(fake::unknown(domain, address)
                .into_iter()
                .map(|(msgid, raw)| SenderMail {
                    msgid,
                    internal_date: base - Duration::hours(msgid as i64),
                    subject: parse::decode(&raw).map(|d| d.subject).unwrap_or_default(),
                })
                .collect());
        }
        let mut s = bank_mail::connect_tls(HOST).await?;
        s.login(address, password).await?;
        s.examine(FOLDER).await?;
        let uids = newest(s.search_raw(&senders::domain_query(domain, since)).await?);
        let mut out = Vec::new();
        for chunk in uids.chunks(200) {
            for (m, head) in s.fetch_headers(chunk).await? {
                out.push(SenderMail {
                    msgid: m.msgid,
                    internal_date: imap_date(&m.internal_date),
                    subject: parse::decode(&head).map(|d| d.subject).unwrap_or_default(),
                });
            }
        }
        let _ = s.logout().await;
        out.sort_by_key(|m| std::cmp::Reverse(m.internal_date));
        Ok(out)
    }

    async fn sender_mails(
        &self,
        address: &str,
        password: &SecretString,
        domain: &str,
        since: Date,
        only: Option<&[u64]>,
    ) -> Result<Vec<RawMail>, MailError> {
        #[cfg(feature = "e2e-fake-mail")]
        if fake::mails().is_some() {
            fake::login(password)?;
            return Ok(fake::unknown(domain, address)
                .into_iter()
                .filter(|(id, _)| only.is_none_or(|o| o.contains(id)))
                .map(|(msgid, raw)| RawMail {
                    msgid,
                    internal_date: OffsetDateTime::now_utc(),
                    raw,
                })
                .collect());
        }
        let mut s = bank_mail::connect_tls(HOST).await?;
        s.login(address, password).await?;
        s.examine(FOLDER).await?;
        let uids = newest(s.search_raw(&senders::domain_query(domain, since)).await?);
        let mut out = Vec::new();
        for chunk in uids.chunks(200) {
            for meta in s.fetch_meta(chunk).await? {
                if only.is_some_and(|o| !o.contains(&meta.msgid)) {
                    continue;
                }
                let (m, raw) = s.fetch_body(meta.uid).await?;
                out.push(RawMail {
                    msgid: m.msgid,
                    internal_date: imap_date(&m.internal_date),
                    raw,
                });
            }
        }
        let _ = s.logout().await;
        Ok(out)
    }

    async fn one(
        &self,
        address: &str,
        password: &SecretString,
        msgid: u64,
    ) -> Result<Option<Vec<u8>>, MailError> {
        #[cfg(feature = "e2e-fake-mail")]
        if let Some(m) = fake::mails() {
            fake::login(password)?;
            return Ok(m
                .iter()
                .cloned()
                .chain(fake::extra(address))
                .find(|(id, _)| *id == msgid)
                .map(|(_, raw)| raw));
        }
        let mut s = bank_mail::connect_tls(HOST).await?;
        s.login(address, password).await?;
        s.examine(FOLDER).await?;
        let Some(uid) = s.search_msgid(msgid).await?.first().copied() else {
            let _ = s.logout().await;
            return Ok(None);
        };
        let (_, raw) = s.fetch_body(uid).await?;
        let _ = s.logout().await;
        Ok(Some(raw))
    }

    async fn review_mails(
        &self,
        address: &str,
        password: &SecretString,
        msgids: &[u64],
        with_body: bool,
    ) -> Result<HashMap<u64, Vec<u8>>, MailError> {
        #[cfg(feature = "e2e-fake-mail")]
        if let Some(m) = fake::mails() {
            fake::login(password)?;
            return Ok(m
                .iter()
                .cloned()
                .chain(fake::extra(address))
                .filter(|(id, _)| msgids.contains(id))
                .collect());
        }
        let mut s = bank_mail::connect_tls(HOST).await?;
        s.login(address, password).await?;
        s.examine(FOLDER).await?;
        let mut mails = HashMap::new();
        for ids in msgids.chunks(30) {
            let uids = s.search_msgids(ids).await?;
            if with_body {
                for uid in uids {
                    let (meta, raw) = s.fetch_body(uid).await?;
                    mails.insert(meta.msgid, raw);
                }
            } else {
                mails.extend(
                    s.fetch_headers(&uids)
                        .await?
                        .into_iter()
                        .map(|(meta, raw)| (meta.msgid, raw)),
                );
            }
        }
        let _ = s.logout().await;
        Ok(mails)
    }

    async fn count(
        &self,
        address: &str,
        password: &SecretString,
        since: Date,
    ) -> Result<usize, MailError> {
        #[cfg(feature = "e2e-fake-mail")]
        if let Some(m) = fake::mails() {
            fake::login(password)?;
            return Ok(m.len());
        }
        let mut s = bank_mail::connect_tls(HOST).await?;
        s.login(address, password).await?;
        s.examine(FOLDER).await?;
        let n = s
            .search_raw(&senders::search_query(since, None))
            .await?
            .len();
        let _ = s.logout().await;
        Ok(n)
    }

    async fn others(
        &self,
        address: &str,
        password: &SecretString,
        since: Date,
    ) -> Result<Vec<(&'static str, usize)>, MailError> {
        #[cfg(feature = "e2e-fake-mail")]
        if fake::mails().is_some() {
            fake::login(password)?;
            return Ok(vec![(
                fake::UNKNOWN,
                fake::unknown(fake::UNKNOWN, address).len(),
            )]);
        }
        let mut s = bank_mail::connect_tls(HOST).await?;
        s.login(address, password).await?;
        s.examine(FOLDER).await?;
        let mut out = Vec::new();
        for (domain, _) in senders::OTHER_BANKS {
            let n = s
                .search_raw(&senders::domain_query(domain, since))
                .await?
                .len();
            if n > 0 {
                out.push((*domain, n));
            }
        }
        let _ = s.logout().await;
        Ok(out)
    }
}

/// `owner` is the session user (API) or the owner the job listed; a source that is not theirs is `NotFound`.
pub async fn run_source(
    st: &AppState,
    owner: Uuid,
    source_id: Uuid,
    now: OffsetDateTime,
) -> Result<RunReport, AppError> {
    run_with(st, owner, source_id, now, &Imap).await
}

/// One worker pass over every source that may run. Logs ids and codes only.
pub async fn tick(st: &AppState) {
    let due = match sqlx::query!(
        r#"SELECT source_id AS "source_id!", owner AS "owner!" FROM pw_mail_sources_to_run()"#
    )
    .fetch_all(&st.pool)
    .await
    {
        Ok(due) => due,
        Err(e) => return drop(AppError::from(e)),
    };
    for d in due {
        if let Err(e) = run_source(st, d.owner, d.source_id, OffsetDateTime::now_utc()).await {
            tracing::warn!(source = %d.source_id, error = ?e, "bank import run failed");
        }
    }
}

/// One run at a time per source: a session-level advisory lock on a connection held for the whole run. A second
/// caller (tick, "run now", dry run) returns `skipped` instead of racing the first. The connection is closed when
/// the run ends in any way (done, error, cancelled, panicked): closing it is what releases the lock, so a
/// pooled connection can never keep it.
pub async fn run_with<F: Fetch>(
    st: &AppState,
    owner: Uuid,
    source_id: Uuid,
    now: OffsetDateTime,
    fetch: &F,
) -> Result<RunReport, AppError> {
    let Some(_lock) = lock(st, owner, source_id).await? else {
        return Ok(RunReport {
            skipped: true,
            ..RunReport::default()
        });
    };
    run_locked(st, owner, source_id, now, fetch).await
}

/// The run lock of one source; None when another run holds it. Ownership is checked first: a foreign id is
/// NotFound whatever else is running.
async fn lock(
    st: &AppState,
    owner: Uuid,
    source_id: Uuid,
) -> Result<Option<sqlx::pool::PoolConnection<sqlx::Postgres>>, AppError> {
    store::source(&mut *as_user(&st.pool, owner).await?, source_id).await?;
    let mut lock = st.pool.acquire().await?;
    lock.close_on_drop();
    let got = sqlx::query_scalar!(
        r#"SELECT pg_try_advisory_lock(hashtextextended($1::text, 0)) AS "got!""#,
        source_id.to_string()
    )
    .fetch_one(&mut *lock)
    .await?;
    Ok(got.then_some(lock))
}

/// Pairs what is already stored (no mailbox read), so a message that waited for an account becomes its entry as
/// soon as the user maps it instead of at the next tick. Books nothing unless the source is active.
pub async fn release(
    st: &AppState,
    owner: Uuid,
    source_id: Uuid,
    now: OffsetDateTime,
) -> Result<RunReport, AppError> {
    let Some(_lock) = lock(st, owner, source_id).await? else {
        // the run in progress, or the next tick, pairs it with the new map
        return Ok(RunReport {
            skipped: true,
            ..RunReport::default()
        });
    };
    let src = store::source(&mut *as_user(&st.pool, owner).await?, source_id).await?;
    let mut report = RunReport::default();
    if src.state == "active" {
        pair_pending(st, owner, now, src.book_from, false, &mut report).await?;
    }
    Ok(report)
}

async fn run_locked<F: Fetch>(
    st: &AppState,
    owner: Uuid,
    source_id: Uuid,
    now: OffsetDateTime,
    fetch: &F,
) -> Result<RunReport, AppError> {
    let src = store::source(&mut *as_user(&st.pool, owner).await?, source_id).await?;
    let secret = store::secret_id(&st.pool, owner).await?;
    // A paused source runs again only once the user saved a different password.
    let mode = match src.state.as_str() {
        "active" | "dry_run" => src.state.clone(),
        // Only an auth pause heals itself; a manual pause stays until the user resumes it.
        "paused"
            if secret.is_some()
                && secret != src.paused_secret_id
                && matches!(
                    src.last_error.as_deref(),
                    Some("auth_failed" | "no_password")
                ) =>
        {
            src.paused_from.clone().ok_or(AppError::Internal)?
        }
        _ => return Ok(RunReport::default()),
    };
    // The decrypted buffer lives only inside this block: it is wiped before the network or the database is touched.
    let password = {
        let Some(raw) = secrets::get(st, Some(owner), "imap_password").await? else {
            return stop(st, owner, &src, &mode, None, now, "no_password", false).await;
        };
        SecretString::from(
            std::str::from_utf8(&raw)
                .map_err(|_| AppError::Internal)?
                .to_owned(),
        )
    };
    let (known, patterns, review) = {
        let mut tx = as_user(&st.pool, owner).await?;
        let known: HashSet<u64> = store::known_msgids(&mut tx).await?.into_iter().collect();
        let map = store::user_map(&mut tx).await?;
        let patterns = store::active_patterns(&mut tx, &map).await?;
        (known, patterns, store::review_templates(&mut tx).await?)
    };
    let mut extra: Vec<String> = patterns.all().map(|p| p.domain.clone()).collect();
    extra.sort();
    extra.dedup();
    let mails = match fetch
        .fetch(&src.address, &password, src.since, &known, &extra)
        .await
    {
        Ok(m) => m,
        Err(MailError::Auth) => {
            return stop(st, owner, &src, &mode, secret, now, "auth_failed", true).await;
        }
        Err(e) => {
            tracing::warn!(source = %source_id, error = %e, "mail fetch failed");
            let mut tx = as_user(&st.pool, owner).await?;
            store::record_run(&mut tx, source_id, now, Some("mail_fetch")).await?;
            tx.commit().await?;
            return Err(AppError::BadGateway("mail_unavailable"));
        }
    };
    drop(password);

    let mut report = RunReport::default();
    let mut tx = as_user(&st.pool, owner).await?;
    if src.state == "paused" {
        store::resume(&mut tx, source_id, &mode).await?;
    }
    for mail in mails.iter().filter(|m| !known.contains(&m.msgid)) {
        let inbound = inbound(mail, &patterns, &review);
        if store::insert_message(&mut tx, source_id, &inbound).await? {
            report.fetched += 1;
            match inbound.outcome {
                "txn" => report.txn += 1,
                "ignored" => report.ignored += 1,
                "unparsed" => report.unparsed += 1,
                _ => report.errors += 1,
            }
        }
    }
    tx.commit().await?;

    let dry = mode == "dry_run";
    // the preview lists every stored mail; only real booking honours the cutoff
    pair_pending(
        st,
        owner,
        now,
        src.book_from.filter(|_| !dry),
        dry,
        &mut report,
    )
    .await?;
    let mut tx = as_user(&st.pool, owner).await?;
    store::record_run(&mut tx, source_id, now, None).await?;
    tx.commit().await?;
    Ok(report)
}

/// The password is missing or was rejected: the source pauses and, when the server refused it, the user is told once
/// per stretch without a successful run (the dedup key carries the last success).
#[allow(clippy::too_many_arguments)]
async fn stop(
    st: &AppState,
    owner: Uuid,
    src: &store::Source,
    mode: &str,
    secret: Option<Uuid>,
    now: OffsetDateTime,
    code: &str,
    notify_user: bool,
) -> Result<RunReport, AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    store::pause(&mut tx, src.id, mode, secret).await?;
    store::record_run(&mut tx, src.id, now, Some(code)).await?;
    if notify_user {
        notify::create(
            &mut tx,
            notify::New {
                kind: notify::Kind::MailPaused,
                name: "",
                ref_kind: None,
                ref_id: None,
                dedup_key: format!(
                    "mail_paused:{}:{}",
                    src.id,
                    src.last_ok_at.map_or(0, |t| t.unix_timestamp())
                ),
            },
            notify::Fanout::All,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(RunReport::default())
}

/// A rejected app password found outside a run (reading one mail): pauses the source and tells the user once, as a
/// run would, so repeated clicks cannot keep logging in to the mailbox with it.
pub async fn pause_rejected(
    st: &AppState,
    owner: Uuid,
    src: &store::Source,
) -> Result<(), AppError> {
    if !matches!(src.state.as_str(), "active" | "dry_run") {
        return Ok(());
    }
    let secret = store::secret_id(&st.pool, owner).await?;
    stop(
        st,
        owner,
        src,
        &src.state,
        secret,
        OffsetDateTime::now_utc(),
        "auth_failed",
        true,
    )
    .await?;
    Ok(())
}

fn inbound(mail: &RawMail, patterns: &store::Active, review: &HashSet<String>) -> Inbound {
    let decoded = parse::decode(&mail.raw).ok();
    let excerpt = decoded.as_ref().map_or_else(String::new, |m| {
        let text = if m.text.trim().is_empty() {
            &m.subject
        } else {
            &m.text
        };
        trunc_chars(&text.split_whitespace().collect::<Vec<_>>().join(" "), 300)
    });
    let bank = decoded
        .as_ref()
        .and_then(|m| m.domain)
        .and_then(senders::bank_of)
        .map(str::to_owned);
    let base = Inbound {
        msgid: mail.msgid,
        internal_date: mail.internal_date,
        bank,
        template: None,
        outcome: "error",
        reason: None,
        excerpt,
        parsed: None,
        occurred_at: None,
    };
    match classify_layers(&mail.raw, &patterns.own, &patterns.shared) {
        Outcome::Txn(p) => Inbound {
            bank: Some(p.bank.to_string()),
            template: Some(p.template.to_string()),
            outcome: "txn",
            parsed: Some(store::txn_json(&p)),
            occurred_at: Some(p.occurred_at),
            ..base
        },
        // An overridable ignore rule the user sends to Review: stored like an unreadable mail, never booked by itself.
        Outcome::Ignored { template, .. }
            if bank_mail::rules::rule_of(&template).is_some_and(|r| {
                r.control == bank_mail::rules::Control::Review && review.contains(r.id)
            }) =>
        {
            Inbound {
                template: Some(template.into()),
                outcome: "unparsed",
                reason: decoded
                    .as_ref()
                    .map(|m| trunc_chars(&parse::family(&m.subject), 300)),
                ..base
            }
        }
        Outcome::Ignored { template, reason } => Inbound {
            template: Some(template.into()),
            outcome: "ignored",
            reason: Some(reason.into()),
            ..base
        },
        Outcome::Unparsed { family, .. } => Inbound {
            outcome: "unparsed",
            reason: Some(trunc_chars(&family, 300)),
            ..base
        },
        // A saved pattern that cannot read a mail it claims: the bank probably changed its format (once per mail,
        // the msgid is stored). The code, not the detail, goes to Review.
        Outcome::Error { template, .. } if template.starts_with("user:") => Inbound {
            bank: template.split(':').nth(1).map(str::to_owned),
            template: Some(template.into()),
            reason: Some("format_changed".into()),
            ..base
        },
        Outcome::Error { template, message } => Inbound {
            template: Some(template.into()),
            reason: Some(trunc_chars(&message, 300)),
            ..base
        },
    }
}

pub(super) fn account_key(txn: &parse::ParsedTxn) -> Option<(String, String, String, String)> {
    let (kind, digits) = match &txn.hint {
        Hint::Card(d) => ("card", d),
        Hint::Account(d) => ("account", d),
        Hint::None => return None,
    };
    Some((
        txn.bank.to_string(),
        kind.into(),
        digits.clone(),
        txn.currency.into(),
    ))
}

/// Pairs every mail that has no movement yet (new ones and the ones still waiting) and books the result.
async fn pair_pending(
    st: &AppState,
    owner: Uuid,
    now: OffsetDateTime,
    book_from: Option<Date>,
    dry_run: bool,
    report: &mut RunReport,
) -> Result<(), AppError> {
    let tz = sqlx::query_scalar!("SELECT timezone FROM app_user WHERE id = $1", owner)
        .fetch_one(&st.pool)
        .await?;
    let (pending, recent, map, patterns) = {
        let mut tx = as_user(&st.pool, owner).await?;
        let pending = store::pending(&mut tx, book_from.map(|d| (d, tz.as_str()))).await?;
        let times: Vec<_> = pending.iter().map(|m| m.txn.occurred_at).collect();
        let recent = store::recent(&mut tx, &times).await?;
        let map = store::account_map(&mut tx).await?;
        (
            pending,
            recent,
            map,
            store::merchant_patterns(&mut tx).await?,
        )
    };
    if pending.is_empty() {
        return Ok(());
    }
    let msg = |s: &store::Stored| Msg {
        msgid: s.msgid,
        txn: s.txn.clone(),
    };
    let new: Vec<Msg> = pending.iter().map(msg).collect();
    let old: Vec<Msg> = recent.iter().map(msg).collect();
    let lookup = |bank: &str, hint: &Hint, currency: &str| {
        let (kind, digits) = match hint {
            Hint::Card(d) => ("card", d),
            Hint::Account(d) => ("account", d),
            Hint::None => return AccountRef::Unmapped,
        };
        let key = (bank.into(), kind.into(), digits.clone(), currency.into());
        match map.get(&key) {
            Some((id, account_currency)) if account_currency == currency => AccountRef::Mapped(*id),
            _ => AccountRef::Unmapped,
        }
    };
    let movements = pair::pair(&new, &old, lookup);
    let mismatch = |msgid: u64| {
        pending
            .iter()
            .find(|m| m.msgid == msgid)
            .and_then(|m| account_key(&m.txn))
            .is_some_and(|k| map.contains_key(&k))
    };
    if dry_run {
        report.preview = preview(st, owner, &patterns, &movements, &new, &mismatch).await?;
    }
    // Movements dated before today (a backlog from an old start date or a catch-up) get one summary, not one notice each.
    let today = crate::state::local_date(now, &tz);
    let mut backlog = Vec::new();
    for movement in movements {
        let applied = apply(st, owner, &patterns, now, dry_run, &movement, &mismatch).await;
        match applied {
            Ok((entries, waiting, booked)) => {
                report.entries_created += entries;
                report.waiting += waiting;
                match booked {
                    Some((id, at)) if crate::state::local_date(at, &tz) < today => backlog.push(id),
                    Some((id, _)) => crate::notify::entry::announce(st, owner, id, None).await,
                    None => {}
                }
            }
            Err(e) => {
                report.errors += 1;
                tracing::warn!(error = ?e, "bank import movement failed");
            }
        }
    }
    match backlog[..] {
        [] => {}
        [id] => crate::notify::entry::announce(st, owner, id, None).await,
        _ => crate::notify::entry::announce_batch(st, owner, &backlog).await,
    }
    Ok(())
}

/// What a real run would do with these movements; reads only (a rule hit is not counted).
async fn preview(
    st: &AppState,
    owner: Uuid,
    patterns: &[PatternRule],
    movements: &[Movement],
    new: &[Msg],
    mismatch: &impl Fn(u64) -> bool,
) -> Result<Vec<Preview>, AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    let mut out = Vec::new();
    for m in movements {
        let (txn, account, status) = match m {
            Movement::Single { txn, account, .. } => {
                let status = if bookable(m) {
                    "would_create"
                } else {
                    "unpaired_transfer"
                };
                (txn, Some(*account), status.to_owned())
            }
            Movement::Waiting { msgid, reason, .. } => {
                let Some(msg) = new.iter().find(|n| n.msgid == *msgid) else {
                    continue;
                };
                let code = match *reason {
                    "Cuenta sin asignar" if mismatch(*msgid) => "currency_mismatch",
                    "Cuenta sin asignar" => "unmapped",
                    other => other,
                };
                (&msg.txn, None, code.to_owned())
            }
            Movement::Transfer {
                from,
                to,
                amount,
                currency,
                occurred_at,
                merchant,
                ..
            } => {
                out.push(Preview {
                    kind: "transfer",
                    account: Some(*from),
                    to_account: Some(*to),
                    bank: None,
                    hint: None,
                    merchant: merchant.clone(),
                    amount: *amount,
                    currency: currency.clone(),
                    occurred_at: *occurred_at,
                    status: "would_create".into(),
                    category: None,
                });
                continue;
            }
            Movement::Merge { .. } | Movement::Upgrade { .. } => continue,
        };
        let kind = if txn.kind == Kind::Expense {
            "expense"
        } else {
            "income"
        };
        out.push(Preview {
            kind: match txn.kind {
                Kind::CardPayment | Kind::InternalTransfer => "transfer",
                _ => kind,
            },
            account,
            to_account: None,
            bank: Some(txn.bank.to_string()),
            hint: match &txn.hint {
                Hint::Card(d) => Some(("card", d.clone())),
                Hint::Account(d) => Some(("account", d.clone())),
                Hint::None => None,
            },
            merchant: txn.merchant.clone(),
            amount: txn.amount,
            currency: txn.currency.to_owned(),
            occurred_at: txn.occurred_at,
            category: if status == "would_create" {
                match store::rule_for(&mut tx, patterns, &txn.merchant, kind, false).await? {
                    Applied::Ambiguous => None,
                    Applied::Rule {
                        category: Some(c), ..
                    } => Some(c),
                    _ => match bank_mail::rules::rule_of(&txn.template) {
                        Some(r) => store::template_category(&mut tx, r.id, kind).await?,
                        None => None,
                    },
                }
            } else {
                None
            },
            status,
        });
    }
    Ok(out)
}

fn movement_msgids(m: &Movement) -> &[u64] {
    match m {
        Movement::Single { msgids, .. } | Movement::Transfer { msgids, .. } => msgids,
        _ => &[],
    }
}

/// Returns (entries created, mails left waiting, the new entry and its date, for the caller to announce).
async fn apply(
    st: &AppState,
    owner: Uuid,
    patterns: &[PatternRule],
    now: OffsetDateTime,
    dry_run: bool,
    movement: &Movement,
    mismatch: &impl Fn(u64) -> bool,
) -> Result<(usize, usize, Option<(Uuid, OffsetDateTime)>), AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    let mut booked = None;
    let out = match movement {
        Movement::Waiting {
            msgid,
            reason,
            related,
        } => {
            let code = match *reason {
                "Cuenta sin asignar" if mismatch(*msgid) => "currency_mismatch",
                "Cuenta sin asignar" => "unmapped",
                other => other,
            };
            store::set_wait(&mut tx, *msgid, code, related).await?;
            (0, 1)
        }
        _ if dry_run => (0, 0),
        Movement::Single { msgids, txn, .. } if !bookable(movement) => {
            let _ = txn;
            for id in msgids {
                store::set_wait(&mut tx, *id, "unpaired_transfer", &[]).await?;
            }
            (0, msgids.len())
        }
        Movement::Single { .. } | Movement::Transfer { .. } => {
            match occurrence_for(&mut tx, patterns, movement).await? {
                Link::Ambiguous => {
                    // several recurring rules fit equally well: Review decides, nothing is guessed
                    let all = movement_msgids(movement);
                    for id in store::unbooked(&mut tx, all).await? {
                        store::set_flag(&mut tx, id, "posible_duplicado", all).await?;
                    }
                    (0, 0)
                }
                link => {
                    let (n, entry, fresh) =
                        book_new(&mut tx, owner, patterns, movement, &link, now).await?;
                    let at = match movement {
                        Movement::Single { txn, .. } => txn.occurred_at,
                        Movement::Transfer { occurred_at, .. } => *occurred_at,
                        _ => now,
                    };
                    // an occurrence the job already made and announced is not announced again
                    booked = fresh.then_some((entry, at));
                    (n, 0)
                }
            }
        }
        Movement::Merge { into_msgid, msgids } => {
            let entry = store::entry_of(&mut tx, *into_msgid).await?;
            let messages = store::message_ids(&mut tx, msgids).await?;
            store::mark_booked(&mut tx, &messages, entry, now).await?;
            (0, 0)
        }
        // shortcut: an upgraded/rebuilt movement is not announced again; the first notice may link to a deleted entry.
        Movement::Upgrade { entry_msgids, into } => {
            // Not bookable, or several rule occurrences fit: nothing is replaced (Review decides). The entries it
            // would replace never fulfil an occurrence (they would not be untouched), so the link does not depend on them.
            let link = if bookable(into) {
                occurrence_for(&mut tx, patterns, into).await?
            } else {
                Link::Ambiguous
            };
            let untouched = if matches!(link, Link::Ambiguous) {
                None
            } else {
                store::lock_imported(&mut tx, entry_msgids)
                    .await?
                    .filter(|a| a.iter().all(|e| e.untouched))
            };
            match untouched {
                Some(affected) => {
                    let ids: Vec<Uuid> = affected.iter().map(|e| e.id).collect();
                    let freed = store::delete_entries(&mut tx, &ids).await?;
                    let (n, entry, _) =
                        book_new(&mut tx, owner, patterns, into, &link, now).await?;
                    store::mark_booked(&mut tx, &freed, Some(entry), now).await?;
                    (n, 0)
                }
                None => {
                    // The user touched an entry (or deleted it): leave everything and let Review decide.
                    let all = movement_msgids(into);
                    for id in store::unbooked(&mut tx, all).await? {
                        store::set_flag(&mut tx, id, "posible_duplicado", all).await?;
                    }
                    (0, 0)
                }
            }
        }
    };
    tx.commit().await?;
    Ok((out.0, out.1, booked))
}

/// A lone card payment or internal transfer is one leg of a transfer: it waits for the other leg.
fn bookable(m: &Movement) -> bool {
    match m {
        Movement::Single { txn, .. } => {
            matches!(txn.kind, Kind::Expense | Kind::Income | Kind::Refund)
        }
        Movement::Transfer { .. } => true,
        _ => false,
    }
}

/// What a booked movement does with the recurring rules of its account.
#[derive(Debug)]
enum Link {
    /// No rule occurrence fits: a plain entry.
    Free,
    Fulfil(Occurrence),
    /// Several fit equally well, or every one that fits by merchant and date is outside its amount margin.
    Ambiguous,
}

#[derive(Debug, Clone)]
struct Occurrence {
    rule: Uuid,
    day: Date,
    /// The occurrence entry, when the job already made it.
    entry: Option<Uuid>,
    /// Signed amount the occurrence plans.
    expected: rust_decimal::Decimal,
    /// Signed amount of the movement.
    amount: rust_decimal::Decimal,
    variable: bool,
    /// The rule's amount margin; `None` = no limit.
    tolerance: Option<rust_decimal::Decimal>,
}

/// Closest amount, then closest date; a tie on both is ambiguous. Only occurrences within their rule's amount
/// margin count; if some fit by date but none by amount, Review decides.
fn pick(found: Vec<Occurrence>, day: Date) -> Link {
    let any = !found.is_empty();
    let mut found: Vec<_> = found
        .into_iter()
        .filter(|o| {
            o.tolerance
                .is_none_or(|t| (o.expected - o.amount).abs() <= t)
        })
        .collect();
    if any && found.is_empty() {
        return Link::Ambiguous;
    }
    let key = |o: &Occurrence| {
        (
            (o.expected - o.amount).abs(),
            (o.day - day).whole_days().abs(),
        )
    };
    found.sort_by_key(key);
    match &found[..] {
        [] => Link::Free,
        [a, b, ..] if key(a) == key(b) => Link::Ambiguous,
        [a, ..] => Link::Fulfil(a.clone()),
    }
}

/// The rule occurrence a Single expense or income fulfils: same account and kind, linked by hand to the importing
/// user's merchant rule for the mail's merchant (`store::recurring_rules`), its date within
/// the rule's `match_days` of the movement's local date, not fulfilled yet. An occurrence not made yet counts only
/// if the job would still make it (a date it already passed without an entry was deleted on purpose).
async fn occurrence_for(
    tx: &mut PgConnection,
    patterns: &[PatternRule],
    movement: &Movement,
) -> Result<Link, AppError> {
    let Movement::Single { account, txn, .. } = movement else {
        return Ok(Link::Free);
    };
    let (kind, signed_kind) = match txn.kind {
        Kind::Expense => ("expense", money::Kind::Expense),
        Kind::Income => ("income", money::Kind::Income),
        _ => return Ok(Link::Free),
    };
    let rules = match store::recurring_rules(tx, patterns, *account, kind, &txn.merchant).await? {
        Linked::Rules(r) => r,
        Linked::Ambiguous => return Ok(Link::Ambiguous),
    };
    if rules.is_empty() {
        return Ok(Link::Free);
    }
    let tz = sqlx::query_scalar!("SELECT timezone FROM app_user WHERE id = pw_uid()")
        .fetch_one(&mut *tx)
        .await?;
    let day = crate::state::local_date(txn.occurred_at, &tz);
    let widest = Duration::days(15);
    let ids: Vec<Uuid> = rules.iter().map(|r| r.id).collect();
    let made =
        store::made_occurrences(tx, &ids, day - widest, day + widest, *account, kind).await?;
    let mut found = Vec::new();
    for r in &rules {
        let Some(freq) = crate::recurrence::Freq::parse(&r.freq) else {
            continue;
        };
        let window = Duration::days(i64::from(r.match_days.max(0)));
        let start = r
            .anchor
            .max(crate::state::local_date(r.created_at, &tz))
            .max(r.done_through.map_or(Date::MIN, |d| d + Duration::days(1)));
        let planned = money::signed(signed_kind, r.amount);
        let amount = money::signed(signed_kind, txn.amount);
        for d in crate::recurrence::occurrences(
            freq,
            r.interval as u32,
            r.anchor,
            r.end_date,
            day - window,
            day + window,
        ) {
            let (entry, expected) = match made.iter().find(|m| m.rule_id == r.id && m.day == d) {
                Some(m) if m.open => (Some(m.id), m.amount),
                Some(_) => continue,
                None if d >= start => (None, r.latest.filter(|_| r.variable).unwrap_or(planned)),
                None => continue,
            };
            found.push(Occurrence {
                rule: r.id,
                day: d,
                entry,
                expected,
                amount,
                variable: r.variable,
                tolerance: r.amount_tolerance,
            });
        }
    }
    Ok(pick(found, day))
}

/// Creates the entries of a Single or Transfer (or fulfils the rule occurrence `link` names) and marks all its
/// mails booked. Returns (entries created, the entry the mails point at: the single entry, or the outgoing leg,
/// whether that entry is new).
async fn book_new(
    tx: &mut PgConnection,
    owner: Uuid,
    patterns: &[PatternRule],
    movement: &Movement,
    link: &Link,
    now: OffsetDateTime,
) -> Result<(usize, Uuid, bool), AppError> {
    let msgids = movement_msgids(movement);
    let first = *msgids.first().ok_or(AppError::Internal)?;
    let messages = store::message_ids(tx, msgids).await?;
    if !store::claim(tx, &messages, now).await? {
        // a concurrent run booked one of these mails first: roll this movement back
        return Err(AppError::Conflict("already_booked"));
    }
    let primary = store::message_ids(tx, &[first]).await?.first().copied();
    let key = Some(format!("mail:{first}"));
    if let (Movement::Single { txn, .. }, Link::Fulfil(o)) = (movement, link) {
        let amount = o.amount;
        // a fixed rule's other amount (a new price, a bonus) is linked but waits in "Por revisar", unless the
        // rule has an amount margin (pick only links within it)
        let review_state = if o.variable || amount == o.expected || o.tolerance.is_some() {
            "none"
        } else {
            "unreviewed"
        };
        let (count, entry) = match o.entry {
            Some(id) => {
                store::fulfil_occurrence(tx, id, amount, txn.occurred_at, primary, review_state)
                    .await?;
                (0, id)
            }
            None => {
                let id = store::insert_occurrence(
                    tx,
                    o.rule,
                    o.day,
                    amount,
                    txn.occurred_at,
                    key,
                    primary,
                    review_state,
                )
                .await?;
                (1, id)
            }
        };
        store::mark_booked(tx, &messages, Some(entry), now).await?;
        return Ok((count, entry, count == 1));
    }
    let (count, entry, ids) = match movement {
        Movement::Single { account, txn, .. } => {
            let (kind, signed_kind) = if txn.kind == Kind::Expense {
                ("expense", money::Kind::Expense)
            } else {
                ("income", money::Kind::Income)
            };
            // merchant rule > the user's default category of the built-in rule > none; overlapping patterns: none
            let applied = store::rule_for(tx, patterns, &txn.merchant, kind, true).await?;
            let ambiguous = applied == Applied::Ambiguous;
            let (category, tags) = match applied {
                Applied::Rule { category, tags } => (category, tags),
                _ => (None, Vec::new()),
            };
            let category = match (category, bank_mail::rules::rule_of(&txn.template)) {
                (None, Some(r)) if !ambiguous => store::template_category(tx, r.id, kind).await?,
                (c, _) => c,
            };
            let review_state = if category.is_some() || !tags.is_empty() {
                "guessed"
            } else {
                "unreviewed"
            };
            let id = store::insert_entry(
                tx,
                owner,
                &NewEntry {
                    account: *account,
                    kind,
                    amount: money::signed(signed_kind, txn.amount),
                    currency: txn.currency,
                    occurred_at: txn.occurred_at,
                    description: &trunc_chars(&txn.merchant, 500),
                    key,
                    message: primary,
                    category,
                    review_state,
                    original: None,
                },
            )
            .await?;
            if !tags.is_empty() {
                store::insert_tags(tx, id, &tags).await?;
            }
            (1, id, vec![id])
        }
        Movement::Transfer {
            from,
            to,
            amount,
            currency,
            occurred_at,
            merchant,
            ..
        } => {
            let description = trunc_chars(merchant, 500);
            let leg = |account, amount, key, message| NewEntry {
                account,
                kind: "transfer",
                amount,
                currency,
                occurred_at: *occurred_at,
                description: &description,
                key,
                message,
                category: None,
                review_state: "unreviewed",
                original: None,
            };
            let out = store::insert_entry(
                tx,
                owner,
                &leg(*from, money::outflow(*amount), key, primary),
            )
            .await?;
            let inn = store::insert_entry(tx, owner, &leg(*to, *amount, None, None)).await?;
            store::link_pair(tx, out, inn).await?;
            (2, out, vec![out, inn])
        }
        _ => return Err(AppError::Internal),
    };
    store::seal(tx, &ids).await?;
    store::mark_booked(tx, &messages, Some(entry), now).await?;
    Ok((count, entry, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{self, make_user};
    use sqlx::PgPool;
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    struct Fake {
        mails: Mutex<Vec<RawMail>>,
        auth_fails: Mutex<bool>,
        calls: AtomicUsize,
        delay: std::time::Duration,
    }

    impl Fake {
        fn new() -> Self {
            Fake {
                mails: Mutex::default(),
                auth_fails: Mutex::new(false),
                calls: AtomicUsize::new(0),
                delay: std::time::Duration::ZERO,
            }
        }

        /// A committed anonymised fixture, delivered under `msgid` at `internal_date`.
        fn add(&self, bank: &str, name: &str, msgid: u64) {
            self.add_replacing(bank, name, msgid, "", "");
        }

        /// Same, with a text replacement in the raw mail (a synthetic currency variant of a real shape).
        fn add_replacing(&self, bank: &str, name: &str, msgid: u64, from: &str, to: &str) {
            let path = format!(
                "{}/../bank_mail/tests/fixtures/{bank}/{name}.fixture.txt",
                env!("CARGO_MANIFEST_DIR")
            );
            self.mails.lock().unwrap().push(RawMail {
                msgid,
                internal_date: OffsetDateTime::now_utc(),
                raw: if from.is_empty() {
                    std::fs::read(path).unwrap()
                } else {
                    std::fs::read_to_string(path)
                        .unwrap()
                        .replace(from, to)
                        .into_bytes()
                },
            });
        }
    }

    impl Fetch for Fake {
        // Returns every mail every time, known or not: the importer must not double-store.
        async fn fetch(
            &self,
            _: &str,
            _: &SecretString,
            _: Date,
            _: &HashSet<u64>,
            _: &[String],
        ) -> Result<Vec<RawMail>, MailError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            if *self.auth_fails.lock().unwrap() {
                return Err(MailError::Auth);
            }
            Ok(self
                .mails
                .lock()
                .unwrap()
                .iter()
                .map(|m| RawMail {
                    msgid: m.msgid,
                    internal_date: m.internal_date,
                    raw: m.raw.clone(),
                })
                .collect())
        }

        async fn sender_list(
            &self,
            _: &str,
            _: &SecretString,
            _: &str,
            _: Date,
        ) -> Result<Vec<SenderMail>, MailError> {
            Ok(vec![])
        }

        async fn sender_mails(
            &self,
            _: &str,
            _: &SecretString,
            _: &str,
            _: Date,
            _: Option<&[u64]>,
        ) -> Result<Vec<RawMail>, MailError> {
            Ok(vec![])
        }

        async fn one(
            &self,
            _: &str,
            _: &SecretString,
            msgid: u64,
        ) -> Result<Option<Vec<u8>>, MailError> {
            Ok(self
                .mails
                .lock()
                .unwrap()
                .iter()
                .find(|m| m.msgid == msgid)
                .map(|m| m.raw.clone()))
        }

        async fn count(&self, _: &str, _: &SecretString, _: Date) -> Result<usize, MailError> {
            if *self.auth_fails.lock().unwrap() {
                return Err(MailError::Auth);
            }
            Ok(self.mails.lock().unwrap().len())
        }

        async fn others(
            &self,
            _: &str,
            _: &SecretString,
            _: Date,
        ) -> Result<Vec<(&'static str, usize)>, MailError> {
            Ok(Vec::new())
        }
    }

    /// `#[sqlx::test]` pools are children of one master pool capped at 20 connections for the whole process. A run
    /// holds a second connection for its lock, so a dozen of these tests at once starve each other (and the
    /// other tests); they take turns instead.
    use crate::bank_import::ONE_AT_A_TIME;

    struct Env {
        _turn: tokio::sync::MutexGuard<'static, ()>,
        st: AppState,
        owner: Uuid,
        source: Uuid,
    }

    async fn setup(pool: PgPool, state: &str) -> Env {
        let turn = ONE_AT_A_TIME.lock().await;
        let st = testutil::state(pool);
        let owner = make_user(&st, "o@x.io", testutil::PW, false).await;
        let mut tx = as_user(&st.pool, owner).await.unwrap();
        let source = sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, state, since) VALUES ($1, 'm@x.io', $2, '2025-01-01') RETURNING id",
            owner,
            state
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        secrets::put(&st, Some(owner), "imap_password", b"pw-one")
            .await
            .unwrap();
        Env {
            _turn: turn,
            st,
            owner,
            source,
        }
    }

    async fn account(e: &Env, name: &str, currency: &str) -> Uuid {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, $2, $3) RETURNING id",
            e.owner,
            name,
            currency
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn map(e: &Env, bank: &str, kind: &str, digits: &str, currency: &str, account: Uuid) {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO account_map (owner_id, bank, hint_kind, digits, currency, account_id) VALUES ($1, $2, $3, $4, $5, $6)",
            e.owner,
            bank,
            kind,
            digits,
            currency,
            account
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn run(e: &Env, f: &Fake) -> RunReport {
        run_with(&e.st, e.owner, e.source, OffsetDateTime::now_utc(), f)
            .await
            .unwrap()
    }

    /// Counts through the owner's RLS scope.
    async fn owned(e: &Env, what: &str) -> i64 {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        match what {
            "entry" => sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM entry"#),
            "transfer" => {
                sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM entry WHERE kind = 'transfer'"#)
            }
            "income" => {
                sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM entry WHERE kind = 'income'"#)
            }
            "message" => sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM inbound_message"#),
            _ => unreachable!(),
        }
        .fetch_one(&mut *tx)
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rerun_is_idempotent(pool: PgPool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        let first = run(&e, &f).await;
        assert_eq!((first.fetched, first.txn, first.entries_created), (1, 1, 1));
        let second = run(&e, &f).await;
        assert_eq!(second, RunReport::default());
        assert_eq!(
            (owned(&e, "message").await, owned(&e, "entry").await),
            (1, 1)
        );
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let r =
            sqlx::query!("SELECT amount, review_state, category_id, inbound_message_id FROM entry")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(r.amount.to_string(), "-32339.5100");
        assert_eq!(r.review_state, "unreviewed");
        assert!(r.category_id.is_none() && r.inbound_message_id.is_some());
    }

    /// A purge keeps the booked mail rows (booked_at set, entry_id null), so a rerun books nothing.
    async fn purge_then_rerun(pool: PgPool, one_account: bool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let p =
            crate::routes::purge::delete_movements(&mut tx, e.owner, one_account.then_some(acct))
                .await
                .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(p.movements, 1);
        assert_eq!(owned(&e, "entry").await, 0);
        assert_eq!(run(&e, &f).await, RunReport::default());
        assert_eq!(
            (owned(&e, "message").await, owned(&e, "entry").await),
            (1, 0)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purged_all_movements_are_not_booked_again(pool: PgPool) {
        purge_then_rerun(pool, false).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purged_account_movements_are_not_booked_again(pool: PgPool) {
        purge_then_rerun(pool, true).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn booking_announces_the_entry_once(pool: PgPool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        sqlx::query("UPDATE app_user SET notify_entries = true, language = 'es' WHERE id = $1")
            .bind(e.owner)
            .execute(&e.st.pool)
            .await
            .unwrap();
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        run(&e, &f).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let names =
            sqlx::query_scalar!("SELECT name FROM notification WHERE kind = 'entry_created'")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert_eq!(names.len(), 1);
        let text =
            crate::notify::message::render(crate::notify::Kind::EntryCreated, &names[0], "es");
        assert!(
            text.starts_with("\u{2212}₡32\u{a0}339,51") && text.ends_with("· BAC"),
            "{text}"
        );
    }

    async fn entry_notices(e: &Env) -> Vec<String> {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query_scalar!(
            "SELECT name FROM notification WHERE kind = 'entry_created' ORDER BY created_at"
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap()
        .iter()
        .map(|n| crate::notify::message::render(crate::notify::Kind::EntryCreated, n, "es"))
        .collect()
    }

    async fn notifying_env(pool: PgPool) -> Env {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        sqlx::query("UPDATE app_user SET notify_entries = true, language = 'es' WHERE id = $1")
            .bind(e.owner)
            .execute(&e.st.pool)
            .await
            .unwrap();
        e
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn old_backlog_gets_one_summary(pool: PgPool) {
        let e = notifying_env(pool).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        f.add("bac", "purchase-6", 12);
        let r = run(&e, &f).await;
        assert_eq!(r.entries_created, 2, "{r:?}");
        assert_eq!(
            entry_notices(&e).await,
            ["2 movimientos importados \u{b7} BAC"]
        );
        run(&e, &f).await;
        assert_eq!(entry_notices(&e).await.len(), 1);
    }

    #[test]
    fn mail_time_month_parses_in_every_month() {
        let raw = std::fs::read_to_string(format!(
            "{}/../bank_mail/tests/fixtures/bac/purchase-1.fixture.txt",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        assert!(raw.contains("Nov 9, 2023, 18:29"));
        for m in 1..=12u8 {
            let at = time::Date::from_calendar_date(2024, m.try_into().unwrap(), 15)
                .unwrap()
                .with_hms(12, 0, 0)
                .unwrap()
                .assume_utc();
            let raw = raw.replace("Nov 9, 2023, 18:29", &mail_time(at));
            assert!(
                matches!(
                    bank_mail::parse::classify(raw.as_bytes()),
                    bank_mail::parse::Outcome::Txn(_)
                ),
                "month {m}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn todays_movement_gets_its_own_notice(pool: PgPool) {
        let e = notifying_env(pool).await;
        let f = Fake::new();
        // Costa Rica is UTC-6: the mail's local date, set to the current local time
        let today = mail_time(OffsetDateTime::now_utc());
        f.add_replacing("bac", "purchase-1", 11, "Nov 9, 2023, 18:29", &today);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        let notices = entry_notices(&e).await;
        assert_eq!(notices.len(), 1);
        assert!(notices[0].starts_with("\u{2212}"), "{notices:?}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unmapped_waits(pool: PgPool) {
        let e = setup(pool, "active").await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        let r = run(&e, &f).await;
        assert_eq!((r.entries_created, r.waiting), (0, 1));
        assert_eq!(owned(&e, "entry").await, 0);
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let w = sqlx::query_scalar!("SELECT wait_reason FROM inbound_message")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(w.as_deref(), Some("unmapped"));
        drop(tx);
        // mapping the hint releases the waiting mail, once
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        assert_eq!(run(&e, &f).await.entries_created, 1);
        assert_eq!(run(&e, &f).await.entries_created, 0);
        assert_eq!(owned(&e, "entry").await, 1);
    }

    async fn card_with_last4(e: &Env, name: &str, currency: &str, last4: &str) -> Uuid {
        let id = account(e, name, currency).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE account SET type = 'card', last4 = $2 WHERE id = $1",
            id,
            last4
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn booked_into(e: &Env) -> Vec<Uuid> {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query_scalar!("SELECT account_id FROM entry")
            .fetch_all(&mut *tx)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last4_without_bank_books_when_unique_and_same_currency(pool: PgPool) {
        let e = setup(pool, "active").await;
        // the USD account with the same digits does not make the CRC one ambiguous
        card_with_last4(&e, "USD card", "USD", "1111").await;
        let crc = card_with_last4(&e, "CRC card", "CRC", "1111").await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        assert_eq!(booked_into(&e).await, vec![crc]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last4_without_bank_ambiguous_stays_in_review(pool: PgPool) {
        let e = setup(pool, "active").await;
        card_with_last4(&e, "One", "CRC", "1111").await;
        card_with_last4(&e, "Two", "CRC", "1111").await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        let r = run(&e, &f).await;
        assert_eq!((r.entries_created, r.waiting), (0, 1));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn explicit_map_beats_last4_fallback(pool: PgPool) {
        let e = setup(pool, "active").await;
        card_with_last4(&e, "Fallback", "CRC", "1111").await;
        let mapped = account(&e, "Mapped", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", mapped).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        assert_eq!(booked_into(&e).await, vec![mapped]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn saving_last4_and_bank_on_an_account_releases_the_waiting_mail(pool: PgPool) {
        let e = setup(pool, "active").await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.waiting, 1);
        let acct = account(&e, "Visa", "CRC").await;
        let app = crate::app(e.st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "o@x.io", testutil::PW).await;
        let (s, _, b) = testutil::call(
            app,
            axum::http::Method::PATCH,
            &format!("/api/accounts/{acct}"),
            Some(&c),
            Some(serde_json::json!({"type": "card", "last4": "1111", "bank": "BAC"})),
        )
        .await;
        assert_eq!(s, axum::http::StatusCode::OK, "{b}");
        assert_eq!(owned(&e, "entry").await, 1);
        assert_eq!(booked_into(&e).await, vec![acct]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn currency_mismatch_waits(pool: PgPool) {
        let e = setup(pool, "active").await;
        let usd = account(&e, "USD", "USD").await;
        map(&e, "BAC", "card", "1111", "CRC", usd).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let w = sqlx::query_scalar!("SELECT wait_reason FROM inbound_message")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            (w.as_deref(), owned(&e, "entry").await),
            (Some("currency_mismatch"), 0)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn eur_purchase_books_into_an_eur_account(pool: PgPool) {
        let e = setup(pool, "active").await;
        let eur = account(&e, "EUR", "EUR").await;
        map(&e, "BAC", "card", "1111", "EUR", eur).await;
        let f = Fake::new();
        f.add_replacing("bac", "purchase-2", 11, "USD 77.62", "EUR 12.00");
        assert_eq!(run(&e, &f).await.entries_created, 1);
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let r = sqlx::query!("SELECT amount, currency FROM entry")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            (r.amount.to_string(), r.currency),
            ("-12.0000".into(), "EUR".into())
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn eur_purchase_on_a_crc_account_waits(pool: PgPool) {
        let e = setup(pool, "active").await;
        let crc = account(&e, "CRC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", crc).await;
        let f = Fake::new();
        f.add_replacing("bac", "purchase-2", 11, "USD 77.62", "EUR 12.00");
        let r = run(&e, &f).await;
        assert_eq!((r.entries_created, r.waiting), (0, 1));
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let w = sqlx::query_scalar!("SELECT wait_reason FROM inbound_message")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(w.as_deref(), Some("unmapped"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rule_hit_is_guessed(pool: PgPool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let cat = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Comida', 'expense') RETURNING id",
            e.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, category_id, origin) VALUES ($1, $2, $3, 'manual')",
            e.owner,
            "comercio prueba 1",
            cat
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let r = sqlx::query!("SELECT review_state, category_id FROM entry")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            (r.review_state.as_str(), r.category_id),
            ("guessed", Some(cat))
        );
        let hits = sqlx::query_scalar!("SELECT hits FROM bank_rule")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(hits, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn mails_before_book_from_are_stored_never_booked(pool: PgPool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let set = |d: &'static str| {
            let (pool, owner, source) = (e.st.pool.clone(), e.owner, e.source);
            async move {
                let mut tx = as_user(&pool, owner).await.unwrap();
                sqlx::query("UPDATE mail_source SET book_from = $2::date WHERE id = $1")
                    .bind(source)
                    .bind(d)
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            }
        };
        set("2099-01-01").await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        let r = run(&e, &f).await;
        assert_eq!(
            (
                r.txn,
                r.entries_created,
                owned(&e, "message").await,
                owned(&e, "entry").await
            ),
            (1, 0, 1, 0)
        );
        set("2000-01-01").await;
        run(&e, &f).await;
        assert_eq!(owned(&e, "entry").await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn dry_run_writes_no_entries(pool: PgPool) {
        let e = setup(pool, "dry_run").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        let r = run(&e, &f).await;
        assert_eq!((r.fetched, r.txn, r.entries_created), (1, 1, 0));
        assert_eq!(
            (owned(&e, "message").await, owned(&e, "entry").await),
            (1, 0)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn auth_failure_pauses_and_notifies_once(pool: PgPool) {
        let e = setup(pool, "active").await;
        let f = Fake::new();
        *f.auth_fails.lock().unwrap() = true;
        run(&e, &f).await;
        let state = |e: &Env| {
            let pool = e.st.pool.clone();
            let (owner, source) = (e.owner, e.source);
            async move {
                let mut tx = as_user(&pool, owner).await.unwrap();
                let s = sqlx::query_scalar!("SELECT state FROM mail_source WHERE id = $1", source)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                let n = sqlx::query_scalar!(
                    r#"SELECT count(*) AS "n!" FROM notification WHERE kind = 'mail_paused'"#
                )
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                (s, n)
            }
        };
        assert_eq!(state(&e).await, ("paused".to_string(), 1));
        // paused: no retry while the password is unchanged
        run(&e, &f).await;
        assert_eq!(f.calls.load(Ordering::SeqCst), 1);
        // changed but wrong again: tried once more, still one notice
        secrets::put(&e.st, Some(e.owner), "imap_password", b"pw-two")
            .await
            .unwrap();
        run(&e, &f).await;
        assert_eq!(f.calls.load(Ordering::SeqCst), 2);
        assert_eq!(state(&e).await, ("paused".to_string(), 1));
        // fixed: the next run resumes
        secrets::put(&e.st, Some(e.owner), "imap_password", b"pw-three")
            .await
            .unwrap();
        *f.auth_fails.lock().unwrap() = false;
        run(&e, &f).await;
        assert_eq!(state(&e).await, ("active".to_string(), 1));
    }

    /// A BAC purchase booked as one expense (mail 11) on `a`; `upgrade` then turns it into a transfer a -> b as `pair`
    /// would when a user's internal-transfer pattern read a second mail (22) of the same movement.
    async fn purchase_then_transfer(e: &Env) -> (Uuid, Uuid) {
        let a = account(e, "BAC out", "CRC").await;
        let b = account(e, "BAC in", "CRC").await;
        map(e, "BAC", "card", "1111", "CRC", a).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(e, &f).await.entries_created, 1);
        (a, b)
    }

    async fn upgrade(e: &Env, a: Uuid, b: Uuid) {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome)
             VALUES ($1, $2, 22, now(), 'ignored')",
            e.owner,
            e.source
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let up = Movement::Upgrade {
            entry_msgids: vec![11],
            into: Box::new(Movement::Transfer {
                msgids: vec![22],
                from: a,
                to: b,
                amount: "32339.51".parse().unwrap(),
                currency: "CRC".into(),
                occurred_at: time::OffsetDateTime::now_utc(),
                merchant: "Traslado".into(),
            }),
        };
        apply(
            &e.st,
            e.owner,
            &[],
            OffsetDateTime::now_utc(),
            false,
            &up,
            &|_| false,
        )
        .await
        .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_own_bank_domain_pattern_reads_an_unknown_mail_at_import(pool: PgPool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "baccredomatic.com", "card", "4444", "CRC", acct).await;
        let pat = serde_json::json!({"domain":"baccredomatic.com","subject_regex":"(?i)^traslado propio","money_format":"us",
            "kind":"internal_transfer","ignore_reason":null,"fields":{"amount":{"label":"Monto"},"currency":{"fixed":"CRC"},
            "date":{"regex":"Fecha: (\\S+)"},"time":null,"merchant":{"label":"Comercio"},
            "hint":{"kind":"card","regex":"terminada en (\\d+)"}}});
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO bank_pattern (domain, pattern, created_by, shared) VALUES ('baccredomatic.com', $1, $2, false)",
            pat,
            e.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let f = Fake::new();
        // the sender is built at run time so no bank address sits in the source
        let raw = format!("From: avisos{}baccredomatic.com\r\nSubject: Traslado propio\r\nDate: Mon, 10 Nov 2025 12:00:00 +0000\r\nContent-Type: text/plain\r\n\r\nMonto: CRC 5000.00\r\nFecha: 10/11/2025\r\nComercio: Traslado\r\nterminada en 4444\r\n", '@').into_bytes();
        f.mails.lock().unwrap().push(RawMail {
            msgid: 31,
            internal_date: OffsetDateTime::now_utc(),
            raw,
        });
        // read by the own pattern (txn), then waiting for its other leg: a user pattern carries no bare reference, so
        // pair() cannot link it (shortcut of the pattern layer; the mail stays in Review)
        assert_eq!(run(&e, &f).await.entries_created, 0);
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let row = sqlx::query!("SELECT outcome, wait_reason FROM inbound_message")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            (row.outcome.as_str(), row.wait_reason.as_deref()),
            ("txn", Some("unpaired_transfer"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn late_mirror_pairs(pool: PgPool) {
        let e = setup(pool, "active").await;
        let (a, b) = purchase_then_transfer(&e).await;
        upgrade(&e, a, b).await;
        // one movement: the expense became a transfer a -> b, nothing else
        assert_eq!(
            (owned(&e, "entry").await, owned(&e, "transfer").await),
            (2, 2)
        );
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let legs = sqlx::query!("SELECT account_id, amount FROM entry ORDER BY amount")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(
            (
                legs[0].account_id,
                legs[1].account_id,
                legs[1].amount.to_string()
            ),
            (a, b, "32339.5100".to_string())
        );
        let booked = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM inbound_message WHERE entry_id IS NOT NULL AND booked_at IS NOT NULL"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(booked, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn edited_entry_is_not_replaced(pool: PgPool) {
        let e = setup(pool, "active").await;
        let (a, b) = purchase_then_transfer(&e).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!("UPDATE entry SET description = 'mi cambio'")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        upgrade(&e, a, b).await;
        assert_eq!(
            (owned(&e, "entry").await, owned(&e, "transfer").await),
            (1, 0)
        );
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let flagged = sqlx::query_scalar!(
            "SELECT x_gm_msgid FROM inbound_message WHERE flag = 'posible_duplicado'"
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(flagged, [22]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn installment_entry_is_never_replaced_by_a_late_mirror(pool: PgPool) {
        let e = setup(pool, "active").await;
        let (a, b) = purchase_then_transfer(&e).await;
        // the bank-booked entry (still unreviewed, signature intact) becomes cuota 1 of a plan
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let plan = sqlx::query_scalar!(
            "INSERT INTO installment_plan (account_id, total, currency, n, first_date, created_by)
             SELECT account_id, 100, currency, 2, '2026-01-01', pw_uid() FROM entry RETURNING id"
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE entry SET installment_plan_id = $1, installment_no = 1",
            plan
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        upgrade(&e, a, b).await;
        // the second mail did not delete it: same single entry, flagged for Review
        assert_eq!(
            (owned(&e, "entry").await, owned(&e, "transfer").await),
            (1, 0)
        );
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let left = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM entry WHERE installment_plan_id = $1"#,
            plan
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(left, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn merge_points_the_new_mail_at_the_existing_entry(pool: PgPool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        f.add("bac", "purchase-2", 12);
        // a second mail that `pair` would merge: drive `apply` with the movement it returns for a mirror
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome)
             VALUES ($1, $2, 12, now(), 'ignored')",
            e.owner,
            e.source
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let merge = Movement::Merge {
            into_msgid: 11,
            msgids: vec![12],
        };
        apply(
            &e.st,
            e.owner,
            &[],
            OffsetDateTime::now_utc(),
            false,
            &merge,
            &|_| false,
        )
        .await
        .unwrap();
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let same = sqlx::query_scalar!(
            r#"SELECT count(DISTINCT entry_id) AS "n!" FROM inbound_message WHERE x_gm_msgid IN (11, 12)"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(same, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn overlapping_runs_one_books_the_other_skips(pool: PgPool) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let mut f = Fake::new();
        f.delay = std::time::Duration::from_millis(400);
        f.add("bac", "purchase-1", 11);
        let (a, b) = tokio::join!(run(&e, &f), run(&e, &f));
        assert!(a.skipped != b.skipped);
        assert_eq!(a.entries_created + b.entries_created, 1);
        assert_eq!(f.calls.load(Ordering::SeqCst), 1);
        assert_eq!(owned(&e, "entry").await, 1);
        // the lock is released: a later run goes ahead
        assert!(!run(&e, &f).await.skipped);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_lost_claim_books_nothing(pool: PgPool) {
        let e = setup(pool, "dry_run").await;
        let acct = account(&e, "BAC", "CRC").await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        f.add("bac", "purchase-2", 12);
        run(&e, &f).await;
        let txn = |id: u64| {
            let raw = f
                .mails
                .lock()
                .unwrap()
                .iter()
                .find(|m| m.msgid == id)
                .unwrap()
                .raw
                .clone();
            match parse::classify(&raw) {
                Outcome::Txn(t) => t,
                o => panic!("{o:?}"),
            }
        };
        let single = |msgids: Vec<u64>| Movement::Single {
            txn: txn(msgids[0]),
            msgids,
            account: acct,
        };
        // two runs that grouped the mails differently: the second finds mail 11 already taken
        apply(
            &e.st,
            e.owner,
            &[],
            OffsetDateTime::now_utc(),
            false,
            &single(vec![11]),
            &|_| false,
        )
        .await
        .unwrap();
        let second = apply(
            &e.st,
            e.owner,
            &[],
            OffsetDateTime::now_utc(),
            false,
            &single(vec![12, 11]),
            &|_| false,
        )
        .await;
        assert!(matches!(second, Err(AppError::Conflict("already_booked"))));
        assert_eq!(owned(&e, "entry").await, 1);
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let open = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM inbound_message WHERE x_gm_msgid = 12 AND booked_at IS NULL"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(open, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manual_pause_is_not_undone_by_a_new_password(pool: PgPool) {
        let e = setup(pool, "active").await;
        let f = Fake::new();
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE mail_source SET state = 'paused', paused_from = 'active' WHERE id = $1",
            e.source
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        run(&e, &f).await;
        secrets::put(&e.st, Some(e.owner), "imap_password", b"pw-new")
            .await
            .unwrap();
        run(&e, &f).await;
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_user_session_cannot_list_sources_or_run_a_foreign_one(pool: PgPool) {
        let e = setup(pool, "active").await;
        let other = make_user(&e.st, "p@x.io", testutil::PW, false).await;
        let job = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM pw_mail_sources_to_run()"#)
            .fetch_one(&e.st.pool)
            .await
            .unwrap();
        assert_eq!(job, 1);
        let mut tx = as_user(&e.st.pool, other).await.unwrap();
        let seen = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM pw_mail_sources_to_run()"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(seen, 0);
        drop(tx);
        let f = Fake::new();
        let r = run_with(&e.st, other, e.source, OffsetDateTime::now_utc(), &f).await;
        assert!(matches!(r, Err(AppError::NotFound)));
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_cancelled_run_releases_the_lock(pool: PgPool) {
        let e = setup(pool, "active").await;
        let mut slow = Fake::new();
        slow.delay = std::time::Duration::from_secs(30);
        let cut = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            run_with(&e.st, e.owner, e.source, OffsetDateTime::now_utc(), &slow),
        )
        .await;
        assert!(cut.is_err());
        // the dropped run's connection closes in the background; the lock goes with it
        let f = Fake::new();
        let mut skipped = true;
        for _ in 0..40 {
            skipped = run(&e, &f).await.skipped;
            if !skipped {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(!skipped);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_foreign_id_is_not_found_even_while_the_source_runs(pool: PgPool) {
        let e = setup(pool, "active").await;
        let other = make_user(&e.st, "q@x.io", testutil::PW, false).await;
        let mut slow = Fake::new();
        slow.delay = std::time::Duration::from_millis(500);
        let quick = Fake::new();
        let (mine, theirs) = tokio::join!(run(&e, &slow), async {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            run_with(&e.st, other, e.source, OffsetDateTime::now_utc(), &quick).await
        });
        assert!(!mine.skipped);
        assert!(matches!(theirs, Err(AppError::NotFound)));
    }

    // Recurring-rule occurrences fulfilled by the bank movement. Synthetic mails: the BAC purchase fixture
    // (COMERCIO PRUEBA 1, CRC 32 339.51, 09/11/2023 18:29 local) reworded.

    /// The merchant rule's text as typed (other spacing and case than the mail); `recurring_rule` links to it.
    const RULE_TEXT: &str = "Comercio  prueba 1";

    async fn rule_env(pool: PgPool) -> (Env, Uuid) {
        let e = setup(pool, "active").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        (e, acct)
    }

    /// A monthly rule made long before the mails, so the job would make every date from `anchor` on.
    async fn recurring_rule(
        e: &Env,
        acct: Uuid,
        kind: &str,
        amount: &str,
        anchor: &str,
        variable: bool,
        text: &str,
    ) -> Uuid {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO recurrence_rule (account_id, kind, amount, currency, description, variable, freq, anchor,
                                          created_at, created_by)
             SELECT $1, $2, $3, currency, $4, $5, 'monthly', $6, '2023-01-01', pw_uid() FROM account WHERE id = $1
             RETURNING id",
            acct,
            kind,
            amount.parse::<rust_decimal::Decimal>().unwrap(),
            text,
            variable,
            crate::testutil::day(&anchor)
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        link(e, e.owner, id, text).await;
        id
    }

    /// Links `rule` by hand to `user`'s merchant rule for `merchant` (made without a category if missing).
    async fn link(e: &Env, user: Uuid, rule: Uuid, merchant: &str) -> Uuid {
        let mut tx = as_user(&e.st.pool, user).await.unwrap();
        let bank_rule = sqlx::query_scalar!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, origin) VALUES (pw_uid(), $1, 'manual')
             ON CONFLICT (owner_id, merchant_norm) DO UPDATE SET origin = 'manual' RETURNING id",
            store::normalise_merchant(merchant)
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = $2 WHERE id = $1",
            rule,
            bank_rule
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        bank_rule
    }

    async fn unlink(e: &Env, rule: Uuid) {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = NULL WHERE id = $1",
            rule
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// The recurring job's tick for the owner at `now`; returns the occurrences it created.
    async fn job(e: &Env, now: &str) -> usize {
        let u = sqlx::query!(
            "SELECT timezone, language, monthly_report, month_start_day FROM app_user WHERE id = $1",
            e.owner
        )
        .fetch_one(&e.st.pool)
        .await
        .unwrap();
        let u = crate::notify::triggers::TickUser {
            id: e.owner,
            timezone: u.timezone,
            language: u.language,
            monthly_report: u.monthly_report,
            month_start_day: u.month_start_day,
        };
        crate::notify::triggers::recurring(&e.st, &u, crate::testutil::at(now))
            .await
            .unwrap()
    }

    #[derive(Debug)]
    struct Booked {
        id: Uuid,
        amount: String,
        rule: Option<Uuid>,
        day: Option<String>,
        review: String,
        mail: bool,
        time_known: bool,
        at: OffsetDateTime,
    }

    async fn booked(e: &Env) -> Vec<Booked> {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            r#"SELECT id, amount, rule_id, occurrence_date::text AS day, review_state, time_known, occurred_at,
                      inbound_message_id IS NOT NULL AS "mail!"
               FROM entry ORDER BY occurrence_date NULLS LAST, occurred_at"#
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap()
        .into_iter()
        .map(|r| Booked {
            id: r.id,
            amount: r.amount.to_string(),
            rule: r.rule_id,
            day: r.day,
            review: r.review_state,
            mail: r.mail,
            time_known: r.time_known,
            at: r.occurred_at,
        })
        .collect()
    }

    /// The BAC fixture as another synthetic mail: its own authorisation code, amount and local time.
    fn bac_mail(f: &Fake, msgid: u64, auth: &str, amount: &str, when: &str) {
        bac_mail_of(f, msgid, auth, amount, when, "COMERCIO PRUEBA 1");
    }

    fn bac_mail_of(f: &Fake, msgid: u64, auth: &str, amount: &str, when: &str, merchant: &str) {
        let path = format!(
            "{}/../bank_mail/tests/fixtures/bac/purchase-1.fixture.txt",
            env!("CARGO_MANIFEST_DIR")
        );
        let raw = std::fs::read_to_string(path)
            .unwrap()
            .replace("476527", auth)
            .replace("CRC 32,339.51", &format!("CRC {amount}"))
            .replace("Nov 9, 2023, 18:29", when)
            .replace("COMERCIO PRUEBA 1", merchant);
        f.mails.lock().unwrap().push(RawMail {
            msgid,
            internal_date: OffsetDateTime::now_utc(),
            raw: raw.into_bytes(),
        });
    }

    async fn flags(e: &Env) -> Vec<(i64, Option<String>)> {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!("SELECT x_gm_msgid, flag FROM inbound_message ORDER BY x_gm_msgid")
            .fetch_all(&mut *tx)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.x_gm_msgid, r.flag))
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_movement_after_the_job_fulfils_its_occurrence(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        assert_eq!(job(&e, "2023-11-09T18:00:00Z").await, 2);
        let planned = booked(&e).await[1].id;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        let r = run(&e, &f).await;
        assert_eq!((r.txn, r.entries_created), (1, 0), "{r:?}");
        let rows = booked(&e).await;
        assert_eq!(rows.len(), 2, "{rows:?}");
        let b = &rows[1];
        assert_eq!(
            (
                b.id,
                b.rule,
                b.day.as_deref(),
                b.amount.as_str(),
                b.review.as_str()
            ),
            (
                planned,
                Some(rule),
                Some("2023-11-09"),
                "-32339.5100",
                "none"
            )
        );
        assert!(b.mail && b.time_known && b.at == crate::testutil::at("2023-11-10T00:29:00Z"));
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let points = sqlx::query_scalar!("SELECT entry_id FROM inbound_message")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(points, Some(planned));
        drop(tx);
        // the same mail again: nothing changes
        assert_eq!(run(&e, &f).await, RunReport::default());
        let again = booked(&e).await;
        assert_eq!(again.len(), 2);
        assert_eq!(
            (again[1].id, again[1].amount.as_str()),
            (planned, "-32339.5100")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_movement_before_the_job_takes_the_occurrence_the_job_then_skips(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        let rows = booked(&e).await;
        assert_eq!(
            (
                rows.len(),
                rows[0].rule,
                rows[0].day.as_deref(),
                rows[0].review.as_str(),
                rows[0].mail
            ),
            (1, Some(rule), Some("2023-11-09"), "none", true)
        );
        // the job makes only the October date; 09/11 is taken and gets no "registered" notice
        assert_eq!(job(&e, "2023-11-20T18:00:00Z").await, 1);
        let days: Vec<_> = booked(&e).await.into_iter().map(|b| b.day).collect();
        assert_eq!(days, [Some("2023-10-09".into()), Some("2023-11-09".into())]);
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let notices = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM notification WHERE kind = 'recurring_created' AND dedup_key LIKE '%2023-11-09'"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(notices, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn another_amount_on_a_fixed_rule_links_but_waits_for_review(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule =
            recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!(
            (
                rows.len(),
                rows[0].rule,
                rows[0].amount.as_str(),
                rows[0].review.as_str()
            ),
            (1, Some(rule), "-32339.5100", "unreviewed")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_variable_rule_takes_the_real_amount_into_the_next_occurrence(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule =
            recurring_rule(&e, acct, "expense", "30000", "2023-10-09", true, RULE_TEXT).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        assert_eq!(booked(&e).await[0].review, "none");
        job(&e, "2023-12-10T18:00:00Z").await;
        let rows = booked(&e).await;
        let dec = rows
            .iter()
            .find(|b| b.day.as_deref() == Some("2023-12-09"))
            .unwrap();
        assert_eq!((dec.rule, dec.amount.as_str()), (Some(rule), "-32339.5100"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn of_two_rules_the_closer_amount_wins(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        let near =
            recurring_rule(&e, acct, "expense", "32000", "2023-10-09", false, RULE_TEXT).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, Some(near)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn with_equal_amounts_the_closer_date_wins(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-11",
            false,
            RULE_TEXT,
        )
        .await;
        let near = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-08",
            false,
            RULE_TEXT,
        )
        .await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!(
            (rows.len(), rows[0].rule, rows[0].day.as_deref()),
            (1, Some(near), Some("2023-11-08"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_tie_between_rules_goes_to_review(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 0);
        assert!(booked(&e).await.is_empty());
        assert_eq!(flags(&e).await, [(11, Some("posible_duplicado".into()))]);
        run(&e, &f).await;
        assert!(booked(&e).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_movement_a_few_days_off_still_links(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        // 06/11, three days before the movement: the default window
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-06",
            false,
            RULE_TEXT,
        )
        .await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!(
            (rows[0].rule, rows[0].day.as_deref()),
            (Some(rule), Some("2023-11-06"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_movement_outside_the_window_books_a_plain_entry(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-05",
            false,
            RULE_TEXT,
        )
        .await;
        // a narrow window (the default is 5, which would reach this movement four days off)
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET match_days = 3 WHERE id = $1",
            rule
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, None));
        // a wider window on the rule links another one, four days off as well
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET match_days = 5 WHERE id = $1",
            rule
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        bac_mail(&f, 12, "476528", "32,339.51", "Nov 1, 2023, 10:00");
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!(
            (rows.len(), rows[0].rule, rows[0].day.as_deref()),
            (2, Some(rule), Some("2023-11-05"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn another_merchant_or_kind_never_links(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            "COMERCIO PRUEBA 2",
        )
        .await;
        recurring_rule(
            &e,
            acct,
            "income",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, None));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_fulfilled_occurrence_is_not_fulfilled_twice(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        // a second charge the next morning, outside the pairing window of the first
        bac_mail(&f, 12, "476528", "32,339.51", "Nov 10, 2023, 09:00");
        assert_eq!(run(&e, &f).await.entries_created, 2);
        let rules: Vec<_> = booked(&e).await.into_iter().map(|b| b.rule).collect();
        assert_eq!(rules, [Some(rule), None]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn fulfilling_a_made_occurrence_sends_no_second_notice(pool: PgPool) {
        let e = notifying_env(pool).await;
        let acct = sqlx::query_scalar!("SELECT account_id FROM account_map")
            .fetch_one(&mut *as_user(&e.st.pool, e.owner).await.unwrap())
            .await
            .unwrap();
        recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        job(&e, "2023-11-09T18:00:00Z").await;
        let before: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM notification"#)
            .fetch_one(&mut *as_user(&e.st.pool, e.owner).await.unwrap())
            .await
            .unwrap();
        assert!(before > 0, "the job announced its occurrences");
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let after = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM notification"#)
            .fetch_one(&mut *as_user(&e.st.pool, e.owner).await.unwrap())
            .await
            .unwrap();
        assert_eq!(after, before);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_moved_or_retyped_occurrence_is_left_alone_and_the_movement_books_a_plain_entry(
        pool: PgPool,
    ) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        job(&e, "2023-11-09T18:00:00Z").await;
        let other = account(&e, "Otra", "CRC").await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let planned = sqlx::query_scalar!(
            "SELECT id FROM entry WHERE rule_id = $1 AND occurrence_date = '2023-11-09'",
            rule
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        // an occurrence cannot sit on another account than its rule's (entry_rule_fk)
        let moved = sqlx::query!(
            "UPDATE entry SET account_id = $2 WHERE id = $1",
            planned,
            other
        )
        .execute(&mut *tx)
        .await;
        assert!(moved.is_err());
        drop(tx);
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE entry SET kind = 'income', amount = 32339.51 WHERE id = $1",
            planned
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        let rows = booked(&e).await;
        // the retyped occurrence is untouched and not made again; the mail is its own plain expense
        assert_eq!(rows.len(), 3, "{rows:?}");
        let kept = rows.iter().find(|b| b.id == planned).unwrap();
        assert_eq!((kept.amount.as_str(), kept.mail), ("32339.5100", false));
        let plain = rows.iter().find(|b| b.mail).unwrap();
        assert_eq!((plain.rule, plain.amount.as_str()), (None, "-32339.5100"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_late_mirror_never_replaces_a_fulfilled_occurrence(pool: PgPool) {
        let e = setup(pool, "active").await;
        let a = account(&e, "BAC out", "CRC").await;
        let b = account(&e, "BAC in", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", a).await;
        let rule =
            recurring_rule(&e, a, "expense", "32339.51", "2023-11-09", false, RULE_TEXT).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        assert_eq!(booked(&e).await[0].rule, Some(rule));
        upgrade(&e, a, b).await;
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, Some(rule)));
        assert_eq!(
            flags(&e).await,
            [(11, None), (22, Some("posible_duplicado".into()))]
        );
    }

    // Amount margin per rule (`amount_tolerance`): only an occurrence within it is linked.

    async fn set_tolerance(e: &Env, rule: Uuid, tolerance: &str) {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET amount_tolerance = $2 WHERE id = $1",
            rule,
            tolerance.parse::<rust_decimal::Decimal>().unwrap()
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn within_the_margin_a_fixed_rule_takes_the_real_amount_reviewed(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule =
            recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        set_tolerance(&e, rule, "5000").await;
        job(&e, "2023-11-09T18:00:00Z").await;
        let planned = booked(&e).await[1].id;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 0);
        let rows = booked(&e).await;
        assert_eq!(
            (
                rows.len(),
                rows[1].id,
                rows[1].rule,
                rows[1].amount.as_str(),
                rows[1].review.as_str(),
                rows[1].mail
            ),
            (2, planned, Some(rule), "-32339.5100", "none", true)
        );
        assert_eq!(run(&e, &f).await, RunReport::default());
        assert_eq!(booked(&e).await.len(), 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn outside_the_margin_the_movement_goes_to_review(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule =
            recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        set_tolerance(&e, rule, "2000").await;
        job(&e, "2023-11-09T18:00:00Z").await;
        let before = booked(&e).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 0);
        let after = booked(&e).await;
        assert_eq!(after.len(), 2);
        assert_eq!(
            (after[1].id, after[1].amount.as_str(), after[1].mail),
            (before[1].id, "-30000.0000", false)
        );
        assert_eq!(flags(&e).await, [(11, Some("posible_duplicado".into()))]);
        run(&e, &f).await;
        assert_eq!(booked(&e).await.len(), 2);
        assert_eq!(flags(&e).await, [(11, Some("posible_duplicado".into()))]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn without_a_margin_any_amount_links_as_before(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(&e, acct, "expense", "1", "2023-10-09", false, RULE_TEXT).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!(
            (rows.len(), rows[0].rule, rows[0].review.as_str()),
            (1, Some(rule), "unreviewed")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn two_rules_on_one_merchant_are_told_apart_by_their_margins(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let internet =
            recurring_rule(&e, acct, "expense", "27415", "2023-10-09", false, RULE_TEXT).await;
        set_tolerance(&e, internet, "2000").await;
        let celular = recurring_rule(
            &e,
            acct,
            "expense",
            "12084.29",
            "2023-10-09",
            true,
            RULE_TEXT,
        )
        .await;
        set_tolerance(&e, celular, "5000").await;
        let f = Fake::new();
        bac_mail(&f, 11, "476528", "28,500.00", "Nov 9, 2023, 10:00");
        bac_mail(&f, 12, "476529", "14,000.00", "Nov 9, 2023, 11:00");
        // December: the variable rule now expects 14 000, the fixed one 27 415; 20 000 is outside both
        bac_mail(&f, 13, "476530", "20,000.00", "Dic 9, 2023, 10:00");
        run(&e, &f).await;
        let rows = booked(&e).await;
        let of = |rule| {
            rows.iter()
                .find(|b| b.rule == Some(rule))
                .map(|b| b.amount.as_str())
        };
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(
            (of(internet), of(celular)),
            (Some("-28500.0000"), Some("-14000.0000"))
        );
        assert_eq!(
            flags(&e).await,
            [
                (11, None),
                (12, None),
                (13, Some("posible_duplicado".into()))
            ]
        );
    }

    // Only a manual link counts: the merchant rule → recurring rule link, of the importing user's own merchant rule.

    #[sqlx::test(migrations = "../../migrations")]
    async fn without_a_link_a_rule_with_the_merchants_text_books_a_plain_entry(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            "COMERCIO PRUEBA 1",
        )
        .await;
        unlink(&e, rule).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, None));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_link_to_another_users_merchant_rule_is_ignored(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        // an editor of the account links the rule to their own merchant rule of the same text; the owner's stays
        let editor = make_user(&e.st, "ed@x.io", testutil::PW, false).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, 'edit')",
            acct,
            editor
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        link(&e, editor, rule, RULE_TEXT).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 1);
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, None));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleting_the_merchant_rule_clears_the_link(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let rule = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!("DELETE FROM bank_rule")
            .execute(&mut *tx)
            .await
            .unwrap();
        let left = sqlx::query_scalar!(
            "SELECT bank_rule_id FROM recurrence_rule WHERE id = $1",
            rule
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(left, None);
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        assert_eq!(booked(&e).await[0].rule, None);
    }

    // ---- "Ligar a cobro planificado" from Review ----------------------------------------------------------------

    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};

    struct Review {
        e: Env,
        acct: Uuid,
        a: Uuid,
        b: Uuid,
        app: axum::Router,
        c: String,
        msg: Uuid,
    }

    /// Two equal linked charges tie: mail 11 waits in Review flagged posible_duplicado. `job_first`: the job made
    /// the 09/11 occurrences before the mail came.
    async fn review_tie(pool: PgPool, job_first: bool) -> Review {
        let (e, acct) = rule_env(pool).await;
        let a = recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        let b = recurring_rule(&e, acct, "expense", "30000", "2023-10-09", false, RULE_TEXT).await;
        if job_first {
            assert_eq!(job(&e, "2023-11-09T18:00:00Z").await, 4);
        }
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        assert_eq!(flags(&e).await, [(11, Some("posible_duplicado".into()))]);
        let app = crate::app(e.st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "o@x.io", testutil::PW).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let msg = sqlx::query_scalar!("SELECT id FROM inbound_message")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        drop(tx);
        Review {
            e,
            acct,
            a,
            b,
            app,
            c,
            msg,
        }
    }

    impl Review {
        async fn call(
            &self,
            c: &str,
            m: Method,
            what: &str,
            body: Option<Value>,
        ) -> (StatusCode, Value) {
            let uri = format!("/api/review/bank/{}/{what}", self.msg);
            let (s, _, v) = testutil::call(self.app.clone(), m, &uri, Some(c), body).await;
            (s, v)
        }
        async fn candidates(&self) -> Value {
            let (s, v) = self
                .call(&self.c, Method::GET, "link-candidates", None)
                .await;
            assert_eq!(s, StatusCode::OK, "{v}");
            v
        }
        async fn link(&self, rule: Uuid, remember: bool) -> StatusCode {
            self.link_as(&self.c, rule, remember).await
        }
        async fn link_as(&self, c: &str, rule: Uuid, remember: bool) -> StatusCode {
            let body =
                json!({"rule_id": rule, "occurrence_date": "2023-11-09", "remember": remember});
            self.call(c, Method::POST, "link", Some(body)).await.0
        }
        async fn unlink(&self) -> StatusCode {
            self.call(&self.c, Method::POST, "unlink", None).await.0
        }
        /// (booked, flag) of the mail.
        async fn mail(&self) -> (bool, Option<String>) {
            let mut tx = as_user(&self.e.st.pool, self.e.owner).await.unwrap();
            let r = sqlx::query!("SELECT booked_at, entry_id, flag FROM inbound_message")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(r.booked_at.is_some(), r.entry_id.is_some());
            (r.booked_at.is_some(), r.flag)
        }
        async fn bank_link(&self, rule: Uuid) -> Option<Uuid> {
            let mut tx = as_user(&self.e.st.pool, self.e.owner).await.unwrap();
            sqlx::query_scalar!(
                "SELECT bank_rule_id FROM recurrence_rule WHERE id = $1",
                rule
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap()
        }
        /// A third charge on the account, the same day, not linked to any merchant rule.
        async fn unlinked_rule(&self) -> Uuid {
            let r = recurring_rule(
                &self.e,
                self.acct,
                "expense",
                "32339.51",
                "2023-10-09",
                false,
                "Otro",
            )
            .await;
            unlink(&self.e, r).await;
            r
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_marks_the_charges_linked_to_the_pattern_that_matches(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let hit = pattern_rule(&e, "comercio .*", None).await;
        let miss = pattern_rule(&e, "otro .*", None).await;
        let a = recurring_linked_to(&e, acct, "30000", hit).await;
        let b = recurring_linked_to(&e, acct, "30000", hit).await;
        let other = recurring_linked_to(&e, acct, "30000", miss).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        assert_eq!(flags(&e).await, [(11, Some("posible_duplicado".into()))]);
        let app = crate::app(e.st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "o@x.io", testutil::PW).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let msg = sqlx::query_scalar!("SELECT id FROM inbound_message")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        drop(tx);
        let r = Review {
            e,
            acct,
            a,
            b,
            app,
            c,
            msg,
        };
        let v = r.candidates().await;
        let linked = |id: Uuid| {
            v["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["rule_id"] == json!(id))
                .map(|x| x["linked"].as_bool().unwrap())
        };
        assert_eq!(
            (linked(a), linked(b), linked(other)),
            (Some(true), Some(true), Some(false)),
            "{v}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_lists_the_charges_a_movement_may_fulfil(pool: PgPool) {
        let r = review_tie(pool, false).await;
        let other = r.unlinked_rule().await;
        let v = r.candidates().await;
        assert_eq!(
            (
                &v["reason"]["code"],
                &v["reason"]["count"],
                &v["account_name"]
            ),
            (&json!("tie"), &json!(2), &json!("BAC")),
            "{v}"
        );
        let rows: Vec<_> = v["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["rule_id"].as_str().unwrap().parse::<Uuid>().unwrap(),
                    c["occurrence_date"].as_str().unwrap().to_owned(),
                    c["status"].as_str().unwrap().to_owned(),
                    c["linked"].as_bool().unwrap(),
                    c["amount"].as_str().unwrap().to_owned(),
                    c["difference"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let row = |id, linked: bool, amount: &str, diff: &str| {
            (
                id,
                "2023-11-09".to_owned(),
                "pending".to_owned(),
                linked,
                amount.to_owned(),
                diff.to_owned(),
            )
        };
        // the 09/10 dates are a month off, outside ±15 days
        assert_eq!(rows.len(), 3, "{v}");
        for want in [
            row(r.a, true, "30000.00", "2339.51"),
            row(r.b, true, "30000.00", "2339.51"),
            row(other, false, "32339.51", "0.00"),
        ] {
            assert!(rows.contains(&want), "{want:?} not in {rows:?}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_links_a_pending_occurrence_the_job_then_skips_and_undo_restores_it(
        pool: PgPool,
    ) {
        let r = review_tie(pool, false).await;
        assert_eq!(r.link(r.a, false).await, StatusCode::OK);
        let rows = booked(&r.e).await;
        assert_eq!(
            (
                rows.len(),
                rows[0].rule,
                rows[0].day.as_deref(),
                rows[0].amount.as_str(),
                rows[0].review.as_str(),
                rows[0].mail
            ),
            (
                1,
                Some(r.a),
                Some("2023-11-09"),
                "-32339.5100",
                "none",
                true
            )
        );
        assert_eq!(r.mail().await, (true, None));
        // linking a booked mail again changes nothing
        assert_eq!(r.link(r.b, false).await, StatusCode::CONFLICT);
        assert_eq!(booked(&r.e).await.len(), 1);

        // Deshacer: no entry, the mail waits flagged again; a second undo has nothing to undo
        assert_eq!(r.unlink().await, StatusCode::OK);
        assert!(booked(&r.e).await.is_empty());
        assert_eq!(r.mail().await, (false, Some("posible_duplicado".into())));
        assert_eq!(r.unlink().await, StatusCode::CONFLICT);

        // linked again, the job makes every other date but not the one the mail took
        assert_eq!(r.link(r.a, false).await, StatusCode::OK);
        assert_eq!(job(&r.e, "2023-11-20T18:00:00Z").await, 3);
        let taken: Vec<_> = booked(&r.e)
            .await
            .into_iter()
            .filter(|b| b.rule == Some(r.a) && b.day.as_deref() == Some("2023-11-09"))
            .map(|b| b.mail)
            .collect();
        assert_eq!(taken, [true]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_links_a_created_occurrence_and_undo_puts_the_planned_entry_back(pool: PgPool) {
        let r = review_tie(pool, true).await;
        let v = r.candidates().await;
        let created: Vec<_> = v["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["status"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(created, ["created", "created"], "{v}");
        let snapshot = || async {
            let mut tx = as_user(&r.e.st.pool, r.e.owner).await.unwrap();
            sqlx::query!(
                r#"SELECT id, amount::text AS "amount!", occurred_at, time_known, review_state,
                          inbound_message_id
                   FROM entry ORDER BY rule_id, occurrence_date, id"#
            )
            .fetch_all(&mut *tx)
            .await
            .unwrap()
            .into_iter()
            .map(|e| {
                format!(
                    "{} {} {} {} {} {:?}",
                    e.id,
                    e.amount,
                    e.occurred_at,
                    e.time_known,
                    e.review_state,
                    e.inbound_message_id
                )
            })
            .collect::<Vec<_>>()
        };
        let before = snapshot().await;
        assert_eq!(r.link(r.b, false).await, StatusCode::OK);
        let rows = booked(&r.e).await;
        assert_eq!(rows.len(), 4);
        let linked: Vec<_> = rows.iter().filter(|b| b.mail).collect();
        assert_eq!(
            (
                linked.len(),
                linked[0].rule,
                linked[0].day.as_deref(),
                linked[0].amount.as_str(),
                linked[0].review.as_str()
            ),
            (1, Some(r.b), Some("2023-11-09"), "-32339.5100", "none")
        );
        assert_eq!(r.unlink().await, StatusCode::OK);
        assert_eq!(snapshot().await, before);
        assert_eq!(r.mail().await, (false, Some("posible_duplicado".into())));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_link_can_remember_the_merchant(pool: PgPool) {
        let r = review_tie(pool, false).await;
        let merchant = r.bank_link(r.a).await;
        let other = r.unlinked_rule().await;
        // the merchant rule exists: the charge joins it, and undo takes only the link back
        assert_eq!(r.link(other, true).await, StatusCode::OK);
        assert_eq!(r.bank_link(other).await, merchant);
        assert_eq!(r.unlink().await, StatusCode::OK);
        assert_eq!(r.bank_link(other).await, None);
        assert_eq!(r.bank_link(r.a).await, merchant);

        // no merchant rule yet: the link makes one (manual), undo removes it again
        let mut tx = as_user(&r.e.st.pool, r.e.owner).await.unwrap();
        sqlx::query!("DELETE FROM bank_rule")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(r.link(other, true).await, StatusCode::OK);
        let made = r.bank_link(other).await.expect("linked");
        let mut tx = as_user(&r.e.st.pool, r.e.owner).await.unwrap();
        let rule = sqlx::query!(
            "SELECT merchant_norm, origin FROM bank_rule WHERE id = $1",
            made
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        drop(tx);
        assert_eq!(
            (rule.merchant_norm.unwrap(), rule.origin.as_str()),
            (store::normalise_merchant(RULE_TEXT), "manual")
        );
        assert_eq!(r.unlink().await, StatusCode::OK);
        let mut tx = as_user(&r.e.st.pool, r.e.owner).await.unwrap();
        let left = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM bank_rule"#)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        drop(tx);
        assert_eq!(left, 0);

        // a made rule that gained another charge since is kept, with that charge; only this link goes
        assert_eq!(r.link(other, true).await, StatusCode::OK);
        let made = r.bank_link(other).await.expect("linked");
        let mut tx = as_user(&r.e.st.pool, r.e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = $2 WHERE id = $1",
            r.a,
            made
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(r.unlink().await, StatusCode::OK);
        assert_eq!(r.bank_link(other).await, None);
        assert_eq!(r.bank_link(r.a).await, Some(made));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_undo_is_refused_once_the_entry_changed(pool: PgPool) {
        let r = review_tie(pool, false).await;
        assert_eq!(r.link(r.a, false).await, StatusCode::OK);
        let mut tx = as_user(&r.e.st.pool, r.e.owner).await.unwrap();
        sqlx::query!("UPDATE entry SET description = 'editado a mano'")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (s, v) = r.call(&r.c, Method::POST, "unlink", None).await;
        assert_eq!(
            (s, &v["code"]),
            (StatusCode::CONFLICT, &json!("entry_changed"))
        );
        assert_eq!(booked(&r.e).await.len(), 1);
        assert_eq!(r.mail().await, (true, None));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_link_refuses_a_charge_of_another_merchant_rule(pool: PgPool) {
        let r = review_tie(pool, false).await;
        let other = r.unlinked_rule().await;
        let elsewhere = link(&r.e, r.e.owner, other, "otro comercio").await;
        let v = r.candidates().await;
        assert!(
            v["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["rule_id"] == json!(other) && c["linked_elsewhere"] == json!(true)),
            "{v}"
        );
        assert_eq!(r.link(other, true).await, StatusCode::CONFLICT);
        assert_eq!(r.mail().await, (false, Some("posible_duplicado".into())));
        assert_eq!(r.bank_link(other).await, Some(elsewhere));
        // without remembering, the movement still takes that charge
        assert_eq!(r.link(other, false).await, StatusCode::OK);
        assert_eq!(r.bank_link(other).await, Some(elsewhere));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_link_is_for_the_owner_of_the_mail_and_of_the_account(pool: PgPool) {
        let r = review_tie(pool, false).await;
        // charges on accounts someone else owns and shares (edit, view) or does not share
        let x = make_user(&r.e.st, "x@x.io", testutil::PW, false).await;
        let mut ids = vec![];
        for share in [Some("edit"), Some("view"), None] {
            let mut tx = as_user(&r.e.st.pool, x).await.unwrap();
            let acc = sqlx::query_scalar!(
                "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'X', 'CRC') RETURNING id",
                x
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            if let Some(p) = share {
                sqlx::query!(
                    "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, $3)",
                    acc,
                    r.e.owner,
                    p
                )
                .execute(&mut *tx)
                .await
                .unwrap();
            }
            let rule = sqlx::query_scalar!(
                "INSERT INTO recurrence_rule (account_id, kind, amount, currency, description, freq, anchor, created_at, created_by)
                 VALUES ($1, 'expense', 30000, 'CRC', 'X', 'monthly', '2023-10-09', '2023-01-01', pw_uid()) RETURNING id",
                acc
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            ids.push(rule);
        }
        for (rule, code) in [
            (ids[0], StatusCode::FORBIDDEN),
            (ids[1], StatusCode::FORBIDDEN),
            (ids[2], StatusCode::NOT_FOUND),
        ] {
            assert_eq!(r.link(rule, true).await, code);
        }
        assert_eq!(r.mail().await, (false, Some("posible_duplicado".into())));
        // another user's mail is not found, whatever they ask
        let cx = testutil::login(r.app.clone(), "x@x.io", testutil::PW).await;
        assert_eq!(r.link_as(&cx, r.a, false).await, StatusCode::NOT_FOUND);
        for (m, what) in [(Method::GET, "link-candidates"), (Method::POST, "unlink")] {
            assert_eq!(r.call(&cx, m, what, None).await.0, StatusCode::NOT_FOUND);
        }
        assert_eq!(r.link(r.b, false).await, StatusCode::OK);
        assert_eq!(
            r.call(&cx, Method::POST, "unlink", None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(r.mail().await, (true, None));
    }

    // Regex merchant rules: `bank_rule.merchant_pattern` (see store::compile_pattern and pick_rule).

    const VARIANT_A: &str = "SEGURO VIDA PLAN A";
    const VARIANT_B: &str = "VIDA DEBITO EJEMPLO /2026-10-01 (REF 13268141)";
    const VARIANTS: &str = r"seguro vida plan a|vida debito ejemplo .*";

    /// A manual pattern rule of the owner, optionally with a category.
    async fn pattern_rule(e: &Env, pattern: &str, category: Option<Uuid>) -> Uuid {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO bank_rule (owner_id, merchant_pattern, category_id, origin)
             VALUES (pw_uid(), $1, $2, 'manual') RETURNING id",
            pattern,
            category
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// A recurring rule linked to the bank rule `to` instead of the exact text `recurring_rule` links.
    async fn recurring_linked_to(e: &Env, acct: Uuid, amount: &str, to: Uuid) -> Uuid {
        let rule = recurring_rule(
            e,
            acct,
            "expense",
            amount,
            "2023-10-09",
            false,
            "Otro texto",
        )
        .await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET bank_rule_id = $2 WHERE id = $1",
            rule,
            to
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rule
    }

    async fn category(e: &Env, name: &str) -> Uuid {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, $2, 'expense') RETURNING id",
            e.owner,
            name
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn entry_category(e: &Env) -> Vec<(Option<Uuid>, String)> {
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!("SELECT category_id, review_state FROM entry ORDER BY occurred_at")
            .fetch_all(&mut *tx)
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.category_id, r.review_state))
            .collect()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn one_pattern_fulfils_both_merchant_variants(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let p = pattern_rule(&e, VARIANTS, None).await;
        let rule = recurring_linked_to(&e, acct, "32339.51", p).await;
        let f = Fake::new();
        bac_mail_of(
            &f,
            11,
            "111111",
            "32,339.51",
            "Nov 9, 2023, 18:29",
            VARIANT_A,
        );
        bac_mail_of(
            &f,
            12,
            "222222",
            "32,339.51",
            "Dic 9, 2023, 18:29",
            VARIANT_B,
        );
        assert_eq!(run(&e, &f).await.entries_created, 2);
        let rows = booked(&e).await;
        let got: Vec<_> = rows.iter().map(|b| (b.rule, b.day.as_deref())).collect();
        assert_eq!(
            got,
            [
                (Some(rule), Some("2023-11-09")),
                (Some(rule), Some("2023-12-09"))
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_exact_rule_beats_a_pattern(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let p = pattern_rule(&e, "comercio .*", None).await;
        let _other = recurring_linked_to(&e, acct, "32339.51", p).await;
        let exact = recurring_rule(
            &e,
            acct,
            "expense",
            "32339.51",
            "2023-10-09",
            false,
            RULE_TEXT,
        )
        .await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, Some(exact)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_learned_exact_rule_without_links_does_not_hide_a_linked_pattern(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let p = pattern_rule(&e, "comercio .*", None).await;
        let rule = recurring_linked_to(&e, acct, "32339.51", p).await;
        let mut tx = as_user(&e.st.pool, e.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO bank_rule (owner_id, merchant_norm, origin) VALUES (pw_uid(), 'comercio prueba 1', 'learned')"
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        run(&e, &f).await;
        let rows = booked(&e).await;
        assert_eq!((rows.len(), rows[0].rule), (1, Some(rule)));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn two_linked_patterns_that_match_send_the_mail_to_review(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let p1 = pattern_rule(&e, "comercio .*", None).await;
        let p2 = pattern_rule(&e, ".* prueba 1", None).await;
        recurring_linked_to(&e, acct, "32339.51", p1).await;
        recurring_linked_to(&e, acct, "32339.51", p2).await;
        let f = Fake::new();
        f.add("bac", "purchase-1", 11);
        assert_eq!(run(&e, &f).await.entries_created, 0);
        assert_eq!(flags(&e).await, [(11, Some("posible_duplicado".into()))]);
        assert!(booked(&e).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn overlapping_patterns_give_no_category_and_one_pattern_gives_its_own(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let _ = acct;
        let (a, b) = (category(&e, "Seguros").await, category(&e, "Hogar").await);
        pattern_rule(&e, "seguro .*", Some(a)).await;
        pattern_rule(&e, ".* plan a", Some(b)).await;
        pattern_rule(&e, "vida debito .*", Some(b)).await;
        let f = Fake::new();
        // overlaps two patterns: unreviewed, no category; only the third matches B: its category
        bac_mail_of(
            &f,
            11,
            "111111",
            "1,000.00",
            "Nov 9, 2023, 18:29",
            VARIANT_A,
        );
        bac_mail_of(
            &f,
            12,
            "222222",
            "1,000.00",
            "Nov 10, 2023, 18:29",
            VARIANT_B,
        );
        run(&e, &f).await;
        assert_eq!(
            entry_category(&e).await,
            [(None, "unreviewed".into()), (Some(b), "guessed".into())]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_dry_run_previews_the_category_of_a_pattern_and_books_nothing(pool: PgPool) {
        let e = setup(pool, "dry_run").await;
        let acct = account(&e, "BAC", "CRC").await;
        map(&e, "BAC", "card", "1111", "CRC", acct).await;
        let cat = category(&e, "Seguros").await;
        pattern_rule(&e, VARIANTS, Some(cat)).await;
        let f = Fake::new();
        bac_mail_of(
            &f,
            11,
            "111111",
            "1,000.00",
            "Nov 9, 2023, 18:29",
            VARIANT_B,
        );
        let r = run(&e, &f).await;
        assert_eq!(r.entries_created, 0);
        assert_eq!(r.preview.len(), 1);
        assert_eq!(r.preview[0].category, Some(cat));
        assert_eq!(owned(&e, "entry").await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_stored_pattern_that_no_longer_compiles_is_skipped(pool: PgPool) {
        let (e, acct) = rule_env(pool).await;
        let _ = acct;
        let cat = category(&e, "Seguros").await;
        pattern_rule(&e, "(sin cerrar", None).await;
        pattern_rule(&e, VARIANTS, Some(cat)).await;
        let f = Fake::new();
        bac_mail_of(
            &f,
            11,
            "111111",
            "1,000.00",
            "Nov 9, 2023, 18:29",
            VARIANT_A,
        );
        let r = run(&e, &f).await;
        assert_eq!((r.errors, r.entries_created), (0, 1));
        assert_eq!(entry_category(&e).await, [(Some(cat), "guessed".into())]);
    }
}
