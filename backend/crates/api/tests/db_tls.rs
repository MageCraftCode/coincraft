//! Client side of deploy/test-db-tls.sh: connects with the production client stack (sqlx on rustls
//! aws-lc-rs) to the server in DBTLS_URL and checks the outcome named in DBTLS_EXPECT:
//! `tls` (encrypted TLS 1.3), `plain` (unencrypted) or `error:<substring of the error>`.
use sqlx::{Connection, PgConnection};

#[tokio::test]
#[ignore = "needs a server; run by deploy/test-db-tls.sh"]
async fn connection_matches_expectation() {
    let url = std::env::var("DBTLS_URL").expect("DBTLS_URL");
    let expect = std::env::var("DBTLS_EXPECT").expect("DBTLS_EXPECT");
    match (
        PgConnection::connect(&url).await,
        expect.strip_prefix("error:"),
    ) {
        (Err(e), Some(want)) => assert!(e.to_string().contains(want), "wrong error: {e}"),
        (Err(e), None) => panic!("connect failed: {e}"),
        (Ok(_), Some(want)) => panic!("connected, expected error containing {want:?}"),
        (Ok(mut c), None) => {
            let (ssl, version): (bool, Option<String>) =
                sqlx::query_as("SELECT ssl, version FROM pg_stat_ssl WHERE pid = pg_backend_pid()")
                    .fetch_one(&mut c)
                    .await
                    .unwrap();
            match expect.as_str() {
                "tls" => assert!(
                    ssl && version.as_deref() == Some("TLSv1.3"),
                    "{ssl} {version:?}"
                ),
                "plain" => assert!(!ssl),
                other => panic!("unknown DBTLS_EXPECT {other}"),
            }
        }
    }
}
