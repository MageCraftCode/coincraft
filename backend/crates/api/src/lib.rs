// Lets `src/testutil.rs` name this crate as `coincraft::` both from unit tests and from
// integration tests that include it by path.
extern crate self as coincraft;

pub mod audit;
pub mod bank_import;
pub mod budgets;
pub mod cli;
pub mod dates;
pub mod db;
pub mod email;
pub mod error;
pub mod export;
pub mod files;
pub mod fx;
pub mod graphs;
pub mod importer;
pub mod llm;
pub mod mcp;
pub mod money;
pub mod notify;
pub mod oauth;
mod oidc;
pub use oidc::Config as OidcConfig;
pub mod openapi;
pub mod period;
pub mod planning;
pub mod recurrence;
#[cfg(test)]
mod rls_tests;
pub mod routes;
pub mod secrets;
pub mod session;
pub mod sharing;
pub mod state;
mod strftime;
pub mod summary;
#[cfg(test)]
mod testutil;
pub mod throttle;
mod tls;
pub mod tokens;
pub mod tz;
pub mod util;

pub use email::{normalize_email, valid_email};
pub use openapi::openapi;
pub use state::AppState;

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, Uri, header},
    response::{Html, IntoResponse, Response},
    routing::any,
};
use serde::Serialize;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{path::Path, str::FromStr, time::Duration};
use tower_http::services::ServeDir;
use utoipa::ToSchema;

/// Runtime pool: host and database from `DATABASE_URL`, but logged in as the unprivileged
/// app role so row-level security applies. The password is read from a file, never env.
/// Lazy with a short acquire timeout, so /api/health answers fast when the DB is down.
pub fn app_pool(db_url: &str, user: &str, password_file: &Path) -> Result<PgPool, String> {
    let path = password_file.display();
    let pw = zeroize::Zeroizing::new(
        std::fs::read_to_string(password_file)
            .map_err(|e| format!("COINCRAFT_DB_APP_PASSWORD_FILE ({path}): cannot read: {e}"))?,
    );
    if pw.trim().is_empty() {
        return Err(format!(
            "COINCRAFT_DB_APP_PASSWORD_FILE ({path}): file is empty"
        ));
    }
    let opts = PgConnectOptions::from_str(db_url)
        .map_err(|_| "DATABASE_URL: not a valid postgres URL".to_string())?
        .username(user)
        .password(pw.trim());
    Ok(PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(2))
        .after_connect(|c, _| Box::pin(refuse_bypass(c)))
        .connect_lazy_with(opts))
}

/// Fails when the connected role bypasses row-level security: superuser, BYPASSRLS, or a
/// member of another role (it could `SET ROLE` into more rights). Run on every app-pool
/// connection, so a bypassing role never gets a working connection.
pub async fn refuse_bypass(conn: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    let bypass = sqlx::query_scalar!(
        r#"SELECT r.rolsuper OR r.rolbypassrls
                  OR EXISTS (SELECT 1 FROM pg_auth_members m WHERE m.member = r.oid) AS "b!"
           FROM pg_roles r WHERE r.rolname = current_user"#
    )
    .fetch_one(&mut *conn)
    .await?;
    if bypass {
        return Err(sqlx::Error::Configuration(
            "database role bypasses row-level security".into(),
        ));
    }
    Ok(())
}

/// Startup self-check on one direct connection (the pool would hide the reason behind its
/// retry loop): refuse a role that bypasses RLS or a failed login, with a one-line message.
/// Only an unreachable or not-yet-ready DB is let through (warned); /api/health reports it.
pub async fn check_app_role(pool: &PgPool) -> Result<(), String> {
    let opts = pool.connect_options();
    let role = opts.get_username().to_owned();
    let conn = tokio::time::timeout(
        Duration::from_secs(2),
        <sqlx::PgConnection as sqlx::Connection>::connect_with(&opts),
    )
    .await;
    let mut c = match conn {
        Err(_) => return classify_check_error(&role, sqlx::Error::PoolTimedOut),
        Ok(Err(e)) => return classify_check_error(&role, e),
        Ok(Ok(c)) => c,
    };
    let r = refuse_bypass(&mut c).await;
    let _ = sqlx::Connection::close(c).await;
    match r {
        Ok(()) => Ok(()),
        // Only refuse_bypass's own verdict; a Configuration error from connect_with (e.g. SASL)
        // is classified below with its own message.
        Err(sqlx::Error::Configuration(_)) => Err(format!(
            "database role {role} bypasses row-level security; use the unprivileged app role"
        )),
        Err(e) => classify_check_error(&role, e),
    }
}

