//! Web Push: RFC 8291 message encryption (aes128gcm, one record) and RFC 8292 VAPID (ES256 JWT),
//! composed from audited RustCrypto crates only (ADR 0002). No primitive is written here.
use super::{Outgoing, SendError};
use crate::{AppState, db::as_user, error::AppError, fx::FxError};
use aes_gcm::{Aes128Gcm, KeyInit, aead::Aead};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hkdf::Hkdf;
use p256::{
    PublicKey, SecretKey,
    ecdh::diffie_hellman,
    ecdsa::{SigningKey, signature::Signer},
};
use serde_json::json;
use sha2::Sha256;
use time::OffsetDateTime;
use uuid::Uuid;
use zeroize::Zeroizing;

/// Single-record size we announce; the plaintext + delimiter + tag must fit in it.
const RS: u32 = 4096;
const VAPID_KIND: &str = "vapid_private";
/// Arbitrary constant for `pg_advisory_xact_lock`: serialises first-time key creation.
const VAPID_LOCK: i64 = 0x7077_7661_7069_6401;

fn random<const N: usize>() -> Result<Zeroizing<[u8; N]>, ()> {
    let mut b = Zeroizing::new([0u8; N]);
    getrandom::fill(&mut *b).map_err(|_| ())?;
    Ok(b)
}

fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8], out: &mut [u8]) -> Result<(), ()> {
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, out)
        .map_err(|_| ())
}

