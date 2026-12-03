use crate::error::AppError;
use crate::tz::{self, Tz};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use time::{
    Date, OffsetDateTime, PrimitiveDateTime, format_description::BorrowedFormatItem,
    macros::format_description,
};
use tokio::sync::Semaphore;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Attempt times per (user, purpose).
type ProbeLog = HashMap<(Uuid, String), Vec<Instant>>;

/// Concurrent Argon2 runs: each holds 64 MiB and ~0.4 s of a core, so 2 caps a login burst
/// at 128 MiB and leaves the other cores to the async runtime (6c/12t box, small VPS alike).
pub const PW_PERMITS: usize = 2;
/// Password requests allowed in flight (running + queued). The wait for the last one depends
/// on the build and the hardware (release ≈ 0.4 s per hash, so ~7 s; QA measured ~16 s in a
/// debug build); past the cap, refuse with 503 `server_busy` instead of letting a flood delay
/// real logins.
pub const PW_QUEUE_MAX: usize = 32 + PW_PERMITS;

/// Normalised import base: no trailing `/`, lowercase host (as in server `Link` URLs).
fn import_base(raw: &str, allow_private: bool) -> Option<String> {
    let t = raw.trim();
    let u = reqwest::Url::parse(t).ok()?;
    (crate::fx::url_ok(t, allow_private) && u.query().is_none() && u.fragment().is_none())
        .then(|| u.as_str().trim_end_matches('/').to_owned())
}

/// `PUBLIC_URL`: http(s) with a host, no userinfo, query or fragment; trailing `/` trimmed.
fn public_base(raw: &str) -> Option<String> {
    let u = reqwest::Url::parse(raw.trim()).ok()?;
    let ok = matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some()
        && u.username().is_empty()
        && u.password().is_none()
        && u.query().is_none()
        && u.fragment().is_none();
    ok.then(|| u.as_str().trim_end_matches('/').to_owned())
}

/// `COINCRAFT_IMPORT_HELP_URL`: http(s) with a host and no userinfo; query and fragment are fine.
fn help_url(raw: &str) -> Option<String> {
    let u = reqwest::Url::parse(raw.trim()).ok()?;
    let ok = matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some()
        && u.username().is_empty()
        && u.password().is_none();
    ok.then(|| u.to_string())
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub keys: Arc<vault::KeyRing>,
    pub hasher: Arc<auth::PasswordHasher>,
    /// Gate for Argon2 work; use `hash_pw` / `verify_pw` / `verify_dummy`, never `hasher` directly.
    pub pw_permits: Arc<Semaphore>,
    /// Password requests running or waiting for a permit; capped at `PW_QUEUE_MAX`.
    pub pw_inflight: Arc<AtomicUsize>,
    /// Proxies whose forwarded client IP is believed (`TRUST_PROXY=1`, `COINCRAFT_CADDY_CIDR`, `COINCRAFT_TUNNEL_CIDR`).
    pub proxies: crate::session::Proxies,
    /// Attachment files, named by attachment id (`files`).
    pub attachment_dir: PathBuf,
    /// `COINCRAFT_FX_ALLOW_PRIVATE=1` (tests/dev only): the FX client may call http and internal hosts.
    pub fx_allow_private: bool,
    /// `COINCRAFT_IMPORT_URL` (no trailing `/`) or the first provider's default: base of the import source.
    pub import_url: Option<String>,
    /// `COINCRAFT_FX_HACIENDA_URL` (default the public API): EUR/CRC fallback when BCCR has none; None = off (tests).
    pub fx_hacienda_url: Option<String>,
    /// `COINCRAFT_IMPORT_HELP_URL`: link shown on the import-token help; None = hidden.
    pub import_help_url: Option<String>,
    /// `PUBLIC_URL` (no trailing `/`): base of the links in notifications; None = no links.
    pub public_url: Option<String>,
    pub oidc: Option<Arc<crate::OidcConfig>>,
    /// Telegram Bot API base; only tests point it elsewhere.
    pub telegram_api: String,
    /// Tests only: lets notification transports reach loopback/private hosts.
    pub notify_allow_private: bool,
    /// Probar / "Detectar chat id" attempts per user in the last minute.
    pub probes: Arc<Mutex<ProbeLog>>,
    /// Day number of the last audit prune (see `audit::prune_if_due`).
    pub audit_pruned: Arc<std::sync::atomic::AtomicI64>,
}

