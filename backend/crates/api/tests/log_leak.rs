//! Gate: no secret, password or email in logs (incl. the FX token sent upstream).
//!
//! Its own test binary on purpose: capture of sqlx's statement log was unreliable when this
//! test shared a binary with the others; in its own process it is deterministic. The positive
//! assertions below prove capture.
#[path = "../src/testutil.rs"]
mod testutil;

use axum::http::Method;
use coincraft::error::AppError;
use serde_json::json;
use sqlx::PgPool;
use testutil::*;

const PLAIN: &str = "plaintext-canary-7f3a9c";
const FULL_CANARY: &str = "fullmail-canary-51d0e2";

/// Mailbox stand-in that records the password it was given and fails the way a server would.
struct Spy(std::sync::Mutex<Vec<String>>, fn() -> bank_mail::MailError);

impl coincraft::bank_import::Fetch for Spy {
    async fn fetch(
        &self,
        _address: &str,
        password: &secrecy::SecretString,
        _since: chrono::NaiveDate,
        _known: &std::collections::HashSet<u64>,
        _extra: &[String],
    ) -> Result<Vec<coincraft::bank_import::RawMail>, bank_mail::MailError> {
        use secrecy::ExposeSecret;
        self.0
            .lock()
            .unwrap()
            .push(password.expose_secret().to_owned());
        Err((self.1)())
    }

    async fn sender_list(
        &self,
        _: &str,
        _: &secrecy::SecretString,
        _: &str,
        _: chrono::NaiveDate,
    ) -> Result<Vec<coincraft::bank_import::SenderMail>, bank_mail::MailError> {
        Err((self.1)())
    }

    async fn sender_mails(
        &self,
        _: &str,
        _: &secrecy::SecretString,
        _: &str,
        _: chrono::NaiveDate,
        _: Option<&[u64]>,
    ) -> Result<Vec<coincraft::bank_import::RawMail>, bank_mail::MailError> {
        Err((self.1)())
    }

    async fn one(
        &self,
        _: &str,
        password: &secrecy::SecretString,
        _: u64,
    ) -> Result<Option<Vec<u8>>, bank_mail::MailError> {
        use secrecy::ExposeSecret;
        self.0
            .lock()
            .unwrap()
            .push(password.expose_secret().to_owned());
        Ok(Some(
            format!("Subject: s\r\nContent-Type: text/plain\r\n\r\n{FULL_CANARY}\r\n").into_bytes(),
        ))
    }

    async fn others(
        &self,
        _address: &str,
        password: &secrecy::SecretString,
        _since: chrono::NaiveDate,
    ) -> Result<Vec<(&'static str, usize)>, bank_mail::MailError> {
        use secrecy::ExposeSecret;
        self.0
            .lock()
            .unwrap()
            .push(password.expose_secret().to_owned());
        Err((self.1)())
    }

    async fn count(
        &self,
        _address: &str,
        password: &secrecy::SecretString,
        _since: chrono::NaiveDate,
    ) -> Result<usize, bank_mail::MailError> {
        use secrecy::ExposeSecret;
        self.0
            .lock()
            .unwrap()
            .push(password.expose_secret().to_owned());
        Err((self.1)())
    }
}

fn app(st: &coincraft::AppState) -> axum::Router {
    coincraft::app(st.clone(), "/nonexistent")
}

