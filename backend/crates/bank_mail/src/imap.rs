//! Minimal read-only IMAP client. Only the commands built below exist; there is no generic
//! "send a command" entry point (see `no_forbidden_command_strings`).
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use zeroize::Zeroize;

const MAX_LINE: usize = 16 << 20;
const MAX_LITERAL: usize = 64 << 20;
const MAX_DEPTH: usize = 16;
/// Stands in for a literal inside a line; its bytes are kept apart in `Resp::lits`.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Total bytes one command may receive (all replies, lines and literals).
const MAX_RESPONSE: usize = 64 << 20;
const LIT_MARK: u8 = 1;

/// Messages never carry the password or any server text.
#[derive(Debug)]
pub enum MailError {
    Io,
    Tls,
    Auth,
    Protocol(String),
    Closed,
}

impl fmt::Display for MailError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MailError::Io => f.write_str("mail io error"),
            MailError::Tls => f.write_str("mail tls error"),
            MailError::Auth => f.write_str("mail authentication failed"),
            MailError::Protocol(m) => write!(f, "mail protocol error: {m}"),
            MailError::Closed => f.write_str("mail connection closed"),
        }
    }
}

impl std::error::Error for MailError {}

impl From<std::io::Error> for MailError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            MailError::Closed
        } else {
            MailError::Io
        }
    }
}

fn proto(m: &str) -> MailError {
    MailError::Protocol(m.to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub uid: u32,
    pub msgid: u64,
    pub flags: Vec<String>,
    pub labels: Vec<String>,
    pub internal_date: String,
}

#[derive(Debug)]
enum Tok {
    Atom(String),
    Str(String),
    Lit(Vec<u8>),
    List(Vec<Tok>),
}

impl Tok {
    fn text(&self) -> Option<String> {
        match self {
            Tok::Atom(s) | Tok::Str(s) => Some(s.clone()),
            Tok::Lit(b) => Some(String::from_utf8_lossy(b).into_owned()),
            Tok::List(_) => None,
        }
    }
}

struct Resp {
    toks: Vec<Tok>,
    raw: String,
}

enum Line {
    Cont,
    Untagged(Resp),
    Tagged { tag: String, ok: bool },
}

pub struct Session<S> {
    s: S,
    read_timeout: Duration,
    buf: Vec<u8>,
    scan: usize,
    tag: u32,
}

fn tls_config() -> Result<rustls::ClientConfig, MailError> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| MailError::Tls)?
    .with_root_certificates(roots)
    .with_no_client_auth())
}

pub async fn connect_tls(host: &str) -> Result<Session<TlsStream<TcpStream>>, MailError> {
    let name =
        rustls::pki_types::ServerName::try_from(host.to_owned()).map_err(|_| MailError::Tls)?;
    let cfg = tls_config()?;
    let setup = async {
        let tcp = TcpStream::connect((host, 993)).await?;
        TlsConnector::from(Arc::new(cfg))
            .connect(name, tcp)
            .await
            .map_err(|_| MailError::Tls)
    };
    let tls = tokio::time::timeout(Duration::from_secs(30), setup)
        .await
        .map_err(|_| MailError::Io)??;
    Session::new(tls).await
}

impl<S: AsyncRead + AsyncWrite + Unpin> Session<S> {
    /// Crate-private so a plain-text stream can never carry a login; `connect_tls` is the only public entry.
    pub(crate) async fn new(s: S) -> Result<Self, MailError> {
        let mut me = Session {
            s,
            read_timeout: READ_TIMEOUT,
            buf: Vec::new(),
            scan: 0,
            tag: 0,
        };
        match me.read_line(&mut 0).await? {
            Line::Untagged(r) if r.raw.starts_with("* OK") => Ok(me),
            _ => Err(proto("unexpected greeting")),
        }
    }

    pub async fn login(&mut self, user: &str, pass: &SecretString) -> Result<(), MailError> {
        let (_, ok) = self
            .run(&[
                Part::Raw("LOGIN "),
                Part::Arg(user.as_bytes()),
                Part::Raw(" "),
                Part::Arg(pass.expose_secret().as_bytes()),
            ])
            .await?;
        if ok { Ok(()) } else { Err(MailError::Auth) }
    }

