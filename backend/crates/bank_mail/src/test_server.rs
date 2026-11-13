//! Scripted in-process IMAP server for tests: no sockets, no network.
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
use tokio::task::JoinHandle;

pub(crate) enum Step {
    /// Write these bytes to the client.
    Say(Vec<u8>),
    /// Read and record one client line.
    Read,
    /// Stop answering but keep the connection open.
    Silent,
}

/// Returns the client end and a handle yielding every recorded client line.
/// `slow` writes one byte at a time to exercise split reads.
pub(crate) fn serve(steps: Vec<Step>, slow: bool) -> (DuplexStream, JoinHandle<Vec<String>>) {
    let (client, server) = duplex(1 << 16);
    let h = tokio::spawn(async move {
        let (rd, mut wr) = tokio::io::split(server);
        let mut rd = BufReader::new(rd);
        let mut log = Vec::new();
        for step in steps {
            match step {
                Step::Say(b) if slow => {
                    for c in b {
                        wr.write_all(&[c]).await.unwrap();
                        wr.flush().await.unwrap();
                        tokio::task::yield_now().await;
                    }
                }
                Step::Say(b) => wr.write_all(&b).await.unwrap(),
                Step::Silent => std::future::pending::<()>().await,
                Step::Read => {
                    let mut l = String::new();
                    rd.read_line(&mut l).await.unwrap();
                    log.push(l.trim_end().to_owned());
                }
            }
        }
        log
    });
    (client, h)
}