/// Gate: no secret or password in logs.
#[sqlx::test(migrations = "../../migrations")]
async fn logs_have_no_plaintext(pool: PgPool) {
    // reqwest logs through `log`, not `tracing`: bridge it so its records are checked too.
    tracing_log::LogTracer::init().unwrap();
    let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let w = buf.clone();
    let _g = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || LogWriter(w.clone()))
            .finish(),
    );
    let mut st = state(pool);
    st.fx_allow_private = true;
    // FX mock: records the Authorization header it gets, so the fetch below provably sends it.
    let auth = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = auth.clone();
    let mock = axum::Router::new().fallback(move |h: axum::http::HeaderMap| {
        let seen = seen.clone();
        async move {
            let v = h.get("authorization").and_then(|v| v.to_str().ok());
            seen.lock().unwrap().extend(v.map(String::from));
            (axum::http::StatusCode::UNAUTHORIZED, "{}")
        }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, mock).await.unwrap() });
    coincraft::fx::save_source(&st, &coincraft::fx::FxSource::Bccr { url: base })
        .await
        .unwrap();
    let uid = make_user(&st, "a@x.io", PW, true).await;
    let c = login(app(&st), "a@x.io", PW).await;
    call(
        app(&st),
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({"email": "a@x.io", "password": "wrong-canary-pw"})),
    )
    .await;
    call(
        app(&st),
        Method::PUT,
        "/api/me/secrets/imap_password",
        Some(&c),
        Some(json!({"value": PLAIN})),
    )
    .await;
    call(
        app(&st),
        Method::PUT,
        "/api/admin/settings/fx_token",
        Some(&c),
        Some(json!({"value": PLAIN})),
    )
    .await;
    call(
        app(&st),
        Method::PUT,
        "/api/me/secrets/imap_password",
        Some(&c),
        Some(json!({"value": PLAIN.repeat(500)})),
    )
    .await;
    // Telegram: Probar against a stub answering 500 and against a closed port. The token sits in
    // the request URL, so any formatted reqwest error would print it.
    const TG: &str = "123456:plaintext-canary-7f3a9c";
    let tg =
        axum::Router::new().fallback(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tg_base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, tg).await.unwrap() });
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_base = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    call(
        app(&st),
        Method::PUT,
        "/api/me/channels/telegram",
        Some(&c),
        Some(json!({"enabled": true, "config": {"chat_id": "42"}})),
    )
    .await;
    call(
        app(&st),
        Method::PUT,
        "/api/me/secrets/telegram_bot_token",
        Some(&c),
        Some(json!({"value": TG})),
    )
    .await;
    for base in [tg_base, closed_base] {
        let mut tgst = st.clone();
        tgst.telegram_api = base;
        let (s, _, b) = call(
            app(&tgst),
            Method::POST,
            "/api/me/channels/telegram/test",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(b["code"], "telegram_unavailable", "{s}");
    }
    // SMTP: Probar against a stub answering 535 and against a closed port. Neither the password
    // nor the user name or addresses may reach the logs.
    const SMTP_PW: &str = "smtp-canary-pw-5b1e8d";
    const SMTP_USER: &str = "smtp-canary-user-5b1e8d";
    let (smtp_port, _) = smtp_stub(false);
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_port = closed.local_addr().unwrap().port();
    drop(closed);
    call(
        app(&st),
        Method::PUT,
        "/api/me/secrets/smtp_password",
        Some(&c),
        Some(json!({"value": SMTP_PW})),
    )
    .await;
    let mut mail_st = st.clone();
    mail_st.notify_allow_private = true;
    for (port, want) in [
        (smtp_port, "smtp_auth_rejected"),
        (closed_port, "smtp_unavailable"),
    ] {
        let (s, _, _) = call(
            app(&mail_st),
            Method::PUT,
            "/api/me/channels/email",
            Some(&c),
            Some(
                json!({"enabled": true, "config": {"host": "127.0.0.1", "port": port,
                "username": SMTP_USER, "from": "from-canary@x.io", "to": "to-canary@x.io"}}),
            ),
        )
        .await;
        assert_eq!(s, axum::http::StatusCode::OK);
        let (_, _, b) = call(
            app(&mail_st),
            Method::POST,
            "/api/me/channels/email/test",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(b["code"], want);
    }
    let (s, _, b) = call(
        app(&st),
        Method::POST,
        "/api/admin/fx/fetch",
        Some(&c),
        None,
    )
    .await;
    assert_eq!(b["code"], "fx_token_rejected", "{s}");
    assert_eq!(*auth.lock().unwrap(), [format!("Bearer {PLAIN}")]);
    // Bound, not inlined: sqlx's DEBUG statement log prints the SQL text, so a literal
    // email would trip this test on its own fixture rather than on app code.
    let dup = sqlx::query!(
        "INSERT INTO app_user (email, password_hash) VALUES ($1, 'x')",
        "a@x.io"
    )
    .execute(&st.pool)
    .await
    .unwrap_err();
    let _ = AppError::from(dup); // unique violation message would contain the email
    let _ = coincraft::cli::create_admin(&st, "a@x.io", PW, false).await;
    // Bank mail: the decrypted password reaches the reader, yet neither it nor the failure paths log it.
    let mut tx = coincraft::db::as_user(&st.pool, uid).await.unwrap();
    let source = sqlx::query_scalar!(
        "INSERT INTO mail_source (owner_id, address, state, since) VALUES ($1, $2, 'active', '2026-01-01') RETURNING id",
        uid,
        "mailbox-canary@x.io"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let now = chrono::Utc::now();
    let io = Spy(Default::default(), || bank_mail::MailError::Io);
    assert!(
        coincraft::bank_import::run_with(&st, uid, source, now, &io)
            .await
            .is_err()
    );
    let auth = Spy(Default::default(), || bank_mail::MailError::Auth);
    coincraft::bank_import::run_with(&st, uid, source, now, &auth)
        .await
        .unwrap();
    // "Ver correo completo": the mail text is handed to the caller and goes nowhere else.
    let mut tx = coincraft::db::as_user(&st.pool, uid).await.unwrap();
    let msg = sqlx::query_scalar!(
        "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome)
         VALUES ($1, $2, 77, now(), 'unparsed') RETURNING id",
        uid,
        source
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // the Auth run above paused the source
    sqlx::query!(
        "UPDATE mail_source SET state = 'active', paused_from = NULL, paused_secret_id = NULL"
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let full = Spy(Default::default(), || bank_mail::MailError::Io);
    let out = coincraft::routes::bank_import::full_text_with(&st, uid, msg, &full)
        .await
        .unwrap();
    assert!(
        out.text.as_deref().is_some_and(|t| t.contains(FULL_CANARY)),
        "{:?}",
        out.code
    );
    assert_eq!(*full.0.lock().unwrap(), [PLAIN]);
    assert_eq!(*io.0.lock().unwrap(), [PLAIN]);
    assert_eq!(*auth.0.lock().unwrap(), [PLAIN]);
    let logs = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("database error"), "capture works: {logs}");
    // sqlx's DEBUG statement events must reach this buffer too, or the needle checks
    // below say nothing about what sqlx would log.
    assert!(
        logs.contains("INSERT INTO secret"),
        "sqlx statement log not captured: {logs}"
    );
    assert!(
        logs.contains("reqwest::connect"),
        "reqwest log not captured: {logs}"
    );
    // What AUTH PLAIN and AUTH LOGIN put on the wire, base64 encoded.
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    let wire = [
        B64.encode(format!("\0{SMTP_USER}\0{SMTP_PW}")),
        B64.encode(SMTP_USER),
        B64.encode(SMTP_PW),
    ];
    for needle in wire.iter().map(String::as_str).chain([
        PLAIN,
        "bot123456",
        PW,
        "wrong-canary-pw",
        "a@x.io",
        SMTP_PW,
        SMTP_USER,
        "from-canary",
        "to-canary",
        FULL_CANARY,
    ]) {
        assert!(!logs.contains(needle), "{needle} leaked into logs");
    }
}

struct LogWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
impl std::io::Write for LogWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
