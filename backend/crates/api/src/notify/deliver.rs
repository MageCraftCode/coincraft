//! Delivery worker: claim due rows under a 5-minute lease, send outside any transaction,
//! record the outcome in a new one. A crash between claim and record leaves the lease to
//! expire, so the row is retried, not lost.
use super::{Channel, Fanout, Kind, New, SendError, message, send};
use crate::{AppState, db::as_user, error::AppError};
use time::OffsetDateTime;
use uuid::Uuid;

pub const BACKOFF_MIN: [i64; 3] = [1, 5, 25];

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Sent,
    Retry(i64),
    Fail,
}

pub fn next_step(attempts_done: i32, r: &Result<(), SendError>) -> Step {
    match r {
        Ok(()) => Step::Sent,
        Err(SendError::Transient(_)) => usize::try_from(attempts_done)
            .ok()
            .and_then(|i| BACKOFF_MIN.get(i))
            .map_or(Step::Fail, |m| Step::Retry(*m)),
        Err(_) => Step::Fail,
    }
}

pub struct Claimed {
    pub id: Uuid,
    pub channel: Channel,
    pub attempts: i32,
    pub kind: Kind,
    pub name: String,
    /// The lease expiry this claim wrote; `record` only acts while it is still the row's `next_at`.
    pub token: OffsetDateTime,
}

/// Sweeps pending rows of channels that are off, then leases due rows. Worst case is an email
/// send of 45 s (email.rs), so 5 rows = 225 s; the 5-minute lease keeps a live batch inside it.
pub async fn claim(st: &AppState, owner: Uuid) -> Result<Vec<Claimed>, AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    sqlx::query!(
        "UPDATE delivery SET state = 'failed', last_error_code = 'channel_off'
         WHERE state = 'pending' AND NOT EXISTS (
             SELECT 1 FROM notification_channel c
             WHERE c.kind = delivery.channel AND c.enabled AND c.status = 'ok')"
    )
    .execute(&mut *tx)
    .await?;
    let rows = sqlx::query!(
        r#"WITH c AS (
             UPDATE delivery SET next_at = now() + interval '5 minutes'
             WHERE id IN (SELECT id FROM delivery WHERE state = 'pending' AND next_at <= now()
                          ORDER BY next_at LIMIT 5 FOR UPDATE SKIP LOCKED)
             RETURNING id, channel, attempts, notification_id, next_at)
           SELECT c.id AS "id!", c.channel AS "channel!", c.attempts AS "attempts!",
                  n.kind AS "kind!", n.name AS "name!", c.next_at AS "token!"
           FROM c JOIN notification n ON n.id = c.notification_id"#
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            Some(Claimed {
                id: r.id,
                channel: Channel::parse(&r.channel)?,
                attempts: r.attempts,
                kind: Kind::parse(&r.kind)?,
                name: r.name,
                token: r.token,
            })
        })
        .collect())
}

