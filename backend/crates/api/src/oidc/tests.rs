use super::*;
use crate::testutil::{PW, call, login, make_user, state};
use axum::http::{Method, StatusCode};
use serde_json::json;
use sqlx::PgPool;

const ISSUER: &str = "https://id.example.org";
const EMAIL: &str = "casey@example.org";
const FINISH: &str = "/api/auth/oidc/finish";

fn enabled(pool: PgPool) -> AppState {
    let mut st = state(pool);
    st.oidc = Some(Arc::new(Config {
        issuer: IssuerUrl::new(ISSUER.into()).unwrap(),
        client_id: "coincraft".into(),
        secret: "test placeholder".into(),
        callback: RedirectUrl::new("https://app.example.org/api/auth/oidc/callback".into())
            .unwrap(),
        http: crate::tls::http_client().build().unwrap(),
    }));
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
        "/api/auth/oidc/start",
        None,
        Some(json!({"remember": false})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn provisioning_is_single_use_and_local_password_requires_recent_provider_auth(pool: PgPool) {
    let st = enabled(pool);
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
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM app_user")
            .fetch_one(&st.pool)
            .await
            .unwrap(),
        1
    );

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
async fn email_collision_requires_linking_and_linked_signin_requires_local_factor(pool: PgPool) {
    let st = enabled(pool);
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
    let link = pending(&st, Intent::Link { sid, user }, "casey", None).await;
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
async fn password_recovery_revokes_provider_link_and_delete_blocks_reprovisioning(pool: PgPool) {
    let st = enabled(pool);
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

    crate::routes::admin::replace_password(&st, user, EMAIL, PW)
        .await
        .unwrap();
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
    let link = pending(&st, Intent::Link { sid, user }, "casey", None).await;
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
        call(app, Method::POST, FINISH, Some(&browser), Some(json!({})))
            .await
            .0,
        StatusCode::FORBIDDEN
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
                    "email": EMAIL, "email_verified": true,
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
    let mut st = enabled(pool);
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
        ("fresh-link", "finish"),
        ("cancelled", "finish"),
        ("signed-code", "finish"),
    ] {
        let linking = matches!(code, "stale-auth" | "fresh-link");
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
        if code == "fresh-link" {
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
