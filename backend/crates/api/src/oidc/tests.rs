use super::*;
use crate::testutil::{PW, call, login, make_user, state};
use axum::http::{Method, StatusCode};
use serde_json::json;
use sqlx::PgPool;

const ISSUER: &str = "https://id.example.org";
const EMAIL: &str = "casey@example.org";
const START: &str = "/api/auth/oidc/start";
const FINISH: &str = "/api/auth/oidc/finish";
const LINK: &str = "/api/me/oidc";

fn enabled(pool: PgPool) -> AppState {
    let mut st = state(pool);
    st.oidc = Some(Arc::new(Config {
        issuer: IssuerUrl::new(ISSUER.into()).unwrap(),
        client_id: "coincraft".into(),
        secret: "test placeholder".into(),
        callback: RedirectUrl::new("https://app.example.org/api/auth/oidc/callback".into())
            .unwrap(),
        http: crate::tls::http_client().build().unwrap(),
        allow_provisioning: false,
    }));
    st
}

fn provisioning_enabled(pool: PgPool) -> AppState {
    let mut st = enabled(pool);
    Arc::get_mut(st.oidc.as_mut().unwrap())
        .unwrap()
        .allow_provisioning = true;
    st
}

async fn pending(st: &AppState, intent: Intent, subject: &str, email: Option<&str>) -> String {
    let (browser, hash) = auth::new_token("").unwrap();
    let payload = pack(Flow::Pending(Pending {
        intent,
        issuer: ISSUER.into(),
        client_id: "coincraft".into(),
        subject: subject.into(),
        verified_email: email.map(str::to_owned),
    }))
    .unwrap();
    sqlx::query("INSERT INTO oidc_flow (browser_hash, payload) VALUES ($1, $2)")
        .bind(hash)
        .bind(payload)
        .execute(&st.pool)
        .await
        .unwrap();
    format!("{COOKIE}={browser}")
}

fn login_intent() -> Intent {
    Intent::Login {
        remember: true,
        next: "/oauth/authorize".into(),
    }
}

fn login_cookie(headers: &HeaderMap) -> String {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().split(';').next().unwrap())
        .find(|c| !c.starts_with(COOKIE))
        .unwrap()
        .to_owned()
}

async fn linked_subject(st: &AppState, user: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT oidc_subject FROM app_user WHERE id = $1")
        .bind(user)
        .fetch_one(&st.pool)
        .await
        .unwrap()
}

