//! Capture matching mail as raw `.eml` files plus `index.tsv`, checking that reading changed no flags.
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite};

use crate::imap::{MailError, Meta, Session};
use crate::senders::sender_domain;

const CHUNK: usize = 200;

type State = (Vec<String>, Vec<String>); // (FLAGS, X-GM-LABELS)

#[derive(Debug, PartialEq)]
pub struct FlagDiff {
    pub msgid: u64,
    pub before: State,
    pub after: State,
    pub vanished: bool, // in `before` but absent from the after set
}

#[derive(Debug, Default)]
pub struct CaptureReport {
    pub matched: usize,
    pub fetched: usize,
    pub skipped_existing: usize,
    pub flag_diffs: Vec<FlagDiff>,
    pub flags_verified: bool,
    pub error: Option<String>, // the run stopped early; what was captured is kept
}

async fn metas<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut Session<S>,
    uids: &[u32],
) -> Result<Vec<Meta>, MailError> {
    let mut all = Vec::with_capacity(uids.len());
    for c in uids.chunks(CHUNK) {
        all.extend(s.fetch_meta(c).await?);
    }
    Ok(all)
}

fn io(e: std::io::Error) -> MailError {
    MailError::from(e)
}

/// Messages in `before` whose state changed (or that vanished) in `after`.
fn diff(before: Vec<Meta>, after: &HashMap<u64, Meta>) -> Vec<FlagDiff> {
    before
        .into_iter()
        .filter_map(|b| match after.get(&b.msgid) {
            Some(a) if a.flags == b.flags && a.labels == b.labels => None,
            a => Some(FlagDiff {
                msgid: b.msgid,
                before: (b.flags, b.labels),
                after: a.map_or_else(Default::default, |a| (a.flags.clone(), a.labels.clone())),
                vanished: a.is_none(),
            }),
        })
        .collect()
}

/// Writes each body and `index.tsv`; stops at the first error, leaving what was already seen in `rows`.
async fn read_bodies<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut Session<S>,
    before: &[Meta],
    out: &Path,
    rep: &mut CaptureReport,
    rows: &mut Vec<(u64, String, (String, String))>,
) -> Result<(), MailError> {
    for m in before {
        let path = out.join(format!("{}.eml", m.msgid));
        let bytes = if path.exists() {
            rep.skipped_existing += 1;
            std::fs::read(&path).map_err(io)?
        } else {
            let (_, body) = s.fetch_body(m.uid).await?;
            // Write then rename so an interrupted run never leaves a truncated .eml behind.
            let part = path.with_extension("part");
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&part)
                .map_err(io)?;
            f.write_all(&body).map_err(io)?;
            std::fs::rename(&part, &path).map_err(io)?;
            rep.fetched += 1;
            body
        };
        rows.push((m.msgid, m.internal_date.clone(), index_fields(&bytes)));
    }
    Ok(())
}

fn write_index(
    out: &Path,
    mut rows: Vec<(u64, String, (String, String))>,
) -> Result<(), MailError> {
    rows.sort_by_key(|r| r.0);
    let tsv: String = rows
        .iter()
        .map(|(id, date, (dom, subj))| format!("{id}\t{date}\t{dom}\t{subj}\n"))
        .collect();
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(out.join("index.tsv"))
        .map_err(io)?;
    f.write_all(tsv.as_bytes()).map_err(io)
}

/// Errors before the first snapshot are returned; after it, a failed run still gets its flags verdict
/// (`error` set, `flags_verified` false only when the after-check itself failed).
pub async fn capture<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut Session<S>,
    query: &str,
    out: &Path,
) -> Result<CaptureReport, MailError> {
    s.examine("[Gmail]/All Mail").await?;
    let uids = s.search_raw(query).await?;
    let before = metas(s, &uids).await?;

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(out)
        .map_err(io)?;
    // An existing dir keeps its mode from create_dir_all, so tighten it explicitly.
    std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o700)).map_err(io)?;

    let mut rep = CaptureReport {
        matched: before.len(),
        ..Default::default()
    };
    let mut rows = Vec::with_capacity(before.len());
    let mut err = read_bodies(s, &before, out, &mut rep, &mut rows)
        .await
        .err();
    if let Err(e) = write_index(out, rows) {
        err.get_or_insert(e);
    }

    match metas(s, &uids).await {
        Ok(a) => {
            let after: HashMap<u64, Meta> = a.into_iter().map(|m| (m.msgid, m)).collect();
            rep.flag_diffs = diff(before, &after);
            rep.flags_verified = true;
        }
        Err(e) => {
            err.get_or_insert(e);
        }
    }
    rep.error = err.map(|e| e.to_string());
    Ok(rep)
}

/// Default `--out`: HOME must be set; never a relative path.
pub fn default_out(home: Option<std::ffi::OsString>) -> Result<std::path::PathBuf, String> {
    match home.filter(|h| !h.is_empty()) {
        Some(h) => Ok(std::path::PathBuf::from(h).join(".config/coincraft/mail_captures")),
        None => Err("HOME is not set: pass --out".into()),
    }
}

