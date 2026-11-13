//! GET-only client: the token goes to URLs under `COINCRAFT_IMPORT_URL/` only, never to a redirect
//! or a `Link` that points elsewhere.
use super::ImportError;
use crate::{AppState, fx, secrets};
use base64::{Engine, engine::general_purpose::STANDARD};
use import_ext::http::{next_link, retry_after};
use serde::de::DeserializeOwned;
use uuid::Uuid;
use zeroize::Zeroizing;

const MAX_ATTEMPTS: u32 = 5;
pub const MAX_PAGES: usize = 10_000;
/// Total body bytes of one `get_all` (years of entries are tens of MiB at most).
const MAX_TOTAL_BYTES: usize = 256 * 1024 * 1024;

/// No `Debug`: `auth` is the credential.
pub struct Source {
    base: String,
    auth: Zeroizing<Vec<u8>>,
    allow_private: bool,
}

impl Source {
    pub async fn for_user(st: &AppState, user: Uuid) -> Result<Source, ImportError> {
        let base = st.import_url.clone().ok_or(ImportError::NotConfigured)?;
        let token = secrets::get(st, Some(user), "import_token")
            .await?
            .ok_or(ImportError::NoToken)?;
        let mut raw = Zeroizing::new(token.to_vec());
        raw.push(b':');
        let mut b64 = Zeroizing::new(String::new());
        STANDARD.encode_string(&*raw, &mut b64);
        let mut auth = Zeroizing::new(b"Basic ".to_vec());
        auth.extend_from_slice(b64.as_bytes());
        Ok(Source {
            base,
            auth,
            allow_private: st.fx_allow_private,
        })
    }

    /// One GET with 429 handling: wait `Retry-After` (capped 60 s), at most 5 attempts.
    async fn fetch(&self, url: &str) -> Result<fx::Fetched, ImportError> {
        for attempt in 0..MAX_ATTEMPTS {
            let f = fx::guarded_fetch(self.allow_private, url, Some(("Authorization", &self.auth)))
                .await
                .map_err(|e| match e {
                    fx::FxError::Unauthorized => {
                        tracing::debug!("import source rejected the token");
                        ImportError::Unauthorized
                    }
                    fx::FxError::Blocked => ImportError::Blocked,
                    fx::FxError::Internal => ImportError::Internal,
                    _ => ImportError::Unavailable,
                })?;
            if f.status != 429 {
                return Ok(f);
            }
            if attempt + 1 < MAX_ATTEMPTS {
                tokio::time::sleep(retry_after(f.retry_after.as_deref(), attempt)).await;
            }
        }
        Err(ImportError::Unavailable)
    }

    fn url(&self, path_and_query: &str) -> Result<String, ImportError> {
        if !path_and_query.starts_with('/') {
            return Err(ImportError::Blocked);
        }
        Ok(format!("{}{path_and_query}", self.base))
    }

    pub async fn get<T: DeserializeOwned>(&self, path_and_query: &str) -> Result<T, ImportError> {
        let f = self.fetch(&self.url(path_and_query)?).await?;
        serde_json::from_slice(&f.body).map_err(|_| ImportError::Unavailable)
    }

    /// One page (path or a `Link` URL from a previous page) and the next page's URL, so the
    /// caller can write and heartbeat between pages.
    pub async fn page<T: DeserializeOwned>(
        &self,
        path_or_url: &str,
    ) -> Result<(Vec<T>, Option<String>), ImportError> {
        let url = if path_or_url.starts_with('/') {
            self.url(path_or_url)?
        } else {
            path_or_url.to_owned()
        };
        let f = self.fetch(&url).await?;
        let rows = serde_json::from_slice(&f.body).map_err(|_| ImportError::Unavailable)?;
        let next = match f.link.as_deref() {
            Some(l) => next_link(l, &url, &self.base).map_err(|()| ImportError::Blocked)?,
            None => None,
        };
        Ok((rows, next))
    }

    /// The first page, then each `rel="next"` link (same origin only), concatenated.
    pub async fn get_all<T: DeserializeOwned>(
        &self,
        path_and_query: &str,
    ) -> Result<Vec<T>, ImportError> {
        self.get_all_capped(path_and_query, MAX_TOTAL_BYTES).await
    }