async fn record(
    st: &AppState,
    owner: Uuid,
    c: &Claimed,
    r: &Result<(), SendError>,
) -> Result<(), AppError> {
    let mut tx = as_user(&st.pool, owner).await?;
    let code = r.as_ref().err().map(SendError::code);
    // Lease token: 0 rows means the lease expired and another pass owns the row.
    let held = |q: sqlx::postgres::PgQueryResult| q.rows_affected() == 1;
    match next_step(c.attempts, r) {
        Step::Sent => {
            let q = sqlx::query!(
                "UPDATE delivery SET state = 'sent', attempts = attempts + 1, last_error_code = NULL
                 WHERE id = $1 AND state = 'pending' AND next_at = $2",
                c.id,
                c.token
            )
            .execute(&mut *tx)
            .await?;
            if !held(q) {
                return Ok(());
            }
            sqlx::query!(
                "UPDATE notification_channel SET last_delivery_at = now() WHERE kind = $1",
                c.channel.as_str()
            )
            .execute(&mut *tx)
            .await?;
        }
        Step::Retry(m) => {
            sqlx::query!(
                "UPDATE delivery SET attempts = attempts + 1, last_error_code = $2,
                     next_at = now() + make_interval(mins => $3::int)
                 WHERE id = $1 AND state = 'pending' AND next_at = $4",
                c.id,
                code,
                m as i32,
                c.token
            )
            .execute(&mut *tx)
            .await?;
        }
        Step::Fail => {
            let q = sqlx::query!(
                "UPDATE delivery SET state = 'failed', attempts = attempts + 1, last_error_code = $2
                 WHERE id = $1 AND state = 'pending' AND next_at = $3",
                c.id,
                code,
                c.token
            )
            .execute(&mut *tx)
            .await?;
            if !held(q) {
                return Ok(());
            }
            sqlx::query!(
                "UPDATE notification_channel SET status = 'failing', last_error_code = $2
                 WHERE kind = $1",
                c.channel.as_str(),
                code
            )
            .execute(&mut *tx)
            .await?;
            if matches!(r, Err(SendError::Rejected(_))) {
                super::create(
                    &mut tx,
                    New {
                        kind: Kind::JobPaused,
                        name: c.channel.as_str(),
                        ref_kind: Some("job"),
                        ref_id: None,
                        dedup_key: format!("paused:{}:{}", c.channel.as_str(), c.id),
                    },
                    Fanout::None,
                )
                .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Claim + send + record for one user; returns how many rows were attempted.
pub async fn deliver_due(st: &AppState, owner: Uuid) -> Result<usize, AppError> {
    let rows = claim(st, owner).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut tx = as_user(&st.pool, owner).await?;
    let lang = sqlx::query_scalar!("SELECT language FROM app_user WHERE id = $1", owner)
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    for c in &rows {
        let out = message::outgoing(c.kind, &c.name, &lang, st.public_url.as_deref());
        let r = send(st, owner, c.channel, &out).await;
        // One bad row must not strand the rest of the batch; its lease expires and it retries.
        if let Err(e) = record(st, owner, c, &r).await {
            tracing::warn!(delivery = %c.id, error = ?e, "delivery record failed");
        }
    }
    Ok(rows.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        notify::{create_for, tick},
        testutil::{self, call},
    };
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use std::sync::{Arc, Mutex};

    type Seen = Arc<Mutex<Vec<Value>>>;
    type Status = Arc<std::sync::atomic::AtomicU16>;

    #[test]
    fn backoff_steps() {
        let t = || Err(SendError::Transient("x"));
        assert_eq!(next_step(0, &t()), Step::Retry(1));
        assert_eq!(next_step(1, &t()), Step::Retry(5));
        assert_eq!(next_step(2, &t()), Step::Retry(25));
        assert_eq!(next_step(3, &t()), Step::Fail);
        assert_eq!(next_step(0, &Err(SendError::Rejected("x"))), Step::Fail);
        assert_eq!(next_step(0, &Err(SendError::Permanent("x"))), Step::Fail);
        assert_eq!(next_step(0, &Ok(())), Step::Sent);
    }

    /// Telegram stub: answers `status`, records each JSON body.
    async fn tg_stub(status: u16) -> (String, Seen, Status) {
        let seen: Seen = Arc::default();
        let s = seen.clone();
        let code: Status = Arc::new(status.into());
        let c = code.clone();
        let app = axum::Router::new().fallback(move |b: axum::body::Bytes| {
            let s = s.clone();
            let c = c.clone();
            async move {
                s.lock()
                    .unwrap()
                    .push(serde_json::from_slice(&b).unwrap_or(Value::Null));
                (
                    StatusCode::from_u16(c.load(std::sync::atomic::Ordering::SeqCst)).unwrap(),
                    [("content-type", "application/json")],
                    "{}",
                )
            }
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (base, seen, code)
    }

    async fn setup(pool: PgPool, tg: &str) -> (AppState, Uuid) {
        let mut st = testutil::state(pool);
        st.notify_allow_private = true;
        st.telegram_api = tg.into();
        st.public_url = Some("https://w.example".into());
        let u = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        channel(&st, u, "telegram", json!({"chat_id": "-100123"})).await;
        crate::secrets::put(&st, Some(u), "telegram_bot_token", b"12:abc")
            .await
            .unwrap();
        (st, u)
    }

    async fn channel(st: &AppState, u: Uuid, kind: &str, config: Value) {
        let mut tx = as_user(&st.pool, u).await.unwrap();
        sqlx::query!(
            "INSERT INTO notification_channel (owner_id, kind, enabled, config, status)
             VALUES (pw_uid(), $1, true, $2, 'ok')",
            kind,
            config
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    async fn notify(st: &AppState, u: Uuid, key: &str) {
        let n = New {
            kind: Kind::Reminder,
            name: "Luz",
            ref_kind: None,
            ref_id: None,
            dedup_key: key.into(),
        };
        create_for(st, u, n, Fanout::All).await.unwrap().unwrap();
    }

    /// Superuser: makes every pending row due.
    async fn advance(pool: &PgPool) {
        sqlx::query!("UPDATE delivery SET next_at = now() - interval '1 second'")
            .execute(pool)
            .await
            .unwrap();
    }

    async fn deliveries(pool: &PgPool, ch: &str) -> (String, i32, Option<String>) {
        let r = sqlx::query!(
            "SELECT state, attempts, last_error_code FROM delivery WHERE channel = $1",
            ch
        )
        .fetch_one(pool)
        .await
        .unwrap();
        (r.state, r.attempts, r.last_error_code)
    }

    async fn chan(pool: &PgPool, ch: &str) -> (String, Option<String>) {
        let r = sqlx::query!(
            "SELECT status, last_error_code FROM notification_channel WHERE kind = $1",
            ch
        )
        .fetch_one(pool)
        .await
        .unwrap();
        (r.status, r.last_error_code)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn failing_channel_does_not_block_others(pool: PgPool) {
        let (tg, seen, _) = tg_stub(500).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        let (port, log) = testutil::smtp_stub(true);
        channel(
            &st,
            u,
            "email",
            json!({"host": "127.0.0.1", "port": port, "username": "u", "from": "f@x.io", "to": "t@x.io"}),
        )
        .await;
        crate::secrets::put(&st, Some(u), "smtp_password", b"p")
            .await
            .unwrap();
        notify(&st, u, "k1").await;
        for i in 0..4 {
            advance(&pool).await;
            deliver_due(&st, u).await.unwrap();
            if i == 0 {
                assert_eq!(deliveries(&pool, "email").await.0, "sent");
            }
        }
        assert_eq!(
            deliveries(&pool, "telegram").await,
            ("failed".into(), 4, Some("telegram_unavailable".into()))
        );
        assert_eq!(
            chan(&pool, "telegram").await,
            ("failing".into(), Some("telegram_unavailable".into()))
        );
        assert_eq!(chan(&pool, "email").await.0, "ok");
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert_eq!(
            log.lock()
                .unwrap()
                .iter()
                .filter(|l| *l == "CONNECT")
                .count(),
            1
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rejected_fails_at_once(pool: PgPool) {
        let (tg, seen, _) = tg_stub(401).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        notify(&st, u, "k1").await;
        deliver_due(&st, u).await.unwrap();
        assert_eq!(
            deliveries(&pool, "telegram").await,
            ("failed".into(), 1, Some("telegram_token_rejected".into()))
        );
        assert_eq!(
            chan(&pool, "telegram").await,
            ("failing".into(), Some("telegram_token_rejected".into()))
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
        let n = sqlx::query!(
            "SELECT n.name, (SELECT count(*) FROM delivery d WHERE d.notification_id = n.id) AS \"d!\"
             FROM notification n WHERE kind = 'job_paused'"
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((n.name.as_str(), n.d), ("telegram", 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rejected_smtp_pauses_with_display_name(pool: PgPool) {
        let (tg, _, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        let (port, _) = testutil::smtp_stub(false);
        channel(
            &st,
            u,
            "email",
            json!({"host": "127.0.0.1", "port": port, "username": "u", "from": "f@x.io", "to": "t@x.io"}),
        )
        .await;
        crate::secrets::put(&st, Some(u), "smtp_password", b"p")
            .await
            .unwrap();
        notify(&st, u, "k1").await;
        deliver_due(&st, u).await.unwrap();
        assert_eq!(chan(&pool, "email").await.0, "failing");
        let name = sqlx::query_scalar!("SELECT name FROM notification WHERE kind = 'job_paused'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(name, "email");
        assert!(message::render(Kind::JobPaused, &name, "es").contains("Correo (SMTP)"));
        assert_eq!(
            message::path(Kind::JobPaused, &name).as_deref(),
            Some("/settings?tab=notifications")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn lease_reclaims(pool: PgPool) {
        let (tg, seen, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        notify(&st, u, "k1").await;
        assert_eq!(claim(&st, u).await.unwrap().len(), 1);
        let lease =
            sqlx::query_scalar!("SELECT extract(epoch FROM next_at - now())::float8 FROM delivery")
                .fetch_one(&pool)
                .await
                .unwrap()
                .unwrap();
        assert!(lease > 280.0 && lease <= 300.0, "{lease}");
        assert_eq!(deliver_due(&st, u).await.unwrap(), 0, "leased");
        assert!(seen.lock().unwrap().is_empty());
        advance(&pool).await;
        assert_eq!(deliver_due(&st, u).await.unwrap(), 1);
        assert_eq!(deliver_due(&st, u).await.unwrap(), 0);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn channel_off_sweeps_pending(pool: PgPool) {
        let (tg, seen, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        notify(&st, u, "k1").await;
        sqlx::query!("UPDATE notification_channel SET enabled = false")
            .execute(&pool)
            .await
            .unwrap();
        deliver_due(&st, u).await.unwrap();
        assert_eq!(
            deliveries(&pool, "telegram").await,
            ("failed".into(), 0, Some("channel_off".into()))
        );
        assert!(seen.lock().unwrap().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn disabled_user_skipped(pool: PgPool) {
        let (tg, seen, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        notify(&st, u, "k1").await;
        sqlx::query!("UPDATE app_user SET disabled = true")
            .execute(&pool)
            .await
            .unwrap();
        tick(&st).await;
        assert!(seen.lock().unwrap().is_empty());
        sqlx::query!("UPDATE app_user SET disabled = false")
            .execute(&pool)
            .await
            .unwrap();
        tick(&st).await;
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reactivate_resumes(pool: PgPool) {
        let (tg, seen, code) = tg_stub(401).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        notify(&st, u, "k1").await;
        deliver_due(&st, u).await.unwrap();
        assert_eq!(chan(&pool, "telegram").await.0, "failing");
        code.store(200, std::sync::atomic::Ordering::SeqCst);
        let app = crate::app(st.clone(), "/nonexistent");
        let c = testutil::login(app.clone(), "a@x.io", testutil::PW).await;
        let (s, _, _) = call(
            app,
            Method::POST,
            "/api/me/channels/telegram/reactivate",
            Some(&c),
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        notify(&st, u, "k2").await;
        deliver_due(&st, u).await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(
            sqlx::query_scalar!("SELECT count(*) FROM delivery WHERE state = 'sent'")
                .fetch_one(&pool)
                .await
                .unwrap(),
            Some(1)
        );
    }

    fn qp(s: &str) -> String {
        let b = s.replace("\r\n", "\n").into_bytes();
        let (mut out, mut i) = (vec![], 0);
        while i < b.len() {
            if b[i] == b'=' && b.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else if b[i] == b'=' {
                out.push(
                    u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap(), 16).unwrap(),
                );
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    /// Decoded bodies of the text/* parts of a multipart message (the PNG part is skipped).
    fn text_parts(raw: &str) -> Vec<String> {
        use base64::Engine;
        raw.split("\r\n--")
            .filter_map(|p| {
                let (h, b) = p.split_once("\r\n\r\n")?;
                let h = h.to_ascii_lowercase();
                if !h.contains("content-type: text/") {
                    return None;
                }
                let b = b.trim_end_matches(['.', '\r', '\n']);
                Some(if h.contains("base64") {
                    let raw = base64::engine::general_purpose::STANDARD
                        .decode(b.replace("\r\n", ""))
                        .unwrap();
                    String::from_utf8(raw).unwrap()
                } else {
                    qp(b)
                })
            })
            .collect()
    }

    /// Decodes `=?utf-8?b?...?=` words in a header value.
    fn rfc2047(v: &str) -> String {
        use base64::Engine;
        let (mut out, mut rest) = (String::new(), v);
        while let Some(a) = rest.find("=?utf-8?b?") {
            out.push_str(&rest[..a]);
            let tail = &rest[a + 10..];
            let e = tail.find("?=").unwrap();
            let raw = base64::engine::general_purpose::STANDARD
                .decode(&tail[..e])
                .unwrap();
            out.push_str(&String::from_utf8(raw).unwrap());
            rest = &tail[e + 2..];
        }
        out.push_str(rest);
        out
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn no_amount_on_the_wire(pool: PgPool) {
        use crate::notify::push::tests as pt;
        let (tg, seen, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        sqlx::query!("UPDATE app_user SET language = 'es'")
            .execute(&pool)
            .await
            .unwrap();
        // A real account below its limit, with distinctive figures.
        let acc = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency, balance_limit)
             VALUES ($1, 'Caja', 'CRC', -1234.5600) RETURNING id",
            u
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, description)
             VALUES ($1, 'expense', -4321.9800, 'CRC', now(), 'Cena 4321')",
            acc
        )
        .execute(&pool)
        .await
        .unwrap();
        let (port, log) = testutil::smtp_stub(true);
        channel(
            &st,
            u,
            "email",
            json!({"host": "127.0.0.1", "port": port, "username": "u", "from": "f@x.io", "to": "t@x.io"}),
        )
        .await;
        crate::secrets::put(&st, Some(u), "smtp_password", b"p")
            .await
            .unwrap();
        let (base, pushed) = pt::stub().await;
        let (ua, auth) = pt::subscribe(&st, u, &format!("{base}/sub")).await;
        let n = New {
            kind: Kind::AccountBelowLimit,
            name: "Caja",
            ref_kind: Some("account"),
            ref_id: Some(acc),
            dedup_key: "k".into(),
        };
        create_for(&st, u, n, Fanout::All).await.unwrap().unwrap();
        assert_eq!(deliver_due(&st, u).await.unwrap(), 3);
        let out = message::outgoing(
            Kind::AccountBelowLimit,
            "Caja",
            "es",
            Some("https://w.example"),
        );
        let url = out.url.clone().unwrap();

        let tg_text = seen.lock().unwrap()[0]["text"].as_str().unwrap().to_owned();
        assert_eq!(
            tg_text,
            format!(
                "<b>⚠️ CoinCraft avisa: cuenta bajo su límite</b>\nCaja\n<a href=\"{url}\">Abrir cuentas</a>"
            )
        );

        let mail = log
            .lock()
            .unwrap()
            .iter()
            .find(|l| l.contains("Subject:"))
            .cloned()
            .unwrap();
        let (head, body) = mail.split_once("\r\n\r\n").unwrap();
        let subject = head
            .lines()
            .find_map(|l| l.strip_prefix("Subject: "))
            .unwrap();
        assert_eq!(rfc2047(subject), out.text);
        let parts = text_parts(body);
        assert_eq!(parts.len(), 2, "text/plain + text/html");
        let (body, html) = (parts[0].clone(), parts[1].clone());
        assert_eq!(body.trim(), format!("{}\n\n{url}", out.text));

        let pushed = pushed.lock().unwrap();
        let (_, _, raw) = &pushed[0];
        let payload: Value = serde_json::from_slice(&pt::decrypt(&ua, &auth, raw)).unwrap();
        assert_eq!(payload["body"], out.text);
        assert_eq!(payload["url"], json!(out.url));

        for wire in [tg_text, rfc2047(subject), body, html, payload.to_string()] {
            for bad in [
                "1234", "4321", "1 234", "1.234", "4.321", "₡", "-1234.56", "Cena",
            ] {
                assert!(!wire.contains(bad), "{bad} in {wire}");
            }
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stale_lease_record_is_skipped(pool: PgPool) {
        let (tg, seen, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        notify(&st, u, "k1").await;
        let old = claim(&st, u).await.unwrap().remove(0);
        advance(&pool).await;
        assert_eq!(deliver_due(&st, u).await.unwrap(), 1);
        // The first worker finishes late: it must not touch the row or the channel.
        record(
            &st,
            u,
            &old,
            &Err(SendError::Rejected("telegram_token_rejected")),
        )
        .await
        .unwrap();
        assert_eq!(
            deliveries(&pool, "telegram").await,
            ("sent".into(), 1, None)
        );
        assert_eq!(chan(&pool, "telegram").await.0, "ok");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_claims_send_once(pool: PgPool) {
        let (tg, seen, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        notify(&st, u, "k1").await;
        let (a, b, c) = tokio::join!(
            deliver_due(&st, u),
            deliver_due(&st, u),
            deliver_due(&st, u)
        );
        assert_eq!(
            [a.unwrap(), b.unwrap(), c.unwrap()].iter().sum::<usize>(),
            1
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn one_users_error_does_not_stop_the_tick(pool: PgPool) {
        let (tg, seen, _) = tg_stub(200).await;
        let (st, a) = setup(pool.clone(), &tg).await;
        let b = testutil::make_user(&st, "b@x.io", testutil::PW, false).await;
        channel(&st, b, "telegram", json!({"chat_id": "-100124"})).await;
        crate::secrets::put(&st, Some(b), "telegram_bot_token", b"12:abc")
            .await
            .unwrap();
        notify(&st, a, "k1").await;
        notify(&st, b, "k1").await;
        // Any update of a's delivery rows fails, so a's claim errors.
        sqlx::raw_sql(
            "CREATE FUNCTION boom() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF NEW.owner_id = (SELECT id FROM app_user WHERE email = 'a@x.io') THEN
                     RAISE EXCEPTION 'boom';
                 END IF;
                 RETURN NEW;
             END $$;
             CREATE TRIGGER boom BEFORE UPDATE ON delivery FOR EACH ROW EXECUTE FUNCTION boom();",
        )
        .execute(&pool)
        .await
        .unwrap();
        tick(&st).await;
        let sent = sqlx::query_scalar!("SELECT owner_id FROM delivery WHERE state = 'sent'")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(sent, vec![b]);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn record_error_does_not_abort_the_batch(pool: PgPool) {
        let (tg, _, _) = tg_stub(200).await;
        let (st, u) = setup(pool.clone(), &tg).await;
        let (port, _) = testutil::smtp_stub(true);
        channel(
            &st,
            u,
            "email",
            json!({"host": "127.0.0.1", "port": port, "username": "u", "from": "f@x.io", "to": "t@x.io"}),
        )
        .await;
        crate::secrets::put(&st, Some(u), "smtp_password", b"p")
            .await
            .unwrap();
        notify(&st, u, "k1").await;
        // Recording a telegram row as sent fails; the email row must still be recorded.
        sqlx::raw_sql(
            "CREATE FUNCTION boom() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'boom'; END $$;
             CREATE TRIGGER boom BEFORE UPDATE ON delivery FOR EACH ROW
             WHEN (NEW.channel = 'telegram' AND NEW.state = 'sent') EXECUTE FUNCTION boom();",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(deliver_due(&st, u).await.unwrap(), 2);
        assert_eq!(deliveries(&pool, "email").await.0, "sent");
        assert_eq!(deliveries(&pool, "telegram").await.0, "pending");
    }
}