impl AppState {
    /// Reads `COINCRAFT_KEK_FILE`, `COINCRAFT_PEPPER_FILE` (paths, never values), `TRUST_PROXY` and
    /// `COINCRAFT_ATTACHMENT_DIR` (created 0700 if missing), `COINCRAFT_FX_ALLOW_PRIVATE`.
    pub fn from_env(pool: PgPool) -> Result<Self, String> {
        Self::from_env_with(pool, true)
    }

    /// For commands that never decrypt (`disable-totp`): a missing or unreadable KEK file is not
    /// an error, and `keys` is a throwaway ring that cannot open anything stored.
    pub fn from_env_without_kek(pool: PgPool) -> Result<Self, String> {
        Self::from_env_with(pool, false)
    }

    fn from_env_with(pool: PgPool, with_kek: bool) -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        let path = |var: &str, default: &str| std::env::var(var).unwrap_or_else(|_| default.into());
        refuse_legacy_env(std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()))?;
        let kek = path("COINCRAFT_KEK_FILE", "/run/secrets/coincraft_kek");
        let pepper = path("COINCRAFT_PEPPER_FILE", "/run/secrets/coincraft_pepper");
        let proxies = crate::session::Proxies::from_env()?;
        let dir = PathBuf::from(path("COINCRAFT_ATTACHMENT_DIR", "/data/attachments"));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| {
                format!(
                    "COINCRAFT_ATTACHMENT_DIR ({}): cannot create: {e}",
                    dir.display()
                )
            })?;
        let fx_allow_private = std::env::var("COINCRAFT_FX_ALLOW_PRIVATE").is_ok_and(|v| v == "1");
        // First provider only: a second one needs its own URL and env override.
        let import_url = match std::env::var("COINCRAFT_IMPORT_URL") {
            Ok(u) if !u.trim().is_empty() => Some(
                import_base(&u, fx_allow_private)
                    .ok_or("COINCRAFT_IMPORT_URL: not an allowed URL (no query or fragment)")?,
            ),
            _ => Some(crate::importer::provider::PROVIDERS[0].base_url.to_owned()),
        };
        let fx_hacienda_url = Some(
            std::env::var(crate::fx::HACIENDA_URL_ENV)
                .ok()
                .filter(|u| !u.trim().is_empty())
                .unwrap_or_else(|| crate::fx::HACIENDA_URL.into()),
        );
        // A cosmetic link must never stop the server: a bad value is dropped with a warning.
        let import_help_url = std::env::var("COINCRAFT_IMPORT_HELP_URL")
            .ok()
            .filter(|u| !u.trim().is_empty())
            .and_then(|u| {
                let r = help_url(&u);
                if r.is_none() {
                    tracing::warn!("COINCRAFT_IMPORT_HELP_URL: not an http(s) URL, ignored");
                }
                r
            });
        let public_url = match std::env::var("PUBLIC_URL") {
            Ok(u) if !u.trim().is_empty() => {
                Some(public_base(&u).ok_or("PUBLIC_URL: not an allowed URL")?)
            }
            _ => None,
        };
        let oidc = match crate::oidc::Config::from_env() {
            Ok(config) => config,
            Err(error) => {
                tracing::error!(%error, "OIDC sign-in disabled due to a configuration error");
                None
            }
        };
        Ok(Self {
            attachment_dir: dir,
            fx_allow_private,
            import_url,
            fx_hacienda_url,
            import_help_url,
            public_url,
            oidc,
            ..Self::from_files(
                pool,
                with_kek.then(|| Path::new(&kek)),
                Path::new(&pepper),
                proxies,
            )?
        })
    }

    /// Errors name the env var and path but never echo file contents.
    pub fn from_files(
        pool: PgPool,
        kek_file: Option<&Path>,
        pepper_file: &Path,
        proxies: crate::session::Proxies,
    ) -> Result<Self, String> {
        let pf = pepper_file.display();
        let keys = match kek_file {
            Some(kek_file) => {
                let kf = kek_file.display();
                let kek = Zeroizing::new(
                    std::fs::read_to_string(kek_file)
                        .map_err(|e| format!("COINCRAFT_KEK_FILE ({kf}): cannot read: {e}"))?,
                );
                vault::KeyRing::parse(&kek)
                    .map_err(|e| format!("COINCRAFT_KEK_FILE ({kf}): {e}"))?
            }
            None => {
                use base64::{Engine, engine::general_purpose::STANDARD};
                let k = vault::random_bytes::<32>().map_err(|e| format!("random key: {e}"))?;
                vault::KeyRing::parse(&format!("1:{}", STANDARD.encode(k)))
                    .map_err(|e| format!("random key: {e}"))?
            }
        };
        let pepper = Zeroizing::new(
            std::fs::read(pepper_file)
                .map_err(|e| format!("COINCRAFT_PEPPER_FILE ({pf}): cannot read: {e}"))?,
        );
        let hasher =
            auth::PasswordHasher::new(pepper.trim_ascii().to_vec()).map_err(|e| match e {
                auth::AuthError::PepperTooShort => format!(
                    "COINCRAFT_PEPPER_FILE ({pf}): pepper must be at least {} bytes",
                    auth::MIN_PEPPER_BYTES
                ),
                e => format!("COINCRAFT_PEPPER_FILE ({pf}): {e}"),
            })?;
        Ok(Self {
            pool,
            keys: Arc::new(keys),
            hasher: Arc::new(hasher),
            pw_permits: Arc::new(Semaphore::new(PW_PERMITS)),
            pw_inflight: Arc::new(AtomicUsize::new(0)),
            proxies,
            attachment_dir: PathBuf::from("/data/attachments"),
            fx_allow_private: false,
            import_url: None,
            fx_hacienda_url: None,
            import_help_url: None,
            public_url: None,
            oidc: None,
            telegram_api: "https://api.telegram.org".into(),
            notify_allow_private: false,
            probes: Arc::default(),
            audit_pruned: Arc::default(),
        })
    }

    /// Sliding window: at most 5 calls per user and purpose (channel kind, or "telegram_detect") per 60 s. Counts the call.
    pub fn probe_allowed(&self, user: Uuid, purpose: &str) -> bool {
        self.rate_allowed(user, purpose, 5)
    }

    /// Same sliding 60 s window with a chosen cap (MCP: per token).
    pub fn rate_allowed(&self, user: Uuid, purpose: &str, max: usize) -> bool {
        let now = Instant::now();
        let mut m = self.probes.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, v| {
            v.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
            !v.is_empty()
        });
        let v = m.entry((user, purpose.to_owned())).or_default();
        if v.len() >= max {
            return false;
        }
        v.push(now);
        true
    }

    /// Runs Argon2 on the blocking pool while holding a permit, so it never stalls the runtime.
    /// The permit moves into the blocking task: a dropped request cannot free it early.
    /// `throttle_keys` (key, threshold) are re-checked after the wait, so a lock set meanwhile
    /// costs no hash, then recorded as a failure before hashing: a client that hangs up mid-hash
    /// still pays. Returns what was recorded so callers can undo/clear on success.
    async fn with_hasher<T: Send + 'static>(
        &self,
        throttle_keys: &[(&str, i32)],
        f: impl FnOnce(&auth::PasswordHasher) -> T + Send + 'static,
    ) -> Result<(T, Vec<crate::throttle::Recorded>), AppError> {
        let _slot = InFlight::enter(&self.pw_inflight).ok_or(AppError::ServerBusy)?;
        let permit = self
            .pw_permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AppError::Internal)?;
        for (k, _) in throttle_keys {
            crate::throttle::check(&self.pool, k).await?;
        }
        // Spawned: a client hanging up mid-write cannot leave the attempt half-recorded.
        let (pool, keys): (_, Vec<(String, i32)>) = (
            self.pool.clone(),
            throttle_keys
                .iter()
                .map(|(k, t)| (k.to_string(), *t))
                .collect(),
        );
        let recorded = tokio::spawn(async move {
            let mut out = Vec::with_capacity(keys.len());
            for (k, threshold) in &keys {
                out.push(crate::throttle::fail(&pool, k, *threshold).await?);
            }
            Ok::<_, AppError>(out)
        })
        .await
        .map_err(|_| AppError::Internal)??;
        let h = self.hasher.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            f(&h)
        })
        .await
        .map(|v| (v, recorded))
        .map_err(|_| AppError::Internal)
    }

    pub async fn hash_pw(&self, pw: &str) -> Result<String, AppError> {
        let pw = Zeroizing::new(pw.to_owned());
        Ok(self.with_hasher(&[], move |h| h.hash(&pw)).await?.0?)
    }

    /// `throttle_keys` are re-checked once a permit is held (429 if locked meanwhile) and the
    /// attempt is counted as a failure; on success pass the records to `throttle::undo`/`clear`.
    pub async fn verify_pw(
        &self,
        pw: &str,
        phc: &str,
        throttle_keys: &[(&str, i32)],
    ) -> Result<(bool, Vec<crate::throttle::Recorded>), AppError> {
        let (pw, phc) = (Zeroizing::new(pw.to_owned()), phc.to_owned());
        self.with_hasher(throttle_keys, move |h| h.verify(&pw, &phc))
            .await
    }

    /// Same cost as a real verify, for unknown emails.
    pub async fn verify_dummy(
        &self,
        pw: &str,
        throttle_keys: &[(&str, i32)],
    ) -> Result<(), AppError> {
        let pw = Zeroizing::new(pw.to_owned());
        self.with_hasher(throttle_keys, move |h| h.verify_dummy(&pw))
            .await
            .map(|_| ())
    }
}