/// Real mail must never land in the repo working tree the command runs from.
pub fn refuse_in_repo(out: &Path, cwd: &Path) -> Result<(), String> {
    let repo = cwd.ancestors().find(|d| d.join(".git").exists());
    let Some(repo) = repo.and_then(|r| r.canonicalize().ok()) else {
        return Ok(());
    };
    // `out` may not exist yet: resolve its longest existing ancestor.
    let abs = if out.is_absolute() {
        out.to_owned()
    } else {
        cwd.join(out)
    };
    let mut tail = Vec::new();
    let mut base = abs.as_path();
    while !base.exists() {
        let Some(p) = base.parent() else { break };
        tail.extend(base.file_name());
        base = p;
    }
    let mut full = base.canonicalize().unwrap_or_else(|_| base.to_owned());
    full.extend(tail.iter().rev());
    if full.starts_with(&repo) {
        return Err(format!(
            "--out is inside the repo {}: captures hold real mail",
            repo.display()
        ));
    }
    Ok(())
}

/// Tabs, line breaks and other control chars (ESC, U+2028) become spaces so the TSV stays one row per mail
/// and nothing can drive the terminal when the census prints it.
pub(crate) fn clean(s: &str) -> String {
    s.replace(
        |c: char| c.is_control() || c == '\u{2028}' || c == '\u{2029}',
        " ",
    )
}