/// Startup-check verdict for a failed connect or query: a DB that is unreachable or not ready
/// yet (starting up, too many connections) is warned and let through; anything else stops.
fn classify_check_error(role: &str, e: sqlx::Error) -> Result<(), String> {
    match e {
        sqlx::Error::Database(e) if matches!(e.code().as_deref(), Some("28P01" | "28000")) => Err(
            format!("database login failed for role {role} (check COINCRAFT_DB_APP_PASSWORD_FILE)"),
        ),
        sqlx::Error::Database(e) if e.is_transient_in_connect_phase() => {
            tracing::warn!(sqlstate = ?e.code(), "startup role check skipped: db not ready");
            Ok(())
        }
        sqlx::Error::Database(e) => Err(format!(
            "database check failed (sqlstate {})",
            e.code().as_deref().unwrap_or("?")
        )),
        sqlx::Error::Configuration(e) => Err(format!("database check failed: {e}")),
        e => {
            tracing::warn!(error = %e, "startup role check skipped: db unreachable");
            Ok(())
        }
    }
}

/// `app_pool` configured from `DATABASE_URL`, `COINCRAFT_DB_APP_USER` (default `coincraft_app`) and
/// `COINCRAFT_DB_APP_PASSWORD_FILE` (default `/run/secrets/coincraft_db_app_password`).
/// RUST_LOG overrides; unset or unparsable directives fall back to info. Server and CLI share it.
pub fn log_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::builder()
        .with_default_directive(tracing::level_filters::LevelFilter::INFO.into())
        .from_env_lossy()
}

pub fn app_pool_from_env() -> Result<PgPool, String> {
    let db_url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL not set".to_string())?;
    let user = std::env::var("COINCRAFT_DB_APP_USER").unwrap_or_else(|_| "coincraft_app".into());
    let pw_file = std::env::var("COINCRAFT_DB_APP_PASSWORD_FILE")
        .unwrap_or_else(|_| "/run/secrets/coincraft_db_app_password".into());
    app_pool(&db_url, &user, Path::new(&pw_file))
}