/// Pre-rename `PW_*` vars are never read; refusing beats silently running on defaults.
/// Names only in the message, never values.
fn refuse_legacy_env(vars: impl Iterator<Item = String>) -> Result<(), String> {
    let mut old: Vec<String> = vars.filter(|k| k.starts_with("PW_")).collect();
    if old.is_empty() {
        return Ok(());
    }
    old.sort();
    Err(format!(
        "{} no longer read: use the COINCRAFT_ names",
        old.join(", ")
    ))
}

/// One slot of `pw_inflight`; refused once `PW_QUEUE_MAX` are taken, released on drop.
struct InFlight(Arc<AtomicUsize>);
impl InFlight {
    fn enter(count: &Arc<AtomicUsize>) -> Option<Self> {
        if count.fetch_add(1, Ordering::SeqCst) >= PW_QUEUE_MAX {
            count.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Self(count.clone()))
    }
}
impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `dd/MM/yy HH:mm` in the user's timezone; unknown zone names fall back to Costa Rica.
pub fn fmt_local(dt: OffsetDateTime, tz: &str) -> String {
    local(
        dt,
        tz,
        format_description!("[day]/[month]/[year repr:last_two] [hour]:[minute]"),
    )
}

/// `dd/MM/yy` in `tz`, for entries whose time of day is unknown.
pub fn fmt_local_date(dt: OffsetDateTime, tz: &str) -> String {
    local(
        dt,
        tz,
        format_description!("[day]/[month]/[year repr:last_two]"),
    )
}