    /// Read-only folder open; returns UIDVALIDITY.
    pub async fn examine(&mut self, folder: &str) -> Result<u32, MailError> {
        let (resps, ok) = self
            .run(&[Part::Raw("EXAMINE "), Part::Arg(folder.as_bytes())])
            .await?;
        if !ok {
            return Err(proto("folder open rejected"));
        }
        resps
            .iter()
            .find_map(|r| {
                let rest = r.raw.split_once("UIDVALIDITY ")?.1;
                let end = rest
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len());
                rest[..end].parse().ok()
            })
            .ok_or_else(|| proto("no UIDVALIDITY"))
    }

    /// `query` must be an `X-GM-RAW "..."` search (see `senders::search_query`).
    pub async fn search_raw(&mut self, query: &str) -> Result<Vec<u32>, MailError> {
        if !query.starts_with("X-GM-RAW \"") || query.contains(['\r', '\n', '{']) {
            return Err(proto("not an X-GM-RAW search"));
        }
        self.uid_search(query).await
    }

    /// The uids of one message by its Gmail id (`X-GM-MSGID`): empty when it is no longer in the folder.
    pub async fn search_msgid(&mut self, msgid: u64) -> Result<Vec<u32>, MailError> {
        self.uid_search(&format!("X-GM-MSGID {msgid}")).await
    }

    /// Gmail IDs in one read-only search. Callers chunk the IDs to keep the command short.
    pub async fn search_msgids(&mut self, msgids: &[u64]) -> Result<Vec<u32>, MailError> {
        let Some((last, rest)) = msgids.split_last() else {
            return Ok(Vec::new());
        };
        let mut query = String::new();
        for id in rest {
            use std::fmt::Write as _;
            let _ = write!(query, "OR X-GM-MSGID {id} ");
        }
        query.push_str(&format!("X-GM-MSGID {last}"));
        self.uid_search(&query).await
    }

    async fn uid_search(&mut self, query: &str) -> Result<Vec<u32>, MailError> {
        let (resps, ok) = self
            .run(&[Part::Raw("UID SEARCH "), Part::Raw(query)])
            .await?;
        if !ok {
            return Err(proto("search rejected"));
        }
        let mut uids = Vec::new();
        for r in &resps {
            if r.toks.get(1).and_then(Tok::text).as_deref() == Some("SEARCH") {
                for t in &r.toks[2..] {
                    uids.push(
                        t.text()
                            .and_then(|s| s.parse().ok())
                            .ok_or_else(|| proto("bad uid"))?,
                    );
                }
            }
        }
        Ok(uids)
    }

    /// Callers chunk `uids` to keep the command line short.
    pub async fn fetch_meta(&mut self, uids: &[u32]) -> Result<Vec<Meta>, MailError> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let cmd = format!("UID FETCH {set} (UID X-GM-MSGID FLAGS X-GM-LABELS INTERNALDATE)");
        let (resps, ok) = self.run(&[Part::Raw(&cmd)]).await?;
        if !ok {
            return Err(proto("fetch rejected"));
        }
        let metas: Vec<Meta> = resps
            .iter()
            .filter_map(|r| parse_fetch(r).map(|(m, _)| m))
            .collect();
        if uids.iter().any(|u| !metas.iter().any(|m| m.uid == *u)) {
            return Err(proto("fetch reply missing messages"));
        }
        Ok(metas)
    }

    /// Fetches with `BODY.PEEK[]`, so the server never sets `\Seen`.
    pub async fn fetch_body(&mut self, uid: u32) -> Result<(Meta, Vec<u8>), MailError> {
        let cmd =
            format!("UID FETCH {uid} (UID X-GM-MSGID FLAGS X-GM-LABELS INTERNALDATE BODY.PEEK[])");
        let (resps, ok) = self.run(&[Part::Raw(&cmd)]).await?;
        if !ok {
            return Err(proto("fetch rejected"));
        }
        resps
            .iter()
            .filter_map(parse_fetch)
            .find_map(|(m, b)| (m.uid == uid).then_some((m, b?)))
            .ok_or_else(|| proto("no body in reply"))
    }

    /// Headers (From, Subject, Date) of many messages in one command, without downloading them. Callers chunk `uids`.
    pub async fn fetch_headers(&mut self, uids: &[u32]) -> Result<Vec<(Meta, Vec<u8>)>, MailError> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let cmd = format!(
            "UID FETCH {set} (UID X-GM-MSGID FLAGS X-GM-LABELS INTERNALDATE BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])"
        );
        let (resps, ok) = self.run(&[Part::Raw(&cmd)]).await?;
        if !ok {
            return Err(proto("fetch rejected"));
        }
        let got: Vec<(Meta, Vec<u8>)> = resps
            .iter()
            .filter_map(parse_fetch)
            .filter_map(|(m, b)| Some((m, b?)))
            .collect();
        if uids.iter().any(|u| !got.iter().any(|(m, _)| m.uid == *u)) {
            return Err(proto("fetch reply missing messages"));
        }
        Ok(got)
    }

    pub async fn logout(mut self) -> Result<(), MailError> {
        let (_, ok) = self.run(&[Part::Raw("LOGOUT")]).await?;
        if ok {
            Ok(())
        } else {
            Err(proto("logout rejected"))
        }
    }

    /// Sends one tagged command and collects untagged replies until its tagged status.
    async fn run(&mut self, parts: &[Part<'_>]) -> Result<(Vec<Resp>, bool), MailError> {
        self.tag += 1;
        let tag = format!("a{}", self.tag);
        let mut budget = 0usize;
        let mut out = format!("{tag} ").into_bytes();
        for p in parts {
            match p {
                Part::Raw(s) => out.extend_from_slice(s.as_bytes()),
                Part::Arg(b)
                    if b.iter()
                        .all(|c| (0x20..0x7f).contains(c) && !matches!(c, b'"' | b'\\')) =>
                {
                    out.push(b'"');
                    out.extend_from_slice(b);
                    out.push(b'"');
                }
                Part::Arg(b) => {
                    out.extend_from_slice(format!("{{{}}}\r\n", b.len()).as_bytes());
                    self.send(&mut out).await?;
                    loop {
                        match self.read_line(&mut budget).await? {
                            Line::Cont => break,
                            Line::Untagged(_) => {}
                            Line::Tagged { .. } => return Err(proto("literal not accepted")),
                        }
                    }
                    out = b.to_vec();
                }
            }
        }
        out.extend_from_slice(b"\r\n");
        self.send(&mut out).await?;
        let mut resps = Vec::new();
        loop {
            match self.read_line(&mut budget).await? {
                Line::Untagged(r) => resps.push(r),
                Line::Tagged { tag: t, ok } if t == tag => return Ok((resps, ok)),
                _ => return Err(proto("unexpected response")),
            }
        }
    }

    /// Writes and wipes the buffer, which may hold the password.
    async fn send(&mut self, out: &mut Vec<u8>) -> Result<(), MailError> {
        let r = async {
            self.s.write_all(out).await?;
            self.s.flush().await
        }
        .await;
        out.zeroize();
        Ok(r?)
    }

    async fn fill(&mut self) -> Result<(), MailError> {
        let mut chunk = [0u8; 8192];
        let n = tokio::time::timeout(self.read_timeout, self.s.read(&mut chunk))
            .await
            .map_err(|_| MailError::Io)??;
        if n == 0 {
            return Err(MailError::Closed);
        }
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(())
    }

    async fn raw_line(&mut self) -> Result<Vec<u8>, MailError> {
        loop {
            if let Some(i) = self.buf[self.scan..].windows(2).position(|w| w == b"\r\n") {
                let mut line: Vec<u8> = self.buf.drain(..self.scan + i + 2).collect();
                line.truncate(line.len() - 2);
                self.scan = 0;
                return Ok(line);
            }
            self.scan = self.buf.len().saturating_sub(1);
            if self.buf.len() > MAX_LINE {
                return Err(proto("line too long"));
            }
            self.fill().await?;
        }
    }

    async fn read_exact_buf(&mut self, n: usize) -> Result<Vec<u8>, MailError> {
        while self.buf.len() < n {
            self.fill().await?;
        }
        Ok(self.buf.drain(..n).collect())
    }

    /// Reads one logical response: a line plus any `{n}` literals, which are read by byte count.
    async fn read_line(&mut self, budget: &mut usize) -> Result<Line, MailError> {
        let mut text = self.raw_line().await?;
        *budget += text.len();
        if *budget > MAX_RESPONSE {
            return Err(proto("response too large"));
        }
        if text.first() == Some(&b'+') {
            return Ok(Line::Cont);
        }
        let mut lits = Vec::new();
        while let Some(n) = literal_len(&text) {
            *budget += n;
            if n > MAX_LITERAL || *budget > MAX_RESPONSE {
                return Err(proto("literal too large"));
            }
            text.truncate(text.iter().rposition(|&c| c == b'{').unwrap_or(0));
            text.push(LIT_MARK);
            lits.push(self.read_exact_buf(n).await?);
            let more = self.raw_line().await?;
            *budget += more.len();
            text.extend(more);
        }
        let raw = String::from_utf8_lossy(&text).into_owned();
        if text.first() == Some(&b'*') {
            let toks = parse_toks(&text, &mut lits.into_iter())?;
            return Ok(Line::Untagged(Resp { toks, raw }));
        }
        let mut it = raw.split(' ');
        let tag = it.next().unwrap_or_default().to_owned();
        match it.next() {
            Some("OK") => Ok(Line::Tagged { tag, ok: true }),
            Some("NO" | "BAD") => Ok(Line::Tagged { tag, ok: false }),
            _ => Err(proto("bad tagged line")),
        }
    }
}

