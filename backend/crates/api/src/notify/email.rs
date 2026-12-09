//! SMTP transport (lettre, rustls). The host is resolved once, every address is checked, and the
//! connection goes to the checked IP while the certificate is verified against the host name.
//! lettre errors are never formatted: they map to fixed codes.
use super::{Outgoing, SendError, templates};
use crate::AppState;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Attachment, Mailbox, MultiPart, SinglePart, header::ContentType},
    transport::smtp::{
        authentication::{Credentials, Mechanism},
        client::{Tls, TlsParameters},
    },
};
use serde::Deserialize;
use std::{error::Error as _, net::IpAddr, time::Duration};
use zeroize::Zeroizing;

#[derive(Deserialize)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub from: String,
    pub to: String,
}

/// Not loopback, link-local, unspecified or multicast (v4-mapped v6 judged as its v4).
/// RFC 1918 LAN addresses are fine: a home mail relay is a normal setup.
pub fn smtp_ip_ok(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    let link_local = match ip {
        IpAddr::V4(v) => v.is_link_local(),
        IpAddr::V6(v) => (v.segments()[0] & 0xffc0) == 0xfe80,
    };
    !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || link_local)
}

#[derive(Debug, PartialEq, Eq)]
pub enum TlsMode {
    Wrapper,
    StartTlsRequired,
}

pub fn tls_mode(port: u16) -> TlsMode {
    if port == 465 {
        TlsMode::Wrapper
    } else {
        TlsMode::StartTlsRequired
    }
}

fn mailbox(s: &str) -> Result<Mailbox, SendError> {
    s.parse()
        .map_err(|_| SendError::Permanent("config_incomplete"))
}

/// A failed handshake can surface as a plain I/O error (tokio-rustls reports rustls errors as
/// `InvalidData`), so walk the sources before calling it "unavailable".
fn tls_in_chain(e: &lettre::transport::smtp::Error) -> bool {
    let mut cur = e.source();
    while let Some(s) = cur {
        if s.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::InvalidData)
        {
            return true;
        }
        cur = s.source();
    }
    false
}

fn map_err(e: &lettre::transport::smtp::Error) -> SendError {
    match e.status().map(|c| c.to_string()).as_deref() {
        Some("535" | "534" | "530") => SendError::Rejected("smtp_auth_rejected"),
        _ if e.is_permanent() => SendError::Permanent("smtp_rejected"),
        _ if e.is_tls() || tls_in_chain(e) => SendError::Transient("smtp_tls_failed"),
        _ => SendError::Transient("smtp_unavailable"),
    }
}

const LOGO: &[u8] = include_bytes!("../../assets/logo-96.png");

/// text/plain first (the old body), then HTML + inline logo as multipart/related.
fn build(cfg: &SmtpConfig, out: &Outgoing, public_url: Option<&str>) -> Result<Message, SendError> {
    // Subject is one line by construction (`message::clean`); drop controls again as the last
    // line of defence against header injection.
    let subject: String = out.text.chars().filter(|c| !c.is_control()).collect();
    let body = match &out.url {
        Some(u) => format!("{}\n\n{u}", out.text),
        None => out.text.clone(),
    };
    let png =
        ContentType::parse("image/png").map_err(|_| SendError::Permanent("config_incomplete"))?;
    let logo = Attachment::new_inline(templates::LOGO_CID.into()).body(LOGO.to_vec(), png);
    Message::builder()
        .from(Mailbox::new(
            Some("CoinCraft".into()),
            mailbox(&cfg.from)?.email,
        ))
        .to(mailbox(&cfg.to)?)
        .subject(subject)
        .multipart(
            MultiPart::alternative()
                .singlepart(SinglePart::plain(body))
                .multipart(
                    MultiPart::related()
                        .singlepart(SinglePart::html(templates::html(out, public_url)))
                        .singlepart(logo),
                ),
        )
        .map_err(|_| SendError::Permanent("config_incomplete"))
}