/// `YYYY-MM-DDTHH:MM` in `tz`: the value of the entry form's local date-time field.
pub fn fmt_local_input(dt: OffsetDateTime, tz: &str) -> String {
    local(
        dt,
        tz,
        format_description!("[year]-[month]-[day]T[hour]:[minute]"),
    )
}

/// Start of local day `d` in `tz`, as UTC. None when DST skips that midnight.
// shortcut: a zone whose DST gap swallows midnight can't be filtered by date; send RFC 3339 there.
pub fn local_midnight(d: Date, tz: &str) -> Option<OffsetDateTime> {
    tz::local_midnight(d, &Tz::parse(tz))
}

/// Local time `t` in `tz`, as UTC: a DST overlap takes the earlier instant, a skipped time is None
/// (`tz::local_to_utc` would move it past the gap; callers refuse it instead).
pub fn local_to_utc(t: PrimitiveDateTime, tz: &str) -> Option<OffsetDateTime> {
    let zone = Tz::parse(tz);
    let utc = tz::local_to_utc(t, &zone)?;
    // A wall clock that does not come back was inside a gap.
    (tz::local_datetime(utc, &zone) == t).then_some(utc)
}

/// The calendar date of `dt` in `tz`.
pub fn local_date(dt: OffsetDateTime, tz: &str) -> Date {
    tz::local_date(dt, &Tz::parse(tz))
}