pub fn app(state: AppState, static_dir: &str) -> Router {
    let (api, _spec) = openapi::api_routes().split_for_parts();
    let api = api
        .fallback(|| async { error::AppError::NotFound })
        .method_not_allowed_fallback(|| async { error::AppError::MethodNotAllowed })
        .layer(axum::middleware::from_fn(session::same_origin))
        .with_state(state.clone());
    let oauth = oauth::router(state.clone());
    let mcp = mcp::router(state, api.clone());
    // SPA: extension-less unknown paths get index.html so client-side routes work on reload;
    // missing files (anything with an extension, and all of /_app) are real 404s.
    let index = format!("{static_dir}/index.html");
    let spa = ServeDir::new(static_dir).fallback(any(move |uri: Uri| async move {
        spa_fallback(uri, &index).await
    }));
    // index.html names the hashed bundles: a cached copy would pin users to an old build.
    // It is what `/` and every extension-less route answer; other files keep default caching.
    let spa = Router::new()
        .fallback_service(spa)
        .layer(axum::middleware::from_fn(
            |req: axum::extract::Request, next: axum::middleware::Next| async move {
                let last = req.uri().path().rsplit('/').next().unwrap_or_default();
                let is_index = !last.contains('.') || last == "index.html";
                let mut r = next.run(req).await;
                if is_index {
                    r.headers_mut().insert(
                        header::CACHE_CONTROL,
                        header::HeaderValue::from_static("no-cache"),
                    );
                    // No page of the app is framed; the OAuth consent page must not be (a hidden "Allow" click).
                    r.headers_mut().insert(
                        header::CONTENT_SECURITY_POLICY,
                        header::HeaderValue::from_static("frame-ancestors 'none'"),
                    );
                    r.headers_mut().insert(
                        header::X_FRAME_OPTIONS,
                        header::HeaderValue::from_static("DENY"),
                    );
                }
                r
            },
        ));
    let r = Router::new()
        .nest("/api", api)
        .merge(mcp)
        .merge(oauth)
        .nest_service("/_app", ServeDir::new(format!("{static_dir}/_app")))
        .fallback_service(spa);
    #[cfg(test)]
    #[allow(clippy::disallowed_methods)] // test-only route, outside the API spec on purpose
    let r = r.route(
        "/test-panic",
        axum::routing::get(|| async {
            let fail = true;
            assert!(!fail, "test panic");
        }),
    );
    // A panic answers the usual JSON 500 instead of dropping the connection.
    r.layer(tower_http::catch_panic::CatchPanicLayer::custom(|_| {
        error::AppError::Internal.into_response()
    }))
}