/// RFC 8291 section 3.4 + RFC 8188: the full request body (header + one record).
/// Inputs are explicit so the RFC's Appendix A vector can pin the output.
pub(crate) fn encrypt(
    as_secret: &SecretKey,
    salt: &[u8; 16],
    ua_public: &PublicKey,
    auth_secret: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, ()> {
    if plaintext.len() + 1 + 16 > RS as usize {
        return Err(());
    }
    let as_public = as_secret.public_key().to_sec1_bytes();
    let ua_bytes = ua_public.to_sec1_bytes();
    let ecdh = diffie_hellman(as_secret.to_nonzero_scalar(), ua_public.as_affine());
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(&ua_bytes);
    key_info.extend_from_slice(&as_public);
    let mut ikm = Zeroizing::new([0u8; 32]);
    hkdf(auth_secret, ecdh.raw_secret_bytes(), &key_info, &mut *ikm)?;
    let (mut cek, mut nonce) = (Zeroizing::new([0u8; 16]), Zeroizing::new([0u8; 12]));
    hkdf(salt, &*ikm, b"Content-Encoding: aes128gcm\0", &mut *cek)?;
    hkdf(salt, &*ikm, b"Content-Encoding: nonce\0", &mut *nonce)?;
    let mut record = plaintext.to_vec();
    record.push(2); // last-record delimiter
    let ct = Aes128Gcm::new_from_slice(&*cek)
        .map_err(|_| ())?
        .encrypt((&*nonce).into(), record.as_slice())
        .map_err(|_| ())?;
    let mut body = salt.to_vec();
    body.extend_from_slice(&RS.to_be_bytes());
    body.push(as_public.len() as u8);
    body.extend_from_slice(&as_public);
    body.extend_from_slice(&ct);
    Ok(body)
}

/// RFC 8292: `Authorization` value for a push service at `endpoint`.
fn vapid_header(key: &SigningKey, endpoint: &reqwest::Url, sub: &str) -> Result<String, ()> {
    let exp = OffsetDateTime::now_utc().unix_timestamp() + 12 * 3600;
    let head = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = B64.encode(
        json!({"aud": endpoint.origin().ascii_serialization(), "exp": exp, "sub": sub}).to_string(),
    );
    let signing_input = format!("{head}.{claims}");
    let sig: p256::ecdsa::Signature = key.sign(signing_input.as_bytes());
    Ok(format!(
        "vapid t={signing_input}.{}, k={}",
        B64.encode(sig.to_bytes()),
        public_key_b64(key)
    ))
}

/// Uncompressed SEC1 point, base64url without padding: the `applicationServerKey`.
pub fn public_key_b64(kp: &SigningKey) -> String {
    B64.encode(kp.verifying_key().to_sec1_point(false).as_bytes())
}

/// The instance key; created once under an advisory lock so concurrent first calls agree.
pub async fn vapid(st: &AppState) -> Result<SigningKey, AppError> {
    let read = |bytes: &[u8]| SigningKey::from_slice(bytes).map_err(|_| AppError::Internal);
    if let Some(s) = crate::secrets::get(st, None, VAPID_KIND).await? {
        return read(&s);
    }
    let mut tx = st.pool.begin().await?;
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", VAPID_LOCK)
        .execute(&mut *tx)
        .await?;
    let exists = sqlx::query_scalar!(
        "SELECT 1 FROM secret WHERE owner_id IS NULL AND kind = $1",
        VAPID_KIND
    )
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    if !exists {
        // A random 32 bytes is a valid P-256 scalar except with probability ~2^-32.
        let key = loop {
            let raw = random::<32>().map_err(|_| AppError::Internal)?;
            if let Ok(k) = SigningKey::from_slice(&raw[..]) {
                crate::secrets::put_in(&mut tx, &st.keys, None, VAPID_KIND, &raw[..]).await?;
                break k;
            }
        };
        tx.commit().await?;
        return Ok(key);
    }
    tx.commit().await?;
    let s = crate::secrets::get(st, None, VAPID_KIND)
        .await?
        .ok_or(AppError::Internal)?;
    read(&s)
}

/// `Some` for a base64url P-256 point the push service gave the browser.
pub fn parse_p256dh(s: &str) -> Option<PublicKey> {
    PublicKey::from_sec1_bytes(&B64.decode(s).ok()?).ok()
}

pub fn auth_ok(s: &str) -> bool {
    B64.decode(s).is_ok_and(|b| b.len() == 16)
}

enum Outcome {
    Sent,
    Gone,
    Failed(SendError),
}

struct Sub {
    id: Uuid,
    endpoint: String,
    p256dh: String,
    auth: String,
}

async fn deliver(st: &AppState, sub: &Sub, key: &SigningKey, body_json: &str) -> Outcome {
    use Outcome::Failed;
    let (Some(ua), Ok(auth)) = (parse_p256dh(&sub.p256dh), B64.decode(&sub.auth)) else {
        return Failed(SendError::Permanent("push_failed"));
    };
    let (client, url) = match crate::fx::pinned_client(st.notify_allow_private, &sub.endpoint).await
    {
        Ok(c) => c,
        Err(FxError::Blocked) => return Failed(SendError::Permanent("push_blocked")),
        Err(_) => return Failed(SendError::Transient("push_unavailable")),
    };
    let sub_claim = match st.public_url.as_deref() {
        Some(u) if u.starts_with("https://") => u,
        _ => "mailto:coincraft@localhost",
    };
    let (Ok(salt), Ok(eph)) = (random::<16>(), random::<32>()) else {
        return Failed(SendError::Transient("internal_error"));
    };
    let (Ok(eph), Ok(authz)) = (
        SecretKey::from_slice(&eph[..]),
        vapid_header(key, &url, sub_claim),
    ) else {
        return Failed(SendError::Transient("internal_error"));
    };
    let Ok(body) = encrypt(&eph, &salt, &ua, &auth, body_json.as_bytes()) else {
        return Failed(SendError::Permanent("push_failed"));
    };
    let res = client
        .post(url)
        .header("authorization", authz)
        .header("content-encoding", "aes128gcm")
        .header("content-type", "application/octet-stream")
        .header("ttl", "86400")
        .body(body)
        .send()
        .await;
    match res.map(|r| r.status().as_u16()) {
        Ok(200..=299) => Outcome::Sent,
        Ok(404 | 410) => Outcome::Gone,
        Ok(401 | 403) => Failed(SendError::Rejected("push_rejected")),
        Ok(429 | 500..=599) | Err(_) => Failed(SendError::Transient("push_unavailable")),
        Ok(_) => Failed(SendError::Permanent("push_failed")),
    }
}

fn db<E>(_: E) -> SendError {
    SendError::Transient("internal_error")
}

/// Sends to every subscription of `owner`. Reads first (short transaction), network after,
/// then one short write for the bookkeeping.
pub async fn send_all(st: &AppState, owner: Uuid, out: &Outgoing) -> Result<(), SendError> {
    let subs = {
        let mut tx = as_user(&st.pool, owner).await.map_err(db)?;
        sqlx::query_as!(
            Sub,
            "SELECT id, endpoint, p256dh, auth FROM push_subscription ORDER BY created_at"
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?
    };
    if subs.is_empty() {
        return Err(SendError::Permanent("config_incomplete"));
    }
    let key = vapid(st).await.map_err(db)?;
    let body = json!({"title": "CoinCraft", "body": out.text, "url": out.url}).to_string();
    let (mut sent, mut gone, mut errors) = (Vec::new(), Vec::new(), Vec::new());
    for s in &subs {
        match deliver(st, s, &key, &body).await {
            Outcome::Sent => sent.push(s.id),
            Outcome::Gone => gone.push(s.id),
            Outcome::Failed(e) => errors.push(e),
        }
    }
    let mut tx = as_user(&st.pool, owner).await.map_err(db)?;
    sqlx::query!(
        "UPDATE push_subscription SET last_delivery_at = now() WHERE id = ANY($1)",
        &sent
    )
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query!("DELETE FROM push_subscription WHERE id = ANY($1)", &gone)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    unset_if_empty(&mut tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    if !sent.is_empty() || errors.is_empty() {
        return Ok(());
    }
    Err(errors
        .into_iter()
        .reduce(|a, b| match (&a, &b) {
            (SendError::Transient(_), _) => a,
            (_, SendError::Transient(_)) => b,
            _ => a,
        })
        .unwrap_or(SendError::Transient("push_unavailable")))
}

/// When the last subscription is gone the push channel cannot send: stop fan-out to it.
pub async fn unset_if_empty(tx: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE notification_channel SET status = 'unset', updated_at = now()
         WHERE kind = 'push' AND NOT EXISTS (SELECT 1 FROM push_subscription)"
    )
    .execute(tx)
    .await?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        notify::{Channel, Kind, message, send},
        testutil::{self, call},
    };
    use axum::http::{HeaderMap, Method, StatusCode};
    use p256::ecdsa::{VerifyingKey, signature::Verifier};
    use sqlx::PgPool;
    use std::sync::{Arc, Mutex};

    fn d(s: &str) -> Vec<u8> {
        B64.decode(s.split_whitespace().collect::<String>())
            .unwrap()
    }

    /// The receiving side of RFC 8291, only to check what `encrypt` produced.
    pub(crate) fn decrypt(ua: &SecretKey, auth: &[u8], body: &[u8]) -> Vec<u8> {
        let (salt, rest) = body.split_at(16);
        let (rs, rest) = rest.split_at(4);
        assert_eq!(u32::from_be_bytes(rs.try_into().unwrap()), RS);
        let (idlen, rest) = rest.split_at(1);
        let (kid, ct) = rest.split_at(idlen[0] as usize);
        let as_pub = PublicKey::from_sec1_bytes(kid).unwrap();
        let ecdh = diffie_hellman(ua.to_nonzero_scalar(), as_pub.as_affine());
        let mut info = b"WebPush: info\0".to_vec();
        info.extend_from_slice(&ua.public_key().to_sec1_bytes());
        info.extend_from_slice(kid);
        let (mut ikm, mut cek, mut nonce) = ([0u8; 32], [0u8; 16], [0u8; 12]);
        hkdf(auth, ecdh.raw_secret_bytes(), &info, &mut ikm).unwrap();
        hkdf(salt, &ikm, b"Content-Encoding: aes128gcm\0", &mut cek).unwrap();
        hkdf(salt, &ikm, b"Content-Encoding: nonce\0", &mut nonce).unwrap();
        let mut pt = Aes128Gcm::new_from_slice(&cek)
            .unwrap()
            .decrypt((&nonce).into(), ct)
            .unwrap();
        assert_eq!(pt.pop(), Some(2), "delimiter");
        pt
    }

    #[test]
    fn rfc8291_appendix_a_vector() {
        let as_secret =
            SecretKey::from_slice(&d("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw")).unwrap();
        let ua = PublicKey::from_sec1_bytes(&d(
            "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcx aOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
        ))
        .unwrap();
        let salt: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let auth = d("BTBZMqHH6r4Tts7J_aSIgg");
        let body = encrypt(
            &as_secret,
            &salt,
            &ua,
            &auth,
            b"When I grow up, I want to be a watermelon",
        )
        .unwrap();
        // Appendix A: the 86-octet header followed by the ciphertext.
        let expected = [
            d("DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z 9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml mlMoZIIgDll6e3vCYLocInmYWAmS6Tlz AC8wEqKK6PBru3jl7A8"),
            d("8pfeW0KbunFT06SuDKoJH9Ql87S1QUrd irN6GcG7sFz1y1sqLgVi1VhjVkHsUoEs bI_0LpXMuGvnzQ"),
        ]
        .concat();
        assert_eq!(body, expected);
    }

    #[test]
    fn vapid_jwt_verifies() {
        let key = SigningKey::from_slice(&*random::<32>().unwrap()).unwrap();
        let url = reqwest::Url::parse("https://push.example:8443/send/abc?x=1").unwrap();
        let h = vapid_header(&key, &url, "mailto:coincraft@localhost").unwrap();
        let (t, k) = h
            .strip_prefix("vapid t=")
            .and_then(|r| r.split_once(", k="))
            .unwrap();
        assert_eq!(k, public_key_b64(&key));
        assert_eq!(k.len(), 87);
        let (signed, sig) = t.rsplit_once('.').unwrap();
        let vk = VerifyingKey::from_sec1_bytes(&d(k)).unwrap();
        let sig = p256::ecdsa::Signature::from_slice(&d(sig)).unwrap();
        vk.verify(signed.as_bytes(), &sig).unwrap();
        let (head, claims) = signed.split_once('.').unwrap();
        let head: serde_json::Value = serde_json::from_slice(&d(head)).unwrap();
        assert_eq!(head["alg"], "ES256");
        let c: serde_json::Value = serde_json::from_slice(&d(claims)).unwrap();
        assert_eq!(c["aud"], "https://push.example:8443");
        assert_eq!(c["sub"], "mailto:coincraft@localhost");
        let left = c["exp"].as_i64().unwrap() - OffsetDateTime::now_utc().unix_timestamp();
        assert!((0..=24 * 3600).contains(&left), "{left}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn vapid_generated_once(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let (a, b) = tokio::join!(vapid(&st), vapid(&st));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(public_key_b64(&a), public_key_b64(&b));
        let n = sqlx::query_scalar!(
            "SELECT count(*) FROM secret WHERE owner_id IS NULL AND kind = 'vapid_private'"
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(n, Some(1));
        testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let app = crate::app(st, "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let (s, _, body) = call(app, Method::GET, "/api/push/key", Some(&c), None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(body["key"], public_key_b64(&a));
        assert_eq!(body["key"].as_str().unwrap().len(), 87);
    }

    type Seen = Arc<Mutex<Vec<(String, HeaderMap, Vec<u8>)>>>;

    /// Push service stub: status by path (`/gone` => 410, else 201); records every request.
    pub(crate) async fn stub() -> (String, Seen) {
        let seen: Seen = Arc::default();
        let s = seen.clone();
        let app = axum::Router::new().fallback(
            move |uri: axum::http::Uri, h: HeaderMap, b: axum::body::Bytes| {
                let s = s.clone();
                async move {
                    let gone = uri.path() == "/gone";
                    s.lock().unwrap().push((uri.path().into(), h, b.to_vec()));
                    if gone {
                        StatusCode::GONE
                    } else {
                        StatusCode::CREATED
                    }
                }
            },
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (base, seen)
    }

    pub(crate) async fn subscribe(
        st: &crate::AppState,
        owner: Uuid,
        endpoint: &str,
    ) -> (SecretKey, [u8; 16]) {
        let ua = SecretKey::from_slice(&*random::<32>().unwrap()).unwrap();
        let auth = *random::<16>().unwrap();
        let mut tx = as_user(&st.pool, owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO push_subscription (owner_id, endpoint, p256dh, auth, label)
             VALUES (pw_uid(), $1, $2, $3, 'dev')",
            endpoint,
            B64.encode(ua.public_key().to_sec1_bytes()),
            B64.encode(auth)
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO notification_channel (owner_id, kind, enabled, config, status)
             VALUES (pw_uid(), 'push', true, '{}', 'ok') ON CONFLICT DO NOTHING"
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        (ua, auth)
    }

    async fn setup(pool: PgPool) -> (crate::AppState, Uuid) {
        let mut st = testutil::state(pool);
        st.notify_allow_private = true;
        let u = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        (st, u)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn push_payload_decrypts(pool: PgPool) {
        let (st, u) = setup(pool).await;
        let (base, seen) = stub().await;
        let (ua, auth) = subscribe(&st, u, &format!("{base}/sub")).await;
        let out = message::outgoing(Kind::Reminder, "Food", "en", None);
        send(&st, u, Channel::Push, &out).await.unwrap();
        let seen = seen.lock().unwrap();
        let (_, h, body) = &seen[0];
        assert!(h["authorization"].to_str().unwrap().starts_with("vapid t="));
        assert_eq!(h["content-encoding"], "aes128gcm");
        let v: serde_json::Value = serde_json::from_slice(&decrypt(&ua, &auth, body)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"title": "CoinCraft", "body": "Reminder: Food", "url": null})
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn push_410_deletes_subscription(pool: PgPool) {
        let (st, u) = setup(pool).await;
        let (base, _) = stub().await;
        subscribe(&st, u, &format!("{base}/gone")).await;
        subscribe(&st, u, &format!("{base}/ok")).await;
        let out = message::outgoing(Kind::Test, "", "en", None);
        send(&st, u, Channel::Push, &out).await.unwrap();
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let left = sqlx::query_scalar!("SELECT endpoint FROM push_subscription")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(left, [format!("{base}/ok")]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn last_gone_unsets_channel(pool: PgPool) {
        let (st, u) = setup(pool).await;
        let (base, _) = stub().await;
        subscribe(&st, u, &format!("{base}/gone")).await;
        let out = message::outgoing(Kind::Test, "", "en", None);
        send(&st, u, Channel::Push, &out).await.unwrap();
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let status =
            sqlx::query_scalar!("SELECT status FROM notification_channel WHERE kind = 'push'")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(status, "unset");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn push_blocked_without_allow_private(pool: PgPool) {
        let (mut st, u) = setup(pool).await;
        let (base, seen) = stub().await;
        subscribe(&st, u, &format!("{base}/sub")).await;
        st.notify_allow_private = false;
        let out = message::outgoing(Kind::Test, "", "en", None);
        let r = send(&st, u, Channel::Push, &out).await;
        assert_eq!(r, Err(SendError::Permanent("push_blocked")));
        assert!(seen.lock().unwrap().is_empty());
    }
}