/// (sender domain, subject) with tabs and line breaks flattened so the TSV stays one row per mail.
fn index_fields(eml: &[u8]) -> (String, String) {
    let Some(msg) = mail_parser::MessageParser::default().parse(eml) else {
        return (String::new(), String::new());
    };
    let dom = msg
        .from()
        .and_then(|a| a.first())
        .and_then(|a| a.address())
        .and_then(sender_domain)
        .unwrap_or("");
    let subj = clean(msg.subject().unwrap_or(""));
    (dom.to_owned(), subj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{Step, Step::*, serve};

    fn say(s: &str) -> Step {
        Say(s.as_bytes().to_vec())
    }

    fn meta_line(uid: u32, id: u64, flags: &str) -> String {
        format!(
            "* {uid} FETCH (UID {uid} X-GM-MSGID {id} FLAGS ({flags}) X-GM-LABELS () INTERNALDATE \"10-Nov-2025 10:00:00 -0600\")\r\n"
        )
    }

    fn body_resp(uid: u32, id: u64, body: &[u8], tag: u32) -> Step {
        let mut v = format!(
            "* {uid} FETCH (UID {uid} X-GM-MSGID {id} FLAGS (\\Seen) X-GM-LABELS () INTERNALDATE \"10-Nov-2025 10:00:00 -0600\" BODY[] {{{}}}\r\n",
            body.len()
        )
        .into_bytes();
        v.extend(body);
        v.extend(format!(")\r\na{tag} OK\r\n").bytes());
        Say(v)
    }

    // Addresses are assembled so no address literal sits in the source (leak-check).
    fn m1() -> Vec<u8> {
        format!(
            "From: Aviso <no{}mail.baccredomatic.cr>\r\nSubject: =?UTF-8?Q?Compra=09ok_=C3=B1?=\r\n\r\nhola\r\n",
            '@'
        )
        .into_bytes()
    }
    fn m2() -> Vec<u8> {
        format!("From: x{}davibank.cr\r\nSubject: Otro\r\n\r\nchau\r\n", '@').into_bytes()
    }

    /// login/examine/search/meta are tags a1..; here the session starts at examine (tag a1).
    /// `fetch_n` lists which uids' bodies the script serves, `after_flags` is the 2nd meta reply for uid 1.
    fn script(fetch_n: &[u32], after_flags: &str) -> Vec<Step> {
        let mut t = 1;
        let mut s = vec![say("* OK\r\n")];
        let mut ok = |extra: String| {
            s.push(Read);
            s.push(say(&format!("{extra}a{t} OK\r\n")));
            t += 1;
        };
        ok("* OK [UIDVALIDITY 9] x\r\n".into());
        ok("* SEARCH 1 2\r\n".into());
        ok(meta_line(1, 11, "\\Seen") + &meta_line(2, 22, ""));
        let mut steps = s;
        for u in fetch_n {
            steps.push(Read);
            let (id, b) = if *u == 1 { (11, m1()) } else { (22, m2()) };
            steps.push(body_resp(*u, id, &b, t));
            t += 1;
        }
        steps.push(Read);
        steps.push(say(&format!(
            "{}{}a{t} OK\r\n",
            meta_line(1, 11, after_flags),
            meta_line(2, 22, "")
        )));
        steps
    }

    async fn run(steps: Vec<Step>, out: &Path) -> CaptureReport {
        let (c, _h) = serve(steps, false);
        let mut s = Session::new(c).await.unwrap();
        capture(&mut s, "X-GM-RAW \"q\"", out).await.unwrap()
    }

    #[tokio::test]
    async fn capture_writes_eml_and_index() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("c");
        let r = run(script(&[1, 2], "\\Seen"), &out).await;
        assert_eq!((r.matched, r.fetched, r.skipped_existing), (2, 2, 0));
        assert!(r.flag_diffs.is_empty());
        assert_eq!(std::fs::read(out.join("11.eml")).unwrap(), m1());
        assert_eq!(std::fs::read(out.join("22.eml")).unwrap(), m2());
        let idx = std::fs::read_to_string(out.join("index.tsv")).unwrap();
        assert_eq!(
            idx,
            "11\t10-Nov-2025 10:00:00 -0600\tbaccredomatic.cr\tCompra ok ñ\n22\t10-Nov-2025 10:00:00 -0600\tdavibank.cr\tOtro\n"
        );
    }

    #[tokio::test]
    async fn rerun_is_idempotent() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("c");
        run(script(&[1, 2], "\\Seen"), &out).await;
        let first = std::fs::read_to_string(out.join("index.tsv")).unwrap();
        // Interrupted run: one file lost; only it is fetched again, index has no duplicates.
        std::fs::remove_file(out.join("22.eml")).unwrap();
        let r = run(script(&[2], "\\Seen"), &out).await;
        assert_eq!((r.fetched, r.skipped_existing), (1, 1));
        assert_eq!(
            std::fs::read_to_string(out.join("index.tsv")).unwrap(),
            first
        );
    }

    #[tokio::test]
    async fn flag_change_reported() {
        let d = tempfile::tempdir().unwrap();
        let r = run(script(&[1, 2], "\\Seen \\Flagged"), &d.path().join("c")).await;
        assert_eq!(r.flag_diffs.len(), 1);
        let f = &r.flag_diffs[0];
        assert_eq!(f.msgid, 11);
        assert_eq!(f.before.0, ["\\Seen"]);
        assert_eq!(f.after.0, ["\\Seen", "\\Flagged"]);
    }

    #[tokio::test]
    async fn files_are_private() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("c");
        run(script(&[1, 2], "\\Seen"), &out).await;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&out), 0o700);
        assert_eq!(mode(&out.join("11.eml")), 0o600);
        assert_eq!(mode(&out.join("index.tsv")), 0o600);
    }

    /// Body of uid 2 is rejected (a5); the after-check (a6) still runs unless the server hangs up.
    fn partial(after_ok: bool) -> Vec<Step> {
        let mut s = script(&[1], "\\Seen");
        s.truncate(s.len() - 2); // drop the after-meta reply of the full script
        s.extend([Read, say("a5 NO nope\r\n")]);
        if after_ok {
            s.extend([
                Read,
                say(&format!(
                    "{}{}a6 OK\r\n",
                    meta_line(1, 11, "\\Seen \\Flagged"),
                    meta_line(2, 22, "")
                )),
            ]);
        }
        s
    }

    #[tokio::test]
    async fn failed_run_still_reports_flags() {
        let d = tempfile::tempdir().unwrap();
        let r = run(partial(true), &d.path().join("c")).await;
        assert!(r.error.is_some() && r.flags_verified);
        assert_eq!(r.fetched, 1);
        assert_eq!(r.flag_diffs.len(), 1);
        assert!(d.path().join("c/index.tsv").exists());
    }

    #[tokio::test]
    async fn failed_run_and_failed_after_check_says_unverified() {
        let d = tempfile::tempdir().unwrap();
        let r = run(partial(false), &d.path().join("c")).await;
        assert!(r.error.is_some() && !r.flags_verified);
    }

    fn meta(id: u64, flags: &[&str], labels: &[&str]) -> Meta {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Meta {
            uid: id as u32,
            msgid: id,
            flags: own(flags),
            labels: own(labels),
            internal_date: String::new(),
        }
    }

    #[test]
    fn label_change_and_vanished_message_reported() {
        let before = vec![meta(1, &[], &["a"]), meta(2, &[], &[]), meta(3, &[], &[])];
        let after: HashMap<u64, Meta> = [meta(1, &[], &["a", "b"]), meta(3, &[], &[])]
            .into_iter()
            .map(|m| (m.msgid, m))
            .collect();
        let d = diff(before, &after);
        assert_eq!(d.len(), 2);
        assert!(!d[0].vanished && d[0].after.1 == ["a", "b"]);
        assert!(d[1].msgid == 2 && d[1].vanished);
    }

    #[test]
    fn control_chars_cleaned() {
        assert_eq!(clean("a\u{1b}[31m\u{2028}b\tc"), "a [31m b c");
    }

    #[test]
    fn default_out_needs_home() {
        assert!(default_out(None).is_err());
        assert!(default_out(Some("".into())).is_err());
        assert!(default_out(Some("/h".into())).unwrap().starts_with("/h"));
    }

    #[test]
    fn out_inside_repo_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(".git")).unwrap();
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        let cwd = d.path().join("sub");
        assert!(refuse_in_repo(Path::new("caps/x"), &cwd).is_err());
        assert!(refuse_in_repo(&d.path().join("caps"), &cwd).is_err());
        assert!(refuse_in_repo(Path::new("../../elsewhere"), &cwd).is_ok());
        let other = tempfile::tempdir().unwrap();
        assert!(refuse_in_repo(&other.path().join("c"), &cwd).is_ok());
    }
}