#[test]
fn return_paths_are_local() {
    for path in [
        "//other.example",
        "/\\other.example",
        "/\n/other.example",
        "https://other.example",
    ] {
        assert_eq!(local_path(Some(path), "/"), "/");
    }
    assert_eq!(
        local_path(Some("/oauth/authorize?a=%2F"), "/"),
        "/oauth/authorize?a=%2F"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn disabled_by_default(pool: PgPool) {
    let app = crate::app(state(pool), "/unused");
    let (status, _, body) = call(app.clone(), Method::GET, "/api/auth/oidc", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"enabled": false}));
    let (status, _, _) = call(
        app,
        Method::POST,
        START,
        None,
        Some(json!({"remember": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_linked_identities_can_sign_in_when_provisioning_is_off(pool: PgPool) {
    let st = enabled(pool);
    let admin = make_user(&st, "admin@example.org", PW, true).await;
    let app = crate::app(st.clone(), "/unused");
    let browser = pending(&st, login_intent(), "casey", Some(EMAIL)).await;
    let (status, headers, body) = call(
        app.clone(),
        Method::POST,
        FINISH,
        Some(&browser),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "oidc_provisioning_disabled");
    assert!(!headers.contains_key(header::SET_COOKIE));
    let mut tx = crate::db::as_user(&st.pool, admin).await.unwrap();
    for query in [
        "SELECT count(*) FROM app_user WHERE NOT is_admin",
        "SELECT count(*) FROM session",
        "SELECT count(*) FROM audit_event",
    ] {
        assert_eq!(
            sqlx::query_scalar::<_, i64>(query)
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            0
        );
    }
    tx.commit().await.unwrap();

    let user = make_user(&st, EMAIL, PW, false).await;
    let cookie = login(app.clone(), EMAIL, PW).await;
    let sid: Uuid = sqlx::query_scalar("SELECT id FROM session WHERE user_id = $1")
        .bind(user)
        .fetch_one(&st.pool)
        .await
        .unwrap();
    let link = pending(&st, Intent::Link { sid, user }, "casey", Some(EMAIL)).await;
    let both = format!("{cookie}; {link}");
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&both),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let (status, _, body) = call(app, Method::POST, FINISH, Some(&browser), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn sign_in_starts_are_capped_per_client_before_provider_work(pool: PgPool) {
    use axum::{Extension, extract::ConnectInfo};
    use std::net::SocketAddr;

    let mut st = enabled(pool);
    // The provider endpoint is intentionally unavailable, so admitted starts report 502.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("https://{}", listener.local_addr().unwrap());
    drop(listener);
    Arc::get_mut(st.oidc.as_mut().unwrap()).unwrap().issuer = IssuerUrl::new(issuer).unwrap();
    let app = crate::app(st.clone(), "/unused");
    let from = |ip: &str| {
        app.clone()
            .layer(Extension(ConnectInfo(ip.parse::<SocketAddr>().unwrap())))
    };
    let first = from("192.0.2.1:10000");
    let second = from("192.0.2.2:10000");
    let start = |app| {
        call(
            app,
            Method::POST,
            START,
            None,
            Some(json!({"remember": false})),
        )
    };
    for _ in 0..19 {
        assert_eq!(start(first.clone()).await.0, StatusCode::BAD_GATEWAY);
    }
    let (first_result, second_result) = tokio::join!(start(first.clone()), start(first.clone()));
    let mut statuses = [first_result.0, second_result.0];
    statuses.sort_unstable();
    assert_eq!(
        statuses,
        [StatusCode::TOO_MANY_REQUESTS, StatusCode::BAD_GATEWAY]
    );
    let (status, _, body) = start(first.clone()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "too_many_attempts");
    assert_eq!(start(second).await.0, StatusCode::BAD_GATEWAY);
    sqlx::query(
        "UPDATE login_throttle SET locked_until = now() WHERE key = 'oidc-start:192.0.2.1'",
    )
    .execute(&st.pool)
    .await
    .unwrap();
    assert_eq!(start(first).await.0, StatusCode::BAD_GATEWAY);
}

#[sqlx::test(migrations = "../../migrations")]
async fn provisioning_is_single_use_and_local_password_requires_recent_provider_auth(pool: PgPool) {
    let st = provisioning_enabled(pool);
    let admin = make_user(&st, "admin@example.org", PW, true).await;
    let app = crate::app(st.clone(), "/unused");
    let a = pending(&st, login_intent(), "casey", Some(EMAIL)).await;
    let b = pending(&st, login_intent(), "casey", Some(EMAIL)).await;
    let ((status, headers, body), (other, _, _)) = tokio::join!(
        call(app.clone(), Method::POST, FINISH, Some(&a), Some(json!({}))),
        call(app.clone(), Method::POST, FINISH, Some(&b), Some(json!({})))
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(other, StatusCode::OK);
    assert_eq!(body["url"], "/oauth/authorize");
    let cookie = login_cookie(&headers);
    let (replayed, _, _) = call(app.clone(), Method::POST, FINISH, Some(&a), Some(json!({}))).await;
    assert_eq!(replayed, StatusCode::UNAUTHORIZED);
    let (status, _, profile) = call(app.clone(), Method::GET, "/api/me", Some(&cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(profile["has_password"], false);
    assert_eq!(profile["is_admin"], false);
    assert_eq!(profile["email"], EMAIL);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM app_user WHERE NOT is_admin")
            .fetch_one(&st.pool)
            .await
            .unwrap(),
        1
    );
    let mut tx = crate::db::as_user(&st.pool, admin).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM audit_event e JOIN app_user u ON e.actor_user_id = u.id
             WHERE e.kind = 'oidc_account_created' AND e.subject_user_id = u.id",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap(),
        1
    );
    tx.commit().await.unwrap();

    let change = |code: Option<&str>| {
        call(
            app.clone(),
            Method::PUT,
            "/api/me/password",
            Some(&cookie),
            Some(json!({"current": "", "new": PW, "totp_code": code})),
        )
    };
    assert_eq!(change(None).await.0, StatusCode::FORBIDDEN);
    let (sid, user) =
        sqlx::query_as::<_, (Uuid, Uuid)>("SELECT id, user_id FROM session WHERE token_hash = $1")
            .bind(auth::hash_token(cookie.split_once('=').unwrap().1))
            .fetch_one(&st.pool)
            .await
            .unwrap();
    let reauth = pending(
        &st,
        Intent::Reauth {
            sid,
            user,
            next: SETTINGS.into(),
        },
        "casey",
        None,
    )
    .await;
    let both = format!("{cookie}; {reauth}");
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&reauth),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&both),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::OK
    );
    crate::secrets::put(&st, Some(user), "totp_seed", &[7; 20])
        .await
        .unwrap();
    let codes = auth::new_recovery_codes().unwrap();
    for code in codes.iter().take(2) {
        sqlx::query("INSERT INTO recovery_code (user_id, code_hash) VALUES ($1, $2)")
            .bind(user)
            .bind(auth::hash_token(&auth::normalize_recovery(code)))
            .execute(&st.pool)
            .await
            .unwrap();
    }
    let (status, _, body) = change(None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "totp_required");
    assert_eq!(change(Some(&codes[0])).await.0, StatusCode::OK);
    let (status, _, body) = call(
        app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({"email": EMAIL, "password": PW, "totp": codes[1]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[sqlx::test(migrations = "../../migrations")]
async fn link_and_unlink_require_the_owning_session_and_its_credentials(pool: PgPool) {
    let st = enabled(pool);
    let app = crate::app(st.clone(), "/unused");
    let user = make_user(&st, EMAIL, PW, false).await;
    let other_email = "other@example.org";
    let other_pw = "Another-qualifier-pavement-851";
    let other = make_user(&st, other_email, other_pw, false).await;
    let cookie = login(app.clone(), EMAIL, PW).await;
    let other_cookie = login(app.clone(), other_email, other_pw).await;
    let sid: Uuid = sqlx::query_scalar("SELECT id FROM session WHERE user_id = $1")
        .bind(user)
        .fetch_one(&st.pool)
        .await
        .unwrap();

    for (session, code) in [
        (None, "unauthorized"),
        (Some(other_cookie.as_str()), "invalid_credentials"),
    ] {
        let (status, _, body) = call(
            app.clone(),
            Method::POST,
            LINK,
            session,
            Some(json!({"password": PW})),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], code);
    }

    let link = pending(&st, Intent::Link { sid, user }, "casey", Some(EMAIL)).await;
    let wrong_session = format!("{other_cookie}; {link}");
    for session in [&link, &wrong_session] {
        let (status, _, body) = call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(session),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], "invalid_credentials");
    }
    assert_eq!(linked_subject(&st, user).await, None);
    assert_eq!(linked_subject(&st, other).await, None);

    let both = format!("{cookie}; {link}");
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&both),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::OK
    );
    sqlx::query("UPDATE app_user SET oidc_issuer = $2, oidc_subject = 'other' WHERE id = $1")
        .bind(other)
        .bind(ISSUER)
        .execute(&st.pool)
        .await
        .unwrap();
    for (session, code) in [
        (None, "unauthorized"),
        (Some(other_cookie.as_str()), "invalid_credentials"),
    ] {
        let (status, _, body) = call(
            app.clone(),
            Method::DELETE,
            LINK,
            session,
            Some(json!({"password": PW})),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], code);
    }
    assert_eq!(linked_subject(&st, user).await.as_deref(), Some("casey"));
    assert_eq!(linked_subject(&st, other).await.as_deref(), Some("other"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn changing_a_local_password_removes_the_provider_link(pool: PgPool) {
    let st = enabled(pool);
    let app = crate::app(st.clone(), "/unused");
    let user = make_user(&st, EMAIL, PW, false).await;
    sqlx::query("UPDATE app_user SET oidc_issuer = $2, oidc_subject = 'casey' WHERE id = $1")
        .bind(user)
        .bind(ISSUER)
        .execute(&st.pool)
        .await
        .unwrap();
    let cookie = login(app.clone(), EMAIL, PW).await;
    let (status, _, body) = call(
        app,
        Method::PUT,
        "/api/me/password",
        Some(&cookie),
        Some(json!({"current": PW, "new": "Different-railway-drummer-861"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(linked_subject(&st, user).await, None);
}

#[sqlx::test(migrations = "../../migrations")]
async fn email_collision_requires_linking_and_linked_signin_requires_local_factor(pool: PgPool) {
    let st = provisioning_enabled(pool);
    let user = make_user(&st, EMAIL, PW, false).await;
    let app = crate::app(st.clone(), "/unused");
    let browser = pending(&st, login_intent(), "casey", Some(EMAIL)).await;
    let (status, _, body) = call(
        app.clone(),
        Method::POST,
        FINISH,
        Some(&browser),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "oidc_email_in_use");
    let cookie = login(app.clone(), EMAIL, PW).await;
    let sid = sqlx::query_scalar::<_, Uuid>("SELECT id FROM session WHERE user_id = $1")
        .bind(user)
        .fetch_one(&st.pool)
        .await
        .unwrap();
    let link = pending(&st, Intent::Link { sid, user }, "casey", Some(EMAIL)).await;
    let both = format!("{cookie}; {link}");
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&both),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::OK
    );
    crate::secrets::put(&st, Some(user), "totp_seed", &[7; 20])
        .await
        .unwrap();
    let (status, _, body) = call(
        app.clone(),
        Method::POST,
        FINISH,
        Some(&browser),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "totp_required");

    sqlx::query("UPDATE app_user SET disabled = true WHERE id = $1")
        .bind(user)
        .execute(&st.pool)
        .await
        .unwrap();
    let (status, _, body) = call(app, Method::POST, FINISH, Some(&browser), Some(json!({}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "invalid_credentials");
}

#[sqlx::test(migrations = "../../migrations")]
async fn password_reset_unlinks_and_operator_can_clear_a_deleted_identity(pool: PgPool) {
    let st = provisioning_enabled(pool);
    let app = crate::app(st.clone(), "/unused");
    let browser = pending(&st, login_intent(), "casey", Some(EMAIL)).await;
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&browser),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let user: Uuid = sqlx::query_scalar("SELECT id FROM app_user WHERE email = $1")
        .bind(EMAIL)
        .fetch_one(&st.pool)
        .await
        .unwrap();

    let admin_email = "admin@example.org";
    let admin_id = make_user(&st, admin_email, PW, true).await;
    let admin = login(app.clone(), admin_email, PW).await;
    let (status, _, body) = call(
        app.clone(),
        Method::POST,
        &format!("/api/admin/users/{user}/reset-link"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            "/api/auth/reset-password",
            None,
            Some(json!({"token": body["token"], "password": PW})),
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(linked_subject(&st, user).await, None);
    let browser = pending(&st, login_intent(), "casey", Some(EMAIL)).await;
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&browser),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );

    let cookie = login(app.clone(), EMAIL, PW).await;
    let sid: Uuid = sqlx::query_scalar("SELECT id FROM session WHERE user_id = $1")
        .bind(user)
        .fetch_one(&st.pool)
        .await
        .unwrap();
    let link = pending(&st, Intent::Link { sid, user }, "casey", Some(EMAIL)).await;
    let both = format!("{cookie}; {link}");
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&both),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::OK
    );
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(user)
        .execute(&st.pool)
        .await
        .unwrap();
    let browser = pending(&st, login_intent(), "casey", Some("casey-new@example.org")).await;
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&browser),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let second = make_user(&st, "second@example.org", PW, false).await;
    sqlx::query("UPDATE app_user SET oidc_issuer = $2, oidc_subject = 'second' WHERE id = $1")
        .bind(second)
        .bind(ISSUER)
        .execute(&st.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM app_user WHERE id = $1")
        .bind(second)
        .execute(&st.pool)
        .await
        .unwrap();
    for query in [
        "DELETE FROM oidc_deleted_identity",
        "UPDATE oidc_deleted_identity SET identity_hash = identity_hash",
    ] {
        let err = sqlx::query(query).execute(&st.pool).await.unwrap_err();
        assert_eq!(
            err.as_database_error().unwrap().code().as_deref(),
            Some("42501")
        );
    }

    let new_user = make_user(&st, EMAIL, PW, false).await;
    let cookie = login(app.clone(), EMAIL, PW).await;
    let sid: Uuid = sqlx::query_scalar("SELECT id FROM session WHERE user_id = $1")
        .bind(new_user)
        .fetch_one(&st.pool)
        .await
        .unwrap();
    let link = pending(
        &st,
        Intent::Link {
            sid,
            user: new_user,
        },
        "casey",
        Some(EMAIL),
    )
    .await;
    let both = format!("{cookie}; {link}");
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&both),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(linked_subject(&st, new_user).await, None);

    let clear = |issuer| crate::cli::clear_deleted_oidc_identity(&st, issuer, "casey");
    assert!(!clear("https://other.example.org").await.unwrap());
    assert!(clear(ISSUER).await.unwrap());
    assert!(!clear(ISSUER).await.unwrap());
    let mut tx = crate::db::as_user(&st.pool, admin_id).await.unwrap();
    let details: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT detail FROM audit_event WHERE kind = 'oidc_deleted_identity_cleared'",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(details, [json!({})]);
    tx.commit().await.unwrap();
    let second = pending(&st, login_intent(), "second", Some("second@example.org")).await;
    assert_eq!(
        call(
            app.clone(),
            Method::POST,
            FINISH,
            Some(&second),
            Some(json!({}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    assert_eq!(
        call(app, Method::POST, FINISH, Some(&both), Some(json!({})))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        linked_subject(&st, new_user).await.as_deref(),
        Some("casey")
    );
}

struct TlsListener(tokio::net::TcpListener, tokio_rustls::TlsAcceptor);

impl axum::serve::Listener for TlsListener {
    type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (io, addr) = self.0.accept().await.unwrap();
            if let Ok(tls) = self.1.accept(io).await {
                return (tls, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn validates_the_signed_provider_identity(pool: PgPool) {
    use axum::{
        Form, Router,
        routing::{get, post},
    };
    use openidconnect::core::{
        CoreHmacKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm,
    };
    use std::{collections::HashMap, sync::Mutex};
    use tokio_rustls::rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    };

    // Test-only key and self-signed certificate shared with the SMTP fixture.
    let pem = include_str!("../../tests/fixtures/throwaway-smtp-test.key");
    let cert = include_bytes!("../../tests/fixtures/throwaway-smtp-test.crt");
    let cert = CertificateDer::from_pem_slice(cert).unwrap();
    let tls = ServerConfig::builder_with_provider(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert],
        PrivateKeyDer::from_pem_slice(pem.as_bytes()).unwrap(),
    )
    .unwrap();
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("https://{}", tcp.local_addr().unwrap());
    let meta = json!({
        "issuer": issuer, "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"), "jwks_uri": format!("{issuer}/keys"),
        "response_types_supported": ["code"], "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["HS256"],
    });
    let signing = Arc::new(CoreHmacKey::new("test placeholder"));
    let jwks = json!({"keys": []});
    let expected = Arc::new(Mutex::new((String::new(), String::new())));
    let shown = expected.clone();
    let token_issuer = issuer.clone();
    #[allow(clippy::disallowed_methods)] // The mock provider is outside CoinCraft’s API.
    let provider = Router::new()
        .route("/.well-known/openid-configuration", get(move || async move { Json(meta) }))
        .route("/keys", get(move || async move { Json(jwks) }))
        .route("/token", post(move |Form(body): Form<HashMap<String, String>>| {
            let (nonce, challenge) = shown.lock().unwrap().clone();
            let signing = signing.clone();
            let iss = token_issuer.clone();
            async move {
                let pkce = PkceCodeChallenge::from_code_verifier_sha256(
                    &PkceCodeVerifier::new(body["code_verifier"].clone()));
                assert_eq!(pkce.as_str(), challenge);
                let code = body["code"].as_str();
                let now = time::OffsetDateTime::now_utc().unix_timestamp();
                let claims: CoreIdTokenClaims = serde_json::from_value(json!({
                    "iss": if code == "wrong-issuer" { ISSUER } else { &iss },
                    "sub": "casey",
                    "aud": if code == "wrong-audience" { "other-client" } else { "coincraft" },
                    "iat": now - 600,
                    "auth_time": if code == "stale-auth" { now - 300 } else { now },
                    "exp": if code == "expired" { now - 300 } else { now + 300 },
                    "nonce": if code == "wrong-nonce" { "wrong" } else { nonce.as_str() },
                    "email": EMAIL,
                    "email_verified": !matches!(code, "unverified-link" | "unverified-login"),
                })).unwrap();
                let wrong_signing = CoreHmacKey::new("different mock signing key");
                let key = if code == "wrong-signature" { &wrong_signing } else { &*signing };
                let token = CoreIdToken::new(claims, key,
                    CoreJwsSigningAlgorithm::HmacSha256, None, None).unwrap();
                Json(json!({"access_token": "mock-access", "token_type": "Bearer", "id_token": token.to_string()}))
            }
        }));
    let server = tokio::spawn(async move {
        axum::serve(
            TlsListener(tcp, tokio_rustls::TlsAcceptor::from(Arc::new(tls))),
            provider,
        )
        .await
        .unwrap();
    });
    let mut st = provisioning_enabled(pool);
    let cfg = Arc::get_mut(st.oidc.as_mut().unwrap()).unwrap();
    cfg.issuer = IssuerUrl::new(issuer).unwrap();
    cfg.http = crate::tls::http_client()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let user = make_user(&st, "link-user@example.org", PW, false).await;
    let app = crate::app(st.clone(), "/unused");
    let local_cookie = login(app.clone(), "link-user@example.org", PW).await;
    for (code, outcome) in [
        ("wrong-nonce", "failed"),
        ("wrong-signature", "failed"),
        ("wrong-issuer", "failed"),
        ("wrong-audience", "failed"),
        ("expired", "failed"),
        ("stale-auth", "failed"),
        ("unverified-link", "finish"),
        ("fresh-link", "finish"),
        ("cancelled", "finish"),
        ("signed-code", "finish"),
        ("unverified-login", "finish"),
    ] {
        let linking = matches!(code, "stale-auth" | "unverified-link" | "fresh-link");
        let (path, cookie, body) = if linking {
            (
                "/api/me/oidc",
                Some(local_cookie.as_str()),
                json!({"password": PW}),
            )
        } else {
            ("/api/auth/oidc/start", None, json!({"remember": true}))
        };
        let (status, headers, body) =
            call(app.clone(), Method::POST, path, cookie, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let cookie = headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let url = reqwest::Url::parse(body["url"].as_str().unwrap()).unwrap();
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["code_challenge_method"], "S256");
        if linking {
            assert_eq!(params["prompt"], "login");
            assert_eq!(params["max_age"], "0");
        }
        *expected.lock().unwrap() = (params["nonce"].clone(), params["code_challenge"].clone());
        let callback = format!(
            "/api/auth/oidc/callback?code={code}&state={}",
            params["state"]
        );
        let (_, headers, _) = call(app.clone(), Method::GET, &callback, None, None).await;
        assert_eq!(headers[header::LOCATION], "/login?oidc=failed");
        let (status, headers, _) =
            call(app.clone(), Method::GET, &callback, Some(cookie), None).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(headers[header::LOCATION], format!("/login?oidc={outcome}"));
        let (_, headers, _) = call(app.clone(), Method::GET, &callback, Some(cookie), None).await;
        assert_eq!(headers[header::LOCATION], "/login?oidc=failed");
        if matches!(code, "unverified-login" | "unverified-link") {
            let finish_cookie = if linking {
                format!("{local_cookie}; {cookie}")
            } else {
                cookie.to_owned()
            };
            let (status, headers, body) = call(
                app.clone(),
                Method::POST,
                FINISH,
                Some(&finish_cookie),
                Some(json!({})),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(body["code"], "oidc_email_required");
            assert!(!headers.contains_key(header::SET_COOKIE));
            assert_eq!(linked_subject(&st, user).await, None);
        } else if code == "fresh-link" {
            let both = format!("{local_cookie}; {cookie}");
            assert_eq!(
                call(
                    app.clone(),
                    Method::POST,
                    FINISH,
                    Some(&both),
                    Some(json!({}))
                )
                .await
                .0,
                StatusCode::OK
            );
            assert_eq!(
                call(
                    app.clone(),
                    Method::DELETE,
                    "/api/me/oidc",
                    Some(&local_cookie),
                    Some(json!({"password": PW}))
                )
                .await
                .0,
                StatusCode::OK
            );
            let linked: Option<String> =
                sqlx::query_scalar("SELECT oidc_subject FROM app_user WHERE id = $1")
                    .bind(user)
                    .fetch_one(&st.pool)
                    .await
                    .unwrap();
            assert_eq!(linked, None);
        } else if code == "cancelled" {
            let (status, headers, _) = call(
                app.clone(),
                Method::POST,
                "/api/auth/oidc/cancel",
                Some(cookie),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert!(
                headers[header::SET_COOKIE]
                    .to_str()
                    .unwrap()
                    .contains("Max-Age=0")
            );
            let (status, _, _) = call(
                app.clone(),
                Method::POST,
                FINISH,
                Some(cookie),
                Some(json!({})),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        } else if outcome == "finish" {
            let (status, _, body) = call(
                app.clone(),
                Method::POST,
                FINISH,
                Some(cookie),
                Some(json!({})),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    }
    server.abort();
}