fn local(dt: OffsetDateTime, tz: &str, f: &[BorrowedFormatItem<'_>]) -> String {
    tz::local_datetime(dt, &Tz::parse(tz))
        .format(f)
        .expect("a local date-time formats")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_night_stays_on_local_day() {
        let dt = time::macros::datetime!(2026-10-16 05:59 UTC);
        assert_eq!(fmt_local(dt, "America/Costa_Rica"), "15/10/26 23:59");
        assert_eq!(fmt_local(dt, "Nope/Zone"), "15/10/26 23:59");
    }

    #[tokio::test]
    async fn probe_buckets_are_per_purpose() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let st = crate::testutil::state(pool);
        let u = Uuid::new_v4();
        assert!((0..5).all(|_| st.probe_allowed(u, "email")));
        assert!(st.probe_allowed(u, "telegram"));
        assert!(st.probe_allowed(u, "telegram_detect"));
        assert!(!st.probe_allowed(u, "email"));
        assert!(st.probe_allowed(Uuid::new_v4(), "email"));
    }

    #[tokio::test]
    async fn password_work_waits_for_a_free_permit() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let st = crate::testutil::state(pool);
        let phc = st.hash_pw("violet tractor lagoon sixty").await.unwrap();
        let all = st
            .pw_permits
            .clone()
            .acquire_many_owned(PW_PERMITS as u32)
            .await
            .unwrap();
        let blocked = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            st.verify_pw("violet tractor lagoon sixty", &phc, &[]),
        )
        .await;
        assert!(
            blocked.is_err(),
            "verify must wait while all permits are taken"
        );
        drop(all);
        assert!(
            st.verify_pw("violet tractor lagoon sixty", &phc, &[])
                .await
                .unwrap()
                .0
        );
        assert!(!st.verify_pw("wrong", &phc, &[]).await.unwrap().0);
    }

    fn lazy_state() -> AppState {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        crate::testutil::state(pool)
    }

    #[tokio::test]
    async fn permit_is_held_until_blocking_work_finishes() {
        let st = lazy_state();
        let work = st.with_hasher(&[], |_| {
            std::thread::sleep(std::time::Duration::from_millis(400))
        });
        // Request future dropped mid-flight (client went away); the blocking work keeps running.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), work)
                .await
                .is_err()
        );
        assert_eq!(st.pw_permits.available_permits(), PW_PERMITS - 1);
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        assert_eq!(st.pw_permits.available_permits(), PW_PERMITS);
    }

    #[tokio::test]
    async fn deep_queue_is_refused() {
        let st = lazy_state();
        st.pw_inflight
            .store(PW_QUEUE_MAX, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            st.verify_pw("x", "y", &[]).await.map(|r| r.0),
            Err(AppError::ServerBusy)
        );
        st.pw_inflight.store(0, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(st.verify_pw("x", "y", &[]).await.map(|r| r.0), Ok(false));
    }

    const KEK: &str = "1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\r\n\r\n";
    const PEPPER: &str = "0123456789abcdef0123456789abcdef\n";

    fn files(kek: Option<&str>, pepper: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "coincraft-cfg-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (k, p) = (dir.join("kek"), dir.join("pepper"));
        if let Some(kek) = kek {
            std::fs::write(&k, kek).unwrap();
        }
        std::fs::write(&p, pepper).unwrap();
        (k, p)
    }

    fn load(kek: Option<&str>, pepper: &str) -> Result<AppState, String> {
        let (k, p) = files(kek, pepper);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let r = AppState::from_files(pool, Some(&k), &p, Default::default());
        if let Some(dir) = k.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
        r
    }

    #[tokio::test]
    async fn without_kek_starts_with_a_ring_that_opens_nothing() {
        let (_, p) = files(None, "p".repeat(32).as_str());
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let st = AppState::from_files(pool, None, &p, Default::default()).unwrap();
        let real = vault::KeyRing::parse("1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap();
        let s = real.seal(b"x", "o", "k", "id").unwrap();
        assert!(st.keys.open(&s, "o", "k", "id").is_err());
    }

    #[test]
    fn any_legacy_pw_var_refuses_start() {
        let env = |v: &[&str]| {
            v.iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
                .into_iter()
        };
        let e = refuse_legacy_env(env(&["PATH", "PW_ATTACHMENT_DIR"])).unwrap_err();
        assert!(
            e.contains("PW_ATTACHMENT_DIR") && e.contains("COINCRAFT_"),
            "{e}"
        );
        assert!(refuse_legacy_env(env(&["PW_KEK_FILE"])).is_err());
        assert!(refuse_legacy_env(env(&["PATH", "COINCRAFT_KEK_FILE"])).is_ok());
    }

    #[tokio::test]
    async fn good_files_load() {
        let st = load(Some(KEK), PEPPER).unwrap();
        assert_eq!(st.keys.current_version(), 1);
    }

    #[tokio::test]
    async fn short_pepper_names_var_and_hides_value() {
        let e = load(Some(KEK), "tooshort-secret\n").err().unwrap();
        assert!(
            e.contains("COINCRAFT_PEPPER_FILE") && e.contains("32 bytes"),
            "{e}"
        );
        assert!(!e.contains("tooshort-secret"), "{e}");
    }

    #[tokio::test]
    async fn missing_kek_names_var_and_path() {
        let e = load(None, PEPPER).err().unwrap();
        assert!(e.contains("COINCRAFT_KEK_FILE") && e.contains("kek"), "{e}");
    }

    #[tokio::test]
    async fn malformed_kek_names_var_and_hides_value() {
        let e = load(Some("1:c2VjcmV0LWtleQ==\n"), PEPPER).err().unwrap();
        assert!(
            e.contains("COINCRAFT_KEK_FILE") && e.contains("32 bytes"),
            "{e}"
        );
        assert!(!e.contains("c2VjcmV0LWtleQ"), "{e}");
    }
}

#[cfg(test)]
mod public_base_tests {
    use super::{help_url, public_base};

    #[test]
    fn help_url_keeps_query_and_anchor_and_refuses_junk() {
        assert_eq!(
            help_url(" https://h.example/docs?a=1#tokens ").as_deref(),
            Some("https://h.example/docs?a=1#tokens")
        );
        for bad in ["javascript:alert(1)", "nope", "https://u:p@h.example/"] {
            assert_eq!(help_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn public_base_is_normalised_or_refused() {
        assert_eq!(
            public_base("https://w.example.com/").as_deref(),
            Some("https://w.example.com")
        );
        for bad in [
            "ftp://a.com",
            "https://u:p@example.com",
            "https://a.com/?x=1",
            "https://a.com/#f",
            "nope",
        ] {
            assert_eq!(public_base(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod import_base_tests {
    use super::import_base;

    #[test]
    fn import_base_is_normalised_or_refused() {
        assert_eq!(
            import_base("https://Api.Example.com/v2/", false).as_deref(),
            Some("https://api.example.com/v2")
        );
        assert_eq!(import_base("https://a.com/x?k=1", false), None);
        assert_eq!(import_base("https://a.com/x#f", false), None);
        assert_eq!(import_base("http://a.com", false), None);
    }
}