enum Part<'a> {
    Raw(&'a str),
    Arg(&'a [u8]),
}

fn literal_len(line: &[u8]) -> Option<usize> {
    let inner = line.strip_suffix(b"}")?;
    let open = inner.iter().rposition(|&c| c == b'{')?;
    std::str::from_utf8(&inner[open + 1..]).ok()?.parse().ok()
}

fn parse_toks(
    text: &[u8],
    lits: &mut impl Iterator<Item = Vec<u8>>,
) -> Result<Vec<Tok>, MailError> {
    let mut i = 0;
    let top = parse_seq(text, &mut i, lits, 0)?;
    Ok(top)
}

fn parse_seq(
    t: &[u8],
    i: &mut usize,
    lits: &mut impl Iterator<Item = Vec<u8>>,
    depth: usize,
) -> Result<Vec<Tok>, MailError> {
    if depth > MAX_DEPTH {
        return Err(proto("nesting too deep"));
    }
    let mut out = Vec::new();
    while *i < t.len() {
        match t[*i] {
            b' ' => *i += 1,
            b'(' => {
                *i += 1;
                out.push(Tok::List(parse_seq(t, i, lits, depth + 1)?));
            }
            b')' => {
                *i += 1;
                return Ok(out);
            }
            b'"' => {
                *i += 1;
                let mut s = Vec::new();
                while *i < t.len() && t[*i] != b'"' {
                    if t[*i] == b'\\' {
                        *i += 1;
                    }
                    s.extend(t.get(*i));
                    *i += 1;
                }
                *i += 1;
                out.push(Tok::Str(String::from_utf8_lossy(&s).into_owned()));
            }
            LIT_MARK => {
                *i += 1;
                out.push(Tok::Lit(
                    lits.next().ok_or_else(|| proto("missing literal"))?,
                ));
            }
            _ => {
                let start = *i;
                // inside a bracketed section name (HEADER.FIELDS (SUBJECT)) spaces and parens belong to the atom
                let mut open = 0;
                while *i < t.len() {
                    match t[*i] {
                        b'[' => open += 1,
                        b']' if open > 0 => open -= 1,
                        b' ' | b'(' | b')' | b'"' if open == 0 => break,
                        _ => {}
                    }
                    *i += 1;
                }
                out.push(Tok::Atom(
                    String::from_utf8_lossy(&t[start..*i]).into_owned(),
                ));
            }
        }
    }
    if depth > 0 {
        return Err(proto("unclosed list"));
    }
    Ok(out)
}

/// `* n FETCH (...)` into Meta plus the message body, if the attributes carry one.
fn parse_fetch(r: &Resp) -> Option<(Meta, Option<Vec<u8>>)> {
    if r.toks.get(2).and_then(Tok::text).as_deref() != Some("FETCH") {
        return None;
    }
    let Some(Tok::List(attrs)) = r.toks.get(3) else {
        return None;
    };
    let (mut uid, mut msgid, mut body) = (None, None, None);
    let (mut flags, mut labels, mut date) = (Vec::new(), Vec::new(), String::new());
    for pair in attrs.chunks(2) {
        let [name, val] = pair else { continue };
        let strs = |v: &Tok| match v {
            Tok::List(l) => l.iter().filter_map(Tok::text).collect(),
            _ => Vec::new(),
        };
        match name.text()?.to_ascii_uppercase().as_str() {
            "UID" => uid = val.text()?.parse().ok(),
            "X-GM-MSGID" => msgid = val.text()?.parse().ok(),
            "FLAGS" => flags = strs(val),
            "X-GM-LABELS" => labels = strs(val),
            "INTERNALDATE" => date = val.text()?,
            n if n.starts_with("BODY") => {
                body = match val {
                    Tok::Lit(b) => Some(b.clone()),
                    Tok::Str(s) => Some(s.clone().into_bytes()),
                    _ => None,
                }
            }
            _ => {}
        }
    }
    Some((
        Meta {
            uid: uid?,
            msgid: msgid?,
            flags,
            labels,
            internal_date: date,
        },
        body,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{Step::*, serve};

    fn pw(s: &str) -> SecretString {
        SecretString::from(s.to_owned())
    }

    async fn up(
        steps: Vec<crate::test_server::Step>,
        slow: bool,
    ) -> (
        Session<tokio::io::DuplexStream>,
        tokio::task::JoinHandle<Vec<String>>,
    ) {
        let (c, h) = serve(steps, slow);
        (Session::new(c).await.unwrap(), h)
    }

    #[tokio::test]
    async fn plain_lines_count_against_budget() {
        let (mut s, _h) = up(vec![say("* OK\r\n"), say("* 1 EXISTS\r\n")], false).await;
        let mut budget = MAX_RESPONSE;
        assert!(s.read_line(&mut budget).await.is_err());
    }

    fn say(s: &str) -> crate::test_server::Step {
        Say(s.as_bytes().to_vec())
    }

    #[tokio::test]
    async fn commands_are_only_allowed_ones() {
        let body = b"Subject: x\r\n\r\nhi )\r\n";
        let mut fetch = b"* 1 FETCH (UID 7 X-GM-MSGID 42 FLAGS (\\Seen) X-GM-LABELS () INTERNALDATE \"10-Nov-2025 10:00:00 -0600\" BODY[] {".to_vec();
        fetch.extend(format!("{}}}\r\n", body.len()).bytes());
        fetch.extend(body);
        fetch.extend(b")\r\na5 OK done\r\n");
        let (mut s, h) = up(
            vec![
                say("* OK hi\r\n"),
                Read, say("a1 OK in\r\n"),
                Read, say("* OK [UIDVALIDITY 99] x\r\na2 OK\r\n"),
                Read, say("* SEARCH 7\r\na3 OK\r\n"),
                Read, say("* 1 FETCH (UID 7 X-GM-MSGID 42 FLAGS (\\Seen) X-GM-LABELS () INTERNALDATE \"d\")\r\na4 OK\r\n"),
                Read, Say(fetch),
                Read, say("* BYE\r\na6 OK\r\n"),
            ],
            false,
        )
        .await;
        s.login("u@example.com", &pw("pw")).await.unwrap();
        assert_eq!(s.examine("[Gmail]/All Mail").await.unwrap(), 99);
        let q = crate::senders::search_query(time::macros::date!(2025 - 11 - 10), None);
        assert_eq!(s.search_raw(&q).await.unwrap(), vec![7]);
        assert_eq!(s.fetch_meta(&[7]).await.unwrap()[0].msgid, 42);
        let (m, b) = s.fetch_body(7).await.unwrap();
        assert_eq!((m.uid, b.as_slice()), (7, &body[..]));
        s.logout().await.unwrap();
        let log = h.await.unwrap();
        let verbs: Vec<String> = log
            .iter()
            .map(|l| l.split(' ').skip(1).take(2).collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(
            verbs,
            [
                "LOGIN \"u@example.com\"",
                "EXAMINE \"[Gmail]/All",
                "UID SEARCH",
                "UID FETCH",
                "UID FETCH",
                "LOGOUT"
            ]
        );
        assert!(log[4].contains("BODY.PEEK[]"));
        assert!(!log.iter().any(|l| l.contains("SELECT")));
        assert!(!log[3].contains("BODY"));
    }

    #[tokio::test]
    async fn literal_with_parens_and_crlf() {
        let body = b"a)\r\nb (\r\n{5}\r\n) x\r\n";
        let mut fetch = b"* 1 FETCH (UID 7 X-GM-MSGID 1 FLAGS () BODY[] {".to_vec();
        fetch.extend(format!("{}}}\r\n", body.len()).bytes());
        fetch.extend(body);
        fetch.extend(b")\r\na1 OK\r\n");
        let (mut s, _h) = up(vec![say("* OK\r\n"), Read, Say(fetch)], false).await;
        let (_, got) = s.fetch_body(7).await.unwrap();
        assert_eq!(got, body);
    }

    #[tokio::test]
    async fn headers_are_fetched_in_one_peek_command() {
        let hdr = b"Subject: Compra\r\n\r\n";
        let mut fetch = Vec::new();
        for uid in [7, 8] {
            fetch.extend(format!("* {uid} FETCH (UID {uid} X-GM-MSGID 9{uid} FLAGS () BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {{{}}}\r\n", hdr.len()).bytes());
            fetch.extend(hdr);
            fetch.extend(b")\r\n");
        }
        fetch.extend(b"a1 OK\r\n");
        let (mut s, h) = up(vec![say("* OK\r\n"), Read, Say(fetch)], false).await;
        let got = s.fetch_headers(&[7, 8]).await.unwrap();
        assert_eq!(
            got.iter().map(|(m, _)| m.msgid).collect::<Vec<_>>(),
            [97, 98]
        );
        assert_eq!(got[0].1, hdr);
        let log = h.await.unwrap();
        assert_eq!(log.len(), 1);
        assert!(
            log[0].contains("UID FETCH 7,8")
                && log[0].contains("BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)]")
        );
    }

    #[tokio::test]
    async fn review_search_combines_gmail_ids() {
        let (mut s, log) = up(
            vec![say("* OK\r\n"), Read, say("* SEARCH 7 8\r\na1 OK\r\n")],
            false,
        )
        .await;
        assert_eq!(s.search_msgids(&[97, 98, u64::MAX]).await.unwrap(), [7, 8]);
        assert!(log.await.unwrap()[0].contains(&format!(
            "UID SEARCH OR X-GM-MSGID 97 OR X-GM-MSGID 98 X-GM-MSGID {}",
            u64::MAX
        )));
    }

    #[tokio::test]
    async fn split_reads() {
        let (mut s, _h) = up(
            vec![say("* OK\r\n"), Read, say("* SEARCH 1 22 333\r\na1 OK\r\n")],
            true,
        )
        .await;
        let q = crate::senders::search_query(time::macros::date!(2025 - 11 - 10), None);
        assert_eq!(s.search_raw(&q).await.unwrap(), vec![1, 22, 333]);
    }

    #[tokio::test]
    async fn auth_failure_is_clean() {
        let (mut s, h) = up(
            vec![
                say("* OK\r\n"),
                Read,
                say("+ go\r\n"),
                Read,
                say("a1 NO [AUTHENTICATIONFAILED] bad\r\n"),
            ],
            false,
        )
        .await;
        let e = s.login("u", &pw("sekret\"pw")).await.unwrap_err();
        assert!(matches!(e, MailError::Auth));
        assert!(!e.to_string().contains("sekret") && !format!("{e:?}").contains("sekret"));
        // the password went out as a literal, once, with no retry
        let log = h.await.unwrap();
        assert_eq!(log, ["a1 LOGIN \"u\" {9}", "sekret\"pw"]);
    }

    #[tokio::test]
    async fn search_parses_uids() {
        let (mut s, _h) = up(
            vec![
                say("* OK\r\n"),
                Read,
                say("* SEARCH\r\na1 OK\r\n"),
                Read,
                say("* SEARCH 4 5\r\na2 OK\r\n"),
            ],
            false,
        )
        .await;
        let q = crate::senders::search_query(time::macros::date!(2025 - 11 - 10), None);
        assert!(s.search_raw(&q).await.unwrap().is_empty());
        assert_eq!(s.search_raw(&q).await.unwrap(), vec![4, 5]);
        assert!(s.search_raw("ALL").await.is_err());
        assert!(s.search_raw("X-GM-RAW \"a\"\r\nb STORE").await.is_err());
    }

    #[tokio::test]
    async fn meta_parses_gm_attrs() {
        let (mut s, _h) = up(
            vec![
                say("* OK\r\n"),
                Read,
                say("* 3 FETCH (UID 9 X-GM-MSGID 42 FLAGS (\\Seen) X-GM-LABELS (\\Inbox \"Bancos/BAC\") INTERNALDATE \"10-Nov-2025 10:00:00 -0600\")\r\na1 OK\r\n"),
            ],
            false,
        )
        .await;
        let m = s.fetch_meta(&[9]).await.unwrap();
        assert_eq!(
            m,
            [Meta {
                uid: 9,
                msgid: 42,
                flags: vec!["\\Seen".into()],
                labels: vec!["\\Inbox".into(), "Bancos/BAC".into()],
                internal_date: "10-Nov-2025 10:00:00 -0600".into()
            }]
        );
    }

    #[tokio::test]
    async fn silent_server_times_out() {
        let (c, _h) = serve(vec![say("* OK\r\n"), Read, Silent], false);
        let mut s = Session::new(c).await.unwrap();
        s.read_timeout = Duration::from_millis(50);
        let q = crate::senders::search_query(time::macros::date!(2025 - 11 - 10), None);
        assert!(matches!(s.search_raw(&q).await, Err(MailError::Io)));
    }

    #[tokio::test]
    async fn crlf_folder_goes_out_as_one_literal() {
        let (mut s, h) = up(
            vec![
                say("* OK\r\n"),
                Read,
                say("+ go\r\n"),
                Read,
                say("a1 NO x\r\n"),
            ],
            false,
        )
        .await;
        assert!(
            s.examine("x\r\na9 STORE 1 +FLAGS (\\Deleted)")
                .await
                .is_err()
        );
        let log = h.await.unwrap();
        assert_eq!(log, ["a1 EXAMINE {31}", "x"]);
    }

    #[tokio::test]
    async fn fetch_meta_missing_uid_is_error() {
        let (mut s, _h) = up(vec![say("* OK\r\n"), Read, say("a1 OK\r\n")], false).await;
        assert!(s.fetch_meta(&[9]).await.is_err());
    }

    #[tokio::test]
    async fn response_total_is_capped() {
        let mut big = Vec::new();
        for _ in 0..2 {
            big.extend(format!("* 1 FETCH (X {{{}}}\r\n", 40 << 20).bytes());
            big.extend(vec![b'a'; 40 << 20]);
            big.extend(b")\r\n");
        }
        let (mut s, _h) = up(vec![say("* OK\r\n"), Read, Say(big)], false).await;
        assert!(matches!(
            s.fetch_meta(&[1]).await,
            Err(MailError::Protocol(_))
        ));
    }

    #[test]
    fn no_forbidden_command_strings() {
        // Built from parts so this list is not itself a hit.
        let forbidden = [
            ["SEL", "ECT"].concat(),
            ["STO", "RE"].concat(),
            ["CO", "PY"].concat(),
            ["MO", "VE"].concat(),
            ["EXPU", "NGE"].concat(),
            ["APPE", "ND"].concat(),
            ["CREA", "TE"].concat(),
            ["DELE", "TE"].concat(),
            ["BODY", "["].concat(),
        ];
        let mut files = vec![];
        let mut dirs = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        while let Some(d) = dirs.pop() {
            for entry in std::fs::read_dir(d).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path)
                } else {
                    files.push(path)
                }
            }
        }
        for path in files {
            let src = std::fs::read_to_string(&path).unwrap();
            let prod = src.split("#[cfg(test)]").next().unwrap();
            for f in &forbidden {
                assert!(!prod.contains(f.as_str()), "{f} in {}", path.display());
            }
        }
    }
}

#[cfg(test)]
mod tls_tests {
    #[test]
    fn imap_offers_x25519mlkem768_first() {
        let cfg = super::tls_config().unwrap();
        assert_eq!(
            cfg.crypto_provider().kx_groups[0].name(),
            rustls::NamedGroup::X25519MLKEM768
        );
    }
}