// shortcut: a dotted last path segment (e.g. /entries/john.doe) is treated as a file and
// returns 404 on reload, so keep dots out of the last route segment; upgrade to an asset
// manifest check if a route ever needs one.
async fn spa_fallback(uri: Uri, index: &str) -> Response {
    let last = uri.path().rsplit('/').next().unwrap_or_default();
    if last.contains('.') {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read_to_string(index).await {
        Ok(html) => Html(html).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[derive(Serialize, ToSchema)]
pub struct Health {
    /// `ok` or `degraded`.
    status: &'static str,
    /// `ok` or `down`.
    db: &'static str,
    /// Crate version. The build commit is not public: it is in `/api/me`.
    version: &'static str,
}

const VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) const COMMIT: &str = env!("COINCRAFT_COMMIT");

#[utoipa::path(get, path = "/health", responses(
    (status = 200, body = Health),
    (status = 503, description = "Database unreachable", body = Health),
))]
pub(crate) async fn health(State(st): State<AppState>) -> (StatusCode, Json<Health>) {
    match sqlx::query!("SELECT 1 AS one").fetch_one(&st.pool).await {
        Ok(_) => (
            StatusCode::OK,
            Json(Health {
                status: "ok",
                db: "ok",
                version: VERSION,
            }),
        ),
        Err(e) => {
            tracing::error!(error = %e, "health: db unreachable");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: "degraded",
                    db: "down",
                    version: VERSION,
                }),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tower::ServiceExt;

    async fn get_json(app: Router, uri: &str) -> (StatusCode, Value) {
        let res = app
            .oneshot(axum::http::Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn a_panicking_handler_answers_json_500() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let (status, body) =
            get_json(app(testutil::state(pool), "/nonexistent"), "/test-panic").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["code"], "internal");
    }

    #[sqlx::test(migrations = false)]
    async fn health_ok_when_db_up(pool: PgPool) {
        let (status, body) =
            get_json(app(testutil::state(pool), "/nonexistent"), "/api/health").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["db"], "ok");
        assert!(body["version"].is_string());
        assert!(
            body.get("commit").is_none(),
            "the build commit is not public"
        );
    }

    #[sqlx::test(migrations = false)]
    async fn health_body_is_unchanged(pool: PgPool) {
        let res = app(testutil::state(pool), "/nonexistent")
            .oneshot(
                axum::http::Request::get("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            body,
            format!(r#"{{"status":"ok","db":"ok","version":"{VERSION}"}}"#).as_bytes()
        );
    }

    #[sqlx::test(migrations = false)]
    async fn health_degraded_when_db_down(pool: PgPool) {
        let st = testutil::state(pool);
        st.pool.close().await;
        let (status, body) = get_json(app(st, "/nonexistent"), "/api/health").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["db"], "down");
    }

    #[tokio::test]
    async fn health_degraded_is_fast() {
        // TEST-NET-1 address: never answers, so only the acquire timeout ends the wait.
        let pool = app_pool("postgres://x@192.0.2.1:5432/x", "coincraft_app", &pw_file()).unwrap();
        let t = std::time::Instant::now();
        let (status, _) = get_json(app(testutil::state(pool), "/nonexistent"), "/api/health").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
    }

    async fn get_status(uri: &str) -> (StatusCode, String) {
        let (s, b, _) = get_full(uri).await;
        (s, b)
    }

    async fn get_full(uri: &str) -> (StatusCode, String, Option<String>) {
        let dir = std::env::temp_dir().join(format!("coincraft-static-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "<html>spa</html>").unwrap();
        std::fs::write(dir.join("robots.txt"), "User-agent: *").unwrap();
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://x@127.0.0.1:1/x")
            .unwrap();
        let res = app(testutil::state(pool), dir.to_str().unwrap())
            .oneshot(axum::http::Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let cc = res
            .headers()
            .get(header::CACHE_CONTROL)
            .map(|v| v.to_str().unwrap().to_string());
        let body = res.into_body().collect().await.unwrap().to_bytes();
        std::fs::remove_dir_all(&dir).unwrap();
        (status, String::from_utf8_lossy(&body).into_owned(), cc)
    }

    #[tokio::test]
    async fn index_is_no_cache() {
        for uri in ["/", "/expenses"] {
            let (status, _, cc) = get_full(uri).await;
            assert_eq!(
                (status, cc.as_deref()),
                (StatusCode::OK, Some("no-cache")),
                "{uri}"
            );
        }
        // Other root files and /_app assets keep default caching.
        assert_eq!(get_full("/robots.txt").await.2, None);
        assert_eq!(get_full("/_app/missing.js").await.2, None);
    }

    #[tokio::test]
    async fn missing_static_files_are_404_but_spa_routes_get_index() {
        assert_eq!(
            get_status("/_app/missing.js").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(get_status("/missing.png").await.0, StatusCode::NOT_FOUND);
        let (status, body) = get_status("/deep/route").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("spa"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn app_role_is_unprivileged(pool: PgPool) {
        let r = sqlx::query!(
            r#"SELECT rolsuper AS "s!", rolbypassrls AS "b!", rolcreaterole AS "r!",
                      rolcreatedb AS "d!", rolreplication AS "rep!"
               FROM pg_roles WHERE rolname = 'coincraft_app'"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!r.s && !r.b && !r.r && !r.d && !r.rep);
        let member_of = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.member
               WHERE r.rolname = 'coincraft_app'"#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(member_of, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn every_connection_refuses_a_bypassing_role(pool: PgPool) {
        let mut owner = pool.acquire().await.unwrap();
        assert!(refuse_bypass(&mut owner).await.is_err());
        let st = testutil::state(pool);
        let mut app = st.pool.acquire().await.unwrap();
        refuse_bypass(&mut app).await.unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn test_state_runs_as_app_role_and_cannot_touch_migrations(pool: PgPool) {
        let st = testutil::state(pool);
        let who = sqlx::query_scalar!(r#"SELECT current_user AS "u!""#)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        assert_eq!(who, "coincraft_app");
        // test-only raw SQL: the table is not part of the app schema
        let err = sqlx::query("DELETE FROM _sqlx_migrations")
            .execute(&st.pool)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
    }

    #[test]
    fn app_pool_reads_password_file_and_names_it_on_error() {
        let missing = std::path::Path::new("/nonexistent/coincraft_db_app_password");
        let e = app_pool("postgres://x@127.0.0.1:1/db", "coincraft_app", missing).unwrap_err();
        assert!(
            e.contains("COINCRAFT_DB_APP_PASSWORD_FILE")
                && e.contains("/nonexistent/coincraft_db_app_password")
        );
        let e = app_pool("not a url", "coincraft_app", &pw_file()).unwrap_err();
        assert!(e.starts_with("DATABASE_URL"));
        let e = app_pool(
            "postgres://x@127.0.0.1:1/db",
            "coincraft_app",
            Path::new("/dev/null"),
        )
        .unwrap_err();
        assert!(
            e.contains("COINCRAFT_DB_APP_PASSWORD_FILE") && e.contains("empty"),
            "{e}"
        );
    }

    /// A non-empty password file for pools that never connect; deleted when dropped.
    struct PwFile(std::path::PathBuf);
    impl std::ops::Deref for PwFile {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for PwFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn pw_file() -> PwFile {
        let p = std::env::temp_dir().join(format!("coincraft-pw-{}", uuid::Uuid::new_v4()));
        std::fs::write(&p, "deadbeef\n").unwrap();
        PwFile(p)
    }

    #[test]
    fn pw_file_cleans_up() {
        let f = pw_file();
        let p = f.0.clone();
        assert!(p.exists());
        drop(f);
        assert!(!p.exists());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn startup_refuses_a_role_that_bypasses_rls(pool: PgPool) {
        // The raw sqlx::test pool is the superuser owner.
        let e = check_app_role(&pool).await.unwrap_err();
        assert!(
            e.contains("bypasses row-level security") && e.contains("coincraft"),
            "{e}"
        );
        // Wrong password: a clear login error that names the role, never "unreachable".
        let wrong = PgPoolOptions::new().connect_lazy_with(
            (*pool.connect_options())
                .clone()
                .username("coincraft_app")
                .password("wrong"),
        );
        let e = check_app_role(&wrong).await.unwrap_err();
        assert!(
            e.contains("database login failed for role coincraft_app")
                && e.contains("COINCRAFT_DB_APP_PASSWORD_FILE"),
            "{e}"
        );
        // DB down: warn and start anyway, health reports it.
        let down = app_pool("postgres://x@127.0.0.1:1/db", "coincraft_app", &pw_file()).unwrap();
        check_app_role(&down).await.unwrap();
    }

    /// A database error with a chosen SQLSTATE; `transient` mimics Postgres' connect-phase list.
    #[derive(Debug)]
    struct FakeDbError(&'static str, bool);
    impl std::fmt::Display for FakeDbError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "fake {}", self.0)
        }
    }
    impl std::error::Error for FakeDbError {}
    impl sqlx::error::DatabaseError for FakeDbError {
        fn message(&self) -> &str {
            self.0
        }
        fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some(self.0.into())
        }
        fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
            self
        }
        fn is_transient_in_connect_phase(&self) -> bool {
            self.1
        }
        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    #[test]
    fn startup_check_lets_transient_errors_through_and_names_config_errors() {
        let db = |code, transient| sqlx::Error::Database(Box::new(FakeDbError(code, transient)));
        // 57P03 starting up, 53300 too many connections: warn and start.
        assert_eq!(classify_check_error("r", db("57P03", true)), Ok(()));
        assert_eq!(classify_check_error("r", db("53300", true)), Ok(()));
        assert_eq!(
            classify_check_error("r", db("42501", false)),
            Err("database check failed (sqlstate 42501)".into())
        );
        let e = classify_check_error(
            "r",
            sqlx::Error::Configuration("SASL nonce mismatch".into()),
        )
        .unwrap_err();
        assert!(
            e.contains("SASL nonce mismatch") && !e.contains("bypasses"),
            "{e}"
        );
        assert_eq!(classify_check_error("r", sqlx::Error::PoolTimedOut), Ok(()));
    }

    #[sqlx::test(migrations = false)]
    async fn unknown_api_path_is_json_404_not_spa(pool: PgPool) {
        let (status, body) =
            get_json(app(testutil::state(pool), "/nonexistent"), "/api/nope").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["code"], "not_found");
    }
}
