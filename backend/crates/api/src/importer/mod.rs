//! Import from an external bookkeeping source: read-only (GET) client on the FX SSRF guard.
use crate::error::AppError;

pub mod client;
pub mod provider;
pub mod record;
mod report;
pub mod run;
pub use client::Source;

/// Unit variants only: runs store `code()`, never upstream text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    NotConfigured,
    NoToken,
    Unauthorized,
    Unavailable,
    Blocked,
    Internal,
}

impl ImportError {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotConfigured => "import_not_configured",
            Self::NoToken => "import_token_missing",
            Self::Unauthorized => "import_token_rejected",
            Self::Unavailable => "import_unavailable",
            Self::Blocked => "import_blocked",
            Self::Internal => "internal",
        }
    }
}

impl From<AppError> for ImportError {
    fn from(_: AppError) -> Self {
        Self::Internal
    }
}

impl From<ImportError> for AppError {
    fn from(e: ImportError) -> Self {
        match e {
            ImportError::NotConfigured => AppError::Conflict("import_not_configured"),
            ImportError::NoToken => AppError::Conflict("import_token_missing"),
            ImportError::Unauthorized => AppError::Conflict("import_token_rejected"),
            ImportError::Unavailable => AppError::BadGateway("import_unavailable"),
            ImportError::Blocked => AppError::BadGateway("import_blocked"),
            ImportError::Internal => AppError::Internal,
        }
    }
}

#[cfg(test)]
pub mod mock {
    //! Local stand-in for the source API, serving a fixture directory.
    use axum::{
        extract::{Request, State},
        http::{HeaderMap, HeaderValue, StatusCode},
        response::{IntoResponse, Response},
    };
    use serde_json::Value;
    use std::{
        collections::VecDeque,
        path::Path,
        sync::{Arc, Mutex},
    };

    /// What the Nth request gets instead of the normal answer.
    pub enum Script {
        Pass,
        Status(u16, Option<&'static str>),
        Redirect(String),
    }

    #[derive(Default)]
    pub struct Inner {
        /// (method, path_and_query, headers)
        pub log: Mutex<Vec<(String, String, HeaderMap)>>,
        pub script: Mutex<VecDeque<Script>>,
        /// Replaces the `base` in `Link` headers, to point the next page elsewhere.
        pub link_base: Mutex<Option<String>>,
        /// Every page links to itself (a broken source).
        pub self_link: Mutex<bool>,
    }
    pub type Seen = Arc<Inner>;

    struct Ctx {
        seen: Seen,
        base: String,
        files: std::path::PathBuf,
    }

    fn file(dir: &Path, name: &str) -> Vec<Value> {
        let v: Value = serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap();
        match v {
            Value::Array(a) => a,
            _ => Vec::new(),
        }
    }

    /// A fixture dir without `budgets.json` has no budgets.
    fn optional(dir: &Path, name: &str) -> Vec<Value> {
        if dir.join(name).exists() {
            file(dir, name)
        } else {
            Vec::new()
        }
    }

    async fn handle(State(c): State<Arc<Ctx>>, req: Request) -> Response {
        let pq = req
            .uri()
            .path_and_query()
            .map(|p| p.as_str().to_owned())
            .unwrap_or_default();
        c.seen.log.lock().unwrap().push((
            req.method().to_string(),
            pq.clone(),
            req.headers().clone(),
        ));
        let step = c.seen.script.lock().unwrap().pop_front();
        if let Some(Script::Redirect(to)) = &step {
            let mut h = HeaderMap::new();
            h.insert("location", HeaderValue::from_str(to).unwrap());
            return (StatusCode::FOUND, h).into_response();
        }
        if let Some(Script::Status(code, ra)) = step {
            let mut h = HeaderMap::new();
            if let Some(ra) = ra {
                h.insert("retry-after", HeaderValue::from_static(ra));
            }
            return (StatusCode::from_u16(code).unwrap(), h, "{}").into_response();
        }
        let url = reqwest::Url::parse(&format!("{}{pq}", c.base)).unwrap();
        let q = |k: &str| {
            url.query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
        };
        let body = match url.path() {
            "/me" => {
                serde_json::from_slice(&std::fs::read(c.files.join("me.json")).unwrap()).unwrap()
            }
            p @ ("/accounts" | "/categories" | "/tags") => {
                Value::Array(file(&c.files, &format!("{}.json", &p[1..])))
            }
            "/budgets" => {
                // `budgets.status` makes the endpoint fail (a plan-gated or missing resource).
                if let Ok(code) = std::fs::read_to_string(c.files.join("budgets.status")) {
                    return StatusCode::from_u16(code.trim().parse().unwrap())
                        .unwrap()
                        .into_response();
                }
                Value::Array(optional(&c.files, "budgets.json"))
            }
            "/categories/sums" => {
                let month = q("from")
                    .unwrap_or_default()
                    .chars()
                    .take(7)
                    .collect::<String>();
                let all: Value = serde_json::from_slice(
                    &std::fs::read(c.files.join("category_sums.json")).unwrap(),
                )
                .unwrap();
                all.get(&month).cloned().unwrap_or(Value::Array(Vec::new()))
            }
            "/entries" => {
                let (from, to) = (
                    q("from").unwrap_or_default(),
                    q("to").unwrap_or_else(|| "9".into()),
                );
                let per: usize = q("per_page").and_then(|v| v.parse().ok()).unwrap_or(50);
                let page: usize = q("page").and_then(|v| v.parse().ok()).unwrap_or(0);
                let rows: Vec<Value> = file(&c.files, "entries.json")
                    .into_iter()
                    .filter(|e| {
                        let d = e["date"].as_str().unwrap_or_default();
                        from.as_str() <= d && d <= to.as_str()
                    })
                    .collect();
                let mut h = HeaderMap::new();
                let looping = *c.seen.self_link.lock().unwrap();
                if looping || (page + 1) * per < rows.len() {
                    // Like the real source: relative unless a test points the link elsewhere.
                    let base = c.seen.link_base.lock().unwrap().clone().unwrap_or_default();
                    let rest: Vec<String> = url
                        .query_pairs()
                        .filter(|(n, _)| n != "page")
                        .map(|(n, v)| format!("{n}={v}"))
                        .collect();
                    let link = format!(
                        "<{base}/entries?{}&page={}>; rel=\"next\"",
                        rest.join("&"),
                        if looping { page } else { page + 1 }
                    );
                    h.insert("link", HeaderValue::from_str(&link).unwrap());
                }
                let page_rows: Vec<Value> = rows.into_iter().skip(page * per).take(per).collect();
                return (h, serde_json::to_string(&page_rows).unwrap()).into_response();
            }
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        serde_json::to_string(&body).unwrap().into_response()
    }

    /// Serves `dir` (me/accounts/categories/tags/entries/category_sums .json) on 127.0.0.1.
    pub async fn serve(dir: &Path) -> (String, Seen) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen = Seen::default();
        let ctx = Arc::new(Ctx {
            seen: seen.clone(),
            base: base.clone(),
            files: dir.to_owned(),
        });
        let app = axum::Router::new().fallback(handle).with_state(ctx);
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (base, seen)
    }
}