pub async fn send(
    st: &AppState,
    cfg: &SmtpConfig,
    password: &[u8],
    out: &Outgoing,
) -> Result<(), SendError> {
    const UNAVAILABLE: SendError = SendError::Transient("smtp_unavailable");
    // Our copy is wiped on drop; the one handed to lettre below is out of our reach.
    let pass = Zeroizing::new(
        std::str::from_utf8(password)
            .map_err(|_| SendError::Rejected("smtp_auth_rejected"))?
            .to_owned(),
    );
    let msg = build(cfg, out, st.public_url.as_deref())?;

    let addrs: Vec<_> = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((cfg.host.as_str(), cfg.port)),
    )
    .await
    .map_err(|_| UNAVAILABLE)?
    .map_err(|_| UNAVAILABLE)?
    .collect();
    if !st.notify_allow_private && addrs.iter().any(|a| !smtp_ip_ok(a.ip())) {
        return Err(SendError::Permanent("smtp_blocked"));
    }
    let ip = addrs
        .first()
        .ok_or(SendError::Transient("smtp_unavailable"))?
        .ip();

    let p = TlsParameters::new(cfg.host.clone())
        .map_err(|_| SendError::Transient("smtp_tls_failed"))?;
    // Plaintext fallback only under the test flag (the plain stub offers no STARTTLS).
    let tls = match (tls_mode(cfg.port), st.notify_allow_private) {
        (TlsMode::Wrapper, _) => Tls::Wrapper(p),
        (TlsMode::StartTlsRequired, false) => Tls::Required(p),
        (TlsMode::StartTlsRequired, true) => Tls::Opportunistic(p),
    };
    let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(ip.to_string())
        .port(cfg.port)
        .tls(tls)
        .credentials(Credentials::new(cfg.username.clone(), pass.to_string()))
        .authentication(vec![Mechanism::Plain, Mechanism::Login])
        .timeout(Some(Duration::from_secs(15)))
        .build();
    match tokio::time::timeout(Duration::from_secs(45), transport.send(msg)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(map_err(&e)),
        Err(_) => Err(SendError::Transient("smtp_unavailable")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::as_user,
        notify::{Channel, Kind, message, send},
        testutil,
    };
    use sqlx::PgPool;

    fn cfg() -> SmtpConfig {
        SmtpConfig {
            host: "h".into(),
            port: 587,
            username: "u".into(),
            from: "from@x.io".into(),
            to: "to@x.io".into(),
        }
    }

    fn raw(out: &Outgoing) -> String {
        let m = build(&cfg(), out, Some("https://w.example")).unwrap();
        String::from_utf8(m.formatted()).unwrap()
    }

    #[test]
    fn from_header_has_fixed_display_name() {
        let mut c = cfg();
        assert!(raw_with(&c).contains("From: CoinCraft <from@x.io>"));
        c.from = "Someone Else <from@x.io>".into();
        assert!(raw_with(&c).contains("From: CoinCraft <from@x.io>"));
    }

    fn raw_with(c: &SmtpConfig) -> String {
        let out = Outgoing {
            text: "t".into(),
            url: None,
            kind: Kind::EntryCreated,
            lang: "es".into(),
            page: None,
        };
        String::from_utf8(build(c, &out, None).unwrap().formatted()).unwrap()
    }

    #[test]
    fn html_part_escapes_and_embeds_logo() {
        let out = Outgoing {
            text: "\u{2212}$5 \u{b7} <b>Caf\u{e9}</b> & <script>x</script> \u{b7} Cash".into(),
            url: Some("https://w.example/expenses?entry=1&x=\"2".into()),
            kind: Kind::EntryCreated,
            lang: "es".into(),
            page: None,
        };
        let m = raw(&out);
        assert!(m.contains("multipart/alternative"), "{m}");
        assert!(m.contains("multipart/related"), "{m}");
        assert!(m.contains("Content-Type: text/plain"), "{m}");
        assert!(m.contains("Content-ID: <logo>"), "{m}");
        assert!(m.contains("image/png"), "{m}");
        // Transfer encoding is quoted-printable/base64 only for the non-ASCII text; decode via
        // the pure function instead of the wire form.
        let h = templates::html(&out, Some("https://w.example"));
        assert!(h.contains("src=\"cid:logo\""));
        assert!(
            h.contains("&lt;b&gt;Caf\u{e9}&lt;/b&gt; &amp; &lt;script&gt;"),
            "{h}"
        );
        assert!(!h.contains("<script") && !h.contains("<b>"), "{h}");
        assert!(h.contains("entry=1&amp;x=&quot;2"), "{h}");
        assert!(
            h.contains("Ver movimiento") && h.contains("Nuevo gasto"),
            "{h}"
        );
        assert!(h.contains("w.example") && !h.contains("src=\"http"), "{h}");
    }

    #[test]
    fn every_kind_renders_in_both_languages() {
        for k in [
            Kind::Reminder,
            Kind::AccountBelowLimit,
            Kind::JobPaused,
            Kind::ReportReady,
            Kind::FxFailing,
            Kind::RecurringCreated,
            Kind::Budget80,
            Kind::Budget100,
            Kind::MailPaused,
            Kind::PasswordReset,
            Kind::EmailChanged,
            Kind::EntryCreated,
            Kind::TotpDisabled,
            Kind::AccountsReceived,
            Kind::AccountsMoved,
            Kind::Test,
        ] {
            for lang in ["es", "en"] {
                let out = message::outgoing(k, "2026-10", lang, Some("https://w.example"));
                let h = templates::html(&out, Some("https://w.example"));
                assert!(
                    h.contains("</html>") && h.contains(&templates::esc(&out.text)),
                    "{k:?}"
                );
            }
        }
        let en = message::outgoing(Kind::EmailChanged, "", "en", Some("https://w.example"));
        assert!(templates::html(&en, None).contains("If this wasn&#39;t you"));
    }

    #[test]
    fn totp_disabled_uses_the_security_notice() {
        for (lang, title, guidance) in [
            (
                "es",
                "La verificaci\u{f3}n en dos pasos fue desactivada por el administrador del servidor",
                "Si no fuiste t\u{fa}",
            ),
            (
                "en",
                "Two-step verification was turned off by the server administrator",
                "If this wasn&#39;t you",
            ),
        ] {
            let out = message::outgoing(Kind::TotpDisabled, "", lang, Some("https://w.example"));
            let h = templates::html(&out, Some("https://w.example"));
            assert!(h.contains(title) && h.contains(guidance), "{h}");
            assert!(h.contains("/settings?tab=security"), "{h}");
        }
    }

    #[test]
    fn tls_mode_by_port() {
        assert_eq!(tls_mode(465), TlsMode::Wrapper);
        for p in [587, 25, 2525] {
            assert_eq!(tls_mode(p), TlsMode::StartTlsRequired);
        }
    }

    #[test]
    fn rustls_params_build() {
        // The explicit crypto provider must be present: a missing one panics only at runtime.
        assert!(TlsParameters::new("mail.example.org".into()).is_ok());
    }

    #[test]
    fn smtp_guard() {
        for ip in [
            "127.0.0.1",
            "::1",
            "169.254.1.1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "0.0.0.0",
            "224.0.0.1",
        ] {
            assert!(!smtp_ip_ok(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["192.0.2.10", "10.0.0.5", "8.8.8.8"] {
            assert!(smtp_ip_ok(ip.parse().unwrap()), "{ip}");
        }
    }

    /// Email channel for a fresh user `es`, pointing at 127.0.0.1:`port`.
    async fn setup(pool: PgPool, port: u16, allow_private: bool) -> (crate::AppState, uuid::Uuid) {
        let mut st = testutil::state(pool);
        st.notify_allow_private = allow_private;
        st.public_url = Some("https://w.example".into());
        let u = testutil::make_user(&st, "a@x.io", testutil::PW, false).await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        sqlx::query!(
            "INSERT INTO notification_channel (owner_id, kind, enabled, config, status)
             VALUES (pw_uid(), 'email', true, $1, 'ok')",
            serde_json::json!({"host": "127.0.0.1", "port": port, "username": "smtp-user",
                "from": "from@x.io", "to": "to@x.io"})
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        crate::secrets::put(&st, Some(u), "smtp_password", b"smtp-pass")
            .await
            .unwrap();
        (st, u)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn smtp_blocked_without_allow_private(pool: PgPool) {
        let (port, log) = testutil::smtp_stub(true);
        let (st, u) = setup(pool, port, false).await;
        let out = message::outgoing(Kind::Test, "", "es", None);
        let r = send(&st, u, Channel::Email, &out).await;
        assert_eq!(r, Err(SendError::Permanent("smtp_blocked")));
        assert!(log.lock().unwrap().is_empty(), "no connection");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn smtp_send_via_stub(pool: PgPool) {
        let (port, log) = testutil::smtp_stub(true);
        let (st, u) = setup(pool, port, true).await;
        let out = message::outgoing(
            Kind::Reminder,
            "Luz\r\nBcc: x@y",
            "es",
            st.public_url.as_deref(),
        );
        send(&st, u, Channel::Email, &out).await.unwrap();
        let log = log.lock().unwrap();
        let data = log.iter().find(|l| l.contains("Subject:")).expect("DATA");
        let (head, body) = data.split_once("\r\n\r\n").unwrap();
        let subjects: Vec<_> = head.lines().filter(|l| l.starts_with("Subject:")).collect();
        assert_eq!(subjects.len(), 1, "{head}");
        assert!(subjects[0].contains("Recordatorio: LuzBcc: x@y"), "{head}");
        assert!(
            !head
                .lines()
                .any(|l| l.to_ascii_lowercase().starts_with("bcc:"))
        );
        assert!(body.contains("https://w.example"), "{body}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn smtp_535_rejected(pool: PgPool) {
        let (port, _) = testutil::smtp_stub(false);
        let (st, u) = setup(pool, port, true).await;
        let out = message::outgoing(Kind::Test, "", "es", None);
        let r = send(&st, u, Channel::Email, &out).await;
        assert_eq!(r, Err(SendError::Rejected("smtp_auth_rejected")));
    }

    /// STARTTLS server with the throwaway self-signed cert in tests/fixtures: the client must
    /// refuse it, and the failure must be reported as a TLS failure.
    #[sqlx::test(migrations = "../../migrations")]
    async fn untrusted_cert_is_tls_failed(pool: PgPool) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio_rustls::{
            TlsAcceptor,
            rustls::{
                ServerConfig,
                pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
            },
        };
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
        let certs = CertificateDer::pem_file_iter(format!("{dir}throwaway-smtp-test.crt"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_file(format!("{dir}throwaway-smtp-test.key")).unwrap();
        let cfg = ServerConfig::builder_with_provider(
            tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .unwrap();
        let acceptor = TlsAcceptor::from(std::sync::Arc::new(cfg));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((sock, _)) = l.accept().await {
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let (r, mut w) = sock.into_split();
                    let mut r = BufReader::new(r);
                    let _ = w.write_all(b"220 stub\r\n").await;
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line.to_ascii_uppercase().starts_with("EHLO") {
                            let _ = w.write_all(b"250-stub\r\n250 STARTTLS\r\n").await;
                        } else if line.to_ascii_uppercase().starts_with("STARTTLS") {
                            let _ = w.write_all(b"220 go\r\n").await;
                            if let Ok(sock) = r.into_inner().reunite(w) {
                                let _ = acceptor.accept(sock).await;
                            }
                            return;
                        }
                    }
                });
            }
        });
        let (st, u) = setup(pool, port, true).await;
        let out = message::outgoing(Kind::Test, "", "es", None);
        let r = send(&st, u, Channel::Email, &out).await;
        assert_eq!(r, Err(SendError::Transient("smtp_tls_failed")));
    }
}