    async fn get_all_capped<T: DeserializeOwned>(
        &self,
        path_and_query: &str,
        max_bytes: usize,
    ) -> Result<Vec<T>, ImportError> {
        let mut total = 0;
        let mut url = self.url(path_and_query)?;
        let mut all = Vec::new();
        for _ in 0..MAX_PAGES {
            let f = self.fetch(&url).await?;
            total += f.body.len();
            if total > max_bytes {
                return Err(ImportError::Unavailable);
            }
            all.extend(
                serde_json::from_slice::<Vec<T>>(&f.body).map_err(|_| ImportError::Unavailable)?,
            );
            let next = match f.link.as_deref() {
                Some(l) => next_link(l, &url, &self.base).map_err(|()| ImportError::Blocked)?,
                None => None,
            };
            match next {
                Some(n) => url = n,
                None => return Ok(all),
            }
        }
        Err(ImportError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        importer::mock::{self, Script},
        testutil::{make_user, state},
    };
    use base64::Engine;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::{
        io::Write,
        sync::{Arc, Mutex},
    };

    const TOKEN: &str = "tok-canary-5d1e";

    /// Fixture dir with `n` entries, one per day from 2026-01-01.
    fn dir(n: usize) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("pw-import-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        let rows: Vec<Value> = (1..=n)
            .map(|i| json!({"id": format!("{i}-0"), "date": format!("2026-01-{i:02}")}))
            .collect();
        std::fs::write(d.join("entries.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
        d
    }

    async fn setup(pool: PgPool, n: usize, token: bool) -> (AppState, Uuid, mock::Seen, String) {
        let mut st = state(pool);
        st.fx_allow_private = true;
        let (base, seen) = mock::serve(&dir(n)).await;
        st.import_url = Some(base.clone());
        let u = make_user(&st, "a@x.io", crate::testutil::PW, false).await;
        if token {
            secrets::put(&st, Some(u), "import_token", TOKEN.as_bytes())
                .await
                .unwrap();
        }
        (st, u, seen, base)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn get_all_follows_next_with_basic_auth(pool: PgPool) {
        let (st, u, seen, _) = setup(pool, 7, true).await;
        let src = Source::for_user(&st, u).await.unwrap();
        let rows: Vec<Value> = src
            .get_all("/entries?from=2026-01-01&to=2026-12-31&per_page=3&page=0")
            .await
            .unwrap();
        assert_eq!(rows.len(), 7);
        let log = seen.log.lock().unwrap();
        assert_eq!(log.len(), 3);
        let want = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("{TOKEN}:"))
        );
        for (m, _, h) in log.iter() {
            assert_eq!(m, "GET");
            assert_eq!(h["authorization"], want.as_str());
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn next_link_to_other_origin_is_refused(pool: PgPool) {
        let (st, u, seen, base) = setup(pool, 7, true).await;
        let port = base.rsplit(':').next().unwrap();
        *seen.link_base.lock().unwrap() = Some(format!("http://127.0.0.2:{port}"));
        let src = Source::for_user(&st, u).await.unwrap();
        let r = src
            .get_all::<Value>("/entries?from=2026-01-01&to=2026-12-31&per_page=3&page=0")
            .await;
        assert_eq!(r.unwrap_err(), ImportError::Blocked);
        assert_eq!(seen.log.lock().unwrap().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn retry_after_is_honoured(pool: PgPool) {
        let (st, u, seen, _) = setup(pool, 2, true).await;
        let src = Source::for_user(&st, u).await.unwrap();
        seen.script
            .lock()
            .unwrap()
            .push_back(Script::Status(429, Some("1")));
        let t = std::time::Instant::now();
        let r: Vec<Value> = src
            .get_all("/entries?from=2026-01-01&to=2026-12-31")
            .await
            .unwrap();
        assert_eq!(r.len(), 2);
        assert!(t.elapsed() >= std::time::Duration::from_secs(1));
        assert_eq!(seen.log.lock().unwrap().len(), 2);

        // "0" keeps the exhaustion case instant.
        seen.log.lock().unwrap().clear();
        for _ in 0..6 {
            seen.script
                .lock()
                .unwrap()
                .push_back(Script::Status(429, Some("0")));
        }
        let r = src.get_all::<Value>("/entries").await;
        assert_eq!(r.unwrap_err(), ImportError::Unavailable);
        assert_eq!(seen.log.lock().unwrap().len(), 5);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unauthorized_is_not_retried(pool: PgPool) {
        let (st, u, seen, _) = setup(pool, 2, true).await;
        let src = Source::for_user(&st, u).await.unwrap();
        for code in [401, 403] {
            seen.log.lock().unwrap().clear();
            seen.script
                .lock()
                .unwrap()
                .push_back(Script::Status(code, None));
            let r = src.get_all::<Value>("/entries").await;
            assert_eq!(r.unwrap_err(), ImportError::Unauthorized);
            assert_eq!(seen.log.lock().unwrap().len(), 1);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn not_configured_and_no_token(pool: PgPool) {
        let (mut st, u, seen, _) = setup(pool, 1, false).await;
        assert_eq!(
            Source::for_user(&st, u).await.err(),
            Some(ImportError::NoToken)
        );
        st.import_url = None;
        assert_eq!(
            Source::for_user(&st, u).await.err(),
            Some(ImportError::NotConfigured)
        );
        assert!(seen.log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn guarded_fetch_refuses_internal() {
        let r = fx::guarded_fetch(false, "https://127.0.0.1/", None).await;
        assert_eq!(r.err(), Some(fx::FxError::Blocked));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn guarded_fetch_passes_429(pool: PgPool) {
        let (_, _, seen, base) = setup(pool, 1, false).await;
        seen.script
            .lock()
            .unwrap()
            .push_back(Script::Status(429, Some("7")));
        let f = fx::guarded_fetch(true, &format!("{base}/me"), None)
            .await
            .unwrap();
        assert_eq!((f.status, f.retry_after.as_deref()), (429, Some("7")));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn get_all_stops_at_the_byte_cap(pool: PgPool) {
        let (st, u, seen, _) = setup(pool, 7, true).await;
        let src = Source::for_user(&st, u).await.unwrap();
        let q = "/entries?from=2026-01-01&to=2026-12-31&per_page=3&page=0";
        let r = src.get_all_capped::<Value>(q, 150).await;
        assert_eq!(r.unwrap_err(), ImportError::Unavailable);
        assert!(seen.log.lock().unwrap().len() < 3);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn redirects_are_not_followed(pool: PgPool) {
        let (mut st, u, seen, _) = setup(pool, 1, true).await;
        let (target, hit) = mock::serve(&dir(1)).await;
        seen.script
            .lock()
            .unwrap()
            .push_back(Script::Redirect(format!("{target}/me")));
        let src = Source::for_user(&st, u).await.unwrap();
        assert_eq!(
            src.get::<Value>("/me").await.unwrap_err(),
            ImportError::Unavailable
        );
        // Same guard serves the FX job.
        st.fx_allow_private = true;
        let base = st.import_url.clone().unwrap();
        seen.script
            .lock()
            .unwrap()
            .push_back(Script::Redirect(format!("{target}/me")));
        assert!(
            fx::guarded_get(&st, &format!("{base}/me"), None)
                .await
                .is_err()
        );
        assert!(hit.log.lock().unwrap().is_empty());
    }

    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn token_never_logged(pool: PgPool) {
        // Process-wide capture (no other test installs a subscriber): a scoped one raced with
        // the callsite interest other tests' threads cache while no subscriber exists.
        static BUF: std::sync::OnceLock<Arc<Mutex<Vec<u8>>>> = std::sync::OnceLock::new();
        let buf = BUF
            .get_or_init(|| {
                let buf = Arc::new(Mutex::new(Vec::new()));
                let w = buf.clone();
                tracing::subscriber::set_global_default(
                    tracing_subscriber::fmt()
                        .with_max_level(tracing::Level::TRACE)
                        .with_writer(move || Buf(w.clone()))
                        .finish(),
                )
                .unwrap();
                buf
            })
            .clone();
        let (st, u, seen, _) = setup(pool, 2, true).await;
        seen.script
            .lock()
            .unwrap()
            .push_back(Script::Status(401, None));
        let src = Source::for_user(&st, u).await.unwrap();
        let r = src.get_all::<Value>("/entries").await;
        assert!(r.is_err());
        let log = String::from_utf8_lossy(&buf.lock().unwrap()).into_owned();
        assert!(log.contains("rejected the token"), "capture works");
        let b64 = base64::engine::general_purpose::STANDARD.encode(format!("{TOKEN}:"));
        assert!(!log.contains(TOKEN) && !log.contains(&b64));
    }
}
