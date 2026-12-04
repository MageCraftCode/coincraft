//! Outbound TLS: rustls on aws-lc-rs, offering the hybrid post-quantum group X25519MLKEM768
//! (ADR 0005).

/// Every outbound `reqwest` client starts here: reqwest panics unless a provider is installed.
pub fn http_client() -> reqwest::ClientBuilder {
    // Err only means another caller installed it first.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    #[allow(clippy::disallowed_methods)]
    reqwest::Client::builder()
}

#[cfg(test)]
mod tests {
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::{AsyncSmtpTransport, Tokio1Executor};
    use std::future::Future;
    use tokio::io::AsyncReadExt;

    /// Whether the ClientHello that `connect` sends carries an X25519MLKEM768 key share
    /// (group 0x11EC, 1216 bytes).
    async fn offers_pq<F: Future<Output = ()> + Send + 'static>(connect: fn(u16) -> F) -> bool {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = tokio::spawn(connect(l.local_addr().unwrap().port()));
        let (mut sock, _) = l.accept().await.unwrap();
        let mut head = [0; 5];
        sock.read_exact(&mut head).await.unwrap();
        let mut hello = vec![0; u16::from_be_bytes([head[3], head[4]]).into()];
        sock.read_exact(&mut hello).await.unwrap();
        drop(sock);
        client.await.unwrap();
        hello.windows(4).any(|w| w == [0x11, 0xec, 0x04, 0xc0])
    }

    #[tokio::test]
    async fn http_clients_offer_x25519mlkem768() {
        assert!(
            offers_pq(|port| async move {
                let c = super::http_client().no_proxy().build().unwrap();
                let _ = c.get(format!("https://127.0.0.1:{port}/")).send().await;
            })
            .await
        );
    }

    #[tokio::test]
    async fn smtp_offers_x25519mlkem768() {
        assert!(
            offers_pq(|port| async move {
                let tls = TlsParameters::new("mail.example.org".into()).unwrap();
                let t = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous("127.0.0.1")
                    .port(port)
                    .tls(Tls::Wrapper(tls))
                    .build::<Tokio1Executor>();
                let _ = t.test_connection().await;
            })
            .await
        );
    }

    /// clippy's `disallowed_methods` cannot name `Default::default` on a foreign type, so the
    /// two `default()` spellings of the reqwest builders are checked here.
    #[test]
    fn no_reqwest_default_clients() {
        fn walk(dir: &std::path::Path, bad: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, bad);
                } else if p.extension().is_some_and(|x| x == "rs")
                    && p.file_name().is_some_and(|n| n != "tls.rs")
                {
                    let t = std::fs::read_to_string(&p).unwrap();
                    if t.contains("Client::default") || t.contains("ClientBuilder::default") {
                        bad.push(p.display().to_string());
                    }
                }
            }
        }
        let mut bad = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut bad,
        );
        assert!(bad.is_empty(), "use tls::http_client(): {bad:?}");
    }
}
